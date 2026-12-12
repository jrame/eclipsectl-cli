# Copies the plugin's generated tool contract (types, required flags, descriptions) verbatim
# into tests/plugin-tool-contract.json, then runs the contract tests. A failure lists the
# commands whose plugin wording changed: review their help in src/operations.json, then run
#   $env:ECLIPSECTL_BLESS_DESCRIPTIONS = '1'; cargo test --test plugin_contract cli_help_was_reviewed
param([string]$PluginDir = $env:ECLIPSECTL_PLUGIN_DIR)
$ErrorActionPreference = 'Stop'
if (-not $PluginDir) { throw 'Pass -PluginDir <eclipsectl-mcp-plugin checkout> or set ECLIPSECTL_PLUGIN_DIR.' }
$source = Join-Path $PluginDir 'docs\mcp-tool-contract.json'
if (-not (Test-Path -LiteralPath $source)) { throw "Cannot find $source; run 'java scripts/GenerateToolCatalog.java' in the plugin first." }
$root = Split-Path -Parent $PSScriptRoot
Copy-Item -LiteralPath $source -Destination (Join-Path $root 'tests\plugin-tool-contract.json') -Force
Push-Location $root
try {
    git diff --stat -- tests/plugin-tool-contract.json
    cargo test --locked --test plugin_contract
    if ($LASTEXITCODE -ne 0) { throw 'Plugin contract changed: see the test output above.' }
} finally { Pop-Location }
