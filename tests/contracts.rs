use eclipsectl::{
    cli,
    config::{self, Settings},
    ipc, operations,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

fn call(argv: &[&str]) -> operations::Call {
    let matches = cli::parse(argv.iter().map(Into::into).collect()).unwrap();
    let (name, args) = cli::selected(&matches);
    operations::find(&name)
        .unwrap()
        .call(args, Path::new(r"C:\work"))
        .unwrap()
}

#[test]
fn inventory_and_help_are_complete_and_unambiguous() {
    cli::command().debug_assert();
    let inventory = operations::inventory();
    assert_eq!(inventory.len(), 106);
    assert_eq!(
        inventory
            .iter()
            .map(|op| &op.tool)
            .collect::<HashSet<_>>()
            .len(),
        103
    );
    assert_eq!(
        inventory
            .iter()
            .map(|op| &op.command)
            .collect::<HashSet<_>>()
            .len(),
        106
    );
    assert!(include_str!("../docs/COMMANDS.md").contains("eclipsectl launch create-java"));
}

#[test]
fn every_visible_command_and_argument_has_help_text() {
    fn walk(cmd: &clap::Command, path: &str, missing: &mut Vec<String>) {
        for arg in cmd.get_arguments() {
            let id = arg.get_id().as_str();
            if arg.is_hide_set() || id == "help" || id == "version" {
                continue;
            }
            let help = arg.get_help().map(ToString::to_string).unwrap_or_default();
            // A bare MCP wire key (e.g. "configName") is not a description.
            if help.trim().is_empty() || !help.contains(' ') && help != "Print help" {
                missing.push(format!("{path} --{id}: {help:?}"));
            }
        }
        for sub in cmd.get_subcommands() {
            if sub.is_hide_set() || sub.get_name() == "help" {
                continue;
            }
            let sub_path = format!("{path} {}", sub.get_name());
            if sub.get_about().is_none() {
                missing.push(format!("{sub_path}: no about"));
            }
            walk(sub, &sub_path, missing);
        }
    }
    let mut missing = Vec::new();
    walk(&cli::command(), "eclipsectl", &mut missing);
    assert!(missing.is_empty(), "missing help:\n{}", missing.join("\n"));
}

#[test]
fn config_priority_is_per_field_and_defaults_are_stable() {
    let user = Settings {
        eclipse_url: Some("http://user:8765".into()),
        bearer_token: Some("user-token".into()),
        connect_timeout: Some(5),
        ..Settings::default()
    };
    let project = Settings {
        eclipse_url: Some("http://project:8765".into()),
        ..Settings::default()
    };
    let env = HashMap::from([("ECLIPSE_URL".into(), "http://env:8765/".into())]);
    let cli = Settings {
        operation_timeout: Some(900),
        ..Settings::default()
    };
    let resolved = config::resolve(&cli, &env, &project, &user).unwrap();
    assert_eq!(resolved.eclipse_url, "http://env:8765/");
    assert_eq!(resolved.bearer_token.as_deref(), Some("user-token"));
    assert_eq!(resolved.connect_timeout, 5);
    assert_eq!(resolved.operation_timeout, 900);
    assert!(!format!("{resolved:?}").contains("user-token"));
    let defaults = config::resolve(
        &Settings::default(),
        &HashMap::new(),
        &Settings::default(),
        &Settings::default(),
    )
    .unwrap();
    assert_eq!(defaults.eclipse_url, "http://localhost:8124");
    assert_eq!(defaults.operation_timeout, 300);
    let error = config::resolve(
        &Settings {
            operation_timeout: Some(0),
            ..Settings::default()
        },
        &env,
        &project,
        &user,
    )
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Timeouts must be between 1 and 86400 seconds"
    );
}

