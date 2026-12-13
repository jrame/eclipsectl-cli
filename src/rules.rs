//! Per-tool validation and CLI normalization rules, dispatched from
//! `Operation::validate` and `Operation::call`.

use crate::operations::{Operation, Server};
use anyhow::{Context, Result, bail};
use clap::ArgMatches;
use serde_json::{Map, Value};

type Args = Map<String, Value>;

/// Tool-specific validation applied after generic type/range/choice checks.
pub fn validate(op: &Operation, args: &Args) -> Result<()> {
    match op.tool.as_str() {
        "buildProjects" => validate_build_projects(args)?,
        "updateLaunchEnvironment" => validate_launch_environment(args)?,
        "refactorExtractMethod" => validate_extract_method(args)?,
        "removeLines" => validate_remove_lines(args)?,
        _ => {}
    }
    if op.server == Server::EclipseRefactor && op.args.iter().any(|arg| arg.key == "offset") {
        validate_selection(args)?;
    }
    match op.tool.as_str() {
        "refactorRenameVariable" => validate_rename_variable(args)?,
        "refactorChangeSignature" => validate_change_signature(args)?,
        "refactorInlineMethod" => validate_inline_method(args)?,
        _ => {}
    }
    Ok(())
}

/// CLI-only rewrites applied to the collected arguments before final validation.
pub fn normalize_call(op: &Operation, matches: &ArgMatches, arguments: &mut Args) -> Result<()> {
    match op.command.as_str() {
        "refactor rename-variable" => rewrite_rename_variable_offset(arguments),
        "launch env" => apply_clear_replace(matches, arguments)?,
        _ => {}
    }
    join_refresh_paths(arguments)
}

pub fn validate_build_projects(args: &Args) -> Result<()> {
    if let Some(names) = args.get("projectNames").and_then(Value::as_array)
        && (names.is_empty()
            || names.iter().any(|name| {
                name.as_str()
                    .is_none_or(|name| name.trim().is_empty() || name.contains(','))
            }))
    {
        bail!("Project names must be nonblank and cannot contain commas; repeat --project");
    }
    Ok(())
}

pub fn validate_launch_environment(args: &Args) -> Result<()> {
    if args.get("updateMode").and_then(Value::as_str) == Some("replace")
        && args.contains_key("removeVariables")
    {
        bail!("--remove cannot be combined with replace mode");
    }
    Ok(())
}

pub fn validate_extract_method(args: &Args) -> Result<()> {
    if args.get("startLine").and_then(Value::as_u64) > args.get("endLine").and_then(Value::as_u64) {
        bail!("start-line must not exceed end-line");
    }
    Ok(())
}

fn validate_remove_lines(args: &Args) -> Result<()> {
    let lines = args["lines"].as_str().context("Expected line ranges")?;
    for line in lines.split(',').flat_map(|range| range.splitn(2, '-')) {
        if !line.trim().parse::<i32>().is_ok_and(|number| number > 0) {
            bail!("Line ranges must use 1-based line numbers");
        }
    }
    Ok(())
}

/// Offset/length selections must fit a Java int.
pub fn validate_selection(args: &Args) -> Result<()> {
    for key in ["offset", "length"] {
        if let Some(value) = args.get(key).and_then(Value::as_u64)
            && (value > i32::MAX as u64 || (key == "length" && value == 0))
        {
            bail!("{key} must fit a Java int; length must be positive");
        }
    }
    if let (Some(offset), Some(length)) = (
        args.get("offset").and_then(Value::as_u64),
        args.get("length").and_then(Value::as_u64),
    ) && offset + length > i32::MAX as u64
    {
        bail!("Selection end must fit a Java int");
    }
    Ok(())
}

fn reject_blank(args: &Args, keys: &[&str]) -> Result<()> {
    for key in keys {
        if args
            .get(*key)
            .and_then(Value::as_str)
            .is_some_and(|s| s.trim().is_empty())
        {
            bail!("{key} must not be empty");
        }
    }
    Ok(())
}

pub fn validate_rename_variable(args: &Args) -> Result<()> {
    if args.contains_key("offset") {
        if ["oldName", "lineNumber", "methodName"]
            .iter()
            .any(|key| args.contains_key(*key))
        {
            bail!("--offset cannot be combined with an old name, --line or --method");
        }
    } else {
        if !args
            .get("oldName")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
        {
            bail!("Supply an old name with --line/--method, or use --offset");
        }
        if !args.contains_key("lineNumber") && !args.contains_key("methodName") {
            bail!("Select the variable with --line and/or --method, or use --offset");
        }
    }
    reject_blank(args, &["newName", "methodName"])
}

pub fn validate_change_signature(args: &Args) -> Result<()> {
    if !["newName", "returnType", "visibility", "parameters"]
        .iter()
        .any(|key| args.contains_key(*key))
    {
        bail!("Specify --name, --return-type, --visibility or --parameters");
    }
    reject_blank(args, &["newName", "returnType"])?;
    if let Some(parameters) = args.get("parameters").and_then(Value::as_str) {
        validate_parameters(parameters)?;
    }
    Ok(())
}

