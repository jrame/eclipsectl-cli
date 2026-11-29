use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

const BIN: &str = env!("CARGO_BIN_EXE_eclipsectl");

fn install(directory: &Path, target: &str) -> Output {
    Command::new(BIN)
        .args(["agent", "install", target, "--json", "--project-dir"])
        .arg(directory)
        .env("ECLIPSE_CONNECT_TIMEOUT", "invalid")
        .output()
        .unwrap()
}

#[test]
fn installs_all_clients_and_merges_existing_hooks_once() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let claude = root.join(".claude/settings.json");
    let codex = root.join(".codex/hooks.json");
    let existing = json!({
        "hooks": {
            "PreToolUse": [{"matcher":"Read", "hooks":[{"type":"command", "command":"existing"}]}],
            "Stop": [{"hooks":[{"type":"command", "command":"done"}]}]
        }
    });
    for path in [&claude, &codex] {
        fs::create_dir(path.parent().unwrap()).unwrap();
        fs::write(path, existing.to_string()).unwrap();
    }

    for _ in 0..2 {
        let output = install(root, "all");
        assert!(output.status.success(), "{:?}", output);
        let body: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(body["result"]["files"].as_array().unwrap().len(), 6);
    }

    for directory in [".agents", ".claude", ".opencode"] {
        let skill = root.join(directory).join("skills/eclipsectl/SKILL.md");
        assert_eq!(
            fs::read_to_string(skill).unwrap(),
            include_str!("../.agents/skills/eclipsectl/SKILL.md")
        );
    }
    for path in [claude, codex] {
        let merged: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(merged["hooks"]["Stop"], existing["hooks"]["Stop"]);
        let groups = merged["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0], existing["hooks"]["PreToolUse"][0]);
        assert_eq!(
            groups[1]["hooks"][0]["command"],
            "eclipsectl agent check-hook"
        );
    }
    assert!(root.join(".opencode/plugins/eclipsectl.js").is_file());
}

#[test]
fn rejects_invalid_existing_settings_before_writing() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    fs::create_dir(root.join(".codex")).unwrap();
    let settings = root.join(".codex/hooks.json");
    fs::write(&settings, "{broken").unwrap();

    let output = install(root, "all");
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(fs::read_to_string(settings).unwrap(), "{broken");
    assert!(!root.join(".claude").exists());
    assert!(!root.join(".opencode").exists());

    let output = install(root, "claude");
    assert!(output.status.success(), "{:?}", output);
    assert!(root.join(".claude/skills/eclipsectl/SKILL.md").is_file());
    assert!(!root.join(".agents").exists());
}

#[test]
fn guard_protocol_blocks_direct_secret_reads_and_risky_removals() {
    for (tool, input, expected) in [
        ("Read", json!({"file_path":r"B:\my project\.env.local"}), 2),
        ("Read", json!({"file_path":"README.md"}), 0),
        ("read", json!({"paths":["README.md", ".env"]}), 2),
        ("Bash", json!({"command":"git status && rm -rf ../tmp"}), 2),
        ("Bash", json!({"command":"cat 'my project/.env'"}), 2),
        ("Bash", json!({"command":r#"echo "; cat .env""#}), 0),
        (
            "shell",
            json!({"commands":[r"Remove-Item -Recurse 'B:\'"]}),
            2,
        ),
        ("shell", json!({"commands":["rm -rf build/"]}), 0),
    ] {
        let event = json!({"tool_name":tool, "tool_input":input});
        let mut child = Command::new(BIN)
            .args(["agent", "check-hook"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(event.to_string().as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(expected), "{event}");
        assert!(output.stdout.is_empty());
        assert_eq!(output.stderr.is_empty(), expected == 0, "{event}");
    }
}

/// Known limitations: `agent check-hook` is a heuristic guard against mistakes,
/// not a security boundary. It only inspects direct commands, so these
/// indirect forms are NOT blocked. These assertions document the current
/// behavior; they are not a promise that the bypasses are acceptable.
#[test]
fn guard_known_bypasses_are_not_blocked() {
    for command in [
        "cat <.env",
        "echo $(cat .env)",
        "python -c \"print(open('.env').read())\"",
        "sh -c 'cat .env'",
        "f=.env; cat $f",
    ] {
        let event = json!({"tool_name":"Bash", "tool_input":{"command":command}});
        let mut child = Command::new(BIN)
            .args(["agent", "check-hook"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(event.to_string().as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(0),
            "known limitation changed (bypass now blocked?): {event}"
        );
    }
}
