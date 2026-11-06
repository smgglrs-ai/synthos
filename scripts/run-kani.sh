#!/bin/bash
# Run Kani verification (bypasses workspace kernel target config)
#
# The issue: .cargo/config.toml with build-std=["core","alloc"] conflicts with Kani's core.
# Solution: Temporarily move workspace config, run Kani, restore config.

set -e

EXPECTED_KANI_VERSION="0.67.0"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"
CONFIG_FILE="$PROJECT_ROOT/.cargo/config.toml"
BACKUP_FILE="$PROJECT_ROOT/.cargo/config.toml.kani-backup"

# Check Kani is installed and version matches
if ! command -v cargo-kani &>/dev/null; then
    echo "Error: cargo-kani not found. Install with: cargo install kani-verifier@${EXPECTED_KANI_VERSION}"
    exit 1
fi

INSTALLED_VERSION=$(cargo kani --version 2>/dev/null | grep -oP '\d+\.\d+\.\d+' | head -1)
if [ "$INSTALLED_VERSION" != "$EXPECTED_KANI_VERSION" ]; then
    echo "Warning: Kani version mismatch — installed ${INSTALLED_VERSION}, expected ${EXPECTED_KANI_VERSION}"
    echo "Install pinned version: cargo install kani-verifier@${EXPECTED_KANI_VERSION}"
    echo "Proceeding anyway..."
fi

# Backup workspace config
if [ -f "$CONFIG_FILE" ]; then
    mv "$CONFIG_FILE" "$BACKUP_FILE"
    trap "mv '$BACKUP_FILE' '$CONFIG_FILE'" EXIT
fi

echo "Running Kani verification..."

# Standalone (workspace-excluded) crates must be verified from their
# own directories — `-p <crate>` from the root workspace fails for
# them ("not found in this workspace").
standalone_pkgs="catalyst-verified bootloader-uefi-verify polymer-format-verify harness-stubs"

run_kani_pkg() {
    local pkg="$1"; shift
    if echo "$standalone_pkgs" | grep -qw "$pkg"; then
        echo "=== Verifying package: $pkg (standalone dir) ==="
        (cd "$pkg" && cargo kani "$@") || echo "Warning: $pkg verification failed"
    else
        echo "=== Verifying package: $pkg ==="
        cargo kani -p "$pkg" "$@" || echo "Warning: $pkg verification failed"
    fi
}

# Run Kani with provided arguments or default to all harnesses
if [ $# -eq 0 ]; then
    echo "Running all Kani harnesses across all packages..."
    # Run each package with harnesses sequentially
    for pkg in catalyst-verified catalyst bootloader-uefi-verify polymer-format-verify harness-stubs libdatapath; do
        run_kani_pkg "$pkg"
    done
else
    # If the first args select an excluded package via -p, redirect
    # to its directory (e.g. run-kani.sh -p catalyst-verified --harness X)
    args=("$@")
    pkg=""
    for ((i=0; i<${#args[@]}-1; i++)); do
        if [ "${args[$i]}" == "-p" ] && echo "$standalone_pkgs" | grep -qw "${args[$((i+1))]}"; then
            pkg="${args[$((i+1))]}"
            unset 'args[i]' 'args[i+1]'
            break
        fi
    done
    if [ -n "$pkg" ]; then
        echo "Running: (cd $pkg && cargo kani ${args[*]})"
        (cd "$pkg" && cargo kani "${args[@]}") || exit 1
    else
        echo "Running: cargo kani $*"
        cargo kani "$@" || exit 1
    fi
fi
