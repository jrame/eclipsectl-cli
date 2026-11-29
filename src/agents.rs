use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
};

const SKILL: &str = include_str!("../.agents/skills/eclipsectl/SKILL.md");
const OPENCODE: &str = include_str!("agents/opencode.js");
const HOOK_COMMAND: &str = "eclipsectl agent check-hook";

pub fn install(client: &str, project: &Path) -> Result<Vec<PathBuf>> {
    if !project.is_dir() {
        bail!("Project directory does not exist: {}", project.display());
    }

    let mut files = Vec::new();
    for (name, skill_dir, hook_path) in [
        ("claude", ".claude/skills", ".claude/settings.json"),
        (
            "opencode",
            ".opencode/skills",
            ".opencode/plugins/eclipsectl.js",
        ),
        ("codex", ".agents/skills", ".codex/hooks.json"),
    ] {
        if client != name && client != "all" {
            continue;
        }
        let skill = project.join(skill_dir).join("eclipsectl/SKILL.md");
        let settings = project.join(hook_path);
        let hooks = if name == "opencode" {
            OPENCODE.to_owned()
        } else {
            command_hooks(&settings)?
        };
        files.extend([(skill, SKILL.to_owned()), (settings, hooks)]);
    }
    if files.is_empty() {
        bail!("Unknown agent client: {client}");
    }

    // Parse every existing configuration before writing, then publish each skill before its hook.
    for (path, content) in &files {
        write_if_changed(path, content).with_context(|| format!("Writing {}", path.display()))?;
    }
    Ok(files.into_iter().map(|(path, _)| path).collect())
}

fn command_hooks(path: &Path) -> Result<String> {
    let original = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => "{}".to_owned(),
        Err(error) => return Err(error).with_context(|| format!("Reading {}", path.display())),
    };
    // Parsing errors can quote contents from the user's configuration.
    let mut settings: Value = serde_json::from_str(original.trim_start_matches('\u{feff}'))
        .ok()
        .with_context(|| format!("Invalid JSON in {}", path.display()))?;
    let invalid_structure = || {
        format!(
            "Expected a hooks configuration object in {}",
            path.display()
        )
    };
    let groups = settings
        .as_object_mut()
        .with_context(invalid_structure)?
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .with_context(invalid_structure)?
        .entry("PreToolUse")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .with_context(invalid_structure)?;
    let hook = json!({
        "matcher": "^(Bash|PowerShell|Read|mcp__.*__read_(file|text_file|multiple_files))$",
        "hooks": [{"type":"command", "command":HOOK_COMMAND, "timeout":10}]
    });
    if groups.contains(&hook) {
        return Ok(original);
    }
    groups.push(hook);
    Ok(serde_json::to_string_pretty(&settings)? + "\n")
}

fn write_if_changed(path: &Path, content: &str) -> io::Result<()> {
    match fs::read(path) {
        Ok(current) if current == content.as_bytes() => return Ok(()),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let parent = path.parent().expect("installation file has a parent");
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(content.as_bytes())?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub fn run_hook() -> i32 {
    let Ok(event) = serde_json::from_reader::<_, Value>(io::stdin().lock()) else {
        eprintln!("Invalid agent hook input");
        return 1;
    };
    if let Some(reason) = blocked_reason(&event) {
        eprintln!("{reason}");
        return 2;
    }
    0
}

fn blocked_reason(event: &Value) -> Option<&'static str> {
    let input = &event["tool_input"];
    let tool = event["tool_name"].as_str()?.to_ascii_lowercase();
    if tool == "read" || tool.starts_with("mcp__") {
        let paths = ["file_path", "filePath", "path"]
            .iter()
            .filter_map(|key| input[key].as_str());
        if paths.chain(strings(&input["paths"])).any(is_env_file) {
            return Some("Direct reads of .env files are blocked.");
        }
    }
    if matches!(tool.as_str(), "bash" | "powershell" | "shell") {
        let commands = input["command"].as_str().into_iter();
        return commands
            .chain(strings(&input["commands"]))
            .find_map(check_shell_command);
    }
    None
}

fn strings(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn unquote(word: &str) -> &str {
    word.trim_matches(['\'', '"'])
}

fn is_env_file(path: &str) -> bool {
    let name = unquote(path).rsplit(['/', '\\']).next().unwrap_or_default();
    let name = name.to_ascii_lowercase();
    name == ".env" || name.starts_with(".env.")
}

fn risky_delete_path(path: &str) -> bool {
    let path = unquote(path).replace('\\', "/");
    let trimmed = path.trim_end_matches('/');
    path.starts_with('/') && trimmed.is_empty()
        || matches!(trimmed, "." | ".." | "/." | "/*")
        || path.split('/').any(|part| part == "..")
        || matches!(trimmed.as_bytes(), [drive, b':', tail @ ..]
            if drive.is_ascii_alphabetic() && matches!(tail, b"" | b"/." | b"/*"))
}

fn split_unquoted(text: &str, separator: impl Fn(char) -> bool) -> impl Iterator<Item = &str> {
    let mut quote = None;
    text.split(move |character| match quote {
        Some(opening) if character == opening => {
            quote = None;
            false
        }
        Some(_) => false,
        None if matches!(character, '\'' | '"') => {
            quote = Some(character);
            false
        }
        None => separator(character),
    })
}

fn check_shell_command(command: &str) -> Option<&'static str> {
    // Catch common direct commands. This deliberately doesn't interpret shell syntax.
    for statement in split_unquoted(command, |c| matches!(c, ';' | '|' | '&' | '\n')) {
        let mut words =
            split_unquoted(statement, char::is_whitespace).filter(|word| !word.is_empty());
        let Some(program) = words.next() else {
            continue;
        };
        let program = unquote(program)
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default();
        let program = program.to_ascii_lowercase();
        match program.trim_end_matches(".exe") {
            "rm" | "rmdir" | "remove-item" | "ri" | "rd" | "del"
                if words.any(risky_delete_path) =>
            {
                return Some("Deletion targeting a root or parent path is blocked.");
            }
            "cat" | "type" | "get-content" | "gc" | "head" | "tail" | "less" | "more"
                if words.any(is_env_file) =>
            {
                return Some("Direct reads of .env files are blocked.");
            }
            _ => {}
        }
    }
    None
}
