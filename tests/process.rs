use eclipsectl::{daemon, ipc::Action};
use fs2::FileExt;
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncWriteExt, process::Command};

struct Sandbox {
    dir: tempfile::TempDir,
}
impl Sandbox {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }
    fn runtime_dir(&self) -> PathBuf {
        self.dir.path().join("run")
    }
    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_eclipsectl"));
        command
            .current_dir(self.dir.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("ECLIPSECTL_RUNTIME_DIR", self.runtime_dir())
            .kill_on_drop(true)
            .env_remove("ECLIPSE_URL")
            .env_remove("ECLIPSE_TOKEN")
            .env_remove("ECLIPSE_CONNECT_TIMEOUT")
            .env_remove("ECLIPSE_OPERATION_TIMEOUT");
        #[cfg(windows)]
        command.creation_flags(0x08000000);
        command
    }
    async fn json(&self, args: &[&str]) -> Value {
        let output = self
            .command()
            .args(args)
            .arg("--json")
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_eclipsectl"));
        command
            .current_dir(self.dir.path())
            .env("ECLIPSECTL_RUNTIME_DIR", self.runtime_dir())
            .args(["daemon", "stop"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let _ = command.status();
    }
}

#[tokio::test]
async fn help_version_and_invalid_arguments_do_not_start_daemon() {
    let sandbox = Sandbox::new();
    let output = sandbox.command().arg("--help").output().await.unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("eclipsectl"));
    assert!(!sandbox.dir.path().join("run").exists());
    for args in [
        vec!["workspace", "wait", "--help"],
        vec!["build", "wait", "--help"],
        vec!["debug", "wait", "--help"],
    ] {
        let output = sandbox.command().args(args).output().await.unwrap();
        assert!(output.status.success());
    }
    for args in [
        vec!["workspace", "wait", "--json"],
        vec!["debug", "wait", "--json"],
        vec!["build", "wait", "--timeout", "0", "--json"],
        vec![
            "launch",
            "env",
            "Demo",
            "--mode",
            "merge",
            "--replace",
            "--clear",
            "--json",
        ],
        vec![
            "launch", "env", "Demo", "--mode", "merge", "--clear", "--json",
        ],
        vec!["test", "class", "FooTest", "--debug", "false", "--json"],
        vec![
            "test",
            "package",
            "--debug",
            "true",
            "com.example",
            "--json",
        ],
        vec![
            "test", "method", "FooTest", "--debug", "false", "run", "--json",
        ],
        vec!["editor", "open", "Main.java", "--line", "0", "--json"],
        vec![
            "problems",
            "quickfixes",
            "Main.java",
            "--line",
            "0",
            "--json",
        ],
        vec!["problems", "apply-fix", "Main.java", "1", "0", "--json"],
        vec!["debug", "breakpoint", "add", "Main.java", "0", "--json"],
        vec!["java", "remove-lines", "Main.java", "0-2", "--json"],
    ] {
        let output = sandbox.command().args(args).output().await.unwrap();
        assert_eq!(output.status.code(), Some(2));
        let error: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(error["error"]["code"], "invalid_arguments");
        assert!(!sandbox.runtime_dir().exists());
    }
    assert!(!sandbox.dir.path().join("run").exists());
    let output = sandbox
        .command()
        .args(["debug", "variables", "--frame", "invalid", "--json"])
        .output()
        .await
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let error: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(error["error"]["code"], "invalid_arguments");
    assert_eq!(
        sandbox.json(&["daemon", "status"]).await["result"]["running"],
        false
    );
    assert!(!sandbox.dir.path().join("run").exists());
}