#[test]
fn migration_preserves_values_and_never_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("old.json");
    let to = dir.path().join("new.toml");
    std::fs::write(&from, r#"{"eclipse_url":"http://localhost:8765","bearer_token":"secret","timeout":75,"verbose":false}"#).unwrap();
    config::migrate(&from, &to).unwrap();
    let output = std::fs::read_to_string(&to).unwrap();
    let migrated: Settings = toml::from_str(&output).unwrap();
    assert_eq!(migrated.connect_timeout, Some(75));
    assert_eq!(migrated.bearer_token.as_deref(), Some("secret"));
    assert!(config::migrate(&from, &to).is_err());
    assert_eq!(std::fs::read_to_string(&to).unwrap(), output);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&to).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn launch_optional_false_and_empty_environment_remain_distinct() {
    let created = call(&[
        "eclipsectl",
        "launch",
        "create-java",
        "com.example.Main",
        "--type",
        "junit5",
        "--env",
        "URL=a=b",
        "--inherit-env",
        "false",
        "--cwd",
        r"B:\dev\é space",
    ]);
    assert_eq!(created.arguments["appendSystemEnvironment"], false);
    assert_eq!(
        created.arguments["environmentVariables"],
        json!({"URL":"a=b"})
    );
    assert_eq!(created.arguments["workingDirectory"], r"B:\dev\é space");
    let defaults = call(&["eclipsectl", "launch", "create-java", "com.example.Main"]);
    assert!(!defaults.arguments.contains_key("type"));
    let merged = call(&[
        "eclipsectl",
        "launch",
        "env",
        "Main",
        "--env",
        "PROFILE=dev",
    ]);
    assert!(!merged.arguments.contains_key("appendSystemEnvironment"));
    assert_eq!(merged.arguments["updateMode"], "merge");
    let replace = call(&["eclipsectl", "launch", "env", "Main", "--replace"]);
    assert_eq!(
        Value::Object(replace.arguments),
        json!({"configName": "Main", "updateMode": "replace"})
    );
    let explicit = call(&[
        "eclipsectl",
        "launch",
        "env",
        "Main",
        "--mode",
        "replace",
        "--clear",
    ]);
    assert_eq!(explicit.arguments["variables"], json!({}));
    assert_eq!(explicit.arguments["updateMode"], "replace");
    for mode in ["merge", "replace"] {
        let error = cli::command()
            .try_get_matches_from([
                "eclipsectl",
                "launch",
                "env",
                "Main",
                "--replace",
                "--mode",
                mode,
                "--clear",
            ])
            .unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
    }
    let replaced = call(&[
        "eclipsectl",
        "launch",
        "env",
        "Main",
        "--replace",
        "--clear",
        "--inherit-env",
        "false",
    ]);
    assert_eq!(replaced.arguments["variables"], json!({}));
    assert_eq!(replaced.arguments["updateMode"], "replace");
    assert_eq!(replaced.arguments["appendSystemEnvironment"], false);
    let show = call(&["eclipsectl", "launch", "show", "Main"]);
    assert!(!show.arguments.contains_key("includeEnvironmentValues"));
    let invalid = cli::command()
        .try_get_matches_from([
            "eclipsectl",
            "launch",
            "env",
            "Main",
            "--replace",
            "--remove",
            "SECRET",
        ])
        .unwrap();
    let (name, args) = cli::selected(&invalid);
    assert!(
        operations::find(&name)
            .unwrap()
            .call(args, Path::new("."))
            .is_err()
    );
    assert!(
        cli::command()
            .try_get_matches_from([
                "eclipsectl",
                "launch",
                "create-java",
                "Main",
                "--type",
                "junit3"
            ])
            .is_err()
    );
}

