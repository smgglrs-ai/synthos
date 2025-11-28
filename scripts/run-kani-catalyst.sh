#!/bin/bash
# Run Kani verification on catalyst package (bypasses workspace kernel target config)
#
# The issue: .cargo/config.toml with build-std=["core","alloc"] conflicts with Kani's core.
# Solution: Temporarily move workspace config, run Kani, restore config.

set -e

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
CONFIG_FILE="$SCRIPT_DIR/.cargo/config.toml"
BACKUP_FILE="$SCRIPT_DIR/.cargo/config.toml.kani-backup"

# Backup workspace config
if [ -f "$CONFIG_FILE" ]; then
    mv "$CONFIG_FILE" "$BACKUP_FILE"
    trap "mv '$BACKUP_FILE' '$CONFIG_FILE'" EXIT
fi

echo "Running Kani verification on catalyst package..."

# Run Kani with provided arguments or default to all harnesses
if [ $# -eq 0 ]; then
    echo "Running all Kani harnesses in catalyst..."
    cargo kani -p catalyst
else
    echo "Running: cargo kani -p catalyst $@"
    cargo kani -p catalyst "$@"
fi
