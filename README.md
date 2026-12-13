# eclipsectl

Native Rust command-line control of Eclipse IDE through the **eclipsectl-mcp** plugin. The same code builds `eclipsectl.exe` for Windows and `eclipsectl` for Linux/WSL. No Python, Bash, jq or netcat is required to run the CLI.

The executable contains both the CLI and its automatically started daemon. Windows uses a named pipe restricted to the current user; WSL uses a private Unix socket. Each environment has its own configuration and daemon. The Eclipse plugin continues to speak MCP Streamable HTTP. This project no longer exposes an MCP stdio server.

## Install

Download the Windows x64 ZIP or Linux x64 tar.gz from [Releases](https://github.com/jrame/eclipsectl-cli/releases), verify its SHA-256 checksum, extract it and run the included installer. Source installation requires Rust 1.88 or newer and a native C/C++ build toolchain (MSVC on Windows, a C compiler and CMake on Linux).

```powershell
# Windows: extracted archive or source checkout
.\install.ps1
eclipsectl --help
```

```sh
# WSL: extracted archive or source checkout
sh install.sh
eclipsectl --help
```

Installers use `$HOME/.local/bin` (Windows: `$env:USERPROFILE\.local\bin`). Add it to PATH if needed. They do not edit shell profiles or system settings. `cargo install --locked --path .` is also supported.

On Windows, rerun `install.ps1` to upgrade. It verifies the replacement before
requesting a graceful shutdown of the daemon that owns the installed
executable. Set `ECLIPSECTL_RUNTIME_DIR` to the same runtime used for that
installation if you use a custom runtime. The installer waits up to 30 seconds
by default for the old binary to be released. You can set
`-DrainTimeoutSeconds` for operations that need longer. After a timeout, wait
for the old process to finish and rerun the installer.

For local development builds on Windows, use
`cargo build --locked --target-dir target\dev-next` if a development daemon is
holding the ordinary build output. Source installation builds in
`target\install` or chooses another target if that executable is in use.
See [rebuilding a Windows development binary](DAEMON.md#rebuilding-a-windows-development-binary)
for how to reuse an occupied target directory.

The Windows runtime is linked statically, so a Visual C++ redistributable is not required. A Linux archive suffixed `musl` contains a static executable; it uses the same CLI and installer.

## Configuration

Enable the HTTP MCP server in Eclipse's eclipsectl-mcp preferences and generate a Bearer token. The default URL is `http://localhost:8124`; configure the actual address and port explicitly if different.

Create `.config/eclipsectl-cli/config.toml` in the directory from which you invoke the CLI, or a user configuration:

| Environment | User configuration |
|---|---|
| Windows | `%APPDATA%\eclipsectl-cli\config.toml` |
| WSL/Linux | `$XDG_CONFIG_HOME/eclipsectl-cli/config.toml`, default `~/.config/eclipsectl-cli/config.toml` |

```toml
eclipse_url = "http://localhost:8124"
connect_timeout = 30
operation_timeout = 300
# Prefer ECLIPSE_TOKEN to storing bearer_token here.
```

```powershell
$env:ECLIPSE_TOKEN = "YOUR_TOKEN"
eclipsectl doctor
```

```sh
export ECLIPSE_TOKEN='YOUR_TOKEN'
eclipsectl doctor
```

Use `eclipsectl doctor --compatibility` to compare the CLI registry with the
active plugin's schemas on every registered MCP endpoint. Use `--verbose` for
catalog and command details or `--json` for a structured report. The comparison
requests tool catalogs and does not invoke Eclipse tools.
See the [plugin compatibility and upgrade procedure](docs/VALIDATION.md#plugin-compatibility-and-upgrade)
for the required capabilities and workarounds for older plugins.

Precedence applies **per field**: CLI options, environment, project TOML, user TOML, defaults. Environment variables: `ECLIPSE_URL`, `ECLIPSE_TOKEN`, `ECLIPSE_CONNECT_TIMEOUT`, `ECLIPSE_OPERATION_TIMEOUT`. Timeouts are seconds, from 1 to 86400. Invalid configuration fails explicitly. The daemon's idle shutdown delay (default 300 seconds) is set with `ECLIPSECTL_DAEMON_IDLE_TIMEOUT` (seconds, 1 to 86400); it is read when the daemon starts, so restart the daemon after changing it.

The project file is resolved from the current working directory, including on Windows. If `.config/eclipsectl-cli/config.toml` is absent, `.eclipsectl.toml` in that same directory is accepted as a fallback. When both exist, only the nested file is used. Configuration is reread on every command and sent to the daemon; editing the TOML requires no reload command or daemon restart.

A project URL can use a bearer token from the CLI, environment, or user configuration only when its scheme, normalized host, and effective port match the user-configured URL (or the default `http://localhost:8124` if no user URL is set). To approve a different destination, pass its URL with `--eclipse-url` or set `ECLIPSE_URL`. A URL and token supplied together by the project file also work when no CLI or environment token overrides the project token.

Migrate old JSON explicitly; the destination must not exist:

```sh
eclipsectl config migrate --from .config/eclipsectl-cli/config.json --to .config/eclipsectl-cli/config.toml
```

The old `timeout` becomes `connect_timeout`; operation timeout defaults to 300 seconds. The old `verbose` setting is replaced by the CLI option. The config directory remains named `eclipsectl-cli`; the executable is always `eclipsectl`.

## Commands

```sh
eclipsectl project list
eclipsectl workspace info --json
eclipsectl build maven example clean test
eclipsectl test class com.example.MainTest
eclipsectl editor open 'B:\dev\example\src\Main.java' --line 12
eclipsectl search text TODO --pattern-file '*.java'
eclipsectl source format src/Main.java --project example
eclipsectl launch create-java com.example.Main --project example --name 'Main dev' --env PROFILE=dev
eclipsectl launch env 'Main dev' --env PROFILE=test --inherit-env false
eclipsectl debug run 'Main dev' --wait
eclipsectl daemon status
```

The MCP bindings are listed in [the command inventory](docs/COMMANDS.md). Use `eclipsectl <family> <command> --help` for details. See [CLI_USAGE.md](CLI_USAGE.md), [DAEMON.md](DAEMON.md), and [the real Eclipse smoke test procedure](docs/VALIDATION.md).

## Install the skill and hooks for coding agents

From the project where you want to use Eclipse, choose a client or install for all three.

```sh
eclipsectl agent install claude
eclipsectl agent install opencode
eclipsectl agent install codex
eclipsectl agent install all
```

Use `--project-dir <directory>` to install into another existing project. Rerun the
command after updating `eclipsectl` to refresh the bundled skill and OpenCode V2
plugin. The installer merges the hook into the Claude Code and OpenAI Codex
project JSON files and preserves the other entries. It runs locally without Eclipse.

| Client | Skill directory | Hook configuration |
|---|---|---|
| Claude Code | `.claude/skills/eclipsectl/` | `.claude/settings.json` |
| OpenCode V2 | `.opencode/skills/eclipsectl/` | `.opencode/plugins/eclipsectl.js` |
| OpenAI Codex | `.agents/skills/eclipsectl/` | `.codex/hooks.json` |

Make `eclipsectl` available on the client's `PATH`, then reopen the project and
approve the hook if prompted. The hooks check supported file reads and common
shell commands for direct `.env` reads and deletions targeting a root or parent
path. The local client and its permissions still govern execution.

`eclipsectl agent check-hook` is a heuristic guard against mistakes, not a security
boundary. It only recognizes direct commands and file reads. It does not detect
indirect forms such as `cat <.env` (no space), `$(cat .env)`, commands run through an
interpreter (`python -c`, `sh -c`, `bash -c`), or paths built from variables.
Do not rely on it to protect secrets; use the client's permission rules and
filesystem isolation for that.

## Command output

Human output contains Eclipse text. `--json` preserves the complete MCP result, including non-text content and `structuredContent`:

```json
{"ok":true,"result":{"content":[{"type":"text","text":"..."}]}}
```

Failures use `{"ok":false,"error":{"code":"...","message":"...","details":{}}}`; `details` appears only when available. Exit codes: 0 success, 1 execution/configuration failure, 2 invalid CLI arguments. Diagnostics go to stderr. `--verbose` enables application diagnostics and `--quiet` suppresses logs; errors remain visible. The application never logs tokens, source or launch environment values. Explicit command results can contain requested source code or environment values.

## Windows and WSL paths

Filesystem arguments such as `project create` and `project import` accept absolute Windows drive or UNC paths. Relative filesystem paths resolve against the CLI's current directory. Under WSL, `wslpath` converts paths on mounted Windows drives.

Eclipse resource arguments such as `editor open` and refactoring paths preserve logical paths like `/Project/src/Main.java` and relative paths like `src/Main.java`. Under WSL, a leading-slash path under a detected Windows mount is a filesystem path. This includes custom mount roots. See [path resolution](CLI_USAGE.md#path-resolution) for refresh arguments, launch directories and examples.

Store Eclipse projects on Windows drives or Windows-accessible UNC shares. Linux filesystem locations such as `/home` and WSL distribution shares such as `\\wsl.localhost\...` are unsupported as project locations. Refresh rejects paths containing commas because its API separates paths with commas.

**WSL networking:** mirrored mode can access Eclipse Windows at `localhost`. NAT mode requires the Windows host address, an accessible plugin bind address and a firewall permitting its port. The Windows host address is visible through `ip route show default`. A plugin listening only on Windows loopback cannot be reached through the NAT host address. The CLI does not rewrite URLs or change network settings. See [Microsoft's documentation](https://learn.microsoft.com/windows/wsl/networking).

## Development

```sh
cargo build --locked
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo audit
cargo build --locked --release
```

The library separates CLI, registry, paths, configuration, IPC, MCP sessions and daemon. `src/operations.json` is the shared command contract; keep it synchronized with `docs/COMMANDS.md`. Commit `Cargo.lock`.

After a plugin change, copy its generated contract with `scripts/sync-plugin-contract.ps1 -PluginDir <plugin checkout>` (or `sh scripts/sync-plugin-contract.sh <plugin checkout>`). `tests/plugin_contract.rs` then checks argument types and required parameters, and fails when the plugin rewords a tool or parameter description since the CLI help was last reviewed: it lists the commands to re-read in `src/operations.json`. Once reviewed, record the new wording with `ECLIPSECTL_BLESS_DESCRIPTIONS=1 cargo test --test plugin_contract cli_help_was_reviewed`. Command syntax in group help is generated from `src/operations.json`, and a test requires every visible command and option to have a description.

CI checks Windows/Linux. Tags named `v*` build and publish native x64 archives with SHA-256 checksums. Real Eclipse validation requires a configured plugin and is separate from mock-based CI.

## Create Java projects

With a companion plugin exposing `createJavaProject`:

```powershell
eclipsectl project create B:\dev\example --java --java-version 21 --junit 5
```

Creates and opens a JDT project with UTF-8, `src`/`bin`, and optional JUnit 5
`test`/`bin-test`. The target must be new and its parent must exist. Omitting
`--java-version` uses Eclipse's default installed JRE; no JDK is downloaded.
See [creation options and conflict behavior](CLI_USAGE.md#create-a-java-project).
