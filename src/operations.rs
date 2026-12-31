use crate::paths::{PathEnvironment, PathPolicy};
use crate::wait::WaitCondition;
use anyhow::{Context, Result, bail};
use clap::ArgMatches;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{
    cell::OnceCell,
    collections::HashMap,
    io::{IsTerminal, Read},
    ops::RangeInclusive,
    path::Path,
    sync::OnceLock,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Server {
    Eclipse,
    EclipseIde,
    EclipseDebug,
    EclipseRefactor,
    EclipseSource,
    EclipseCodegen,
    EclipseCoverage,
}

impl Server {
    /// Name of the MCP endpoint (`/mcp/{name}`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Eclipse => "eclipse",
            Self::EclipseIde => "eclipse-ide",
            Self::EclipseDebug => "eclipse-debug",
            Self::EclipseRefactor => "eclipse-refactor",
            Self::EclipseSource => "eclipse-source",
            Self::EclipseCodegen => "eclipse-codegen",
            Self::EclipseCoverage => "eclipse-coverage",
        }
    }
}

impl std::fmt::Display for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArgKind {
    String,
    Integer,
    Boolean,
    Flag,
    Switch,
    Strings,
    Csv,
    Env,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Wire {
    Space,
    Csv,
}

#[derive(Clone, Copy)]
pub(crate) enum ValueType {
    String,
    Integer,
    Boolean,
    StringArray,
    StringMap,
}

impl ValueType {
    pub(crate) fn json_type(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Integer => "integer",
            Self::Boolean => "boolean",
            Self::StringArray => "array",
            Self::StringMap => "object",
        }
    }

    /// Type of a constant from `Operation::fixed` (strings and booleans only).
    pub(crate) fn of_constant(value: &Value) -> Self {
        if value.is_boolean() {
            Self::Boolean
        } else {
            Self::String
        }
    }

    fn accepts(self, value: &Value) -> bool {
        match self {
            Self::String => value.is_string(),
            Self::Integer => value.as_u64().is_some(),
            Self::Boolean => value.is_boolean(),
            Self::StringArray => value
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_string)),
            Self::StringMap => value
                .as_object()
                .is_some_and(|entries| entries.values().all(Value::is_string)),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    pub command: String,
    pub tool: String,
    pub server: Server,
    pub description: String,
    pub args: Vec<Argument>,
    /// Constant tool arguments that distinguish commands sharing one plugin tool.
    #[serde(default)]
    pub fixed: Map<String, Value>,
    #[serde(default)]
    pub wait_for: Option<WaitCondition>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Argument {
    pub key: String,
    pub name: String,
    pub kind: ArgKind,
    pub wire: Option<Wire>,
    #[serde(default)]
    pub positional: bool,
    #[serde(default)]
    pub required: bool,
    pub path: Option<PathPolicy>,
    #[serde(default)]
    pub stdin: bool,
    pub default: Option<String>,
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default)]
    pub ignore_case: bool,
    #[serde(default)]
    pub help: String,
    #[serde(default)]
    pub local: bool,
    pub min: Option<u64>,
    pub max: Option<u64>,
    /// Command run instead when this required option is omitted on the command line.
    pub fallback: Option<String>,
}

impl Argument {
    fn value_type(&self) -> ValueType {
        match self.kind {
            ArgKind::Integer => ValueType::Integer,
            ArgKind::Boolean | ArgKind::Flag | ArgKind::Switch => ValueType::Boolean,
            ArgKind::Env => ValueType::StringMap,
            // CLI normalization joins the refresh paths before argument validation.
            ArgKind::Strings if matches!(self.key.as_str(), "path" | "paths") => ValueType::String,
            ArgKind::Strings => ValueType::StringArray,
            ArgKind::String | ArgKind::Csv => ValueType::String,
        }
    }

    pub(crate) fn wire_type(&self) -> ValueType {
        if self.wire.is_some() {
            ValueType::String
        } else {
            self.value_type()
        }
    }

