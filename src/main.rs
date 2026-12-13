use anyhow::Result;
use eclipsectl::{
    agents, cli, compatibility, config, daemon,
    ipc::{Action, Response},
    operations,
};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};

fn main() {
    let raw: Vec<_> = std::env::args_os().collect();
    let json_output = raw.iter().any(|a| a == "--json");
    let matches = match cli::parse(raw) {
        Ok(matches) => matches,
        Err(error) => {
            if matches!(
                error.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) {
                let _ = error.print();
                std::process::exit(0);
            }
            if json_output {
                emit(
                    &Response::error("invalid_arguments", error.to_string()),
                    true,
                );
            } else {
                let _ = error.print();
            }
            std::process::exit(2);
        }
    };
    if cli::selected(&matches).0 == "agent check-hook" {
        std::process::exit(agents::run_hook());
    }
    let filter = if matches.get_flag("quiet") {
        "off"
    } else if matches.get_flag("verbose") {
        "eclipsectl=debug"
    } else {
        "eclipsectl=warn"
    };
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(false)
        .without_time()
        .init();
    let response = match execute(&matches) {
        Ok(response) => response,
        Err(error) => {
            // Config validation/migration diagnostics never include file contents or token values.
            let env_token = std::env::var("ECLIPSE_TOKEN").ok();
            let cli_token = matches.get_one::<String>("bearer-token");
            let message = config::redact_tokens(
                &format!("{error:#}"),
                [env_token.as_deref(), cli_token.map(String::as_str)],
            );
            let code = error
                .downcast_ref::<daemon::DaemonError>()
                .map_or("execution_failed", daemon::DaemonError::code);
            Response::error(code, message)
        }
    };
    let (name, args) = cli::selected(&matches);
    let printed = !matches.get_flag("json")
        && match name.as_str() {
            "doctor" if args.get_flag("compatibility") => {
                compatibility::print(&response, matches.get_flag("verbose"))
            }
            "daemon sessions" => eclipsectl::mcp::print_sessions(&response),
            _ => false,
        };
    if !printed {
        emit(&response, matches.get_flag("json"));
    }
    std::process::exit(if response.ok {
        0
    } else if response
        .error
        .as_ref()
        .is_some_and(|e| e.code == "invalid_arguments")
    {
        2
    } else {
        1
    });
}

#[tokio::main]
async fn execute(matches: &clap::ArgMatches) -> Result<Response> {
    let (name, args) = cli::selected(matches);
    match name.as_str() {
        "daemon serve" => {
            let idle = config::daemon_idle_timeout(
                std::env::var("ECLIPSECTL_DAEMON_IDLE_TIMEOUT")
                    .ok()
                    .as_deref(),
            )?;
            daemon::serve_at(&daemon::runtime_dir()?, idle).await?;
            Ok(Response::success(json!({"stopped":true})))
        }
        "daemon status" => daemon::status().await,
        "daemon sessions" => daemon::sessions().await,
        "daemon stop" => {
            #[cfg(windows)]
            if let Some(pids) = args.get_many::<u32>("expect-pid") {
                return daemon::stop_verified(&pids.copied().collect::<Vec<_>>()).await;
            }
            daemon::stop().await
        }
        "daemon restart" => daemon::restart().await,
        "agent install" => {
            let files = agents::install(
                args.get_one::<String>("client").expect("required"),
                args.get_one::<PathBuf>("project-dir").expect("defaulted"),
            )?;
            Ok(Response::success(json!({"files":files})))
        }
        "config migrate" => {
            config::migrate(
                args.get_one::<PathBuf>("from").expect("required"),
                args.get_one::<PathBuf>("to").expect("required"),
            )?;
            Ok(Response::success(json!({"migrated":true})))
        }
        _ => {
            let cwd = std::env::current_dir()?;
            let config = config::load(&cli::overrides(matches), &cwd)?;
            if name == "doctor" {
                if args.get_flag("compatibility") {
                    let timeout = compatibility::client_timeout(&config);
                    return daemon::request(Action::DoctorCompatibility { config }, timeout).await;
                }
                let timeout =
                    Duration::from_secs(config.connect_timeout + config.operation_timeout * 2 + 10);
                daemon::request(Action::Doctor { config }, timeout).await
            } else {
                let op = operations::find(&name)?;
                let call = match op.call(args, &cwd) {
                    Ok(call) => call,
                    Err(error) => {
                        return Ok(Response::error("invalid_arguments", error.to_string()));
                    }
                };
                // Queueing and connecting have separate budgets; leave room for bounded
                // session cancellation.
                let timeout = op.client_timeout(&config, &call.arguments);
                daemon::request(Action::Call { config, call }, timeout).await
            }
        }
    }
}

fn print_content(value: &Value, stderr: bool) {
    let text = if let Some(content) = value.get("content").and_then(Value::as_array) {
        let text: Vec<_> = content
            .iter()
            .filter_map(|c| c.get("text").and_then(Value::as_str))
            .collect();
        if text.is_empty() {
            serde_json::to_string_pretty(value).unwrap_or_default()
        } else {
            text.join("\n")
        }
    } else {
        serde_json::to_string_pretty(value).unwrap_or_default()
    };
    if stderr {
        eprintln!("{text}");
    } else {
        println!("{text}");
    }
}

fn emit(response: &Response, json_output: bool) {
    if json_output {
        println!(
            "{}",
            serde_json::to_string(response).expect("serializable response")
        );
    } else if let Some(error) = &response.error {
        eprintln!("Error [{}]: {}", error.code, error.message);
        if let Some(details) = &error.details {
            print_content(details, true);
        }
    } else if let Some(result) = &response.result {
        print_content(result, false);
    }
}