#[tokio::test]
async fn explicit_argument_forms_reach_the_mock_plugin() {
    use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
    use serde_json::json;

    let app = Router::new().route("/mcp/{server}", post(|Json(request): Json<Value>| async move {
        let result = match request["method"].as_str().unwrap() {
            "initialize" => {
                let result = json!({"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"arguments-mock","version":"1"}});
                return ([("mcp-session-id", "ipc-report-private-session")],
                    Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result}))).into_response();
            }
            "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
            "tools/call" => json!({"content":[],"structuredContent":request["params"]["arguments"]}),
            method => panic!("unexpected method: {method}"),
        };
        Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result})).into_response()
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let sandbox = Sandbox::new();
    for (mut argv, expected) in [
        (
            vec!["launch", "env", "Demo", "--replace"],
            json!({"configName":"Demo","updateMode":"replace"}),
        ),
        (
            vec![
                "launch",
                "env",
                "Demo",
                "--mode",
                "replace",
                "--clear",
                "--inherit-env",
                "false",
            ],
            json!({"configName":"Demo","updateMode":"replace","variables":{},"appendSystemEnvironment":false}),
        ),
        (
            vec!["test", "class", "--debug", "FooTest"],
            json!({"className":"FooTest","debug":true}),
        ),
        (
            vec!["test", "method", "app", "FooTest", "--debug=false", "run"],
            json!({"projectName":"app","className":"FooTest","methodName":"run","debug":false}),
        ),
        (
            vec!["problems", "quickfixes", "Main.java", "--line", "1"],
            json!({"filePath":"Main.java","lineNumber":1}),
        ),
        (
            vec!["editor", "open", "/Projet/src/Élément.java"],
            json!({"filePath":"/Projet/src/Élément.java"}),
        ),
        (
            vec![
                "refresh",
                "save",
                "src/Élément.java",
                r"M:\espace de travail\Autre.java",
            ],
            json!({"paths":r"src/Élément.java,M:\espace de travail\Autre.java"}),
        ),
        (
            vec![
                "refresh",
                "workspace",
                "Q:/src/é",
                "//serveur/partage/espace de travail",
            ],
            json!({"path":r"Q:\src\é,\\serveur\partage\espace de travail"}),
        ),
    ] {
        argv.extend([
            "--eclipse-url",
            &url,
            "--bearer-token",
            "ipc-report-private-token",
            "--connect-timeout",
            "2",
            "--operation-timeout",
            "2",
        ]);
        let response = sandbox.json(&argv).await;
        assert_eq!(response["result"]["structuredContent"], expected);
    }
    let report = sandbox.json(&["daemon", "sessions"]).await;
    let sessions = report["result"]["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 3);
    assert!(
        sessions
            .iter()
            .all(|slot| slot["state"] == "idle" && slot["queued"] == 0)
    );
    assert_eq!(
        sessions
            .iter()
            .map(|slot| slot["requests"].as_u64().unwrap())
            .sum::<u64>(),
        8
    );
    let text = sandbox
        .command()
        .args(["daemon", "sessions"])
        .output()
        .await
        .unwrap();
    assert!(text.status.success());
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("eclipse-ide  idle"));
    let structured = serde_json::to_string(&report).unwrap();
    for output in [text.as_str(), structured.as_str()] {
        for secret in [
            &url,
            "ipc-report-private-token",
            "ipc-report-private-session",
            "Main.java",
            "Demo",
            "contract_fingerprint",
        ] {
            assert!(!output.contains(secret), "unexpectedly exposed {secret}");
        }
    }
    server.abort();
}

