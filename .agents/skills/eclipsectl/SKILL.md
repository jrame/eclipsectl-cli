---
name: eclipsectl
description: Control Eclipse IDE with eclipsectl to explore Java projects, edit and refactor code, build, test, debug, and inspect coverage through the eclipsectl-mcp plugin.
---

# Eclipse IDE Control

Control Eclipse IDE through the eclipsectl-mcp HTTP plugin using `eclipsectl` (`eclipsectl.exe` on Windows). This includes a daemon that preserves MCP sessions between commands.

Use PowerShell on Windows and the native shell on Linux/WSL. From this repository, use `cargo run --locked -- <command>` when the binary is not installed. Use `eclipsectl <command> --help` to check any signature; help and version queries do not start the daemon or contact Eclipse.

## Quick Reference

Required arguments are positional. Optional context uses named options such as `--project`, `--line`, and `--frame`. Repeat collection options, for example `--pattern-file '*.java' --pattern-file '*.xml'`. Boolean settings take `true` or `false`; flags such as `--wait` take no value.

The examples below are a reference: run the commands relevant to the user's task. Read Java files with `java read` before editing them as required by the plugin's read gate.

### Projects and Navigation

```sh
eclipsectl project list                              # List workspace projects
eclipsectl project layout MyApp                      # Show project structure
eclipsectl project properties MyApp                  # Show project properties
eclipsectl project import 'B:/workspace/MyApp'        # Import an existing project
eclipsectl search type UserService                   # Find a type by name
eclipsectl search files --pattern-file '*.java'       # Find files by pattern
```

### Refactoring

```sh
eclipsectl refactor rename-type src/User.java Person --project MyApp
eclipsectl refactor move-type src/Person.java com.example.model --project MyApp
eclipsectl refactor rename-package com.example.old com.example.model --project MyApp
eclipsectl refactor extract-method src/Service.java 45 52 validateUser --visibility private --project MyApp
eclipsectl refactor rename-file config.xml settings.xml --project MyApp
eclipsectl refactor move-resource settings.xml resources/settings.xml --project MyApp
```

### Code Generation

```sh
eclipsectl codegen getters-setters src/User.java --project MyApp
eclipsectl codegen tostring src/User.java --project MyApp  # toString/equals/hashCode
eclipsectl codegen implement src/User.java --project MyApp # Implement/override methods
```

### Source Operations

```sh
eclipsectl source organize-imports src/User.java --project MyApp
eclipsectl source organize-package com.example.services --project MyApp
eclipsectl source format src/User.java --project MyApp
```

### Search and Analysis

```sh
eclipsectl search references type com.example.User --project MyApp
eclipsectl search text TODO --pattern-file '*.java'
eclipsectl search regex 'public\s+void\s+set\w+\(' --pattern-file '*.java'
eclipsectl search hierarchy com.example.User
eclipsectl search call-hierarchy com.example.UserService getUserById --max-depth 2
eclipsectl search references method 'com.example.User.setName(String)'  # Exact overload
eclipsectl search implementations com.example.UserRepository --method findById
eclipsectl search replace oldText newText --pattern-file '*.java' --project MyApp --preview true  # Then repeat with --preview-id <id>
```

### Problems and Quick Fixes

```sh
eclipsectl problems list --severity error --max 20 --project MyApp
eclipsectl problems list --file src/Main.java --severity warning --project MyApp
eclipsectl problems quickfixes src/Main.java --line 42 --project MyApp
eclipsectl problems apply-fix src/Main.java 42 1 --project MyApp
eclipsectl problems markers src/Main.java --project MyApp
```

Choose a quick-fix index from the current `quickfixes` response rather than assuming the example index is appropriate.

### Build and Tests

```sh
eclipsectl build eclipse --project MyApp             # Compile saved Eclipse resources
eclipsectl build maven MyApp clean test --timeout 900  # Waits for the outcome
eclipsectl build errors --project MyApp
eclipsectl test all --project MyApp
eclipsectl test package com.example                  # Project optional: searched across the workspace
eclipsectl test class MainTest                        # Simple or fully qualified class name
eclipsectl test method com.example.MainTest testMain
eclipsectl test class MyApp MainTest                  # Leading project disambiguates duplicate names
eclipsectl test class OrderTest,PaymentTest          # TestNG: dependsOnGroups/dependsOnMethods classes are added automatically
eclipsectl test method MainTest testMain --debug      # Debug mode: breakpoints suspend the test
```

