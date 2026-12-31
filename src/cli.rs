use crate::{
    config::Settings,
    operations::{ArgKind, Operation, inventory},
};
use clap::{Arg, ArgAction, ArgMatches, Command, builder::PossibleValuesParser};
use std::ffi::OsString;

fn daemon_stop() -> Command {
    let stop = Command::new("stop").about("Stop the daemon");
    #[cfg(windows)]
    let stop = stop.arg(
        Arg::new("expect-pid")
            .long("expect-pid")
            .value_parser(clap::value_parser!(u32).range(1..))
            .action(ArgAction::Append)
            .hide(true),
    );
    stop
}

fn add_args(mut cmd: Command, op: &Operation) -> Command {
    if op.command == "refactor rename-variable" {
        cmd = cmd.allow_missing_positional(true).after_help(
            "Examples:\n  eclipsectl refactor rename-variable FooTest str strSuper --line 8\n  eclipsectl refactor rename-variable FooTest str strSuper --method testFoo\n  eclipsectl refactor rename-variable FooTest str strSuper --method testFoo --line 8\n  eclipsectl refactor rename-variable src/FooTest.java strSuper --offset 180\nLegacy syntax: eclipsectl refactor rename-variable src/FooTest.java 180 strSuper",
        );
    }
    // `[project] <class> <method>`: clap cannot skip a leading optional positional, so all
    // are optional here and Operation::call assigns them and reports missing ones.
    let shifted = op.leading_optional_positionals().is_some();
    if shifted {
        cmd = cmd.override_usage(synopsis(op));
    }
    for spec in &op.args {
        let mut arg = Arg::new(spec.name.clone())
            .required(spec.required && spec.fallback.is_none() && !(shifted && spec.positional))
            .help(if spec.help.is_empty() {
                spec.key.clone()
            } else {
                spec.help.clone()
            });
        if !spec.positional {
            arg = arg.long(spec.name.clone());
        }
        if spec.kind == ArgKind::Switch {
            cmd = cmd.arg(arg.action(ArgAction::SetTrue));
            continue;
        }
        arg = arg.value_parser(clap::builder::StringValueParser::new());
        if matches!(spec.kind, ArgKind::Strings | ArgKind::Csv | ArgKind::Env) {
            arg = arg.action(ArgAction::Append);
            if spec.positional {
                arg = arg.num_args(1..);
            }
        }
        if spec.kind == ArgKind::Flag {
            arg = arg
                .num_args(0..=1)
                .require_equals(true)
                .default_missing_value("true")
                .value_parser(PossibleValuesParser::new(["true", "false"]));
        } else if spec.kind == ArgKind::Boolean {
            arg = arg.value_parser(PossibleValuesParser::new(["true", "false"]));
        } else if spec.kind == ArgKind::Integer {
            use clap::builder::TypedValueParser;
            let range = spec.integer_range();
            arg = arg.value_parser(clap::builder::StringValueParser::new().try_map(move |s| {
                let number = s
                    .parse::<u64>()
                    .map_err(|_| "Expected a nonnegative integer")?;
                if !range.contains(&number) {
                    return Err(format!("Expected an integer in {range:?}"));
                }
                Ok::<_, String>(s)
            }));
        } else if !spec.choices.is_empty() {
            arg = arg
                .value_parser(PossibleValuesParser::new(spec.choices.clone()))
                .ignore_case(spec.ignore_case);
        }
        if let Some(default) = &spec.default {
            arg = arg.default_value(default.clone());
        }
        cmd = cmd.arg(arg);
    }
    if op.command == "launch env" {
        cmd = cmd
            .arg(
                Arg::new("clear")
                    .long("clear")
                    .action(ArgAction::SetTrue)
                    .conflicts_with("env")
                    .help("Send an explicitly empty environment map (replace mode only)"),
            )
            .arg(
                Arg::new("replace")
                    .long("replace")
                    .action(ArgAction::SetTrue)
                    .conflicts_with("mode")
                    .help("Shortcut for --mode replace; conflicts with --mode"),
            );
    }
    cmd
}