#[tokio::test]
async fn explicit_wait_binary_preserves_json_and_reports_deadlines() {
    use axum::{
        Json, Router, extract::State, http::StatusCode, response::IntoResponse, routing::post,
    };
    use serde_json::json;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    async fn state_read(
        State(count): State<Arc<AtomicUsize>>,
        Json(request): Json<Value>,
    ) -> axum::response::Response {
        let id = request["id"].clone();
        let result = match request["method"].as_str().unwrap_or("") {
            "initialize" => {
                json!({"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"wait-mock","version":"1"}})
            }
            "notifications/initialized" | "notifications/cancelled" => {
                return StatusCode::ACCEPTED.into_response();
            }
            "tools/call" => {
                assert_eq!(request["params"]["arguments"], json!({}));
                let text = match request["params"]["name"].as_str() {
                    Some("getDebugStatus") => {
                        if count.fetch_add(1, Ordering::SeqCst) < 2 {
                            "Debug status: running"
                        } else {
                            "Debug status: suspended\nSuspended at: Main.java:12"
                        }
                    }
                    Some("getWorkspaceState") => "Workspace status: busy\nBuild status: busy",
                    _ => panic!("unexpected tool"),
                };
                json!({"content":[{"type":"text","text":text}]})
            }
            _ => return StatusCode::ACCEPTED.into_response(),
        };
        Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response()
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let count = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/mcp/{server}", post(state_read))
        .with_state(count.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let sandbox = Sandbox::new();
    // The explicit polling budget exceeds operation-timeout; each state read is quick.
    let output = tokio::time::timeout(
        Duration::from_secs(10),
        sandbox
            .command()
            .args([
                "debug",
                "wait",
                "--suspended",
                "--timeout",
                "4",
                "--poll-interval",
                "600",
                "--operation-timeout",
                "1",
                "--eclipse-url",
                &url,
                "--json",
            ])
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["ok"], true);
    assert_eq!(
        result["result"]["content"][0]["text"],
        "Debug status: suspended\nSuspended at: Main.java:12"
    );
    assert_eq!(count.load(Ordering::SeqCst), 3);
    let output = sandbox
        .command()
        .args([
            "build",
            "wait",
            "--timeout",
            "1",
            "--eclipse-url",
            &url,
            "--json",
        ])
        .output()
        .await
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["ok"], false);
    assert_eq!(result["error"]["code"], "wait_timeout");
    assert_eq!(
        result["error"]["details"]["content"][0]["text"],
        "Workspace status: busy\nBuild status: busy"
    );
    server.abort();
}

#[tokio::test]
async fn java_refactoring_help_and_invalid_selections_do_not_start_daemon() {
    let sandbox = Sandbox::new();
    for command in [
        "rename-method",
        "rename-field",
        "rename-variable",
        "change-signature",
        "extract-variable",
        "extract-constant",
        "inline-method",
        "inline-variable",
    ] {
        let output = sandbox
            .command()
            .args(["refactor", command, "--help"])
            .output()
            .await
            .unwrap();
        assert!(output.status.success(), "{command}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("offset"));
    }
    for args in [
        vec![
            "refactor",
            "extract-variable",
            "Example.java",
            "0",
            "0",
            "value",
        ],
        vec![
            "refactor",
            "change-signature",
            "Example.java",
            "0",
            "--parameters",
            "{}",
        ],
        vec![
            "refactor",
            "inline-method",
            "Example.java",
            "0",
            "--delete-source",
            "true",
        ],
    ] {
        let output = sandbox
            .command()
            .args(args)
            .arg("--json")
            .output()
            .await
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        let response: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(response["error"]["code"], "invalid_arguments");
    }
    assert!(!sandbox.dir.path().join("run").exists());
}

#[tokio::test]
async fn autostart_waits_on_the_held_startup_lock() {
    let sandbox = Sandbox::new();
    let path = sandbox.runtime_dir();
    daemon::prepare_runtime(&path).unwrap();
    let lock = std::fs::File::create(path.join("startup.lock")).unwrap();
    FileExt::lock_exclusive(&lock).unwrap();

    // Poll startup while the lock is held, with no daemon answering at the endpoint.
    let mut startup = std::pin::pin!(daemon::ensure_at(&path));
    if let Ok(result) = tokio::time::timeout(Duration::from_millis(250), &mut startup).await {
        panic!("Startup completed while the startup lock was held: {result:?}");
    }

    // Supply the daemon here because ensure_at would spawn this test executable.
    let mut server = tokio::task::JoinSet::new();
    let server_path = path.clone();
    server.spawn(async move { daemon::serve_at(&server_path, Duration::from_secs(30)).await });
    tokio::time::timeout(Duration::from_secs(5), async {
        while daemon::exchange_at(&path, Action::Status, Duration::from_secs(1))
            .await
            .is_err()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    drop(lock);
    tokio::time::timeout(Duration::from_secs(5), startup)
        .await
        .unwrap()
        .unwrap();
    let response = daemon::exchange_at(&path, Action::Shutdown, Duration::from_secs(3))
        .await
        .unwrap();
    assert!(response.ok);
    server.join_next().await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn simultaneous_autostart_uses_one_daemon() {
    use axum::{
        Json, Router, extract::State, http::StatusCode, response::IntoResponse, routing::post,
    };
    use serde_json::json;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::{sync::Barrier, task::JoinSet};

    let initialized = Arc::new(AtomicUsize::new(0));
    let tool_lists = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/mcp/eclipse-ide", post(|State((initialized, tool_lists)): State<(Arc<AtomicUsize>, Arc<AtomicUsize>)>, Json(request): Json<Value>| async move {
            let result = match request["method"].as_str() {
                Some("initialize") => {
                    initialized.fetch_add(1, Ordering::SeqCst);
                    json!({"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"startup-mock","version":"1"}})
                }
                Some("notifications/initialized") => return StatusCode::ACCEPTED.into_response(),
                Some("tools/list") => {
                    tool_lists.fetch_add(1, Ordering::SeqCst);
                    json!({"tools":[]})
                }
                _ => return StatusCode::BAD_REQUEST.into_response(),
            };
            Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result})).into_response()
        }))
        .with_state((initialized.clone(), tool_lists.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let mut server = JoinSet::new();
    server.spawn(async move { axum::serve(listener, app).await.unwrap() });

    const CLIENTS: usize = 8;
    let sandbox = Arc::new(Sandbox::new());
    let barrier = Arc::new(Barrier::new(CLIENTS));
    let mut children = JoinSet::new();
    for _ in 0..CLIENTS {
        let sandbox = sandbox.clone();
        let barrier = barrier.clone();
        let url = url.clone();
        children.spawn(async move {
            barrier.wait().await;
            let doctor = sandbox
                .json(&[
                    "doctor",
                    "--eclipse-url",
                    &url,
                    "--bearer-token",
                    "startup-test-token",
                    "--connect-timeout",
                    "5",
                    "--operation-timeout",
                    "5",
                ])
                .await;
            let status = sandbox.json(&["daemon", "status"]).await;
            (doctor, status)
        });
    }
    let results = tokio::time::timeout(Duration::from_secs(45), async {
        let mut results = Vec::new();
        while let Some(result) = children.join_next().await {
            results.push(result);
        }
        results
    })
    .await
    .unwrap();
    let status = sandbox.json(&["daemon", "status"]).await;
    let pid = status["result"]["pid"].as_u64().unwrap();
    for result in results {
        let (doctor, status) = result.unwrap();
        assert_eq!(doctor["ok"], true);
        assert_eq!(doctor["result"]["mcp"], "ok");
        assert_eq!(status["ok"], true);
        assert_eq!(status["result"]["running"], true);
        assert_eq!(status["result"]["pid"], pid);
    }
    assert_eq!(initialized.load(Ordering::SeqCst), 1);
    assert_eq!(tool_lists.load(Ordering::SeqCst), CLIENTS);
}

#[tokio::test]
async fn status_and_stop_succeed_without_starting_an_absent_daemon() {
    let sandbox = Sandbox::new();
    for action in ["status", "sessions", "stop"] {
        let response = sandbox.json(&["daemon", action]).await;
        assert_eq!(response["result"]["running"], false);
        assert!(!sandbox.runtime_dir().exists());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn cli_negotiates_on_the_operation_connection_and_restarts_a_legacy_daemon() {
    use eclipsectl::{
        ipc::{CONTROL_VERSION, Request, Response, VERSION, read_frame, write_frame},
        operations::contract_fingerprint,
    };
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use tokio::{io::AsyncReadExt, net::UnixListener};

    let sandbox = Sandbox::new();
    let runtime = sandbox.runtime_dir();
    std::fs::create_dir(&runtime).unwrap();
    let listener = UnixListener::bind(runtime.join("daemon.sock")).unwrap();
    let cases = [
        (
            VERSION,
            Some(format!("{:x}", Sha256::digest(b"[]"))),
            Some("daemon_contract_mismatch"),
        ),
        (
            VERSION + 1,
            Some(contract_fingerprint().to_owned()),
            Some("protocol_mismatch"),
        ),
        (VERSION + 1, None, Some("protocol_mismatch")),
        (VERSION, Some(contract_fingerprint().to_owned()), None),
        (CONTROL_VERSION, None, Some("daemon_contract_mismatch")),
    ];
    let fake = async {
        for (protocol, fingerprint, error) in &cases {
            let (mut stream, _) = listener.accept().await.unwrap();
            let status: Request = read_frame(&mut stream).await.unwrap();
            assert_eq!(status.version, CONTROL_VERSION);
            assert!(matches!(status.action, Action::Status));
            let mut fields = json!({
                "running": true,
                "pid": 1,
                "protocol": protocol,
                "version": env!("CARGO_PKG_VERSION"),
            });
            if let Some(fingerprint) = fingerprint {
                fields["contract_fingerprint"] = json!(fingerprint);
            }
            write_frame(&mut stream, &Response::success(fields))
                .await
                .unwrap();
            if error.is_some() {
                assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
            } else {
                let operation: Request = read_frame(&mut stream).await.unwrap();
                assert_eq!(operation.version, VERSION);
                let Action::Call { call, .. } = operation.action else {
                    panic!("Expected a test class call");
                };
                assert_eq!(call.operation, "test class");
                assert_eq!(call.arguments["className"], "FooTest");
                assert_eq!(call.arguments["debug"], true);
                assert_eq!(call.arguments["type"], "junit5");
                write_frame(&mut stream, &Response::success(json!({"called": true})))
                    .await
                    .unwrap();
            }
        }
        let (mut stream, _) = listener.accept().await.unwrap();
        let request: Request = read_frame(&mut stream).await.unwrap();
        assert_eq!(request.version, CONTROL_VERSION);
        assert!(matches!(request.action, Action::Shutdown));
        drop(listener);
        write_frame(&mut stream, &Response::success(json!({"stopping": true})))
            .await
            .unwrap();
    };
    let cli = async {
        for (_, _, error) in &cases {
            let output = sandbox
                .command()
                .args([
                    "test", "class", "FooTest", "--debug", "--type", "junit5", "--json",
                ])
                .env("ECLIPSE_TOKEN", "compatibility-test-token")
                .output()
                .await
                .unwrap();
            let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
            if let Some(code) = error {
                assert_eq!(output.status.code(), Some(1));
                assert_eq!(reply["error"]["code"], *code);
                assert!(
                    reply["error"]["message"]
                        .as_str()
                        .unwrap()
                        .contains("eclipsectl daemon restart")
                );
                assert!(!runtime.join("startup.lock").exists());
            } else {
                assert!(output.status.success());
                assert_eq!(reply["result"]["called"], true);
            }
        }
        let restarted = sandbox.json(&["daemon", "restart"]).await;
        assert_eq!(restarted["result"]["protocol"], VERSION);
        assert_eq!(
            restarted["result"]["contract_fingerprint"],
            contract_fingerprint()
        );
    };
    tokio::time::timeout(Duration::from_secs(30), async { tokio::join!(fake, cli) })
        .await
        .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn daemon_controls_report_invalid_slow_incompatible_and_refused_replies() {
    use eclipsectl::ipc::{Request, Response, read_frame, write_frame};
    use serde_json::json;
    use tokio::net::UnixListener;

    let sandbox = Sandbox::new();
    let runtime = sandbox.runtime_dir();
    std::fs::create_dir(&runtime).unwrap();
    let listener = UnixListener::bind(runtime.join("daemon.sock")).unwrap();
    let cases = [
        ("status", "daemon_invalid_response", true),
        ("status", "daemon_timeout", true),
        ("status", "protocol_mismatch", true),
        ("stop", "daemon_stop_rejected", false),
        ("restart", "daemon_stop_rejected", true),
    ];
    let fake = async {
        for (command, code, _) in cases {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request: Request = read_frame(&mut stream).await.unwrap();
            assert!(matches!(
                (&request.action, command),
                (Action::Status, "status") | (Action::Shutdown, "stop" | "restart")
            ));
            match code {
                "daemon_invalid_response" => {
                    stream.write_u32(1).await.unwrap();
                    stream.write_all(b"{").await.unwrap();
                }
                "daemon_timeout" => {
                    // Keep the stream open until the client reaches its deadline.
                    use tokio::io::AsyncReadExt;
                    assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
                }
                "protocol_mismatch" => {
                    let reply = Response::success(
                        json!({"running":true,"pid":1,"protocol":999,"version":"test"}),
                    );
                    write_frame(&mut stream, &reply).await.unwrap();
                }
                _ => write_frame(
                    &mut stream,
                    &Response::error("refused", "private request data"),
                )
                .await
                .unwrap(),
            }
        }
    };
    let cli = async {
        for (command, code, json_output) in cases {
            let mut process = sandbox.command();
            process.args(["daemon", command]);
            if json_output {
                process.arg("--json");
            }
            let output = process.output().await.unwrap();
            assert_eq!(output.status.code(), Some(1));
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(!stderr.contains("private request data"));
            if json_output {
                let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
                assert_eq!(reply["ok"], false);
                assert_eq!(reply["error"]["code"], code);
                assert!(!String::from_utf8_lossy(&output.stdout).contains("private request data"));
            } else {
                assert!(output.stdout.is_empty());
                assert!(stderr.contains("Daemon refused to stop"));
                assert!(stderr.contains(code));
            }
            assert!(!runtime.join("startup.lock").exists());
        }
    };
    tokio::time::timeout(Duration::from_secs(15), async { tokio::join!(fake, cli) })
        .await
        .unwrap();
}

#[tokio::test]
async fn normal_restart_waits_for_an_active_call_and_changes_pid() {
    use axum::{
        Json, Router, extract::State, http::StatusCode, response::IntoResponse, routing::post,
    };
    use serde_json::json;
    use std::sync::Arc;
    use tokio::sync::Notify;

    let sandbox = Sandbox::new();
    let before = sandbox.json(&["daemon", "restart"]).await;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let app = Router::new()
        .route("/mcp/eclipse-ide", post(|State((started, release)): State<(Arc<Notify>, Arc<Notify>)>, Json(request): Json<Value>| async move {
            let result = match request["method"].as_str() {
                Some("initialize") => json!({"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"restart-mock","version":"1"}}),
                Some("notifications/initialized") => return StatusCode::ACCEPTED.into_response(),
                Some("tools/list") => {
                    started.notify_one();
                    release.notified().await;
                    json!({"tools":[]})
                }
                _ => return StatusCode::BAD_REQUEST.into_response(),
            };
            Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result})).into_response()
        }))
        .with_state((started.clone(), release.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let mut server = tokio::task::JoinSet::new();
    server.spawn(async move { axum::serve(listener, app).await.unwrap() });

    let doctor = async {
        let result = sandbox
            .json(&[
                "doctor",
                "--eclipse-url",
                &url,
                "--bearer-token",
                "restart-test-token",
                "--connect-timeout",
                "5",
                "--operation-timeout",
                "15",
            ])
            .await;
        assert_eq!(result["result"]["mcp"], "ok");
    };
    let restart = async {
        started.notified().await;
        let mut child = sandbox
            .command()
            .args(["daemon", "restart", "--json"])
            .spawn()
            .unwrap();
        let runtime = sandbox.runtime_dir();
        // The listener stops accepting before the in-flight call and daemon lock are released.
        loop {
            if daemon::exchange_at(&runtime, Action::Status, Duration::from_millis(300))
                .await
                .is_err()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(child.try_wait().unwrap().is_none());
        release.notify_one();
        let output = child.wait_with_output().await.unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let after: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(after["result"]["running"], true);
        assert_ne!(before["result"]["pid"], after["result"]["pid"]);
    };
    tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(doctor, restart)
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn restart_recovers_after_daemon_crash() {
    let sandbox = Sandbox::new();
    let before = sandbox.json(&["daemon", "restart"]).await;
    assert_eq!(before["result"]["running"], true);
    let pid = before["result"]["pid"].as_u64().unwrap() as u32;
    terminate(pid);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let after = sandbox.json(&["daemon", "restart"]).await;
    assert_eq!(after["result"]["running"], true);
    assert_ne!(after["result"]["pid"], pid);
    let stopped = sandbox.json(&["daemon", "stop"]).await;
    assert_eq!(stopped["result"]["stopping"], true);
}

#[cfg(unix)]
fn terminate(pid: u32) {
    // SAFETY: pid was returned by the isolated daemon started by this test.
    assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
}
#[cfg(windows)]
fn terminate(pid: u32) {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess},
    };
    // SAFETY: handle is checked and closed; pid belongs to this test's isolated daemon.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        assert!(!handle.is_null());
        assert_ne!(TerminateProcess(handle, 1), 0);
        CloseHandle(handle);
    }
}

#[tokio::test]
async fn stdin_source_is_sent_without_shell_or_json_interpolation() {
    use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
    use serde_json::json;
    let app = Router::new().route("/mcp/eclipse-source", post(|Json(request): Json<Value>| async move {
        let result = match request["method"].as_str().unwrap_or("") {
            "initialize" => json!({"protocolVersion":"2025-03-26", "capabilities":{"tools":{}}, "serverInfo":{"name":"stdin-mock","version":"1"}}),
            "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
            "tools/call" => json!({"content":[],"structuredContent":request["params"]["arguments"]}),
            _ => json!({}),
        };
        Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result})).into_response()
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let sandbox = Sandbox::new();
    let source = "public String value() {\r\n  return \"é /mnt/c/$HOME `literal`\";\r\n}\r\n";
    let mut child = sandbox
        .command()
        .args([
            "java",
            "write",
            "src/Main.java",
            "--project",
            "example",
            "--eclipse-url",
            &url,
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .await
        .unwrap();
    let output = child.wait_with_output().await.unwrap();
    assert!(
        output.status.success(),
        "{} {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["result"]["structuredContent"]["newSource"], source);
    server.abort();
}

#[cfg(unix)]
#[test]
fn wslpath_respects_mounts_and_rejects_linux_filesystem_projects() {
    if !eclipsectl::paths::is_wsl() {
        return;
    }
    let cwd = std::env::current_dir().unwrap();
    let call = |argv: &[&str]| {
        let matches = eclipsectl::cli::command()
            .try_get_matches_from(["eclipsectl"].into_iter().chain(argv.iter().copied()))
            .unwrap();
        let (name, args) = eclipsectl::cli::selected(&matches);
        eclipsectl::operations::find(&name)
            .unwrap()
            .call(args, &cwd)
    };
    let native = call(&["project", "import", cwd.to_str().unwrap()]).unwrap();
    let windows_directory = native.arguments["projectPath"].as_str().unwrap();
    assert!(eclipsectl::paths::is_windows(windows_directory));
    assert!(call(&["project", "import", "/home/example"]).is_err());
    let editor = call(&["editor", "open", "/Projet/src/Main.java"]).unwrap();
    assert_eq!(editor.arguments["filePath"], "/Projet/src/Main.java");
    let wsl_path = cwd.join("src/paths.rs");
    let mounted_editor = call(&["editor", "open", wsl_path.to_str().unwrap()]).unwrap();
    assert_eq!(
        mounted_editor.arguments["filePath"],
        format!(r"{}\src\paths.rs", windows_directory.trim_end_matches('\\'))
    );
}

#[tokio::test]
async fn run_wait_sends_a_boolean_and_waits_for_the_plugin_response() {
    use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
    use serde_json::json;
    use std::sync::Arc;
    use tokio::sync::{Notify, Semaphore};

    let entered = Arc::new(Notify::new());
    let finish = Arc::new(Semaphore::new(0));
    let app = Router::new().route("/mcp/eclipse-debug", post({
        let entered = entered.clone();
        let finish = finish.clone();
        move |Json(request): Json<Value>| {
            let entered = entered.clone();
            let finish = finish.clone();
            async move {
                let result = match request["method"].as_str().unwrap_or("") {
                    "initialize" => json!({"protocolVersion":"2025-03-26", "capabilities":{"tools":{}}, "serverInfo":{"name":"launch-mock","version":"1"}}),
                    "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
                    "tools/call" => {
                        let args = &request["params"]["arguments"];
                        if request["params"]["name"] != "runLaunchConfiguration"
                            || args["configName"] != "FooTest"
                            || args["mode"] != "run"
                            || args["waitForCompletion"] != json!(true)
                        {
                            return Json(json!({"jsonrpc":"2.0","id":request["id"],"result":{"content":[{"type":"text","text":"argument type mismatch"}],"isError":true}})).into_response();
                        }
                        entered.notify_one();
                        let _permit = finish.acquire().await.unwrap();
                        json!({"content":[{"type":"text","text":"Launch 'FooTest' completed"}]})
                    }
                    _ => json!({}),
                };
                Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result})).into_response()
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let sandbox = Sandbox::new();
    let child = sandbox
        .command()
        .args([
            "run",
            "--wait",
            "--configuration",
            "FooTest",
            "--eclipse-url",
            &url,
            "--json",
        ])
        .spawn()
        .unwrap();
    let output = tokio::spawn(child.wait_with_output());
    tokio::time::timeout(Duration::from_secs(10), entered.notified())
        .await
        .unwrap();
    assert!(
        !output.is_finished(),
        "CLI returned before launch completion"
    );
    finish.add_permits(1);
    let output = tokio::time::timeout(Duration::from_secs(10), output)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        output.status.success(),
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        result["result"]["content"][0]["text"],
        "Launch 'FooTest' completed"
    );
    server.abort();
}

#[tokio::test]
async fn run_and_debug_preserve_test_summaries_in_text_and_json_output() {
    use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
    use serde_json::json;

    let app = Router::new().route("/mcp/{server}", post(|Json(request): Json<Value>| async move {
        let result = match request["method"].as_str().unwrap_or("") {
            "initialize" => json!({"protocolVersion":"2025-03-26", "capabilities":{"tools":{}}, "serverInfo":{"name":"test-summary-mock","version":"1"}}),
            "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
            "tools/call" => {
                let args = &request["params"]["arguments"];
                assert_eq!(args["waitForCompletion"], true);
                let framework = args["configName"].as_str().unwrap();
                json!({"content":[{"type":"text","text":format!(
                    "Launch '{framework}' completed.\nTests ({framework}): run: 12, failed: 1, skipped: 2"
                )}]})
            }
            _ => json!({}),
        };
        Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result})).into_response()
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let sandbox = Sandbox::new();
    for framework in ["JUnit", "TestNG"] {
        let expected = format!(
            "Launch '{framework}' completed.\nTests ({framework}): run: 12, failed: 1, skipped: 2"
        );
        for args in [
            vec!["run", "--configuration", framework, "--wait"],
            vec!["debug", "run", framework, "--wait"],
        ] {
            for json_output in [false, true] {
                let mut command = sandbox.command();
                command.args(&args).args(["--eclipse-url", &url]);
                if json_output {
                    command.arg("--json");
                }
                let output = command.output().await.unwrap();
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                if json_output {
                    let response: Value = serde_json::from_slice(&output.stdout).unwrap();
                    assert_eq!(response["result"]["content"][0]["text"], expected);
                } else {
                    assert_eq!(
                        String::from_utf8(output.stdout).unwrap().trim_end(),
                        expected
                    );
                }
            }
        }
    }
    server.abort();
}

#[tokio::test]
async fn project_origin_mismatch_fails_before_daemon_or_http_connection() {
    let sandbox = Sandbox::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let project_url = format!("http://{}", listener.local_addr().unwrap());
    std::fs::write(
        sandbox.dir.path().join(".eclipsectl.toml"),
        format!("eclipse_url = '{project_url}'\nconnect_timeout = 1\noperation_timeout = 1\n"),
    )
    .unwrap();
    let token = "test-env-token";
    let output = sandbox
        .command()
        .args(["doctor", "--json"])
        .env("ECLIPSE_TOKEN", token)
        .output()
        .await
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let response: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(response["error"]["code"], "execution_failed");
    let message = response["error"]["message"].as_str().unwrap();
    assert!(message.contains("Project Eclipse URL"));
    assert!(!message.contains(token));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(token));
    assert!(!sandbox.runtime_dir().exists());
    assert!(
        tokio::time::timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn local_nested_config_is_reloaded_without_restarting_daemon() {
    use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
    use serde_json::json;
    let sandbox = Sandbox::new();
    let config = sandbox
        .dir
        .path()
        .join(".config/eclipsectl-cli/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    // A malformed fallback must be ignored while the preferred file exists.
    std::fs::write(sandbox.dir.path().join(".eclipsectl.toml"), "invalid TOML").unwrap();
    let mut pid = None;
    for token in ["first-token", "second-token"] {
        let app = Router::new().route("/mcp/eclipse-ide", post(move |headers: axum::http::HeaderMap, Json(request): Json<Value>| async move {
            assert_eq!(headers["authorization"], format!("Bearer {token}"));
            let result = match request["method"].as_str().unwrap_or("") {
                "initialize" => json!({"protocolVersion":"2025-03-26", "capabilities":{"tools":{}}, "serverInfo":{"name":"config-mock","version":"1"}}),
                "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
                "tools/list" => json!({"tools":[]}),
                _ => json!({}),
            };
            Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result})).into_response()
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        std::fs::write(&config, format!("eclipse_url = '{url}'\nbearer_token = '{token}'\nconnect_timeout = 2\noperation_timeout = 2\n")).unwrap();
        let doctor = sandbox.json(&["doctor"]).await;
        assert_eq!(doctor["result"]["eclipse_url"], url);
        assert_eq!(doctor["result"]["authentication_configured"], true);
        let current_pid = sandbox.json(&["daemon", "status"]).await["result"]["pid"].clone();
        if let Some(previous) = pid {
            assert_eq!(current_pid, previous);
        }
        pid = Some(current_pid);
        server.abort();
    }
}

#[test]
fn installer_sources_exist_and_binary_name_is_fixed() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    assert!(root.join("install.ps1").is_file());
    assert!(root.join("install.sh").is_file());
    assert_eq!(
        Path::new(env!("CARGO_BIN_EXE_eclipsectl"))
            .file_stem()
            .unwrap(),
        "eclipsectl"
    );
}
