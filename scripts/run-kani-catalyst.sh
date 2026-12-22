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
        # STARTUP RACE (found 2026-12-22): the first kill -0 can
        # fire before setsid(2) creates the group — the watchdog
        # would exit without ever polling (the silent no-cap bug).
        sleep 1
        while kill -0 "-$pgid" 2>/dev/null; do
            # Clean stop (shared-machine courtesy): touch
            # ~/STOP-SWEEP on this host and the sweep exits at
            # the next poll (≤5 s) instead of being SIGKILLed —
            # results so far stay in the log.
            if [ -e "$HOME/STOP-SWEEP" ]; then
                echo "Kani watchdog: STOP-SWEEP observed — terminating the sweep cleanly" >&2
                kill -TERM -- "-$pgid" 2>/dev/null
                sleep 2
                kill -KILL -- "-$pgid" 2>/dev/null
                break
            fi
            # NOTE: no `local` here — the subshell is not a
            # function scope (defensive; some bash versions
            # error and kill the subshell).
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

# =====================================================================
# SHARED-MACHINE DISCIPLINE (SYNTHOS-086/089 operational policy)
# =====================================================================
# 1. MEMORY: the watchdog cap above (default 32G; KANI_MEM_LIMIT).
# 2. CPU: serial -j 1 by convention, niced by the wrapper.
# 3. PRE-FLIGHT: this is a SHARED host. If other workloads hold
#    more than the courtesy threshold, warn loudly — the operator
#    decides whether to proceed (set KANI_PREFLIGHT_OK=1 to
#    acknowledge from automation).
# 4. CLEAN STOP: touch ~/STOP-SWEEP on the target host and the
#    sweep exits at the next harness boundary with the results so
#    far preserved — no SSH surgery, no lost evidence.
# 5. DURABLE EVIDENCE: the log is copied to ~/synthos-sweep-logs/
#    at exit (the 2026-12-04 sweep's results were LOST to a host
#    reboot because the log lived in /tmp).
PREFLIGHT_THRESHOLD_GB=30
OTHER_GB=$(ps aux --no-headers -o rss,user | awk -v me="$USER" '$2 != me {s+=$1} END {printf "%d", s/1048576}')
if [ "$OTHER_GB" -gt "$PREFLIGHT_THRESHOLD_GB" ] && [ "${KANI_PREFLIGHT_OK:-0}" != "1" ]; then
    echo "WARNING: other users' workloads hold ~${OTHER_GB}GB on this shared host." >&2
    echo "         Proceed only with the operator's approval (or KANI_PREFLIGHT_OK=1)." >&2
fi
mkdir -p ~/synthos-sweep-logs
SWEEP_LOG_COPY="$HOME/synthos-sweep-logs/$(basename "${0%.sh}")-$(date +%Y%m%d-%H%M%S).log"
# The caller's own redirection tee-style copy: we cannot re-capture
# stdout retroactively, so copy whatever log file we can find, and
# always copy the Kani-side artifacts marker at exit.
sweep_exit_copy() {
    # If the caller redirected output to a file in /tmp, salvage it.
    for cand in /tmp/opencode/kani-sweep*.log; do
        [ -f "$cand" ] && cp "$cand" "$SWEEP_LOG_COPY" 2>/dev/null
    done
}
trap sweep_exit_copy EXIT

# Run Kani with provided arguments or default to all harnesses
if [ $# -eq 0 ]; then
    echo "Running all Kani harnesses in catalyst..."
    if [ -e "$HOME/STOP-SWEEP" ]; then
        echo "STOP-SWEEP present before start — refusing to run. Remove it and re-invoke." >&2
        exit 1
    fi
    run_capped cargo kani -p catalyst
else
    echo "Running: cargo kani -p catalyst $@"
    run_capped cargo kani -p catalyst "$@"
fi