#[test]
fn paths_and_source_are_never_confused() {
    for (input, expected) in [
        ("B:/dev/é space/File.java", r"B:\dev\é space\File.java"),
        ("//server/share/File.java", r"\\server\share\File.java"),
        ("/Projet/src/Élément.java", "/Projet/src/Élément.java"),
        (r"src\Main.java", "src/Main.java"),
    ] {
        let opened = call(&["eclipsectl", "editor", "open", input]);
        assert_eq!(opened.arguments["filePath"], expected);
    }
    let source = "public String chemin() {\n    return \"/mnt/b/é space\";\n}\n";
    let written = call(&[
        "eclipsectl",
        "java",
        "write",
        "src/Main.java",
        "--source",
        source,
    ]);
    assert_eq!(written.arguments["newSource"], source);
    assert_eq!(written.arguments["filePath"], "src/Main.java");
    let refresh = call(&[
        "eclipsectl",
        "refresh",
        "save",
        r"B:\dev\A.java",
        r"C:\é space\B.java",
        "src/F.java",
    ]);
    assert_eq!(
        refresh.arguments["paths"],
        r"B:\dev\A.java,C:\é space\B.java,src/F.java"
    );
    #[cfg(windows)]
    assert_eq!(
        call(&["eclipsectl", "refresh", "workspace", "src/é"]).arguments["path"],
        r"C:\work\src\é"
    );
    for (input, expected) in [
        ("/Projet/bin", "/Projet/bin"),
        ("Projet/bin", "Projet/bin"),
        (
            r"${workspace_loc:/Projet}/bin",
            r"${workspace_loc:/Projet}/bin",
        ),
        ("Z:/é space/bin", r"Z:\é space\bin"),
    ] {
        let launch = call(&[
            "eclipsectl",
            "launch",
            "create-java",
            "com.example.Main",
            "--cwd",
            input,
        ]);
        assert_eq!(launch.arguments["workingDirectory"], expected);
    }
}

#[test]
fn debug_arguments_have_explicit_meaning() {
    assert_eq!(
        call(&["eclipsectl", "debug", "thread-select", "main"]).arguments["threadName"],
        "main"
    );
    assert_eq!(
        call(&["eclipsectl", "debug", "stacktrace", "--max-depth", "12"]).arguments["maxDepth"],
        12
    );
    assert_eq!(
        call(&["eclipsectl", "debug", "eval", "x + 1", "--frame", "0"]).arguments["stackFrameIndex"],
        0
    );
    assert!(
        cli::command()
            .try_get_matches_from(["eclipsectl", "debug", "variables", "--frame", "oops"])
            .is_err()
    );
}

#[tokio::test]
async fn ipc_supports_large_fragmented_frames_and_rejects_oversized_lengths() {
    let (mut a, mut b) = tokio::io::duplex(17);
    let payload = json!({"source":"é\n".repeat(100_000)});
    let expected = payload.clone();
    let sender = tokio::spawn(async move {
        ipc::write_frame(&mut a, &payload).await.unwrap();
    });
    let decoded: Value = ipc::read_frame(&mut b).await.unwrap();
    sender.await.unwrap();
    assert_eq!(decoded, expected);
    use tokio::io::AsyncWriteExt;
    let (mut a, mut b) = tokio::io::duplex(8);
    a.write_u32((ipc::MAX_FRAME + 1) as u32).await.unwrap();
    assert!(ipc::read_frame::<_, Value>(&mut b).await.is_err());
}

#[test]
fn launch_wait_preserves_boolean_wire_values_and_omission() {
    for argv in [
        vec!["eclipsectl", "run", "--configuration", "FooTest"],
        vec!["eclipsectl", "debug", "run", "FooTest"],
        vec!["eclipsectl", "coverage", "run", "FooTest"],
    ] {
        for (flag, expected) in [
            (None, None),
            (Some("--wait"), Some(json!(true))),
            (Some("--wait=true"), Some(json!(true))),
            (Some("--wait=false"), Some(json!(false))),
        ] {
            let mut args = argv.clone();
            if let Some(flag) = flag {
                // Exercise the reported order: run --wait --configuration FooTest.
                let index = args.iter().position(|arg| *arg == "run").unwrap() + 1;
                args.insert(index, flag);
            }
            let call = call(&args);
            let wire = operations::find(&call.operation)
                .unwrap()
                .wire_arguments(&call.arguments)
                .unwrap();
            assert_eq!(call.arguments.get("waitForCompletion"), expected.as_ref());
            assert_eq!(wire.get("waitForCompletion"), expected.as_ref());
        }
    }
}

