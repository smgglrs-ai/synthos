#!/bin/bash
# Run Kani verification (bypasses workspace kernel target config)
#
# The issue: .cargo/config.toml with build-std=["core","alloc"] conflicts with Kani's core.
# Solution: Temporarily move workspace config, run Kani, restore config.

set -e

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"
CONFIG_FILE="$PROJECT_ROOT/.cargo/config.toml"
BACKUP_FILE="$PROJECT_ROOT/.cargo/config.toml.kani-backup"

# Backup workspace config
if [ -f "$CONFIG_FILE" ]; then
    mv "$CONFIG_FILE" "$BACKUP_FILE"
    trap "mv '$BACKUP_FILE' '$CONFIG_FILE'" EXIT
fi

echo "Running Kani verification..."

# Run Kani with provided arguments or default to all harnesses
if [ $# -eq 0 ]; then
    echo "Running all Kani harnesses across all packages..."
    # Run each package with harnesses sequentially
    for pkg in catalyst-verified catalyst bootloader-uefi-verify polymer-format-verify harness-stubs; do
        echo "=== Verifying package: $pkg ==="
        cargo kani -p "$pkg" || echo "Warning: $pkg verification failed"
    done
else
    echo "Running: cargo kani $@"
    cargo kani "$@"
fi
