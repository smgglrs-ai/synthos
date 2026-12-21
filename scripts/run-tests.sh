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

# SYNTHOS-088 (issue fix, 2026-12-21): without ~/.cargo/bin first
# on PATH, cargo resolved to the distro STABLE toolchain here and
# every host-test build failed (x86_64's #![feature] -> E0554).
# test-cells.sh already does this; run-tests.sh must too.
export PATH="$HOME/.cargo/bin:$PATH"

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

# catalyst (SYNTHOS-080 close-out): the kernel crate's own config
# ALSO forces the bare-metal target -- move it aside for the host
# test build (the workspace config is already moved above).
CAT_CFG="catalyst/.cargo/config.toml"
CAT_BAK="catalyst/.cargo/config.toml.hosttest-bak"
if [ -f "$CAT_CFG" ]; then
    mv "$CAT_CFG" "$CAT_BAK"
    # Robustness (found during 086 c2a): a failed cargo test here
    # used to leave the config moved aside — fold the restore
    # into the script's EXIT trap so it always runs.
    cleanup() {
        mv "$BACKUP" "$CONFIG"
        [ -f "$CAT_BAK" ] && mv "$CAT_BAK" "$CAT_CFG"
    }
    cargo test --manifest-path catalyst/Cargo.toml "$@"
    mv "$CAT_BAK" "$CAT_CFG"
    # restore the original single-restore cleanup for the tail
    cleanup() {
        mv "$BACKUP" "$CONFIG"
    }
fi

echo ""
echo "===================================="
echo "All tests passed."