    pub(crate) fn always_sent_by_cli(&self) -> bool {
        self.required || self.stdin || self.default.is_some() || self.kind == ArgKind::Switch
    }

    pub fn integer_range(&self) -> RangeInclusive<u64> {
        self.min.unwrap_or(0)..=self.max.unwrap_or(u64::MAX)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Call {
    pub operation: String,
    pub arguments: Map<String, Value>,
}

const REGISTRY: &str = include_str!("operations.json");

pub fn inventory() -> &'static [Operation] {
    static INVENTORY: OnceLock<Vec<Operation>> = OnceLock::new();
    INVENTORY
        .get_or_init(|| serde_json::from_str(REGISTRY).expect("valid compiled operation inventory"))
}

fn fingerprint(registry: &str) -> String {
    let mut entries: Vec<Value> = serde_json::from_str(registry).expect("valid operation registry");
    for entry in &mut entries {
        entry.sort_all_objects();
    }
    entries.sort_unstable_by(|a, b| a["command"].as_str().cmp(&b["command"].as_str()));
    let canonical = serde_json::to_vec(&entries).expect("serializable operation registry");
    format!("{:x}", Sha256::digest(canonical))
}

pub fn contract_fingerprint() -> &'static str {
    static FINGERPRINT: OnceLock<String> = OnceLock::new();
    FINGERPRINT.get_or_init(|| fingerprint(REGISTRY))
}

pub fn find(command: &str) -> Result<&'static Operation> {
    inventory()
        .iter()
        .find(|o| o.command == command)
        .context("Unknown operation")
}

impl Operation {
    /// Allow builds to return their timeout/cancellation report before the client expires.
    /// Queue and connection budgets remain independent of this per-invocation budget.
    pub fn operation_timeout(&self, arguments: &Map<String, Value>, configured: u64) -> u64 {
        let seconds = |key: &str| arguments.get(key).and_then(Value::as_u64);
        let plugin_deadline = match (self.server, self.tool.as_str()) {
            (Server::EclipseIde, "buildProjects") => Some(seconds("timeoutSeconds").unwrap_or(120)),
            // Zero means unlimited: only the configured budget applies.
            (Server::EclipseIde, "runMavenBuild") => seconds("timeout").filter(|value| *value > 0),
            _ => None,
        };
        plugin_deadline.map_or(configured, |deadline| {
            configured.max(deadline.saturating_add(10))
        })
    }

    /// Total time the client waits for the daemon: queueing, initialization and execution.
    /// Waiting operations budget one queue/execution slot plus their polling timeout.
    pub fn client_timeout(
        &self,
        config: &crate::config::Config,
        arguments: &Map<String, Value>,
    ) -> std::time::Duration {
        let secs = if self.wait_for.is_some() {
            config.connect_timeout
                + config.operation_timeout
                + arguments
                    .get("timeout")
                    .and_then(Value::as_u64)
                    .unwrap_or(config.operation_timeout)
                + 10
        } else {
            config.connect_timeout
                + config.operation_timeout * 2
                + 10
                + (self.operation_timeout(arguments, config.operation_timeout)
                    - config.operation_timeout)
        };
        std::time::Duration::from_secs(secs)
    }

    /// Convert validated CLI values to the actual Eclipse plugin wire types.
    pub fn wire_arguments(&self, arguments: &Map<String, Value>) -> Result<Map<String, Value>> {
        self.validate(arguments)?;
        let mut output = arguments.clone();
        for arg in &self.args {
            if arg.local {
                output.remove(&arg.key);
                continue;
            }
            if let (Some(wire), Some(value)) = (&arg.wire, arguments.get(&arg.key)) {
                let items: Vec<_> = value
                    .as_array()
                    .context("Expected an argument list")?
                    .iter()
                    .map(|v| v.as_str().context("Expected a string argument"))
                    .collect::<Result<_>>()?;
                let encoded = items.join(if *wire == Wire::Space { " " } else { "," });
                output.insert(arg.key.clone(), Value::from(encoded));
            }
        }
        output.extend(self.fixed.clone());
        Ok(output)
    }

