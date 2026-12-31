//! Verbatim copy of docs/mcp-tool-contract.json, generated from the plugin's Java declarations
//! by GenerateToolCatalog.java. Refresh it with scripts/sync-plugin-contract.{ps1,sh}.
use eclipsectl::operations::{self, ArgKind, Argument};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

#[derive(Deserialize)]
struct Tool {
    server: String,
    tool: String,
    params: Vec<Param>,
    #[serde(default)]
    description: String,
}

#[derive(Deserialize)]
struct Param {
    name: String,
    #[serde(rename = "type")]
    schema_type: String,
    #[serde(rename = "javaType")]
    java_type: String,
    required: bool,
    #[serde(default)]
    description: String,
}

fn sample(arg: &Argument) -> Value {
    match arg.kind {
        ArgKind::Integer => json!(arg.min.unwrap_or(1)),
        ArgKind::Boolean | ArgKind::Flag => json!(false),
        ArgKind::Switch => json!(true),
        ArgKind::Env => json!({"EXAMPLE":"value"}),
        ArgKind::Strings if matches!(arg.key.as_str(), "path" | "paths") => json!("example"),
        ArgKind::Strings => json!(["example"]),
        _ if arg.key == "parameters" => json!("[]"),
        _ if arg.key == "lines" => json!("1-2,3"),
        _ => json!(arg.choices.first().map(String::as_str).unwrap_or("example")),
    }
}

fn json_type(value: &Value) -> &str {
    match value {
        Value::Bool(_) => "boolean",
        Value::Number(_) => "integer",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
        Value::Null => "null",
    }
}

#[test]
fn every_wire_argument_matches_the_java_backed_plugin_contract() {
    let tools: Vec<Tool> = serde_json::from_str(include_str!("plugin-tool-contract.json")).unwrap();
    let mut covered = BTreeSet::new();
    for op in operations::inventory() {
        let tool = tools
            .iter()
            .find(|tool| tool.server == op.server.as_str() && tool.tool == op.tool)
            .unwrap_or_else(|| panic!("{} missing from plugin contract", op.command));
        covered.insert((&tool.server, &tool.tool));
        let mut args: Map<String, Value> = op
            .args
            .iter()
            .map(|arg| (arg.key.clone(), sample(arg)))
            .collect();
        // Exercise both mutually exclusive variable selector forms.
        let mut variants = Vec::new();
        if op.tool == "refactorRenameVariable" {
            let mut named = args.clone();
            named.remove("offset");
            variants.push(named);
            for key in ["oldName", "lineNumber", "methodName"] {
                args.remove(key);
            }
        }
        variants.push(args);
        for args in variants {
            let wire = op
                .wire_arguments(&args)
                .unwrap_or_else(|error| panic!("{}: {error}", op.command));
            for (name, value) in &wire {
                let param = tool
                    .params
                    .iter()
                    .find(|param| &param.name == name)
                    .unwrap_or_else(|| panic!("{}: unknown plugin argument {name}", op.command));
                // A union such as "string|array" accepts any of its member types.
                assert!(
                    param.schema_type.split('|').any(|t| t == json_type(value)),
                    "{} / {name}: sent {} for {} (Java {})",
                    op.command,
                    json_type(value),
                    param.schema_type,
                    param.java_type
                );
            }
            for param in &tool.params {
                let java_schema = match param.java_type.as_str() {
                    "int" | "Integer" => "integer",
                    "boolean" | "Boolean" => "boolean",
                    "String" => "string",
                    "Object" => param.schema_type.as_str(),
                    java if java.starts_with("Map<") => "object",
                    java if java.starts_with("List<") => "array",
                    java => panic!("Unhandled plugin Java type: {java}"),
                };
                assert_eq!(
                    param.schema_type, java_schema,
                    "{} / {}",
                    op.command, param.name
                );
                // Several commands can share a tool: each parameter needs a binding in one of them.
                assert!(
                    operations::inventory()
                        .iter()
                        .filter(|other| other.server == op.server && other.tool == op.tool)
                        .any(|other| other.fixed.contains_key(&param.name)
                            || other
                                .args
                                .iter()
                                .any(|arg| !arg.local && arg.key == param.name)),
                    "{}: plugin parameter {} has no CLI binding",
                    op.command,
                    param.name
                );
                if param.required {
                    let spec = op.args.iter().find(|arg| arg.key == param.name);
                    assert!(
                        op.fixed.contains_key(&param.name)
                            || spec.is_some_and(|spec| spec.required
                                || spec.stdin
                                || spec.default.is_some()),
                        "{}: CLI can omit plugin-required argument {}",
                        op.command,
                        param.name
                    );
                    assert!(
                        wire.contains_key(&param.name),
                        "{}: missing required plugin argument {}",
                        op.command,
                        param.name
                    );
                }
            }
            for (name, value) in &op.fixed {
                assert_eq!(wire.get(name), Some(value), "{}", op.command);
                assert!(
                    value.is_string() || value.is_boolean(),
                    "{}: the compatibility check only types string and boolean constants",
                    op.command
                );
                assert!(
                    op.args.iter().all(|arg| &arg.key != name),
                    "{}: {name} is both fixed and an option",
                    op.command
                );
            }
            for arg in op.args.iter().filter(|arg| arg.local) {
                assert!(!wire.contains_key(&arg.key));
            }
        }
    }
    assert_eq!(
        covered.len(),
        tools.len(),
        "All plugin tools must be checked"
    );
}

