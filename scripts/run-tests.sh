#!/bin/bash
# Run unit tests for host-testable crates
#
# The workspace .cargo/config.toml enables build-std for the custom kernel target,
# which conflicts with host testing (duplicate core crate). This script temporarily
# overrides the config to test on the host target.

set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"

CONFIG=".cargo/config.toml"
BACKUP=".cargo/config.toml.bak"

# Backup workspace config and replace with host-only config
cp "$CONFIG" "$BACKUP"
cat > "$CONFIG" << 'EOF'
[build]
target = "x86_64-unknown-linux-gnu"
EOF

cleanup() {
    mv "$BACKUP" "$CONFIG"
}
trap cleanup EXIT

echo "Running unit tests (host target)..."
echo "===================================="

# catalyst-verified and interfaces are excluded from the workspace,
# so use --manifest-path instead of -p
cargo test --manifest-path catalyst-verified/Cargo.toml "$@"
cargo test --manifest-path interfaces/Cargo.toml "$@"

echo ""
echo "===================================="
echo "All tests passed."
