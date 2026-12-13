//! Opt-in, read-only checks against an actual Eclipse plugin.
//! Set ECLIPSE_URL/ECLIPSE_TOKEN and run cargo test --locked --test live -- --ignored.
use eclipsectl::{
    compatibility,
    config::{self, Settings},
    mcp::Pool,
    operations::{self, Call},
};
use serde_json::{Map, json};

#[tokio::test]
#[ignore = "requires a running Eclipse plugin and credentials"]
async fn plugin_schemas_cover_every_registered_operation() {
    let config = config::load(&Settings::default(), &std::env::current_dir().unwrap()).unwrap();
    let health = compatibility::check(&config).await;
    if !health.ok {
        assert!(compatibility::print(&health, false), "{health:?}");
        panic!("Live plugin compatibility check failed");
    }
}

#[tokio::test]
#[ignore = "requires a running Eclipse plugin and credentials"]
async fn live_read_only_smoke() {
    let config = config::load(&Settings::default(), &std::env::current_dir().unwrap()).unwrap();
    let pool = Pool::default();
    let health = pool.doctor(&config).await;
    assert!(health.ok, "{health:?}");
    for operation in [
        "project list",
        "workspace info",
        "launch list",
        "debug status",
    ] {
        let response = pool
            .call(
                &config,
                &Call {
                    operation: operation.into(),
                    arguments: Map::new(),
                },
            )
            .await;
        assert!(response.ok, "{operation}: {response:?}");
    }
    let response = pool
        .call(
            &config,
            &Call {
                operation: "search text".into(),
                arguments: json!({"containingText":"eclipsectl-rust-read-only-smoke-no-match","fileNamePatterns":["*.java","*.xml"]})
                    .as_object()
                    .unwrap()
                    .clone(),
            },
        )
        .await;
    assert!(response.ok, "{response:?}");
    pool.close().await;
}

#[tokio::test]
#[ignore = "requires a running Eclipse plugin and credentials"]
async fn read_only_commands_accept_native_scalar_arguments() {
    let cwd = std::env::current_dir().unwrap();
    let config = config::load(&Settings::default(), &cwd).unwrap();
    let pool = Pool::default();
    for args in [
        vec!["problems", "list", "--max", "10", "--severity", "error"],
        vec!["build", "errors", "--max", "10", "--severity", "error"],
        vec![
            "problems",
            "panel",
            "--max",
            "1",
            "--skip-unknown-location",
            "false",
        ],
        vec![
            "console",
            "output",
            "--max-lines",
            "1",
            "--include-all-consoles",
            "false",
        ],
    ] {
        let matches = eclipsectl::cli::command()
            .try_get_matches_from(["eclipsectl"].into_iter().chain(args))
            .unwrap();
        let (name, args) = eclipsectl::cli::selected(&matches);
        let call = operations::find(&name).unwrap().call(args, &cwd).unwrap();
        let response = pool.call(&config, &call).await;
        assert!(response.ok, "{name}: {response:?}");
    }
    pool.close().await;
}

#[tokio::test]
#[ignore = "requires a running Eclipse plugin and credentials"]
async fn launch_wait_is_accepted_when_listing_configurations() {
    let config = config::load(&Settings::default(), &std::env::current_dir().unwrap()).unwrap();
    let pool = Pool::default();
    // No configuration means list only; this never starts a launch.
    let matches = eclipsectl::cli::command()
        .try_get_matches_from(["eclipsectl", "run", "--wait"])
        .unwrap();
    let (_, args) = eclipsectl::cli::selected(&matches);
    let call = operations::find("run")
        .unwrap()
        .call(args, &std::env::current_dir().unwrap())
        .unwrap();
    let response = pool.call(&config, &call).await;
    pool.close().await;
    assert!(response.ok, "{response:?}");
}