pub fn validate_inline_method(args: &Args) -> Result<()> {
    if args.get("deleteSource").and_then(Value::as_bool) == Some(true)
        && args.get("inlineAll").and_then(Value::as_bool) != Some(true)
    {
        bail!("--delete-source true requires --all true");
    }
    Ok(())
}

pub fn validate_parameters(input: &str) -> Result<()> {
    let value: Value = serde_json::from_str(input).context("parameters must be a JSON array")?;
    let parameters = value
        .as_array()
        .context("parameters must be a JSON array")?;
    let mut indices = std::collections::HashSet::new();
    for parameter in parameters {
        let fields = parameter
            .as_object()
            .context("Each parameter must be an object")?;
        if fields
            .keys()
            .any(|key| !["oldIndex", "name", "type", "defaultValue"].contains(&key.as_str()))
        {
            bail!("Unknown parameter field");
        }
        let index = fields
            .get("oldIndex")
            .and_then(Value::as_i64)
            .filter(|index| (-1..=i32::MAX as i64).contains(index))
            .context("Each parameter needs an oldIndex (-1 for a new parameter)")?;
        if index >= 0 && !indices.insert(index) {
            bail!("Duplicate parameter oldIndex");
        }
        for key in ["name", "type"] {
            if !fields
                .get(key)
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
            {
                bail!("Each parameter needs a nonempty {key}");
            }
        }
        if let Some(default) = fields.get("defaultValue")
            && !default.is_string()
        {
            bail!("defaultValue must be a Java expression string");
        }
        if index == -1
            && !fields
                .get("defaultValue")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
        {
            bail!("New parameters need a defaultValue Java expression for existing callers");
        }
    }
    Ok(())
}

/// Preserve the original `<file> <offset> <name>` syntax while accepting
/// `<file-or-class> <old-name> <name> --line/--method` and `<file> <name> --offset`.
pub fn rewrite_rename_variable_offset(arguments: &mut Args) {
    if !["offset", "lineNumber", "methodName"]
        .iter()
        .any(|key| arguments.contains_key(*key))
        && let Some(offset) = arguments
            .get("oldName")
            .and_then(Value::as_str)
            .and_then(|value| value.parse::<u64>().ok())
    {
        arguments.remove("oldName");
        arguments.insert("offset".into(), Value::from(offset));
    }
}

/// `--clear` empties the variable map and `--replace` selects replace mode.
pub fn apply_clear_replace(matches: &ArgMatches, arguments: &mut Args) -> Result<()> {
    if matches.get_flag("replace") {
        arguments.insert("updateMode".into(), Value::from("replace"));
    }
    if matches.get_flag("clear") {
        if arguments.get("updateMode").and_then(Value::as_str) != Some("replace") {
            bail!("--clear requires --replace or --mode replace");
        }
        arguments.insert("variables".into(), Value::Object(Map::new()));
    }
    Ok(())
}

