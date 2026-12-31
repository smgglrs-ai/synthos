#!/bin/bash
# Run Kani verification on catalyst package (bypasses workspace kernel target config)
#
# The issue: .cargo/config.toml with build-std=["core","alloc"] conflicts with Kani's core.
# Solution: Temporarily move workspace config, run Kani, restore config.

set -e

# Kani-0.69 enablement (2026-12-22; the #7 round made 0.69 the
# universal pin 2027-01-01): see scripts/run-kani.sh — prefer the
# source-built install when present; every other host (CI included)
# uses the crates.io kani-verifier@0.69.0 pin. The 0.67.0 fallback
# is retired with the wall it carried (issue #7).
if [ -d "$HOME/kani-src-root/kani-0.69.0/bin" ]; then
    export KANI_HOME="${KANI_HOME:-$HOME/kani-src-root}"
    export PATH="$KANI_HOME/kani-0.69.0/bin:$PATH"
fi
EXPECTED_KANI_VERSION="0.69.0"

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
    # FAIL CLOSED (the #7 round, 2027-01-01): see scripts/run-kani.sh —
    # a mismatched binary refuses the run instead of warning.
    echo "Error: Kani version mismatch — installed ${INSTALLED_VERSION}, expected ${EXPECTED_KANI_VERSION} — refusing to run (fail closed)" >&2
    echo "Install pinned version: cargo install kani-verifier@${EXPECTED_KANI_VERSION}" >&2
    exit 1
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
# kills the process group if summed RSS exceeds the memory budget.
# A run that exceeds the budget fails fast and is recorded —
# re-scope or request a dedicated window; never run uncapped on a
# shared machine. KANI_NO_CAP=1 reverts to uncapped (dedicated
# hosts ONLY, explicit approval ONLY).
#
# MEMORY BUDGET (the watchdog's limit):
#   serial  (KANI_JOBS=1):  KANI_MEM_LIMIT (default 32G — a
#     quarter of fishtank's RAM, generous for any legitimate
#     harness; the historical heavy class ran 10-16 GB).
#   parallel (KANI_JOBS=N>1): the watchdog polls the AGGREGATE
#     summed RSS across ALL kani/cbmc processes in the run's
#     process group (they all inherit the setsid group, so the
#     same `ps -g` poll is already the aggregate). Default
#     budget: min(64G, half the box's MemAvailable at start) —
#     an adaptive cap that respects whatever else the shared
#     host is running. Override with KANI_MEM_LIMIT.
#
# BREACH SEMANTICS (parallel): the watchdog kills the WHOLE run,
# not the largest offender. Rationale: (a) killing one cbmc
# mid-run turns that harness's verdict UNDETERMINED, which poisons
# the verdict-paired reconciliation protocol (a partial kill is
# indistinguishable from a real failure in the log); (b) the whole
# run is restartable via the durable-log/checkpoint protocol; (c)
# it is the same all-or-nothing semantics the serial watchdog has
# always had. Documented trade-off: one pathological harness
# costs the whole run's wall time — acceptable at these runtimes.
#
# RSS TRACE: set KANI_RSS_TRACE=<file> and every 5 s poll appends
# "unixtime aggregate_kb" plus a final "peak <kb>" line — the
# memory profile for the A/B comparison (serial sweeps never
# recorded one; parallel sweeps do).
run_capped() {
    if [ "${KANI_NO_CAP:-0}" == "1" ]; then
        "$@"
        return
    fi
    local limit_bytes limit_label
    if [ "${KANI_JOBS:-1}" -gt 1 ] && [ -z "${KANI_MEM_LIMIT:-}" ]; then
        # Parallel default: min(64G, half of MemAvailable).
        local avail_kb half_kb sixtyfourg_kb=67108864
        avail_kb=$(awk '/MemAvailable/ {print $2}' /proc/meminfo)
        half_kb=$((avail_kb / 2))
        if [ "$half_kb" -lt "$sixtyfourg_kb" ]; then
            limit_bytes=$((half_kb * 1024))
            limit_label="min(64G, MemAvailable/2)=${half_kb}KB"
        else
            limit_bytes=$((sixtyfourg_kb * 1024))
            limit_label="min(64G, MemAvailable/2)=64G"
        fi
    else
        limit_bytes=$(numfmt --from=iec "${KANI_MEM_LIMIT:-32G}" 2>/dev/null || echo 34359738368)
        limit_label="${KANI_MEM_LIMIT:-32G}"
    fi
    nice -n 19 setsid "$@" &
    local pgid=$!
    (
        # STARTUP RACE (found 2026-12-22): the first kill -0 can
        # fire before setsid(2) creates the group — the watchdog
        # would exit without ever polling (the silent no-cap bug).
        sleep 1
        # NOTE: no `local` here — the subshell is not a
        # function scope (defensive; some bash versions
        # error and kill the subshell).
        peak_kb=0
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
            total_kb=$(ps -o rss= -g "$pgid" 2>/dev/null | awk '{s+=$1} END {print s+0}')
            if [ -n "${KANI_RSS_TRACE:-}" ]; then
                echo "$(date +%s) $total_kb" >> "$KANI_RSS_TRACE"
            fi
            if [ "$total_kb" -gt "$peak_kb" ]; then
                peak_kb=$total_kb
            fi
            if [ "$((total_kb * 1024))" -gt "$limit_bytes" ]; then
                echo "Kani watchdog: process group exceeded ${limit_label} (${total_kb} KB summed RSS, KANI_JOBS=${KANI_JOBS:-1}) — killing whole run (shared-machine policy)" >&2
                kill -TERM -- "-$pgid" 2>/dev/null
                sleep 2
                kill -KILL -- "-$pgid" 2>/dev/null
                break
            fi
            sleep 5
        done
        if [ -n "${KANI_RSS_TRACE:-}" ]; then
            echo "peak $peak_kb" >> "$KANI_RSS_TRACE"
        fi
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
# 1. MEMORY: the watchdog cap above (serial default 32G; parallel
#    default min(64G, MemAvailable/2); KANI_MEM_LIMIT overrides).
# 2. CPU: KANI_JOBS (default 1 = serial, the historical standing
#    directive). PARALLEL MODE IS NOW SANCTIONED (operator
#    directive, 2026-12-23): Kani 0.69's -j N verifies N harnesses
#    concurrently, each harness's CBMC run independent and
#    deterministic — parallel results are the same per-harness
#    verdicts, just concurrent (the verdict-paired reconciliation
#    protocol is the soundness argument; any serial/parallel
#    verdict flip is a critical finding, not scheduler noise).
#    The aggregate watchdog enforces the shared-host budget.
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
# NOTE: `ps aux` cannot be combined with -o (conflicting format
# options) — the old form errored and silently pre-flighted at 0.
# Poll other users' RSS directly instead.
OTHER_GB=$(ps --no-headers -o rss=,user= | awk -v me="$USER" '$2 != me {s+=$1} END {printf "%d", s/1048576}')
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
    # Restore the workspace config FIRST. THE TRAP-CHAINING BUG
    # (found 2026-12-23, the sweep-070/070p orphaned backups): bash
    # keeps a SINGLE EXIT trap — this trap REPLACED the restore
    # trap set right after the mv, so every sweep exit since the
    # durable-log protocol landed left .cargo/config.toml moved
    # aside. Both traps' work now lives here.
    if [ -f "$BACKUP_FILE" ] && [ ! -f "$CONFIG_FILE" ]; then
        mv "$BACKUP_FILE" "$CONFIG_FILE"
        echo "Kani sweep: restored .cargo/config.toml (was moved aside for the run)" >&2
    fi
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
    # Kani-0.69 sweep invocation notes (2026-12-22 enablement;
    # 2026-12-23 parallel mode):
    #
    # 1. JOBS: KANI_JOBS (default 1). This cargo plugin's --jobs
    #    help documents "omit the flag entirely to run sequentially
    #    (i.e. one thread)" — the 0.69 release-note "verify
    #    harnesses in parallel by default" (#4705) applies to the
    #    new autoharness mode, not the classic cargo-kani path, so
    #    the DEFAULT stays serial (the standing directive, preserved
    #    unless KANI_JOBS overrides it — parallel mode is now
    #    operator-sanctioned). KANI_JOBS=N>1 passes --jobs N: N
    #    harnesses verify concurrently under the AGGREGATE watchdog
    #    budget (see run_capped above). 0.69 also ships the harness-
    #    codegen ordering heuristic (#4257) and parallel model
    #    linking (#4762) — both automatic.
    #
    # 2. UNWIND: Kani 0.69 has NO implicit default unwind bound (0.67
    #    defaulted to 10). Without an explicit bound, CAS-loop
    #    harnesses (the pml4 share-count precedent) DIVERGE — the
    #    fishtank probe unwound past 439 iterations in 46 min (kani-src
    #    logs, 2026-12-22). --default-unwind 10 restores the
    #    0.67-equivalent sweep profile (validated: the bounded pml4
    #    run verified in 139 s where the unbounded run diverged).
    #    Harnesses needing more carry their own #[kani::unwind(n)],
    #    which overrides the default; anything that legitimately needs
    #    >10 default unwind fails its unwinding assertion LOUDLY and
    #    gets recorded, which is the desired behavior (the
    #    kernel_tables.rs alloc_slice note's "8192" guidance applies
    #    only if a harness ever exercises a >10-iteration zeroing
    #    loop at kani time — none does today).
    #
    # 3. GLOBAL ASM: catalyst contains core::arch::global_asm! (the
    #    SYNTHOS-088 finding — without the bypass, cargo-kani refuses
    #    to build the crate). The single-harness path in run-kani.sh
    #    already passes this; the sweep must too.
    #
    # 4. EXPORT-JSON: in parallel mode the per-harness text blocks
    #    interleave in the log; Kani 0.68+'s --export-json (#4472)
    #    emits a machine-readable per-harness verdict file — the
    #    reconciliation-grade artifact for the verdict-paired
    #    protocol. Enabled by default in parallel mode (override
    #    path with KANI_EXPORT_JSON; disable with KANI_EXPORT_JSON=0).
    #    Serial mode keeps plain text (bit-identical to the
    #    historical sweep logs).
    KANI_ARGS=(-p catalyst --default-unwind "${KANI_DEFAULT_UNWIND:-10}" -Z unstable-options --ignore-global-asm)
    if [ "${KANI_JOBS:-1}" -gt 1 ]; then
        # --jobs requires --output-format=terse (Kani 0.69 rejects
        # the combination otherwise): per-thread interleaved output,
        # but the per-harness VERIFICATION blocks and the final
        # "Manual Harness Summary" (the reconciliation surface) keep
        # the same shape as the serial logs.
        KANI_ARGS+=(--jobs "${KANI_JOBS}" --output-format terse)
        if [ "${KANI_EXPORT_JSON:-1}" != "0" ]; then
            EXPORT_PATH="${KANI_EXPORT_JSON:-$HOME/synthos-sweep-logs/$(basename "${0%.sh}")-results-$(date +%Y%m%d-%H%M%S).json}"
            mkdir -p "$(dirname "$EXPORT_PATH")"
            echo "Exporting per-harness verdicts to $EXPORT_PATH"
            KANI_ARGS+=(-Z export-json --export-json "$EXPORT_PATH")
        fi
    fi
    run_capped cargo kani "${KANI_ARGS[@]}"
else
    echo "Running: cargo kani -p catalyst $@"
    run_capped cargo kani -p catalyst "$@"
fi

