#!/bin/bash
# Run Kani verification (bypasses workspace kernel target config)
#
# The issue: .cargo/config.toml with build-std=["core","alloc"] conflicts with Kani's core.
# Solution: Temporarily move workspace config, run Kani, restore config.
#
# Memory safety: Kani/CBMC can consume unbounded memory on heavy
# harnesses. All Kani invocations run under a hard cgroup memory cap
# (default 4 GiB, override with KANI_MEM_LIMIT) so a pathological
# harness fails fast instead of taking down the machine.

set -e

EXPECTED_KANI_VERSION="0.67.0"
MEM_LIMIT="${KANI_MEM_LIMIT:-4G}"

# Wrap a command in a memory-limited, niced scope if possible
#
# KANI_NO_CAP=1 bypasses systemd-run entirely (nice only). The
# systemd-run --user --scope wrapper CORRUPTS KANI BUILDS on some
# hosts: cargo resolves TWO cores (target/kani's kani-core and the
# sysroot libcore) and every crate fails E0152 duplicate lang item —
# observed identically on workstation and fishtank, while the exact
# same command run directly compiles clean (mechanism unrecorded;
# suspected environment filtering in the scope unit changing sysroot
# resolution). Use the bypass with care on the big-RAM host.
run_capped() {
    if [ "${KANI_NO_CAP:-0}" == "1" ]; then
        nice -n 19 "$@"
    elif command -v systemd-run >/dev/null 2>&1 && systemd-run --user --scope true >/dev/null 2>&1; then
        systemd-run --user --scope -p MemoryMax="$MEM_LIMIT" -p MemorySwapMax=0 \
            nice -n 19 "$@"
    else
        echo "WARNING: systemd-run not available — running WITHOUT a memory cap" >&2
        nice -n 19 "$@"
    fi
}

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"
CONFIG_FILE="$PROJECT_ROOT/.cargo/config.toml"
BACKUP_FILE="$PROJECT_ROOT/.cargo/config.toml.kani-backup"

# Self-heal: a previous run killed with SIGKILL (e.g. OOM) cannot
# run its restore trap. If a backup exists without a live config,
# restore it before doing anything else.
if [ -f "$PROJECT_ROOT/.cargo/config.toml.kani-backup" ] && [ ! -f "$PROJECT_ROOT/.cargo/config.toml" ]; then
    echo "WARNING: found orphaned Kani backup — restoring .cargo/config.toml"
    mv "$PROJECT_ROOT/.cargo/config.toml.kani-backup" "$PROJECT_ROOT/.cargo/config.toml"
fi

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
        run_capped bash -c "cd '$pkg' && cargo kani $*" \
            || echo "Warning: $pkg verification failed"
    else
        echo "=== Verifying package: $pkg ==="
        run_capped cargo kani -p "$pkg" "$@" \
            || echo "Warning: $pkg verification failed"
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
        if [ "${args[$i]}" == "-p" ]; then
            requested="${args[$((i+1))]}"
            # EXACT token match. The old `grep -qw "$requested"` against
            # the standalone list treated the '-' in 'catalyst-verified'
            # as a word boundary, so `-p catalyst` (a workspace member!)
            # matched and the script ran `cd catalyst && cargo kani` —
            # where catalyst/.cargo/config.toml (build-std) applies and
            # every crate fails E0152 duplicate lang item against Kani's
            # own libcore (SYNTHOS-080 slice (n) harness restoration).
            for spkg in $standalone_pkgs; do
                if [ "$spkg" == "$requested" ]; then
                    pkg="$requested"
                    unset 'args[i]' 'args[i+1]'
                    break
                fi
            done
            [ -n "$pkg" ] && break
        fi
    done
    if [ -n "$pkg" ]; then
        echo "Running: (cd $pkg && cargo kani ${args[*]})"
        run_capped bash -c "cd '$pkg' && cargo kani ${args[*]}" || exit 1
    else
        echo "Running: cargo kani $*"
        run_capped cargo kani "$@" || exit 1
    fi
fi
