#!/bin/bash
# Run Kani verification on catalyst package (bypasses workspace kernel target config)
#
# The issue: .cargo/config.toml with build-std=["core","alloc"] conflicts with Kani's core.
# Solution: Temporarily move workspace config, run Kani, restore config.

set -e

EXPECTED_KANI_VERSION="0.67.0"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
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

cd "$PROJECT_ROOT"

# Backup workspace config
if [ -f "$CONFIG_FILE" ]; then
    mv "$CONFIG_FILE" "$BACKUP_FILE"
    trap "mv '$BACKUP_FILE' '$CONFIG_FILE'" EXIT
fi

# OOM SAFETY / SHARED-MACHINE POLICY (2026-12-02 finding): this
# sweep runs on SHARED hosts (fishtank hosts other benches). The
# 2026-12-01 uncapped sweep let verify_multiple_process_registration
# climb past 61 GB and threatened the box — killed by hand before
# it took out other workloads. ALL sweep invocations now run
# under a WATCHDOG: the command runs under setsid and a monitor
# kills the process group if summed RSS exceeds KANI_MEM_LIMIT
# (default 32G — a quarter of fishtank's RAM, generous for any
# legitimate harness; the historical heavy class ran 10-16 GB).
# A harness that exceeds the budget fails fast and is recorded —
# re-scope or request a dedicated window; never run uncapped on a
# shared machine. KANI_NO_CAP=1 reverts to uncapped (dedicated
# hosts ONLY, explicit approval ONLY).
run_capped() {
    if [ "${KANI_NO_CAP:-0}" == "1" ]; then
        "$@"
        return
    fi
    local limit_bytes
    limit_bytes=$(numfmt --from=iec "${KANI_MEM_LIMIT:-32G}" 2>/dev/null || echo 34359738368)
    nice -n 19 setsid "$@" &
    local pgid=$!
    (
        while kill -0 "-$pgid" 2>/dev/null; do
            local total_kb
            total_kb=$(ps -o rss= -g "$pgid" 2>/dev/null | awk '{s+=$1} END {print s+0}')
            if [ "$((total_kb * 1024))" -gt "$limit_bytes" ]; then
                echo "Kani watchdog: process group exceeded ${KANI_MEM_LIMIT:-32G} (${total_kb} KB RSS) — killing (shared-machine policy)" >&2
                kill -TERM -- "-$pgid" 2>/dev/null
                sleep 2
                kill -KILL -- "-$pgid" 2>/dev/null
                break
            fi
            sleep 5
        done
    ) &
    local watchdog=$!
    wait "$pgid"
    local rc=$?
    kill "$watchdog" 2>/dev/null
    wait "$watchdog" 2>/dev/null
    return $rc
}

echo "Running Kani verification on catalyst package..."

# Run Kani with provided arguments or default to all harnesses
if [ $# -eq 0 ]; then
    echo "Running all Kani harnesses in catalyst..."
    run_capped cargo kani -p catalyst
else
    echo "Running: cargo kani -p catalyst $@"
    run_capped cargo kani -p catalyst "$@"
fi