#[test]
fn wire_types_match_plugin_schemas_without_losing_typed_cli_values() {
    let breakpoint = call(&[
        "eclipsectl",
        "debug",
        "breakpoint",
        "add",
        "src/Main.java",
        "12",
    ]);
    assert_eq!(breakpoint.arguments["lineNumber"], 12);
    let wire = operations::find(&breakpoint.operation)
        .unwrap()
        .wire_arguments(&breakpoint.arguments)
        .unwrap();
    assert_eq!(wire["lineNumber"], 12);
    let maven = call(&["eclipsectl", "build", "maven", "example", "clean", "test"]);
    let wire = operations::find(&maven.operation)
        .unwrap()
        .wire_arguments(&maven.arguments)
        .unwrap();
    assert_eq!(wire["goals"], "clean test");
    let launch = call(&[
        "eclipsectl",
        "launch",
        "env",
        "Main",
        "--inherit-env",
        "false",
        "--replace",
        "--clear",
    ]);
    let wire = operations::find(&launch.operation)
        .unwrap()
        .wire_arguments(&launch.arguments)
        .unwrap();
    assert_eq!(wire["appendSystemEnvironment"], false);
    assert_eq!(wire["variables"], json!({}));
}

#[test]
fn group_help_shows_the_syntax_of_every_subcommand() {
    for op in operations::inventory() {
        let words: Vec<&str> = op.command.split(' ').collect();
        if words.len() < 2 {
            continue;
        }
        let mut group = cli::command();
        for word in &words[..words.len() - 1] {
            group = group.find_subcommand(word).unwrap().clone();
        }
        let help = group.render_long_help().to_string();
        assert!(
            help.contains(&cli::synopsis(op)),
            "`{}` help lacks the syntax of `{}`",
            words[..words.len() - 1].join(" "),
            op.command
        );
    }
}

#[test]
fn test_targets_take_an_optional_leading_project() {
    let without = call(&["eclipsectl", "test", "class", "MainTest"]);
    assert_eq!(
        Value::Object(without.arguments),
        json!({"className": "MainTest"})
    );
    let qualified = call(&["eclipsectl", "test", "method", "com.x.MainTest", "run"]);
    assert_eq!(
        Value::Object(qualified.arguments),
        json!({"className": "com.x.MainTest", "methodName": "run"})
    );
    let legacy = call(&[
        "eclipsectl",
        "test",
        "method",
        "app",
        "com.x.MainTest",
        "run",
    ]);
    assert_eq!(
        Value::Object(legacy.arguments),
        json!({"projectName": "app", "className": "com.x.MainTest", "methodName": "run"})
    );
    let package = call(&["eclipsectl", "test", "package", "com.x"]);
    assert_eq!(
        Value::Object(package.arguments),
        json!({"packageName": "com.x"})
    );
    for (argv, missing) in [
        (&["eclipsectl", "test", "class"][..], "<class>"),
        (
            &["eclipsectl", "test", "method", "MainTest"][..],
            "Missing required arguments: <method>",
        ),
    ] {
        let matches = cli::command().try_get_matches_from(argv).unwrap();
        let (name, args) = cli::selected(&matches);
        let error = operations::find(&name)
            .unwrap()
            .call(args, Path::new(r"C:\work"))
            .unwrap_err()
            .to_string();
        assert!(error.contains(missing), "{error}");
    }
}

#[test]
fn test_type_and_debug_are_sent_only_when_given() {
    let plain = call(&["eclipsectl", "test", "class", "OrderTest,PaymentTest"]);
    assert_eq!(
        Value::Object(plain.arguments),
        json!({"className": "OrderTest,PaymentTest"})
    );
    let forced = call(&[
        "eclipsectl",
        "test",
        "method",
        "MainTest",
        "run",
        "--type",
        "testng",
        "--debug",
    ]);
    let wire = operations::find("test method")
        .unwrap()
        .wire_arguments(&forced.arguments)
        .unwrap();
    assert_eq!(
        Value::Object(wire),
        json!({"className": "MainTest", "methodName": "run", "type": "testng", "debug": true})
    );
}

