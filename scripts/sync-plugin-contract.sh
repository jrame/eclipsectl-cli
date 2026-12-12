#!/bin/sh
# Copies the plugin's generated tool contract (types, required flags, descriptions) verbatim
# into tests/plugin-tool-contract.json, then runs the contract tests. A failure lists the
# commands whose plugin wording changed: review their help in src/operations.json, then run
#   ECLIPSECTL_BLESS_DESCRIPTIONS=1 cargo test --test plugin_contract cli_help_was_reviewed
set -eu
PLUGIN_DIR=${1:-${ECLIPSECTL_PLUGIN_DIR:-}}
if [ -z "$PLUGIN_DIR" ]; then
    echo "usage: $0 <eclipsectl-mcp-plugin checkout> (or set ECLIPSECTL_PLUGIN_DIR)" >&2
    exit 2
fi
SOURCE="$PLUGIN_DIR/docs/mcp-tool-contract.json"
if [ ! -f "$SOURCE" ]; then
    echo "Cannot find $SOURCE; run 'java scripts/GenerateToolCatalog.java' in the plugin first." >&2
    exit 1
fi
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cp "$SOURCE" "$ROOT/tests/plugin-tool-contract.json"
cd "$ROOT"
git diff --stat -- tests/plugin-tool-contract.json
cargo test --locked --test plugin_contract