const REVIEWED: &str = "tests/plugin-descriptions.reviewed";

/// FNV-1a 64: a stable fingerprint of the plugin wording, no extra dependency.
fn fingerprint(tool: &Tool) -> String {
    let mut text = tool.description.clone();
    for param in &tool.params {
        text.push_str(&format!("\n{}={}", param.name, param.description));
    }
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

/// The CLI help is written for the command line, not copied from the plugin. When the
/// plugin changes a tool or parameter description, this fails until someone re-reads
/// the matching help in src/operations.json and records the new wording as reviewed.
#[test]
fn cli_help_was_reviewed_against_the_current_plugin_descriptions() {
    let tools: Vec<Tool> = serde_json::from_str(include_str!("plugin-tool-contract.json")).unwrap();
    let current: Vec<String> = tools
        .iter()
        .map(|t| format!("{}/{} {}", t.server, t.tool, fingerprint(t)))
        .collect();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(REVIEWED);
    if std::env::var_os("ECLIPSECTL_BLESS_DESCRIPTIONS").is_some() {
        std::fs::write(&path, current.join("\n") + "\n").unwrap();
        return;
    }
    let reviewed = std::fs::read_to_string(&path).unwrap_or_default();
    let reviewed: BTreeSet<&str> = reviewed.lines().collect();
    let mut stale = Vec::new();
    for (tool, line) in tools.iter().zip(&current) {
        if reviewed.contains(line.as_str()) {
            continue;
        }
        let commands: Vec<&str> = operations::inventory()
            .iter()
            .filter(|op| op.server.as_str() == tool.server && op.tool == tool.tool)
            .map(|op| op.command.as_str())
            .collect();
        let mut entry = format!(
            "- {}/{} (eclipsectl {}): {}",
            tool.server,
            tool.tool,
            commands.join(", eclipsectl "),
            tool.description
        );
        for param in &tool.params {
            entry.push_str(&format!("\n    {}: {}", param.name, param.description));
        }
        stale.push(entry);
    }
    assert!(
        stale.is_empty(),
        "The plugin changed these descriptions since the CLI help was reviewed:\n{}\n\n\
         Update the matching description/help in src/operations.json if needed, then run\n\
         ECLIPSECTL_BLESS_DESCRIPTIONS=1 cargo test --test plugin_contract cli_help_was_reviewed",
        stale.join("\n")
    );
}