#[test]
fn test_debug_keeps_positionals_and_explicit_boolean_values() {
    for (target, positionals, expected) in [
        ("class", &["MainTest"][..], json!({"className": "MainTest"})),
        ("package", &["com.x"][..], json!({"packageName": "com.x"})),
        (
            "method",
            &["MainTest", "run"][..],
            json!({"className": "MainTest", "methodName": "run"}),
        ),
    ] {
        let base = ["eclipsectl", "test", target];
        for value in ["true", "false"] {
            let argv = base
                .into_iter()
                .chain(positionals.iter().copied())
                .chain(["--debug", value]);
            let error = cli::parse(argv.map(Into::into).collect()).unwrap_err();
            assert_eq!(error.kind(), clap::error::ErrorKind::NoEquals);
            assert!(error.to_string().contains("--debug=false"));
        }
        let argv = base
            .into_iter()
            .chain(["--debug=false", "app"])
            .chain(positionals.iter().copied())
            .collect::<Vec<_>>();
        let mut with_project = expected.as_object().unwrap().clone();
        with_project.insert("projectName".into(), json!("app"));
        with_project.insert("debug".into(), json!(false));
        assert_eq!(call(&argv).arguments, with_project);

        let argv = base
            .into_iter()
            .chain(["--debug"])
            .chain(positionals.iter().copied())
            .collect::<Vec<_>>();
        let mut bare = expected.as_object().unwrap().clone();
        bare.insert("debug".into(), json!(true));
        assert_eq!(call(&argv).arguments, bare);
    }
}

#[test]
fn one_based_indices_are_checked_in_cli_and_ipc_arguments() {
    for (command, args, index, key) in [
        (
            "editor open",
            &["Main.java", "--line", "1"][..],
            2,
            "lineNumber",
        ),
        (
            "problems quickfixes",
            &["Main.java", "--line", "1"][..],
            2,
            "lineNumber",
        ),
        (
            "problems apply-fix",
            &["Main.java", "1", "1"][..],
            1,
            "lineNumber",
        ),
        (
            "problems apply-fix",
            &["Main.java", "1", "1"][..],
            2,
            "fixIndex",
        ),
        (
            "refactor extract-method",
            &["Main.java", "1", "1", "extracted"][..],
            1,
            "startLine",
        ),
        (
            "refactor extract-method",
            &["Main.java", "1", "1", "extracted"][..],
            2,
            "endLine",
        ),
        (
            "refactor rename-variable",
            &["Main.java", "oldName", "newName", "--line", "1"][..],
            4,
            "lineNumber",
        ),
        (
            "debug breakpoint add",
            &["Main.java", "1"][..],
            1,
            "lineNumber",
        ),
        (
            "debug breakpoint remove",
            &["Main.java", "1"][..],
            1,
            "lineNumber",
        ),
        (
            "debug breakpoint enable",
            &["Main.java", "1"][..],
            1,
            "lineNumber",
        ),
        (
            "debug breakpoint disable",
            &["Main.java", "1"][..],
            1,
            "lineNumber",
        ),
    ] {
        let mut argv = std::iter::once("eclipsectl")
            .chain(command.split_whitespace())
            .chain(args.iter().copied())
            .collect::<Vec<_>>();
        let mut valid = call(&argv).arguments;
        let op = operations::find(command).unwrap();
        let wire = op.wire_arguments(&valid).unwrap();
        if command == "problems quickfixes" {
            assert_eq!(wire[key], "1");
            valid.insert(key.into(), json!("0"));
        } else {
            assert_eq!(wire[key], 1);
            valid.insert(key.into(), json!(0));
        }
        assert!(op.wire_arguments(&valid).is_err(), "{command} {key}");
        argv[command.split_whitespace().count() + 1 + index] = "0";
        assert!(
            cli::command().try_get_matches_from(argv).is_err(),
            "{command} {key}"
        );
    }
    for (command, key) in [
        (
            &["debug", "variables", "--frame", "0"][..],
            "stackFrameIndex",
        ),
        (
            &[
                "refactor",
                "rename-variable",
                "Main.java",
                "renamed",
                "--offset",
                "0",
            ][..],
            "offset",
        ),
        (&["problems", "list", "--max", "0"][..], "maxResults"),
    ] {
        let argv = std::iter::once("eclipsectl")
            .chain(command.iter().copied())
            .collect::<Vec<_>>();
        assert_eq!(call(&argv).arguments[key], 0);
    }
}