/// The Eclipse refresh API accepts comma-separated paths, not a JSON array.
pub fn join_refresh_paths(arguments: &mut Args) -> Result<()> {
    for key in ["path", "paths"] {
        if let Some(Value::Array(paths)) = arguments.get(key) {
            let mut output = Vec::new();
            for path in paths {
                let path = path.as_str().context("Expected path")?;
                if path.contains(',') {
                    bail!("The Eclipse refresh API cannot represent paths containing commas");
                }
                output.push(path.to_owned());
            }
            arguments.insert(key.into(), Value::from(output.join(",")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(value: Value) -> Args {
        value.as_object().unwrap().clone()
    }

    fn err(result: Result<()>) -> String {
        result.unwrap_err().to_string()
    }

    #[test]
    fn build_projects_names() {
        assert!(validate_build_projects(&map(json!({"projectNames": ["a"]}))).is_ok());
        assert!(validate_build_projects(&map(json!({}))).is_ok());
        for bad in [json!([]), json!([" "]), json!(["a,b"])] {
            let result = validate_build_projects(&map(json!({"projectNames": bad})));
            assert!(err(result).contains("nonblank"));
        }
    }

    #[test]
    fn launch_environment_replace_conflicts_with_remove() {
        let replace = json!({"updateMode": "replace", "removeVariables": []});
        assert_eq!(
            err(validate_launch_environment(&map(replace))),
            "--remove cannot be combined with replace mode"
        );
        assert!(validate_launch_environment(&map(json!({"removeVariables": ["A"]}))).is_ok());
    }

    #[test]
    fn extract_method_line_order() {
        assert!(validate_extract_method(&map(json!({"startLine": 3, "endLine": 3}))).is_ok());
        assert!(validate_extract_method(&map(json!({"startLine": 4, "endLine": 3}))).is_err());
    }

    #[test]
    fn selection_fits_java_int() {
        assert!(validate_selection(&map(json!({"offset": 0, "length": 1}))).is_ok());
        assert!(validate_selection(&map(json!({"offset": 2147483648u64}))).is_err());
        assert!(validate_selection(&map(json!({"offset": 1, "length": 0}))).is_err());
        let end = map(json!({"offset": 2147483647u64, "length": 1}));
        assert_eq!(
            err(validate_selection(&end)),
            "Selection end must fit a Java int"
        );
    }

    #[test]
    fn rename_variable_selection_modes() {
        let ok = |v: Value| validate_rename_variable(&map(v)).is_ok();
        assert!(ok(json!({"offset": 4, "newName": "x"})));
        assert!(!ok(json!({"offset": 4, "lineNumber": 2, "newName": "x"})));
        assert!(!ok(json!({"oldName": "a", "newName": "x"})));
        assert!(ok(json!({"oldName": "a", "lineNumber": 1, "newName": "x"})));
        let blank = map(json!({"oldName": "a", "methodName": "m", "newName": " "}));
        assert_eq!(
            err(validate_rename_variable(&blank)),
            "newName must not be empty"
        );
    }

    #[test]
    fn rename_variable_numeric_old_name_becomes_offset() {
        let mut args = map(json!({"oldName": "12", "newName": "x"}));
        rewrite_rename_variable_offset(&mut args);
        assert_eq!(args.get("offset"), Some(&json!(12)));
        assert!(!args.contains_key("oldName"));
        let mut args = map(json!({"oldName": "12", "lineNumber": 3}));
        rewrite_rename_variable_offset(&mut args);
        assert!(args.contains_key("oldName"));
    }

    #[test]
    fn change_signature_rules() {
        assert!(validate_change_signature(&map(json!({}))).is_err());
        assert!(validate_change_signature(&map(json!({"returnType": " "}))).is_err());
        let ok = r#"[{"oldIndex":-1,"name":"a","type":"int","defaultValue":"0"},{"oldIndex":0,"name":"b","type":"int"}]"#;
        assert!(validate_change_signature(&map(json!({"parameters": ok}))).is_ok());
        let dup =
            r#"[{"oldIndex":0,"name":"a","type":"int"},{"oldIndex":0,"name":"b","type":"int"}]"#;
        assert_eq!(
            err(validate_parameters(dup)),
            "Duplicate parameter oldIndex"
        );
        let new = r#"[{"oldIndex":-1,"name":"a","type":"int"}]"#;
        assert!(err(validate_parameters(new)).starts_with("New parameters need"));
        assert!(validate_parameters(r#"[{"oldIndex":0,"name":"a","type":"int","x":1}]"#).is_err());
        assert!(validate_parameters("{}").is_err());
    }

    #[test]
    fn inline_method_delete_requires_all() {
        let ok = |v: Value| validate_inline_method(&map(v)).is_ok();
        assert!(!ok(json!({"deleteSource": true})));
        assert!(!ok(json!({"deleteSource": true, "inlineAll": false})));
        assert!(ok(json!({"deleteSource": true, "inlineAll": true})));
        assert!(ok(json!({"deleteSource": false})));
    }

    #[test]
    fn refresh_paths_are_joined() {
        let mut args = map(json!({"paths": ["a", "b"]}));
        join_refresh_paths(&mut args).unwrap();
        assert_eq!(args.get("paths"), Some(&json!("a,b")));
        let mut args = map(json!({"path": ["a,b"]}));
        assert!(join_refresh_paths(&mut args).is_err());
        let mut args = map(json!({"path": "a"}));
        join_refresh_paths(&mut args).unwrap();
        assert_eq!(args.get("path"), Some(&json!("a")));
    }

    #[test]
    fn clear_requires_replace() {
        let command = clap::Command::new("t")
            .arg(
                clap::Arg::new("clear")
                    .long("clear")
                    .action(clap::ArgAction::SetTrue),
            )
            .arg(
                clap::Arg::new("replace")
                    .long("replace")
                    .action(clap::ArgAction::SetTrue),
            );
        let m = command.clone().get_matches_from(["t", "--clear"]);
        assert!(apply_clear_replace(&m, &mut Args::new()).is_err());
        let m = command
            .clone()
            .get_matches_from(["t", "--clear", "--replace"]);
        let mut args = Args::new();
        apply_clear_replace(&m, &mut args).unwrap();
        assert_eq!(args.get("variables"), Some(&json!({})));
        assert_eq!(args.get("updateMode"), Some(&json!("replace")));
        let m = command.get_matches_from(["t"]);
        let mut args = Args::new();
        apply_clear_replace(&m, &mut args).unwrap();
        assert!(args.is_empty());
    }

    #[test]
    fn remove_lines_requires_positive_range_endpoints() {
        assert!(validate_remove_lines(&map(json!({"lines": "1-5, 65, 100-105"}))).is_ok());
        for invalid in ["0", "0-5", "1-0", "1, 0"] {
            assert!(validate_remove_lines(&map(json!({"lines": invalid}))).is_err());
        }
    }
}
