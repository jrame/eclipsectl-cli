use eclipsectl::{cli, operations};
use serde_json::{Value, json};
use std::path::Path;

#[test]
fn all_catalogue_tools_have_cli_bindings() {
    let tools: std::collections::HashSet<_> = include_str!("catalog_tools.txt").lines().collect();
    let actual: std::collections::HashSet<_> = operations::inventory()
        .iter()
        .map(|op| format!("{}/{}", op.server, op.tool))
        .collect();
    assert_eq!(actual, tools.into_iter().map(str::to_owned).collect());
}

fn wire(args: &[&str]) -> Value {
    let matches = cli::command()
        .try_get_matches_from(std::iter::once("eclipsectl").chain(args.iter().copied()))
        .unwrap();
    let (name, matches) = cli::selected(&matches);
    let operation = operations::find(&name).unwrap();
    let call = operation.call(matches, Path::new(r"B:\work")).unwrap();
    Value::Object(operation.wire_arguments(&call.arguments).unwrap())
}

#[test]
fn additional_tools_have_distinct_bindings_and_preserve_source() {
    for (command, server, tool) in [
        ("debug processes", "eclipse-debug", "listLaunches"),
        ("code format", "eclipse-ide", "formatCode"),
        ("problems panel", "eclipse", "getProblems"),
    ] {
        let operation = operations::find(command).unwrap();
        assert_eq!(
            (operation.server.as_str(), &*operation.tool),
            (server, tool)
        );
        assert!(include_str!("../docs/COMMANDS.md").contains(&format!("eclipsectl {command}")));
    }
    assert_eq!(wire(&["debug", "processes"]), json!({"activeOnly":true}));
    let source = "class É {\r\nString path = \"/home/example\";\r\n}\r\n";
    assert_eq!(
        wire(&["code", "format", "--source", source, "--project", "app"]),
        json!({"code": source, "projectName": "app"})
    );
    assert_eq!(
        wire(&[
            "problems",
            "panel",
            "--severity",
            "warning",
            "--max",
            "25",
            "--skip-unknown-location",
            "false"
        ]),
        json!({"severity":"warning", "maxResults":25, "skipUnknownLocation":false})
    );
    assert_eq!(wire(&["problems", "panel"]), json!({}));
    // Existing compilation-problem command keeps its binding and defaults.
    assert_eq!(
        operations::find("problems list").unwrap().tool,
        "getProblems"
    );
    assert_eq!(
        wire(&["problems", "list"]),
        json!({"severity":"error", "maxResults":10})
    );
}

#[test]
fn compilation_problems_use_integer_limits_and_case_insensitive_severity() {
    for command in [vec!["problems", "list"], vec!["build", "errors"]] {
        for (severity, expected) in [
            ("ERROR", "error"),
            ("Warning", "warning"),
            ("info", "info"),
            ("aLl", "all"),
        ] {
            let mut args = command.clone();
            args.extend(["--max", "10", "--severity", severity, "--project", "app"]);
            assert_eq!(
                wire(&args),
                json!({"severity":expected, "maxResults":10, "projectName":"app"})
            );
        }
        for limit in ["0", "2147483647"] {
            let mut args = command.clone();
            args.extend(["--max", limit]);
            assert_eq!(wire(&args)["maxResults"], limit.parse::<u64>().unwrap());
        }
        for invalid in [vec!["--max", "2147483648"], vec!["--severity", "fatal"]] {
            let mut args = vec!["eclipsectl"];
            args.extend(command.iter().copied());
            args.extend(invalid);
            assert!(cli::command().try_get_matches_from(args).is_err());
        }
    }
}

#[test]
fn breakpoint_project_and_hit_count_are_optional_and_wire_encoded() {
    for (action, enabled) in [
        ("add", None),
        ("remove", None),
        ("enable", Some(true)),
        ("disable", Some(false)),
    ] {
        let mut expected = json!({"filePath":"src/Main.java", "lineNumber":12});
        if let Some(enabled) = enabled {
            expected["enabled"] = json!(enabled);
        }
        assert_eq!(
            wire(&["debug", "breakpoint", action, "src/Main.java", "12"]),
            expected
        );
        expected["projectName"] = json!("app");
        assert_eq!(
            wire(&[
                "debug",
                "breakpoint",
                action,
                "src/Main.java",
                "12",
                "--project",
                "app"
            ]),
            expected
        );
    }
    assert_eq!(
        wire(&[
            "debug",
            "breakpoint",
            "add",
            "src/Main.java",
            "12",
            "--hit-count",
            "3",
            "--condition",
            "count > 1"
        ]),
        json!({"filePath":"src/Main.java", "lineNumber":12, "hitCount":3, "condition":"count > 1"})
    );
}