    /// Positionals shaped `[optional] <required> <required>...`, all single-valued.
    /// Clap fills positionals left to right, so the CLI declares them all optional and
    /// `call` moves the values right when the leading optional one was omitted.
    pub fn leading_optional_positionals(&self) -> Option<Vec<&Argument>> {
        let positionals: Vec<&Argument> = self.args.iter().filter(|a| a.positional).collect();
        let single =
            |a: &&Argument| !matches!(a.kind, ArgKind::Strings | ArgKind::Csv | ArgKind::Env);
        (positionals.len() >= 2
            && !positionals[0].required
            && positionals[1..].iter().all(|a| a.required)
            && positionals.iter().all(single))
        .then_some(positionals)
    }

    fn shifted_positionals(&self, matches: &ArgMatches) -> Result<Option<HashMap<String, String>>> {
        let Some(positionals) = self.leading_optional_positionals() else {
            return Ok(None);
        };
        let given: Vec<String> = positionals
            .iter()
            .filter_map(|a| matches.get_one::<String>(&a.name).cloned())
            .collect();
        let targets = match given.len() {
            n if n == positionals.len() => &positionals[..],
            n if n == positionals.len() - 1 => &positionals[1..],
            _ => {
                let missing = positionals[1..]
                    .iter()
                    .skip(given.len())
                    .map(|a| format!("<{}>", a.name))
                    .collect::<Vec<_>>()
                    .join(" ");
                bail!("Missing required arguments: {missing}");
            }
        };
        Ok(Some(
            targets.iter().map(|a| a.name.clone()).zip(given).collect(),
        ))
    }

    pub fn call(&self, matches: &ArgMatches, cwd: &Path) -> Result<Call> {
        let paths = OnceCell::new();
        self.call_with_paths(matches, |path, policy| {
            paths
                .get_or_init(PathEnvironment::current)
                .resolve(path, cwd, policy)
        })
    }

    fn call_with_paths(
        &self,
        matches: &ArgMatches,
        resolve_path: impl Fn(&str, PathPolicy) -> Result<String>,
    ) -> Result<Call> {
        let mut arguments = Map::new();
        let shifted = self.shifted_positionals(matches)?;
        for arg in &self.args {
            if arg.kind == ArgKind::Switch {
                arguments.insert(arg.key.clone(), Value::from(matches.get_flag(&arg.name)));
                continue;
            }
            let values: Vec<String> = match (&shifted, arg.positional) {
                (Some(map), true) => map.get(&arg.name).cloned().into_iter().collect(),
                _ => matches
                    .get_many::<String>(&arg.name)
                    .map(|v| v.cloned().collect())
                    .unwrap_or_default(),
            };
            if let (true, Some(fallback)) = (values.is_empty(), &arg.fallback) {
                return Ok(Call {
                    operation: fallback.clone(),
                    arguments: Map::new(),
                });
            }
            let mut value = if values.is_empty() {
                None
            } else {
                Some(match arg.kind {
                    ArgKind::Integer => Value::from(values[0].parse::<u64>()?),
                    ArgKind::Boolean | ArgKind::Flag => Value::from(values[0].parse::<bool>()?),
                    ArgKind::Strings => Value::from(values.clone()),
                    ArgKind::Csv => Value::from(values.join(",")),
                    ArgKind::Env => {
                        let mut map = Map::new();
                        for entry in &values {
                            let (key, val) = entry
                                .split_once('=')
                                .context("Environment entries must use NAME=VALUE")?;
                            if key.is_empty() {
                                bail!("Environment variable names must not be empty");
                            }
                            map.insert(key.into(), Value::from(val));
                        }
                        Value::Object(map)
                    }
                    _ => Value::from(
                        arg.choices
                            .iter()
                            .find(|choice| {
                                arg.ignore_case && choice.eq_ignore_ascii_case(&values[0])
                            })
                            .unwrap_or(&values[0])
                            .clone(),
                    ),
                })
            };
            if arg.stdin && value.is_none() {
                if std::io::stdin().is_terminal() {
                    bail!("Supply --{} or pipe UTF-8 input on stdin", arg.name);
                }
                let mut input = String::new();
                std::io::stdin()
                    .take(crate::ipc::MAX_FRAME as u64 + 1)
                    .read_to_string(&mut input)?;
                if input.len() > crate::ipc::MAX_FRAME {
                    bail!("Input exceeds 64 MiB limit");
                }
                value = Some(Value::from(if arg.key == "members" {
                    input.lines().collect::<Vec<_>>().join(",")
                } else {
                    input
                }));
            }
            if let (Some(policy), Some(v)) = (arg.path, &mut value) {
                if let Some(array) = v.as_array_mut() {
                    for entry in array {
                        *entry = Value::from(resolve_path(
                            entry.as_str().context("Expected path")?,
                            policy,
                        )?);
                    }
                } else {
                    *v = Value::from(resolve_path(v.as_str().context("Expected path")?, policy)?);
                }
            }
            if let Some(value) = value {
                arguments.insert(arg.key.clone(), value);
            }
        }
        crate::rules::normalize_call(self, matches, &mut arguments)?;
        self.validate(&arguments)?;
        Ok(Call {
            operation: self.command.clone(),
            arguments,
        })
    }

