use crate::{
    config::Config,
    ipc::Response,
    mcp::{Pool, Session},
    operations::{Operation, Server, ValueType, inventory},
};
use rmcp::{
    model::{PaginatedRequestParams, Tool},
    service::ServiceError,
    transport::streamable_http_client::StreamableHttpError,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use tokio::{task::JoinSet, time::Instant};

const CONNECT_LIMIT: u64 = 5;
const LIST_LIMIT: u64 = 10;
const MAX_PAGES: usize = 64;
const CANCEL_TIMEOUT: Duration = Duration::from_secs(2);

pub fn client_timeout(config: &Config) -> Duration {
    Duration::from_secs(config.connect_timeout.min(CONNECT_LIMIT))
        + Duration::from_secs(config.operation_timeout.min(LIST_LIMIT))
        + CANCEL_TIMEOUT
        + Duration::from_secs(10)
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Compatible,
    Incompatible,
    Indeterminate,
    Unreachable,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Self::Compatible => "compatible",
            Self::Incompatible => "incompatible",
            Self::Indeterminate => "indeterminate",
            Self::Unreachable => "unreachable",
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Report {
    servers: Vec<ServerReport>,
}

#[derive(Serialize, Deserialize)]
struct ServerReport {
    server: String,
    status: Status,
    pages: usize,
    complete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    listing_problem: Option<String>,
    commands: Vec<CommandReport>,
}

#[derive(Serialize, Deserialize)]
struct CommandReport {
    command: String,
    tool: String,
    status: Status,
    issues: Vec<Issue>,
}

#[derive(Serialize, Deserialize)]
struct Issue {
    status: Status,
    code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    parameter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_type: Option<String>,
}

impl Issue {
    fn new(status: Status, code: &str, parameter: Option<&str>) -> Self {
        Self {
            status,
            code: code.into(),
            parameter: parameter.map(str::to_owned),
            expected_type: None,
        }
    }
}

/// Compare the compiled CLI registry with read-only MCP tool catalogs.
pub async fn check(config: &Config) -> Response {
    if let Err(error) = config.validate() {
        return Response::error("invalid_config", error.to_string());
    }

    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for op in inventory() {
        groups.entry(op.server).or_default().push(op);
    }
    let mut tasks = JoinSet::new();
    let mut pending = BTreeMap::new();
    for (server, commands) in groups {
        let config = Config {
            connect_timeout: config.connect_timeout.min(CONNECT_LIMIT),
            operation_timeout: config.operation_timeout.min(LIST_LIMIT),
            ..config.clone()
        };
        let task = tasks.spawn(async move { probe(&config, server, &commands).await });
        pending.insert(task.id(), server);
    }
    let mut reports = BTreeMap::new();
    while let Some(outcome) = tasks.join_next_with_id().await {
        match outcome {
            Ok((id, report)) => {
                let server = pending.remove(&id).expect("known server task");
                reports.insert(server, report);
            }
            Err(error) => {
                let server = pending.remove(&error.id()).expect("known server task");
                reports.insert(
                    server,
                    Catalog::default().report(
                        server,
                        inventory().iter().filter(|op| op.server == server),
                        Some((Status::Indeterminate, "probe_failed")),
                    ),
                );
            }
        }
    }
    let report = Report {
        servers: reports.into_values().collect(),
    };
    let failed = report
        .servers
        .iter()
        .any(|server| server.status != Status::Compatible);
    let value = json!(report);
    if failed {
        let mut response = Response::error(
            "compatibility_check_failed",
            "The active plugin could not be verified as compatible",
        );
        response.error.as_mut().expect("error response").details = Some(value);
        response
    } else {
        Response::success(value)
    }
}

async fn probe(config: &Config, server: Server, commands: &[&Operation]) -> ServerReport {
    let mut catalog = Catalog::default();
    let failure = match Pool::connect(config, server).await {
        Ok(session) => {
            let failure = catalog.list(config, &session, commands).await;
            let _ = tokio::time::timeout(CANCEL_TIMEOUT, session.cancel()).await;
            failure
        }
        Err(error) => Some((
            Status::Unreachable,
            if error
                .downcast_ref::<tokio::time::error::Elapsed>()
                .is_some()
            {
                "initialize_timeout"
            } else {
                "initialize_failed"
            },
        )),
    };
    catalog.report(server, commands.iter().copied(), failure)
}

#[derive(Default)]
struct Catalog {
    pages: usize,
    issues: BTreeMap<String, Vec<Issue>>,
}

impl Catalog {
    async fn list(
        &mut self,
        config: &Config,
        session: &Session,
        commands: &[&Operation],
    ) -> Option<(Status, &'static str)> {
        let deadline = Instant::now() + config.operation_duration();
        let mut cursor = None;
        let mut seen = BTreeSet::new();
        for _ in 0..MAX_PAGES {
            let params = cursor
                .take()
                .map(|value| PaginatedRequestParams::default().with_cursor(Some(value)));
            let page = match tokio::time::timeout_at(deadline, session.list_tools(params)).await {
                Ok(Ok(page)) => page,
                Ok(Err(ServiceError::McpError(_) | ServiceError::UnexpectedResponse)) => {
                    return Some((Status::Indeterminate, "list_invalid_response"));
                }
                Ok(Err(ServiceError::TransportSend(error)))
                    if matches!(
                        error
                            .error
                            .downcast_ref::<StreamableHttpError<reqwest::Error>>(),
                        Some(
                            StreamableHttpError::Deserialize(_)
                                | StreamableHttpError::UnexpectedContentType(_)
                                | StreamableHttpError::UnexpectedServerResponse(_)
                                | StreamableHttpError::ResponseBodyTooLarge { .. }
                        )
                    ) =>
                {
                    return Some((Status::Indeterminate, "list_invalid_response"));
                }
                Ok(Err(ServiceError::Timeout { .. })) | Err(_) => {
                    return Some((Status::Unreachable, "list_timeout"));
                }
                Ok(Err(_)) => return Some((Status::Unreachable, "list_failed")),
            };
            self.pages += 1;
            for tool in page.tools {
                for op in commands.iter().filter(|op| op.tool == tool.name) {
                    self.issues
                        .entry(op.command.clone())
                        .and_modify(|issues| {
                            *issues =
                                vec![Issue::new(Status::Indeterminate, "duplicate_tool", None)];
                        })
                        .or_insert_with(|| compare(config, op, &tool));
                }
            }
            let next = page.next_cursor?;
            if !seen.insert(next.clone()) {
                return Some((Status::Indeterminate, "repeated_cursor"));
            }
            cursor = Some(next);
        }
        Some((Status::Indeterminate, "page_limit"))
    }

    fn report<'a>(
        mut self,
        server: Server,
        ops: impl Iterator<Item = &'a Operation>,
        failure: Option<(Status, &'static str)>,
    ) -> ServerReport {
        let mut commands: Vec<_> = ops
            .map(|op| {
                let (status, issues) = match (self.issues.remove(&op.command), failure) {
                    (Some(issues), _) => (issue_status(&issues), issues),
                    (None, Some((status, _))) => (status, Vec::new()),
                    (None, None) => (
                        Status::Incompatible,
                        vec![Issue::new(Status::Incompatible, "missing_tool", None)],
                    ),
                };
                CommandReport {
                    command: op.command.clone(),
                    tool: op.tool.clone(),
                    status,
                    issues,
                }
            })
            .collect();
        commands.sort_unstable_by(|a, b| a.command.cmp(&b.command));
        let status = failure.map(|(status, _)| status).unwrap_or_else(|| {
            if commands
                .iter()
                .any(|command| command.status == Status::Incompatible)
            {
                Status::Incompatible
            } else if commands
                .iter()
                .any(|command| command.status == Status::Indeterminate)
            {
                Status::Indeterminate
            } else {
                Status::Compatible
            }
        });
        ServerReport {
            server: server.as_str().into(),
            status,
            pages: self.pages,
            complete: failure.is_none(),
            listing_problem: failure.map(|(_, code)| code.into()),
            commands,
        }
    }
}

fn issue_status(issues: &[Issue]) -> Status {
    if issues
        .iter()
        .any(|issue| issue.status == Status::Incompatible)
    {
        Status::Incompatible
    } else if issues.is_empty() {
        Status::Compatible
    } else {
        Status::Indeterminate
    }
}

fn compare(config: &Config, op: &Operation, tool: &Tool) -> Vec<Issue> {
    let schema = &tool.input_schema;
    let mut issues = Vec::new();
    let complex = [
        "$ref",
        "$dynamicRef",
        "anyOf",
        "allOf",
        "oneOf",
        "if",
        "not",
        "dependentRequired",
        "dependentSchemas",
        "dependencies",
    ]
    .into_iter()
    .any(|key| schema.contains_key(key));
    let properties = schema.get("properties").and_then(Value::as_object);
    let required = match schema.get("required") {
        None => Some(BTreeSet::new()),
        Some(value) => value
            .as_array()
            .and_then(|entries| entries.iter().map(Value::as_str).collect()),
    };
    let invalid_properties = properties.is_none() && schema.contains_key("properties");
    let object_type = schema
        .get("type")
        .map(|value| type_match(value, ValueType::StringMap));
    if complex
        || required.is_none()
        || invalid_properties
        || object_type != Some(TypeMatch::Accepts)
    {
        issues.push(Issue::new(
            Status::Indeterminate,
            "unknown_input_schema",
            None,
        ));
    }

    let args: BTreeMap<_, _> = op
        .args
        .iter()
        .filter(|arg| !arg.local)
        .map(|arg| (arg.key.as_str(), arg))
        .collect();
    for (key, arg) in &args {
        let expected = arg.wire_type();
        let mut issue = match properties.and_then(|properties| properties.get(*key)) {
            None if complex || invalid_properties => continue,
            None => Issue::new(Status::Incompatible, "missing_parameter", Some(key)),
            Some(property) => match schema_match(property, expected) {
                TypeMatch::Accepts => continue,
                TypeMatch::Rejects => {
                    Issue::new(Status::Incompatible, "parameter_type_mismatch", Some(key))
                }
                TypeMatch::Unknown => {
                    Issue::new(Status::Indeterminate, "unknown_parameter_type", Some(key))
                }
            },
        };
        issue.expected_type = Some(expected.json_type().into());
        issues.push(issue);
    }

    if let Some(required) = required {
        for key in required.iter().take(128) {
            if !args.get(key).is_some_and(|arg| arg.always_sent_by_cli()) {
                let safe_key = config.redact(key);
                let safe_key: String = safe_key
                    .chars()
                    .take(120)
                    .flat_map(char::escape_debug)
                    .collect();
                issues.push(Issue::new(
                    Status::Incompatible,
                    "plugin_requires_parameter",
                    Some(&safe_key),
                ));
            }
        }
        if required.len() > 128 {
            issues.push(Issue::new(
                Status::Indeterminate,
                "required_list_limit",
                None,
            ));
        }
        if !complex {
            for (key, arg) in args {
                if (arg.required || arg.stdin) && !required.contains(key) {
                    issues.push(Issue::new(
                        Status::Incompatible,
                        "plugin_parameter_is_optional",
                        Some(key),
                    ));
                }
            }
        }
    }
    issues
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TypeMatch {
    Accepts,
    Rejects,
    Unknown,
}

impl TypeMatch {
    fn and(self, other: Self) -> Self {
        use TypeMatch::*;
        match (self, other) {
            (Rejects, _) | (_, Rejects) => Rejects,
            (Accepts, Accepts) => Accepts,
            _ => Unknown,
        }
    }
}

fn type_match(value: &Value, expected: ValueType) -> TypeMatch {
    use TypeMatch::*;
    match value {
        Value::String(kind) => match kind.as_str() {
            "string" | "integer" | "number" | "boolean" | "array" | "object" | "null" => {
                if kind == expected.json_type()
                    || (kind == "number" && matches!(expected, ValueType::Integer))
                {
                    Accepts
                } else {
                    Rejects
                }
            }
            _ => Unknown,
        },
        Value::Array(types) if !types.is_empty() && types.iter().all(Value::is_string) => {
            union(types.iter().map(|value| type_match(value, expected)), false)
        }
        _ => Unknown,
    }
}

fn union(matches: impl Iterator<Item = TypeMatch>, exclusive: bool) -> TypeMatch {
    use TypeMatch::*;
    let (mut accepted, mut unknown) = (0, false);
    for outcome in matches {
        match outcome {
            Accepts => accepted += 1,
            Unknown => unknown = true,
            Rejects => {}
        }
    }
    match (accepted, unknown, exclusive) {
        (0, false, _) => Rejects,
        (1, false, _) | (1.., _, false) => Accepts,
        // We compare types only, so two branches of the same type may still be disjoint.
        _ => Unknown,
    }
}

fn schema_match(schema: &Value, expected: ValueType) -> TypeMatch {
    use TypeMatch::*;
    let object = match schema {
        Value::Bool(true) => return Accepts,
        Value::Bool(false) => return Rejects,
        Value::Object(object) => object,
        _ => return Unknown,
    };
    let mut result = object.get("type").map(|value| type_match(value, expected));
    for keyword in ["allOf", "anyOf", "oneOf"] {
        if let Some(value) = object.get(keyword) {
            let matched = match value.as_array().filter(|values| !values.is_empty()) {
                Some(values) => {
                    let branches = values.iter().map(|branch| schema_match(branch, expected));
                    if keyword == "allOf" {
                        branches.fold(Accepts, TypeMatch::and)
                    } else {
                        union(branches, keyword == "oneOf")
                    }
                }
                None => Unknown,
            };
            result = Some(result.map_or(matched, |base| base.and(matched)));
        }
    }
    let mut result = result.unwrap_or(Unknown);
    if ["$ref", "$dynamicRef", "if", "not"]
        .into_iter()
        .any(|key| object.contains_key(key))
    {
        result = result.and(Unknown);
    }
    if matches!(expected, ValueType::StringArray)
        && let Some(items) = object.get("items")
    {
        result = result.and(schema_match(items, ValueType::String));
    }
    if matches!(expected, ValueType::StringMap)
        && let Some(items) = object.get("additionalProperties")
    {
        result = result.and(schema_match(items, ValueType::String));
    }
    result
}

/// Print the structured IPC diagnostic. Returns false for failures before reporting began.
pub fn print(response: &Response, verbose: bool) -> bool {
    let report = response
        .result
        .as_ref()
        .or_else(|| response.error.as_ref()?.details.as_ref())
        .and_then(|value| Report::deserialize(value).ok());
    let Some(report) = report else {
        return false;
    };
    use std::io::{self, Write};
    let mut output: Box<dyn Write> = if response.ok {
        Box::new(io::stdout().lock())
    } else {
        Box::new(io::stderr().lock())
    };
    for server in report.servers {
        let _ = writeln!(output, "{}: {}", server.server, server.status.label());
        if let Some(problem) = server.listing_problem {
            let _ = writeln!(output, "  Catalog: {problem}");
        }
        if verbose {
            let _ = writeln!(
                output,
                "  Listed {} page(s) for {} registered command(s)",
                server.pages,
                server.commands.len()
            );
        }
        for command in server.commands {
            if !verbose && command.status == Status::Compatible {
                continue;
            }
            let _ = writeln!(
                output,
                "  {} ({}): {}",
                command.command,
                command.tool,
                command.status.label()
            );
            for issue in command.issues {
                let parameter = issue
                    .parameter
                    .map(|key| format!(" [{key}]"))
                    .unwrap_or_default();
                let expected = issue
                    .expected_type
                    .map(|value| format!(" (CLI sends {value})"))
                    .unwrap_or_default();
                let _ = writeln!(
                    output,
                    "    {}: {}{parameter}{expected}",
                    issue.status.label(),
                    issue.code
                );
            }
        }
    }
    true
}