#[test]
fn inspection_parameters_preserve_false_and_plugin_defaults() {
    assert_eq!(wire(&["debug", "threads"]), json!({}));
    assert_eq!(
        wire(&["debug", "threads", "--session", "Main dev"]),
        json!({"sessionName":"Main dev"})
    );
    assert_eq!(
        wire(&["debug", "thread-select", "main", "--session", "Main dev"]),
        json!({"threadName":"main", "sessionName":"Main dev"})
    );
    assert_eq!(wire(&["debug", "stacktrace"]), json!({}));
    assert_eq!(
        wire(&[
            "debug",
            "stacktrace",
            "--package-filter",
            "com.example",
            "--skip-framework",
            "false",
            "--max-depth",
            "20"
        ]),
        json!({"maxDepth":20, "packageFilter":"com.example", "skipFramework":false})
    );
    assert_eq!(wire(&["console", "output"]), json!({}));
    assert_eq!(
        wire(&[
            "console",
            "output",
            "--name",
            "Maven Console",
            "--max-lines",
            "250",
            "--include-all-consoles",
            "true"
        ]),
        json!({"consoleName":"Maven Console", "maxLines":250, "includeAllConsoles":true})
    );
    assert_eq!(
        wire(&["console", "output", "--include-all-consoles", "false"]),
        json!({"includeAllConsoles":false})
    );
    assert_eq!(
        wire(&[
            "code",
            "hierarchy",
            "com.example.Main",
            "main",
            "--signature",
            "[QString;",
            "--max-depth",
            "5"
        ]),
        json!({"fullyQualifiedClassName":"com.example.Main", "methodName":"main", "methodSignature":"[QString;", "maxDepth":5})
    );
}

#[test]
fn project_import_tests_and_maven_keep_existing_operands() {
    assert_eq!(
        wire(&["project", "import", "B:/dev/app", "--project", "renamed"]),
        json!({"projectPath":r"B:\dev\app", "projectName":"renamed"})
    );
    assert_eq!(wire(&["test", "all"]), json!({}));
    assert_eq!(
        wire(&["test", "all", "--project", "app", "--timeout", "120"]),
        json!({"projectName":"app", "timeout":120})
    );
    for (args, expected) in [
        (
            vec!["test", "class", "app", "com.example.MainTest"],
            json!({"projectName":"app", "className":"com.example.MainTest"}),
        ),
        (
            vec!["test", "package", "app", "com.example"],
            json!({"projectName":"app", "packageName":"com.example"}),
        ),
        (
            vec!["test", "method", "app", "com.example.MainTest", "works"],
            json!({"projectName":"app", "className":"com.example.MainTest", "methodName":"works"}),
        ),
    ] {
        assert_eq!(wire(&args), expected);
        let mut args = args;
        args.extend(["--timeout", "0"]);
        let mut timed = expected;
        timed["timeout"] = json!(0);
        assert_eq!(wire(&args), timed);
    }
    assert_eq!(
        wire(&["build", "maven", "app", "clean", "test"]),
        json!({"projectName":"app", "goals":"clean test"})
    );
    assert_eq!(
        wire(&[
            "build",
            "maven",
            "app",
            "clean",
            "test",
            "--profile",
            "dev",
            "--profile",
            "integration",
            "--timeout",
            "0"
        ]),
        json!({"projectName":"app", "goals":"clean test", "profiles":"dev,integration", "timeout":0})
    );
    assert_eq!(wire(&["build", "errors"]), json!({}));
    assert_eq!(
        wire(&["build", "errors", "--severity", "WARNING", "--max", "30"]),
        json!({"severity":"warning", "maxResults":30})
    );
}

#[test]
fn invalid_new_option_values_fail_before_connecting() {
    for args in [
        vec![
            "debug",
            "breakpoint",
            "add",
            "src/Main.java",
            "1",
            "--hit-count",
            "0",
        ],
        vec![
            "debug",
            "breakpoint",
            "add",
            "src/Main.java",
            "1",
            "--hit-count",
            "2147483648",
        ],
        vec!["test", "all", "--timeout", "2147483648"],
        vec!["build", "maven", "app", "test", "--timeout", "-1"],
        vec!["console", "output", "--max-lines", "many"],
        vec!["console", "output", "--include-all-consoles", "yes"],
        vec!["debug", "stacktrace", "--skip-framework", "yes"],
        vec!["problems", "panel", "--severity", "fatal"],
    ] {
        assert!(
            cli::command()
                .try_get_matches_from(std::iter::once("eclipsectl").chain(args))
                .is_err()
        );
    }
}

#[test]
fn launch_and_test_history_commands_send_exact_ids_and_integer_limits() {
    assert_eq!(wire(&["launch", "executions"]), json!({}));
    assert_eq!(
        wire(&["launch", "executions", "--limit", "3"]),
        json!({"limit":3})
    );
    assert_eq!(
        wire(&["launch", "status", "example-id"]),
        json!({"launchId":"example-id"})
    );
    assert_eq!(
        wire(&["console", "launch", "example-id", "--max-lines", "50"]),
        json!({"launchId":"example-id", "maxLines":50})
    );
    assert_eq!(
        wire(&["test", "sessions", "--limit", "2"]),
        json!({"limit":2})
    );
    assert_eq!(
        wire(&["test", "results", "example-id", "--max-failures", "5"]),
        json!({"sessionId":"example-id", "maxFailures":5})
    );
}

