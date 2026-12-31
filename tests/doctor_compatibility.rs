use serde_json::Value;
use tokio::process::Command;

struct Sandbox(tempfile::TempDir);

impl Sandbox {
    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_eclipsectl"));
        command
            .current_dir(self.0.path())
            .env("ECLIPSECTL_RUNTIME_DIR", self.0.path().join("run"))
            .kill_on_drop(true);
        for var in [
            "ECLIPSE_URL",
            "ECLIPSE_TOKEN",
            "ECLIPSE_CONNECT_TIMEOUT",
            "ECLIPSE_OPERATION_TIMEOUT",
        ] {
            command.env_remove(var);
        }
        #[cfg(windows)]
        command.creation_flags(0x08000000);
        command
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = self
            .command()
            .into_std()
            .args(["daemon", "stop"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}
#[tokio::test]
async fn doctor_compatibility_compares_paginated_plugin_schemas_over_ipc() {
    use axum::{
        Json, Router,
        extract::{Path, State},
        http::StatusCode,
        response::IntoResponse,
        routing::post,
    };
    use serde_json::{Map, json};
    use std::{
        collections::BTreeMap,
        sync::{Arc, Mutex},
    };

    let contract: Vec<Value> =
        serde_json::from_str(include_str!("plugin-tool-contract.json")).unwrap();
    let mut catalogs = BTreeMap::<String, Vec<Value>>::new();
    for tool in contract {
        let mut properties = Map::new();
        let mut required = Vec::new();
        for param in tool["params"].as_array().unwrap() {
            let name = param["name"].as_str().unwrap();
            let types: Vec<_> = param["type"].as_str().unwrap().split('|').collect();
            let property = match types.as_slice() {
                [kind] => json!({"type": kind}),
                _ => json!({"type": types}),
            };
            properties.insert(name.to_owned(), property);
            if param["required"] == true {
                required.push(name);
            }
        }
        catalogs
            .entry(tool["server"].as_str().unwrap().into())
            .or_default()
            .push(json!({
                "name": tool["tool"],
                "description": "RAW_SCHEMA_MARKER",
                "inputSchema": {"type": "object", "properties": properties, "required": required}
            }));
    }
    let run_tests = catalogs
        .get_mut("eclipse-ide")
        .unwrap()
        .iter_mut()
        .find(|tool| tool["name"] == "runTests")
        .unwrap();
    run_tests["inputSchema"]["properties"]["timeout"] =
        json!({"anyOf":[{"type":"integer"},{"type":"null"}]});
    run_tests["inputSchema"]["properties"]["extraOptional"] = json!({"type":"boolean"});

    #[derive(Clone)]
    struct Mock {
        catalogs: Arc<BTreeMap<String, Vec<Value>>>,
        methods: Arc<Mutex<Vec<(String, String)>>>,
    }

    async fn handler(
        Path(server): Path<String>,
        State(mock): State<Mock>,
        Json(request): Json<Value>,
    ) -> axum::response::Response {
        let method = request["method"].as_str().unwrap();
        mock.methods
            .lock()
            .unwrap()
            .push((server.clone(), method.into()));
        let broken = server.starts_with("broken/");
        let server = server.strip_prefix("broken/").unwrap_or(&server);
        let id = &request["id"];
        let result = match method {
            "initialize" if broken && server == "eclipse-source" => {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            "initialize" => json!({
                "protocolVersion":"2025-03-26", "capabilities":{"tools":{}},
                "serverInfo":{"name":"compatibility-mock","version":"1"}
            }),
            "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
            "tools/list" => {
                let mut tools = mock.catalogs[server].clone();
                if broken && server == "eclipse-ide" {
                    let schema = &mut tools
                        .iter_mut()
                        .find(|tool| tool["name"] == "runTests")
                        .unwrap()["inputSchema"];
                    let properties = schema["properties"].as_object_mut().unwrap();
                    properties.remove("type");
                    properties.remove("debug");
                    properties.insert(
                        "timeout".into(),
                        json!({"oneOf":[{"type":"string"},{"type":"null"}]}),
                    );
                    schema["required"] = json!(["projectName"]);
                }
                if broken && server == "eclipse-debug" {
                    // `step` has no option: its constant must still be checked.
                    let step = tools
                        .iter_mut()
                        .find(|tool| tool["name"] == "step")
                        .unwrap();
                    step["inputSchema"]["properties"] = json!({});
                    let schema = &mut tools
                        .iter_mut()
                        .find(|tool| tool["name"] == "getStackTrace")
                        .unwrap()["inputSchema"];
                    schema["properties"]["maxDepth"] = json!({"$ref":"#/$defs/RAW_SCHEMA_MARKER"});
                }
                if broken && server == "eclipse-coverage" {
                    tools.retain(|tool| tool["name"] != "getCoverageReport");
                }
                match request["params"]["cursor"].as_str() {
                    None => {
                        let split = tools.len() / 2;
                        tools.truncate(split);
                        json!({"tools":tools, "nextCursor":"page-2"})
                    }
                    Some("page-2") if broken && server == "eclipse-refactor" => {
                        return Json(json!({"jsonrpc":"2.0","id":id,
                            "error":{"code":-32603,"message":"RAW_SCHEMA_MARKER"}}))
                        .into_response();
                    }
                    Some("page-2") => json!({"tools":&tools[tools.len() / 2..]}),
                    _ => return StatusCode::BAD_REQUEST.into_response(),
                }
            }
            _ => return StatusCode::BAD_REQUEST.into_response(),
        };
        Json(json!({"jsonrpc":"2.0", "id":id, "result":result})).into_response()
    }

    let methods = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/mcp/{server}", post(handler))
        // Prefix the path captured by the handler for the broken scenario.
        .route(
            "/broken/mcp/{server}",
            post(
                |Path(server): Path<String>, state: State<Mock>, request: Json<Value>| async move {
                    handler(Path(format!("broken/{server}")), state, request).await
                },
            ),
        )
        .with_state(Mock {
            catalogs: Arc::new(catalogs),
            methods: methods.clone(),
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let sandbox = Sandbox(tempfile::tempdir().unwrap());
    let plain = sandbox
        .command()
        .args([
            "doctor",
            "--eclipse-url",
            &url,
            "--bearer-token",
            "mock-sensitive-token",
            "--json",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        plain.status.success(),
        "{}",
        String::from_utf8_lossy(&plain.stdout)
    );
    let plain: Value = serde_json::from_slice(&plain.stdout).unwrap();
    assert_eq!(plain["result"]["mcp"], "ok");
    {
        let mut seen = methods.lock().unwrap();
        assert_eq!(
            seen.iter()
                .filter(|(_, method)| method == "tools/list")
                .count(),
            2
        );
        assert!(seen.iter().all(|(endpoint, _)| endpoint == "eclipse-ide"));
        seen.clear();
    }

    let run = |endpoint: &str| {
        let mut command = sandbox.command();
        command.args([
            "doctor",
            "--compatibility",
            "--eclipse-url",
            endpoint,
            "--bearer-token",
            "mock-sensitive-token",
            "--connect-timeout",
            "2",
            "--operation-timeout",
            "2",
        ]);
        command
    };
    let compatible = run(&url).arg("--json").output().await.unwrap();
    assert!(
        compatible.status.success(),
        "{}",
        String::from_utf8_lossy(&compatible.stdout)
    );
    let compatible: Value = serde_json::from_slice(&compatible.stdout).unwrap();
    let compatible_servers = compatible["result"]["servers"].as_array().unwrap();
    assert_eq!(compatible_servers.len(), 7);
    assert!(
        compatible_servers
            .iter()
            .all(|server| server["status"] == "compatible"
                && server["pages"] == 2
                && server["complete"] == true)
    );

    let broken_url = format!("{url}/broken");
    let broken = run(&broken_url)
        .args(["--json", "--verbose"])
        .output()
        .await
        .unwrap();
    assert_eq!(broken.status.code(), Some(1));
    let raw = String::from_utf8(broken.stdout).unwrap();
    let diagnostic: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(diagnostic["error"]["code"], "compatibility_check_failed");
    let reports = diagnostic["error"]["details"]["servers"]
        .as_array()
        .unwrap();
    let report = |name: &str| {
        reports
            .iter()
            .find(|server| server["server"] == name)
            .unwrap()
    };
    fn command<'a>(server: &'a Value, name: &str) -> &'a Value {
        server["commands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|command| command["command"] == name)
            .unwrap()
    }
    let ide = report("eclipse-ide");
    assert_eq!(ide["status"], "incompatible");
    let issues = command(ide, "test package")["issues"].as_array().unwrap();
    for (code, key) in [
        ("plugin_requires_parameter", "projectName"),
        ("missing_parameter", "type"),
        ("missing_parameter", "debug"),
        ("parameter_type_mismatch", "timeout"),
    ] {
        assert!(
            issues
                .iter()
                .any(|issue| issue["code"] == code && issue["parameter"] == key),
            "{issues:?}"
        );
    }
    assert_eq!(
        command(report("eclipse-coverage"), "coverage report")["issues"][0]["code"],
        "missing_tool"
    );
    assert_eq!(
        command(report("eclipse-debug"), "debug stacktrace")["status"],
        "indeterminate"
    );
    let step = &command(report("eclipse-debug"), "debug step-into")["issues"];
    assert_eq!(step[0]["code"], "missing_parameter");
    assert_eq!(step[0]["parameter"], "kind");
    assert_eq!(report("eclipse-source")["status"], "unreachable");
    assert_eq!(report("eclipse-source")["complete"], false);
    let partial = report("eclipse-refactor");
    assert_eq!(partial["status"], "indeterminate");
    assert_eq!(partial["pages"], 1);
    let partial_commands = partial["commands"].as_array().unwrap();
    assert!(
        partial_commands
            .iter()
            .any(|command| command["status"] == "compatible")
    );
    assert!(
        partial_commands
            .iter()
            .any(|command| command["status"] == "indeterminate" && command["issues"] == json!([]))
    );
    assert_eq!(report("eclipse-codegen")["status"], "compatible");

    let text = run(&broken_url).arg("--verbose").output().await.unwrap();
    assert_eq!(text.status.code(), Some(1));
    let text = String::from_utf8(text.stderr).unwrap();
    assert!(text.contains("eclipse-source: unreachable"));
    assert!(text.contains("test package (runTests): incompatible"));
    assert!(text.contains("Listed 1 page(s)"));
    for output in [
        raw.as_str(),
        text.as_str(),
        std::str::from_utf8(&broken.stderr).unwrap(),
    ] {
        assert!(!output.contains("RAW_SCHEMA_MARKER"));
        assert!(!output.contains("mock-sensitive-token"));
    }
    assert!(methods.lock().unwrap().iter().all(|(_, method)| matches!(
        method.as_str(),
        "initialize" | "notifications/initialized" | "tools/list"
    )));

    server.abort();
    let _ = server.await;
    let network = run(&url).arg("--json").output().await.unwrap();
    assert_eq!(network.status.code(), Some(1));
    let network: Value = serde_json::from_slice(&network.stdout).unwrap();
    let network_servers = network["error"]["details"]["servers"].as_array().unwrap();
    assert_eq!(network_servers.len(), compatible_servers.len());
    assert!(
        network_servers
            .iter()
            .all(|server| server["status"] == "unreachable")
    );
}