### Maven

```sh
eclipsectl maven list
eclipsectl maven effective-pom MyApp
eclipsectl maven dependencies MyApp
eclipsectl maven find-tests MyApp
```

### Code Analysis

```sh
eclipsectl code javadoc com.example.Main
eclipsectl code source com.example.Main
eclipsectl code hierarchy com.example.Main main
```

These commands use qualified class names, not file/offset pairs.

### Editor and Java Editing

```sh
eclipsectl editor current
eclipsectl editor selection
eclipsectl editor open src/Main.java --project MyApp --line 12
eclipsectl java read src/Main.java --project MyApp
eclipsectl java read src/Main.java --project MyApp --mode outline  # Structure only
eclipsectl java write src/Main.java --project MyApp --source 'public String hello() { return "hello"; }'
eclipsectl java remove src/Main.java --project MyApp --members oldMethod
eclipsectl java remove src/Main.java --project MyApp --members 'save(int, String)'  # Overloaded name
```

`java write` also accepts redirected UTF-8 input. For multiline input in PowerShell:

```powershell
@"
public String hello() {
    return "hello";
}
"@ | eclipsectl java write src/Main.java --project MyApp
```

### Console

```sh
eclipsectl console output
eclipsectl console output --name MyApp --max-lines 100
```

### Run and Refresh

```sh
eclipsectl launch list
eclipsectl run --configuration MyApp --wait
eclipsectl refresh workspace 'B:/workspace/MyApp/src'
eclipsectl refresh save 'B:/workspace/MyApp/src'
```

### Debugging

```sh
eclipsectl debug breakpoint add src/Main.java 42 --project MyApp --condition 'userId > 0'
eclipsectl debug breakpoint remove src/Main.java 42 --project MyApp
eclipsectl debug breakpoint list
eclipsectl debug breakpoint enable src/Main.java 42 --project MyApp
eclipsectl debug breakpoint disable src/Main.java 42 --project MyApp
eclipsectl debug threads
eclipsectl debug thread-select main                  # Select by thread name
eclipsectl debug run 'MyApp Debug'
eclipsectl launch list
eclipsectl debug wait --suspended --timeout 30
eclipsectl debug step-into
eclipsectl debug step-over
eclipsectl debug step-return
eclipsectl debug resume
eclipsectl debug suspend
eclipsectl debug terminate
eclipsectl debug stacktrace --max-depth 20
eclipsectl debug variables --frame 0
eclipsectl debug eval 'user.getName()' --frame 0
eclipsectl debug status
```

### Coverage

```sh
eclipsectl coverage run 'MyApp Tests' --wait
eclipsectl coverage report
eclipsectl coverage class com.example.UserService
```

`coverage report` has no project filter; `coverage class` takes only the qualified class name.

## Common Workflows

### 1. Refactor a Class

```sh
# Read the class before editing
eclipsectl java read src/User.java --project MyApp

# Organize imports and format the code
eclipsectl source organize-imports src/User.java --project MyApp
eclipsectl source format src/User.java --project MyApp

# Generate the required members
eclipsectl codegen getters-setters src/User.java --project MyApp
eclipsectl codegen tostring src/User.java --project MyApp

# Rename the class, then move it to a different package
eclipsectl refactor rename-type src/User.java Person --project MyApp
eclipsectl refactor move-type src/Person.java com.example.model --project MyApp

# Check the resulting build
eclipsectl build eclipse --project MyApp
```

### 2. Diagnose Compilation Errors

```sh
# List errors and available fixes for the affected line
eclipsectl problems list --severity error --max 20 --project MyApp
eclipsectl problems quickfixes src/Main.java --line 42 --project MyApp

# Read the file, then apply the chosen fix (index 1 is illustrative)
eclipsectl java read src/Main.java --project MyApp
eclipsectl problems apply-fix src/Main.java 42 1 --project MyApp

# Build again and inspect remaining markers
eclipsectl build eclipse --project MyApp
eclipsectl problems markers src/Main.java --project MyApp
```

### 3. Analyze the Impact of a Change

```sh
# Find references to a type
eclipsectl search references type com.example.User --project MyApp

# Inspect its hierarchy and implementations
eclipsectl search hierarchy com.example.User
eclipsectl search implementations com.example.UserRepository

# Find calls or text mentioning a method
eclipsectl search text getUserById --pattern-file '*.java'
```