    pub fn validate(&self, args: &Map<String, Value>) -> Result<()> {
        for key in args.keys() {
            if !self.args.iter().any(|a| a.key == *key) {
                bail!("Unknown argument {key}");
            }
        }
        for arg in &self.args {
            let value = args.get(&arg.key);
            if (arg.required || arg.stdin) && value.is_none() {
                bail!("Missing argument {}", arg.name);
            }
            if let Some(v) = value {
                let valid = arg.value_type().accepts(v)
                    && (arg.kind != ArgKind::Switch || v == &Value::Bool(true));
                if !valid {
                    bail!("Invalid value type for {}", arg.name);
                }
                if arg.kind == ArgKind::Integer
                    && !v
                        .as_u64()
                        .is_some_and(|number| arg.integer_range().contains(&number))
                {
                    bail!(
                        "Expected an integer in {:?} for {}",
                        arg.integer_range(),
                        arg.name
                    );
                }
                if !arg.choices.is_empty()
                    && !arg.choices.iter().any(|s| Some(s.as_str()) == v.as_str())
                {
                    bail!("Invalid value for {}", arg.name);
                }
            }
        }
        crate::rules::validate(self, args)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fingerprint_ignores_json_format_and_operation_order() {
        let first =
            r#"[{"command":"one","args":[{"name":"first"},{"name":"second"}]},{"command":"two"}]"#;
        let formatted = concat!(
            "[\r\n  { \"command\": \"two\" },\r\n",
            "  { \"args\": [{ \"name\": \"first\" }, { \"name\": \"second\" }], \"command\": \"one\" }\r\n]",
        );
        assert_eq!(super::fingerprint(first), super::fingerprint(formatted));
        let reordered_args = first.replace(
            r#"{"name":"first"},{"name":"second"}"#,
            r#"{"name":"second"},{"name":"first"}"#,
        );
        assert_ne!(
            super::fingerprint(first),
            super::fingerprint(&reordered_args)
        );
        let changed = formatted.replace("second", "third");
        assert_ne!(super::fingerprint(first), super::fingerprint(&changed));
    }

    use super::*;
    use crate::config::Config;
    use serde_json::json;
    use std::{path::PathBuf, time::Duration};

    #[test]
    fn simulated_wsl_mount_conversion_reaches_the_wire_only_for_filesystem_paths() {
        let mount = PathBuf::from("/Windows Drives/é");
        let cwd = mount.join("checkout");
        let wsl = PathEnvironment::Wsl {
            windows_mounts: vec![mount.clone()],
        };
        let call = |argv: &[&str]| {
            let matches = crate::cli::command()
                .try_get_matches_from(["eclipsectl"].into_iter().chain(argv.iter().copied()))
                .unwrap();
            let (name, args) = crate::cli::selected(&matches);
            let op = find(&name).unwrap();
            let call = op.call_with_paths(args, |path, policy| {
                wsl.resolve_with(path, &cwd, policy, |absolute| {
                    if absolute == Path::new("/home/example") {
                        return Ok(r"\\wsl.localhost\Ubuntu\home\example".to_owned());
                    }
                    let suffix = absolute.strip_prefix(&mount).expect("known Windows mount");
                    Ok(format!("Q:/{}", suffix.display()))
                })
            })?;
            op.wire_arguments(&call.arguments)
        };

        assert_eq!(
            call(&["project", "create", "Nouveau projet", "--java"]).unwrap()["projectPath"],
            r"Q:\checkout\Nouveau projet"
        );
        assert!(call(&["project", "import", "/home/example"]).is_err());
        assert_eq!(
            call(&[
                "refresh",
                "save",
                "src/Élément.java",
                "/Windows Drives/é/Autre copie/Main.java",
            ])
            .unwrap()["paths"],
            r"src/Élément.java,Q:\Autre copie\Main.java"
        );
        assert_eq!(
            call(&["refresh", "workspace", "src/é"]).unwrap()["path"],
            r"Q:\checkout\src\é"
        );
        assert_eq!(
            call(&["editor", "open", "/Windows Drives/études/src/Main.java"]).unwrap()["filePath"],
            "/Windows Drives/études/src/Main.java"
        );
        assert_eq!(
            call(&[
                "launch",
                "create-java",
                "com.example.Main",
                "--cwd",
                "/Windows Drives/é/Runtime",
                "--args=-Dpath=/Windows Drives/é/data",
                "--env",
                "DATA=/Windows Drives/é/data",
            ])
            .unwrap(),
            args(json!({
                "mainClass":"com.example.Main",
                "workingDirectory":r"Q:\Runtime",
                "programArguments":"-Dpath=/Windows Drives/é/data",
                "environmentVariables":{"DATA":"/Windows Drives/é/data"},
                "appendSystemEnvironment":true,
                "nameConflict":"error",
            }))
        );
        assert!(call(&["refresh", "save", "src/Un,Fichier.java"]).is_err());
    }

    fn config() -> Config {
        Config {
            eclipse_url: "http://localhost:8124".into(),
            bearer_token: None,
            connect_timeout: 30,
            operation_timeout: 300,
        }
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn client_timeout_for_plain_operation() {
        let op = find("workspace info").unwrap();
        assert_eq!(
            op.client_timeout(&config(), &Map::new()),
            Duration::from_secs(30 + 600 + 10)
        );
    }

    #[test]
    fn client_timeout_adds_build_projects_surplus() {
        let op = find("build eclipse").unwrap();
        // Surplus only when timeoutSeconds + 10 exceeds the configured operation timeout.
        assert_eq!(
            op.client_timeout(&config(), &args(json!({"timeoutSeconds": 100}))),
            Duration::from_secs(640)
        );
        assert_eq!(
            op.client_timeout(&config(), &args(json!({"timeoutSeconds": 500}))),
            Duration::from_secs(640 + 210)
        );
    }

    #[test]
    fn client_timeout_covers_an_explicit_maven_deadline() {
        let op = find("build maven").unwrap();
        for (arguments, expected) in [
            (json!({}), 640),
            (json!({"timeout": 0}), 640),
            (json!({"timeout": 100}), 640),
            (json!({"timeout": 900}), 640 + 610),
        ] {
            assert_eq!(
                op.client_timeout(&config(), &args(arguments)),
                Duration::from_secs(expected)
            );
        }
    }

    #[test]
    fn client_timeout_for_wait_operations_uses_polling_timeout() {
        let op = find("workspace wait").unwrap();
        assert!(op.wait_for.is_some());
        assert_eq!(
            op.client_timeout(&config(), &Map::new()),
            Duration::from_secs(30 + 300 + 300 + 10)
        );
        assert_eq!(
            op.client_timeout(&config(), &args(json!({"timeout": 45}))),
            Duration::from_secs(30 + 300 + 45 + 10)
        );
    }
}
