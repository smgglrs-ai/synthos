#!/bin/bash
# Run Verus deductive verification on catalyst-verified (inline specs)
#
# Verus specs live directly in the source files alongside the implementation.
# Ghost code (spec fn, proof fn, requires/ensures) is erased during normal
# cargo build by the builtin_macros proc-macro.
#
# Prerequisites:
#   Verus release in ~/.local/verus/ (or set VERUS_PATH)
#   Verus source at ~/Code/github.com/verus-lang/verus/ (for builtin_macros)

set -e

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
CONFIG_FILE="$PROJECT_ROOT/.cargo/config.toml"
BACKUP_FILE="$PROJECT_ROOT/.cargo/config.toml.verus-backup"

VERUS_DIR="${VERUS_PATH:-$HOME/.local/verus/verus-x86-linux}"

if [ ! -x "$VERUS_DIR/cargo-verus" ]; then
    echo "Error: cargo-verus not found at $VERUS_DIR/cargo-verus"
    echo "Download from: https://github.com/verus-lang/verus/releases"
    echo "Unzip to ~/.local/verus/ or set VERUS_PATH"
    exit 1
fi

echo "Verus: $($VERUS_DIR/verus --version 2>&1 | head -3)"

# Backup workspace config (build-std conflicts with cargo verus)
if [ -f "$CONFIG_FILE" ]; then
    mv "$CONFIG_FILE" "$BACKUP_FILE"
    trap "mv '$BACKUP_FILE' '$CONFIG_FILE'" EXIT
fi

echo ""
echo "=== Running Verus Verification (inline specs) ==="
cd "$PROJECT_ROOT/catalyst-verified"
PATH="$VERUS_DIR:$PATH" cargo verus verify "$@"
