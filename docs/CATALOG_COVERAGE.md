# Companion plugin catalogue coverage

The CLI binds all 90 tools in the generated `docs/mcp-tools/*.md` catalogue of
`eclipsectl-mcp-plugin`, checked against commit
`95bce78d84e52a68a3849a6bc123bc98a7b9b727` (plugin 2.0.0), which merged and renamed
tools. Plugin 1.0.4 and earlier lack the new names: use CLI 0.2.x with them.
The tool identity snapshot in
`tests/catalog_tools.txt` keeps the contract test independent of a neighbouring
plugin checkout. Update it when intentionally adopting a newer catalogue.
See [COMMANDS.md](COMMANDS.md) for every command binding.

## Additional commands

```sh
eclipsectl debug processes
eclipsectl code format --source 'class Example{int value;}' --project example
eclipsectl problems panel --severity warning --max 25 --skip-unknown-location true
```

`debug processes` lists the running launches in run, debug and coverage modes, with
their processes. `launch executions --active-only` does the same with a `--limit`.
`code format` returns formatted Java text using workspace or project formatter
settings. It accepts `--source` or UTF-8 standard input and does not write a file.
For example, in PowerShell: `Get-Content -Raw Example.java | eclipsectl code format`.
Use `source format <file>` to format an existing Eclipse resource.

`problems list`, `problems panel`, `problems markers` and `build errors` call
`eclipse/getProblems`. Severity values are `error`, `warning`, `info` (with the
tasks) and `all`. The plugin defaults to errors, 50 details and no location
filtering, and caps details at 500; its first line always counts every severity.
`problems list` is the complete command: it also accepts `--project`, `--file` (a
file or folder) and `--skip-unknown-location`.

## Additional optional parameters

| Commands | Options and plugin defaults when omitted |
|---|---|
| `debug breakpoint add/remove/enable/disable` | `--project` assists file resolution; omission keeps existing resolution |
| `debug breakpoint add` | `--hit-count` triggers after N hits (positive Java integer); `--condition` remains available |
| `debug stacktrace` | `--package-filter` restricts packages; `--skip-framework true/false` defaults to true; `--max-depth` remains available (default 10) |
| `debug threads`, `debug thread-select` | `--session` selects a debug session; omission uses the focused or first active session |
| `console output` | `--max-lines` defaults to 100; `--include-all-consoles true/false` defaults to false; `--name` remains available |
| `code hierarchy`, `search call-hierarchy` | `--signature` is a comma-separated list of parameter types selecting an overload (`String,int`; `()` for none; JDT signatures still work); `--max-depth` is 1..10 caller levels, 3 by default for `code hierarchy` and 1 (plugin default) for `search call-hierarchy` |
| `search replace` | `--project` limits the replacement; `--preview true` writes nothing and returns a diff and a preview ID; `--preview-id` applies exactly that preview |
| `java read` | `--mode outline` omits the source |
| `java write/remove/remove-lines` | `--expected-version` refuses any other version of the file and needs no recorded read |
| `launch executions` | `--active-only` lists only running launches |
| `project import` | `--project` provides a custom project name; omission preserves the plugin's inferred name |
| `test all` | `--project` limits the run to a project; omission runs workspace tests |
| `test all/class/package/method` | `--timeout` is the plugin wait in seconds, default 60; zero also selects 60 |
| `build maven` | Repeat `--profile` for profiles, sent as one comma-separated string; `--timeout 0` means unlimited and is the plugin default |
| `build errors` | `--severity error/warning/info/all` defaults to error; `--max` defaults to 50 |

New optional arguments are omitted from MCP requests unless supplied, preserving
the Java service defaults. Boolean options take explicit `true` or `false`.
Numbers and booleans are sent as native JSON values. Numeric
options are limited to the Java integer range to avoid conversion overflow.

`build maven` waits for the real outcome. Its timeout is in seconds and includes the
wait for another Maven build. A positive `--timeout` extends the MCP request budget
to at least that value plus 10 seconds. Without it, or with 0, the client gives up
after `--operation-timeout` (300 seconds by default): set one of them for long builds.

Test timeouts are seconds for each test launch and do not extend the MCP request
budget. Set `--operation-timeout` explicitly if a longer client wait is needed.

Validation uses command parsing, exact request argument contracts, catalogue
identity coverage and local simulated transport tests. It does not run builds,
tests, imports, formatting or breakpoint mutations in the user's Eclipse.

## Java project creation

`project create <path> --java` binds `eclipse-ide/createJavaProject`.
`--java` selects the project kind locally and is not sent to the plugin.
Optional `--java-version` sends an integer; `--junit 5` sends a version string.
Defaults and conflict handling are documented in [CLI_USAGE.md](../CLI_USAGE.md#create-a-java-project).
The Java declaration snapshot in `tests/plugin-tool-contract.json` checks all 90 tools.