### 4. Extract a Method

```sh
# Read the source and confirm the current line range
eclipsectl java read src/Service.java --project MyApp

# Extract lines 45-52 into a private method
eclipsectl refactor extract-method src/Service.java 45 52 validateUser --visibility private --project MyApp

# Inspect the changed class
eclipsectl java read src/Service.java --project MyApp
```

### 5. Clean Up a Package

```sh
# Locate the files in the package
eclipsectl search files --pattern-file '**/services/*.java'

# Read the affected classes before editing them
eclipsectl java read src/com/example/services/UserService.java --project MyApp

# Organize package imports, then format the selected files
eclipsectl source organize-package com.example.services --project MyApp
eclipsectl source format src/com/example/services/UserService.java --project MyApp
```

Read any other affected classes before organizing the whole package. Choose paths from the search results; the paths above are examples.

### 6. Maven Build Pipeline

```sh
# Discover projects, dependencies, and tests
eclipsectl maven list
eclipsectl maven dependencies MyApp
eclipsectl maven effective-pom MyApp
eclipsectl maven find-tests MyApp

# Build and inspect errors
eclipsectl build maven MyApp clean install
eclipsectl build errors --project MyApp

# Run the relevant tests
eclipsectl test all --project MyApp
```

For Maven options beginning with a hyphen, use `--` before the goals: `eclipsectl build maven MyApp -- clean test -DskipTests`.

### 7. Analyze a Call Hierarchy

```sh
eclipsectl search call-hierarchy com.example.UserService getUserById
eclipsectl search references method com.example.UserService.getUserById --project MyApp
eclipsectl search implementations com.example.UserService
```

### 8. Reorganize Files and Resources

```sh
# Rename a resource and move it into a resource directory
eclipsectl refactor rename-file config.xml settings.xml --project MyApp
eclipsectl refactor move-resource settings.xml resources/settings.xml --project MyApp

# Refresh the affected location in Eclipse
eclipsectl refresh workspace 'B:/workspace/MyApp/resources'

# Use refresh-and-save when saving is part of the intended task
eclipsectl refresh save 'B:/workspace/MyApp/resources'
```

### 9. Run a Configuration

```sh
eclipsectl launch list
eclipsectl run --configuration MyApp --wait
eclipsectl console output
eclipsectl build errors --project MyApp
```

Use `--wait` to request completed launch results. JUnit/TestNG test counts can be partial or pending without it.

### 10. Debug a Session

```sh
# Find the configuration and set breakpoints
eclipsectl launch list
eclipsectl debug breakpoint add src/Main.java 42 --project MyApp
eclipsectl debug breakpoint add src/Service.java 15 --project MyApp --condition 'userId > 0'

# Start debugging and wait for a suspension
eclipsectl debug run 'MyApp Debug'
eclipsectl debug wait --suspended --timeout 30

# Inspect the stopped session; select the relevant suspended thread
eclipsectl debug status
eclipsectl debug threads
eclipsectl debug thread-select main
eclipsectl debug stacktrace --max-depth 20
eclipsectl debug variables --frame 0
eclipsectl debug eval 'user.getName()' --frame 0

# Step, inspect again, or resume
eclipsectl debug step-over
eclipsectl debug wait --suspended --timeout 30
eclipsectl debug step-into
eclipsectl debug resume

# Terminate when the debugging task is complete
eclipsectl debug terminate
```

Choose the thread name returned by `debug threads`. Stepping and variable inspection require a suspended thread.

### 11. Analyze Coverage

```sh
eclipsectl coverage run 'MyApp Tests' --wait
eclipsectl coverage report
eclipsectl coverage class com.example.UserService
```

## Advanced Examples

### Rename an Entire Package

Read the affected Java classes first. Eclipse's refactoring updates references.

```sh
eclipsectl refactor rename-package com.example.oldpackage com.example.newpackage --project MyApp
```

### Implement an Interface

```sh
eclipsectl search implementations java.util.List
eclipsectl java read src/MyCustomList.java --project MyApp
eclipsectl codegen implement src/MyCustomList.java --project MyApp
```

### Search with Regular Expressions

