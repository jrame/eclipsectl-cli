use crate::{
    config::Config,
    ipc::Response,
    operations::{Call, Server, find},
};
use anyhow::{Context, Result};
use rmcp::{
    RoleClient, ServiceExt,
    model::{CallToolRequestParams, CallToolResponse},
    service::RunningService,
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{num::NonZeroUsize, time::Duration};
mod pool;

pub use pool::print_sessions;
use pool::{Cache, SessionKey, close_session};

pub(crate) type Session = RunningService<RoleClient, ()>;
pub struct Pool {
    sessions: Cache,
}

impl Default for Pool {
    fn default() -> Self {
        Self::with_limits(pool::CAPACITY, pool::IDLE_TIMEOUT)
    }
}

impl Pool {
    pub fn with_limits(capacity: NonZeroUsize, idle_timeout: Duration) -> Self {
        Self {
            sessions: Cache::new(capacity, idle_timeout),
        }
    }

    pub fn sessions_report(&self, running: bool) -> Response {
        self.sessions.report(running)
    }

    pub async fn prune_idle(&self) {
        self.sessions.prune().await;
    }

    fn session_key(config: &Config, server: Server) -> SessionKey {
        let mut hash = Sha256::new();
        for part in [
            // Match the base URL used to construct the transport's endpoint.
            config.eclipse_url.trim_end_matches('/').as_bytes(),
            config.bearer_token.as_deref().unwrap_or("").as_bytes(),
            server.as_str().as_bytes(),
        ] {
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part);
        }
        // Connection timeout is part of transport configuration, operation timeout is per call.
        hash.update(config.connect_timeout.to_be_bytes());
        hash.finalize().into()
    }

    pub(crate) async fn connect(config: &Config, server: Server) -> Result<Session> {
        config.validate()?;
        let client = reqwest::Client::builder()
            .connect_timeout(config.connect_duration())
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let mut transport_config = StreamableHttpClientTransportConfig::with_uri(format!(
            "{}/mcp/{server}",
            config.eclipse_url.trim_end_matches('/')
        ))
        .max_concurrent_requests(1);
        if let Some(token) = &config.bearer_token {
            transport_config = transport_config.auth_header(token);
        }
        // Never replay calls after an expired session: writes may already have executed.
        transport_config.reinit_on_expired_session = false;
        transport_config.max_sse_event_size = crate::ipc::MAX_FRAME;
        let transport = StreamableHttpClientTransport::with_client(client, transport_config);
        tokio::time::timeout(config.connect_duration(), ().serve(transport))
            .await
            .context("MCP initialization timed out")?
            .context("MCP initialization failed")
    }

    pub async fn call(&self, config: &Config, call: &Call) -> Response {
        let op = match find(&call.operation) {
            Ok(op) => op,
            Err(_) => return Response::error("invalid_operation", "Unknown operation"),
        };
        if let Err(e) = config
            .validate()
            .and_then(|()| op.validate(&call.arguments))
        {
            return Response::error("invalid_request", e.to_string());
        }
        let mut lease = match self
            .sessions
            .reserve(Self::session_key(config, op.server), op.server)
        {
            Ok(lease) => lease,
            Err(response) => return response,
        };
        // Waiting for a session is bounded separately; the operation gets its complete budget after acquiring it.
        let mut session = match lease.lock(config.operation_duration()).await {
            Ok(guard) => guard,
            Err(_) => {
                return Response::error("queue_timeout", "Timed out waiting for the MCP session");
            }
        };
        if session.is_none() {
            match Self::connect(config, op.server).await {
                Ok(connected) => *session = Some(connected),
                Err(e) => {
                    self.sessions.connection_failed();
                    return Response::error("connection_failed", config.redact(format!("{e:#}")));
                }
            }
        }
        let arguments = match op.wire_arguments(&call.arguments) {
            Ok(arguments) => arguments,
            Err(_) => {
                return Response::error(
                    "invalid_arguments",
                    "Cannot serialize operation arguments",
                );
            }
        };
        let Some(active) = session.as_ref() else {
            return Response::error("connection_failed", "MCP session unavailable");
        };
        let outcome = if let Some(condition) = op.wait_for {
            crate::wait::until(
                condition,
                std::time::Duration::from_secs(
                    call.arguments
                        .get("timeout")
                        .and_then(Value::as_u64)
                        .unwrap_or(config.operation_timeout),
                ),
                std::time::Duration::from_millis(
                    call.arguments
                        .get("pollInterval")
                        .and_then(Value::as_u64)
                        .unwrap_or(250),
                ),
                || Self::invoke(active, config, op, &arguments),
            )
            .await
        } else {
            Self::invoke(active, config, op, &arguments).await
        };
        if outcome.error.as_ref().is_some_and(|error| {
            matches!(
                error.code.as_str(),
                "mcp_failed" | "operation_timeout" | "wait_timeout"
            )
        }) && let Some(old) = session.take()
        {
            close_session(old).await;
        }
        outcome
    }

    async fn invoke(
        session: &Session,
        config: &Config,
        op: &crate::operations::Operation,
        arguments: &serde_json::Map<String, Value>,
    ) -> Response {
        let params = CallToolRequestParams::new(op.tool.clone()).with_arguments(arguments.clone());
        // call_tool_once deliberately avoids automatic input-required retries.
        let outcome = match tokio::time::timeout(
            std::time::Duration::from_secs(
                op.operation_timeout(arguments, config.operation_timeout),
            ),
            session.call_tool_once(params),
        )
        .await
        {
            Ok(outcome) => outcome,
            Err(_) => {
                return Response::error(
                    "operation_timeout",
                    "MCP operation timed out; execution may have occurred and was not retried",
                );
            }
        };
        match outcome {
            Ok(CallToolResponse::Complete(result)) => {
                let value = match serde_json::to_value(result) {
                    Ok(v) => v,
                    Err(_) => {
                        return Response::error(
                            "serialization_failed",
                            "Cannot encode MCP response",
                        );
                    }
                };
                if value.get("isError").and_then(Value::as_bool) == Some(true) {
                    let mut response =
                        Response::error("mcp_tool_error", "Eclipse reported a tool error");
                    response.error.as_mut().expect("error").details = Some(value);
                    response
                } else {
                    Response::success(value)
                }
            }
            Ok(other) => {
                let mut response = Response::error(
                    "unsupported_mcp_result",
                    "Eclipse requested additional input or an asynchronous task; this CLI does not replay the call",
                );
                response.error.as_mut().expect("error").details = match other {
                    CallToolResponse::InputRequired(value) => serde_json::to_value(value).ok(),
                    CallToolResponse::Task(value) => serde_json::to_value(value).ok(),
                    _ => None,
                };
                response
            }
            Err(e) => Response::error(
                "mcp_failed",
                config.redact(format!(
                    "MCP call failed; execution may have occurred and was not retried: {e}"
                )),
            ),
        }
    }
    pub async fn doctor(&self, config: &Config) -> Response {
        if let Err(e) = config.validate() {
            return Response::error("invalid_config", e.to_string());
        }
        let server = Server::EclipseIde;
        let mut lease = match self
            .sessions
            .reserve(Self::session_key(config, server), server)
        {
            Ok(lease) => lease,
            Err(response) => return response,
        };
        let mut session = match lease.lock(config.operation_duration()).await {
            Ok(guard) => guard,
            Err(_) => return Response::error("queue_timeout", "MCP session is busy"),
        };
        if session.is_none() {
            match Self::connect(config, Server::EclipseIde).await {
                Ok(connected) => *session = Some(connected),
                Err(e) => {
                    self.sessions.connection_failed();
                    return Response::error("connection_failed", config.redact(format!("{e:#}. Check Eclipse, its HTTP bind address, port, token and firewall. WSL NAT requires the Windows host IP; mirrored networking can use localhost.")));
                }
            }
        }
        let Some(active) = session.as_ref() else {
            return Response::error("connection_failed", "MCP session unavailable");
        };
        match tokio::time::timeout(config.operation_duration(), active.list_all_tools()).await {
            Ok(Ok(tools)) => Response::success(
                json!({"configuration":"ok", "daemon":"ok", "mcp":"ok", "eclipse_url":config.eclipse_url, "authentication_configured":config.bearer_token.is_some(), "tools":tools.len(), "wsl":crate::paths::is_wsl()}),
            ),
            _ => {
                if let Some(old) = session.take() {
                    close_session(old).await;
                }
                Response::error(
                    "health_check_failed",
                    "MCP tools/list failed; check the Eclipse plugin",
                )
            }
        }
    }

    pub async fn close(&self) {
        self.sessions.close().await;
    }
}