#[test]
fn commands_sharing_a_plugin_tool_send_their_constant_arguments() {
    for (args, tool, expected) in [
        (
            vec!["run", "--configuration", "Main"],
            "runLaunchConfiguration",
            json!({"configName":"Main", "mode":"run"}),
        ),
        (
            vec!["debug", "run", "Main"],
            "runLaunchConfiguration",
            json!({"configName":"Main", "mode":"debug"}),
        ),
        (vec!["debug", "step-into"], "step", json!({"kind":"into"})),
        (vec!["debug", "step-over"], "step", json!({"kind":"over"})),
        (
            vec!["debug", "step-return"],
            "step",
            json!({"kind":"return"}),
        ),
        (
            vec!["search", "text", "a.b"],
            "searchText",
            json!({"text":"a.b"}),
        ),
        (
            vec!["search", "regex", "a.b"],
            "searchText",
            json!({"text":"a.b", "regex":true}),
        ),
        (
            vec!["launch", "executions", "--active-only"],
            "listLaunches",
            json!({"activeOnly":true}),
        ),
        (
            vec!["source", "organize-package", "com.example"],
            "organizeImports",
            json!({"packageName":"com.example"}),
        ),
        (
            vec!["problems", "markers", "src/Main.java"],
            "getProblems",
            json!({"filePath":"src/Main.java", "severity":"all", "maxResults":500}),
        ),
        (
            vec!["code", "hierarchy", "com.example.Main", "main"],
            "getCallHierarchy",
            json!({"fullyQualifiedClassName":"com.example.Main", "methodName":"main", "maxDepth":3}),
        ),
        (
            vec!["search", "call-hierarchy", "com.example.Main", "main"],
            "getCallHierarchy",
            json!({"fullyQualifiedClassName":"com.example.Main", "methodName":"main"}),
        ),
    ] {
        assert_eq!(
            operations::find(&args[..args.len().min(2)].join(" "))
                .or_else(|_| operations::find(args[0]))
                .unwrap()
                .tool,
            tool
        );
        assert_eq!(wire(&args), expected, "{args:?}");
    }
}

#[test]
fn run_without_a_configuration_lists_them() {
    for args in [vec!["run"], vec!["run", "--wait"]] {
        let matches = cli::command()
            .try_get_matches_from(std::iter::once("eclipsectl").chain(args))
            .unwrap();
        let (name, matches) = cli::selected(&matches);
        let run = operations::find(&name).unwrap();
        let call = run.call(matches, Path::new(r"B:\work")).unwrap();
        assert_eq!(call.operation, "launch list");
        assert!(call.arguments.is_empty());
        // The daemon never accepts a launch without its configuration.
        assert!(run.validate(&call.arguments).is_err());
        assert!(cli::synopsis(run).contains("[--configuration <configuration>]"));
    }
}

#[test]
fn a_reference_search_leaves_the_scope_to_the_plugin() {
    // An explicit workspace scope would override --project.
    let search = ["search", "references", "type", "com.example.User"];
    assert_eq!(
        wire(&[&search[..], &["--project", "app"]].concat()),
        json!({"elementType":"type", "elementName":"com.example.User", "projectName":"app"})
    );
    assert_eq!(
        wire(&[&search[..], &["--scope", "Workspace"]].concat())["scope"],
        "workspace"
    );
}

#[test]
fn guarded_edits_forward_preview_and_version_tokens_only_when_given() {
    let replace = ["search", "replace", "old", "new"];
    assert_eq!(
        wire(&replace),
        json!({"containingText":"old", "replacementText":"new"})
    );
    assert_eq!(
        wire(&[&replace[..], &["--project", "app", "--preview", "true"]].concat()),
        json!({"containingText":"old", "replacementText":"new", "projectName":"app", "preview":true})
    );
    assert_eq!(
        wire(&[&replace[..], &["--preview-id", "id"]].concat())["previewId"],
        "id"
    );
    assert_eq!(
        wire(&["java", "read", "src/Main.java", "--mode", "outline"]),
        json!({"filePath":"src/Main.java", "mode":"outline"})
    );
    for args in [
        vec!["java", "write", "src/Main.java", "--source", "int a;"],
        vec![
            "java",
            "remove",
            "src/Main.java",
            "--members",
            "save(int, String)",
        ],
        vec!["java", "remove-lines", "src/Main.java", "1-2"],
    ] {
        assert!(wire(&args).get("expectedVersion").is_none());
        let versioned = [&args[..], &["--expected-version", "0123456789ab"]].concat();
        assert_eq!(wire(&versioned)["expectedVersion"], "0123456789ab");
    }
}