```sh
# Find setter declarations
eclipsectl search regex 'public\s+void\s+set\w+\(' --pattern-file '*.java'

# Find test classes
eclipsectl search files --pattern-file '**/*Test.java'
```

### Rename a Local Variable by Name

```sh
eclipsectl java read src/FooTest.java --project MyApp
eclipsectl refactor rename-variable src/FooTest.java str strSuper --method testFoo --line 8 --project MyApp
```

For refactorings that take offsets, use zero-based UTF-16 offsets in the saved source, including line endings. Save pending editor changes first and recompute positions after each modification. See the usage guide for offset selection, signature changes, inline refactoring, and previews.

## Daemon and Sessions

The daemon starts automatically and reuses MCP connections. It stops after five minutes of inactivity, never during an operation.

```sh
eclipsectl daemon status     # Check without starting an absent daemon
eclipsectl daemon stop       # Stop an existing daemon
eclipsectl daemon restart    # Restart after upgrading the binary
```

Configuration is reread for every command; changing it does not require a daemon restart. Calls sharing a session are serialized to preserve debug context and the Java read gate. Failed calls are not automatically replayed. If a session expires or is lost, read the class again before retrying an edit.

## Configuration

Enable the HTTP MCP server in the Eclipse plugin preferences and configure its Bearer token. The default URL is `http://localhost:8124`; use the actual address if different.

Project configuration: `.config/eclipsectl-cli/config.toml` in the current directory. When absent, `.eclipsectl.toml` in that directory is accepted.

User configuration:

- Windows: `%APPDATA%\eclipsectl-cli\config.toml`.
- Linux/WSL: `$XDG_CONFIG_HOME/eclipsectl-cli/config.toml`, defaulting to `~/.config/eclipsectl-cli/config.toml`.

```toml
eclipse_url = "http://localhost:8124"
connect_timeout = 30
operation_timeout = 300
# Prefer ECLIPSE_TOKEN to storing bearer_token here.
```

Set environment variables in PowerShell:

```powershell
$env:ECLIPSE_URL = 'http://localhost:8124'
# Supply ECLIPSE_TOKEN through the environment without logging its value.
```

Or in Linux/WSL:

```sh
export ECLIPSE_URL='http://localhost:8124'
# Supply ECLIPSE_TOKEN through the environment without logging its value.
```

Precedence is per field: CLI options, environment variables, project TOML, user TOML, defaults. Timeouts are in seconds (1..86400). JSON configuration is not loaded implicitly; migrate it explicitly without overwriting an existing destination:

```sh
eclipsectl config migrate --from .config/eclipsectl-cli/config.json --to .config/eclipsectl-cli/config.toml
```

## Important Notes

- **Paths:** Projects must reside on Windows disks. Windows drive paths, UNC paths, and WSL mounts of Windows disks are supported, including custom mount points. Paths relative to a project remain relative. Linux `/home` projects and `\\wsl.localhost\...` shares are unsupported. Refresh rejects paths containing commas.
- **Java edits:** Read before editing. `source format` formats a file; `code source` and `code javadoc` use qualified class names. `launch list` lists run/debug configurations.
- **Waits:** `build eclipse` starts a build of saved resources and waits for its report. `build wait` only observes existing builds; it does not start one or guarantee compilation success. `workspace wait --idle` waits for workspace jobs and builds.
- **Debugging:** Select threads by name; use `--frame` for variables/expressions and `--max-depth` for stack traces.
- **Option values:** Use `--vm-args=-Xmx1g` for a value starting with a hyphen.
- **Networking:** In WSL NAT mode, configure an accessible Windows host address; a plugin listening only on Windows loopback is insufficient. The CLI does not rewrite URLs or network settings.
- **Output:** `--json` preserves the full MCP response in `{"ok":true,"result":...}`. Errors use `{"ok":false,"error":...}`. Exit codes: 0 success, 1 execution/configuration error, 2 invalid arguments. Diagnostics go to stderr. Do not log tokens, source contents, or launch environment values unless explicitly requested as results.

## Troubleshooting

```sh
# Diagnose connection and configuration
eclipsectl doctor --json

# Request verbose diagnostics
eclipsectl --verbose project list

# Reduce diagnostics
eclipsectl --quiet project list

# Inspect daemon state and restart after a binary upgrade
eclipsectl daemon status
eclipsectl daemon restart

# Check syntax without contacting Eclipse
eclipsectl debug variables --help
```