fn group_about(prefix: &str) -> Option<&'static str> {
    Some(match prefix {
        "build" => "Build projects, run Maven and read compilation errors",
        "code" => "Format code and read sources, Javadoc and call hierarchies",
        "codegen" => "Generate accessors, toString/equals/hashCode and method stubs",
        "console" => "Read Eclipse console output",
        "coverage" => "Run launches with code coverage and read coverage results",
        "debug" => "Debug launches: breakpoints, threads, stack frames and evaluation",
        "debug breakpoint" => "Add, remove, enable or disable line breakpoints",
        "editor" => "Open files in the Eclipse editor",
        "java" => "Read and edit Java class members and lines",
        "launch" => "Create, inspect and monitor launch configurations and executions",
        "maven" => "Inspect Maven projects",
        "problems" => "List problem markers and apply Quick Fixes",
        "project" => "Create, import and inspect workspace projects",
        "refactor" => "Rename, move, extract and inline Java elements, with optional previews",
        "refresh" => "Refresh or save workspace resources",
        "search" => "Search text, files, types, references and hierarchies",
        "source" => "Organize imports and format source files",
        "test" => {
            "Run JUnit and TestNG tests (framework and TestNG dependencies detected) and read results"
        }
        "workspace" => "Inspect and wait for the Eclipse workspace",
        _ => return None,
    })
}

/// One-line syntax of an operation, generated from the same catalog as its parser.
pub fn synopsis(op: &Operation) -> String {
    let mut parts = vec![format!("eclipsectl {}", op.command)];
    for spec in &op.args {
        if op.command == "launch env" && spec.name == "mode" {
            parts.push("[--mode <merge|replace> | --replace]".into());
            continue;
        }
        let repeated = matches!(spec.kind, ArgKind::Strings | ArgKind::Csv | ArgKind::Env);
        let more = if repeated { "..." } else { "" };
        let value = if !spec.choices.is_empty() {
            format!("<{}>", spec.choices.join("|"))
        } else if spec.kind == ArgKind::Boolean {
            "<true|false>".to_owned()
        } else {
            format!("<{}>", spec.name)
        };
        parts.push(match (spec.positional, spec.kind) {
            (true, _) if spec.required => format!("{value}{more}"),
            (true, _) => format!("[{}]{more}", spec.name),
            (false, ArgKind::Switch) if spec.required => format!("--{}", spec.name),
            (false, ArgKind::Switch) => format!("[--{}]", spec.name),
            (false, ArgKind::Flag) => format!("[--{}[=<true|false>]]", spec.name),
            (false, _) if spec.required && spec.fallback.is_none() => {
                format!("--{} {value}{more}", spec.name)
            }
            (false, _) => format!("[--{} {value}]{more}", spec.name),
        });
    }
    if op.command == "launch env" {
        parts.push("[--clear]".into());
    }
    parts.join(" ")
}

fn branch(prefix: &str, name: &str) -> Command {
    let mut cmd = Command::new(name.to_owned());
    if let Some(about) = group_about(prefix) {
        cmd = cmd.about(about);
    }
    if let Some(op) = inventory().iter().find(|op| op.command == prefix) {
        return add_args(cmd.about(op.description.clone()), op);
    }
    let mut children = std::collections::BTreeSet::new();
    for op in inventory() {
        let remainder = if prefix.is_empty() {
            Some(op.command.as_str())
        } else {
            op.command.strip_prefix(&format!("{prefix} "))
        };
        if let Some(rest) = remainder {
            children.insert(rest.split(' ').next().expect("command segment"));
        }
    }
    let mut cmd = cmd.subcommand_required(true).arg_required_else_help(true);
    if !prefix.is_empty() {
        let lines: Vec<String> = inventory()
            .iter()
            .filter(|op| op.command.starts_with(&format!("{prefix} ")))
            .map(|op| format!("  {}", synopsis(op)))
            .collect();
        cmd = cmd.after_help(format!(
            "Syntax (<required>, [optional], ... repeatable):\n{}",
            lines.join("\n")
        ));
    }
    for child in children {
        let path = if prefix.is_empty() {
            child.into()
        } else {
            format!("{prefix} {child}")
        };
        cmd = cmd.subcommand(branch(&path, child));
    }
    cmd
}

pub fn parse(raw: Vec<OsString>) -> Result<ArgMatches, clap::Error> {
    let matches = command().try_get_matches_from(&raw)?;
    let (name, _) = selected(&matches);
    // Clap leaves a space-separated value after an equals-only flag as a positional.
    // Check the original tokens before assigning the optional leading test project.
    if matches!(name.as_str(), "test package" | "test class" | "test method")
        && raw[1..]
            .split(|arg| arg == "--")
            .next()
            .is_some_and(|options| {
                options
                    .windows(2)
                    .any(|pair| pair[0] == "--debug" && (pair[1] == "true" || pair[1] == "false"))
            })
    {
        return Err(clap::Error::raw(
            clap::error::ErrorKind::NoEquals,
            "Use --debug, --debug=true or --debug=false for test debugging.",
        ));
    }
    Ok(matches)
}

pub fn command() -> Command {
    branch("", "eclipsectl")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Control Eclipse IDE from Windows and WSL")
        .after_help(
            "Run `eclipsectl <command> --help` to list a group's commands with their full syntax.",
        )
        .arg(
            Arg::new("json")
                .long("json")
                .global(true)
                .action(ArgAction::SetTrue)
                .help("Emit a stable JSON result/error envelope"),
        )
        .arg(
            Arg::new("verbose")
                .long("verbose")
                .short('v')
                .global(true)
                .action(ArgAction::SetTrue)
                .conflicts_with("quiet")
                .help("Log debug details to stderr"),
        )
        .arg(
            Arg::new("quiet")
                .long("quiet")
                .short('q')
                .global(true)
                .action(ArgAction::SetTrue)
                .help("Suppress log messages on stderr"),
        )
        .arg(
            Arg::new("eclipse-url")
                .long("eclipse-url")
                .global(true)
                .help("Eclipse HTTP base URL (env: ECLIPSE_URL; default: http://localhost:8124)"),
        )
        .arg(
            Arg::new("bearer-token")
                .long("bearer-token")
                .global(true)
                .help("Authentication token (prefer ECLIPSE_TOKEN)"),
        )
        .arg(
            Arg::new("connect-timeout")
                .long("connect-timeout")
                .global(true)
                .value_parser(clap::value_parser!(u64).range(1..=86400))
                .help("Connection timeout in seconds, 1..86400 (env: ECLIPSE_CONNECT_TIMEOUT; default: 30)"),
        )
        .arg(
            Arg::new("operation-timeout")
                .long("operation-timeout")
                .global(true)
                .value_parser(clap::value_parser!(u64).range(1..=86400))
                .help("Operation timeout in seconds, 1..86400 (env: ECLIPSE_OPERATION_TIMEOUT; default: 300)"),
        )
        .subcommand(
            Command::new("doctor")
                .about("Check configuration, daemon and Eclipse MCP connectivity")
                .arg(
                    Arg::new("compatibility")
                        .long("compatibility")
                        .action(ArgAction::SetTrue)
                        .help("Compare the CLI command registry with the active plugin schemas"),
                ),
        )
        .subcommand(
            Command::new("agent")
                .about("Set up Eclipse support for coding agents")
                .subcommand_required(true)
                .subcommands([
                    Command::new("install")
                        .about("Install the Eclipse skill and hooks in a project")
                        .arg(
                            Arg::new("client")
                                .required(true)
                                .value_parser(PossibleValuesParser::new([
                                    "claude", "opencode", "codex", "all",
                                ]))
                                .help("Coding agent to configure"),
                        )
                        .arg(
                            Arg::new("project-dir")
                                .long("project-dir")
                                .default_value(".")
                                .value_parser(clap::value_parser!(std::path::PathBuf))
                                .help("Existing project directory (default: current directory)"),
                        ),
                    Command::new("check-hook").hide(true),
                ]),
        )
        .subcommand(
            Command::new("daemon")
                .about("Manage the local persistent MCP daemon")
                .subcommand_required(true)
                .subcommands([
                    Command::new("status").about("Show whether the daemon is running"),
                    Command::new("sessions").about("Show MCP sessions held by the daemon"),
                    daemon_stop(),
                    Command::new("restart").about("Restart the daemon"),
                    Command::new("serve").hide(true),
                ]),
        )
        .subcommand(
            Command::new("config")
                .about("Manage eclipsectl configuration files")
                .subcommand_required(true)
                .subcommand(
                Command::new("migrate")
                    .about("Convert legacy JSON configuration to TOML, without overwriting")
                    .arg(
                        Arg::new("from")
                            .long("from")
                            .required(true)
                            .help("Legacy JSON configuration file")
                            .value_parser(clap::value_parser!(std::path::PathBuf)),
                    )
                    .arg(
                        Arg::new("to")
                            .long("to")
                            .required(true)
                            .help("TOML file to create (must not exist)")
                            .value_parser(clap::value_parser!(std::path::PathBuf)),
                    ),
            ),
        )
}

pub fn overrides(matches: &ArgMatches) -> Settings {
    Settings {
        eclipse_url: matches.get_one::<String>("eclipse-url").cloned(),
        bearer_token: matches.get_one::<String>("bearer-token").cloned(),
        connect_timeout: matches.get_one::<u64>("connect-timeout").copied(),
        operation_timeout: matches.get_one::<u64>("operation-timeout").copied(),
    }
}

pub fn selected(matches: &ArgMatches) -> (String, &ArgMatches) {
    let mut path = Vec::new();
    let mut selected = matches;
    while let Some((name, child)) = selected.subcommand() {
        path.push(name);
        selected = child;
    }
    (path.join(" "), selected)
}
