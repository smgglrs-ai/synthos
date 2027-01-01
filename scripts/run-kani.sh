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

# Kani-0.69 enablement (2026-12-22; the #7 round made 0.69 the
# universal pin 2027-01-01): prefer the SOURCE-BUILT install
# (~/kani-src-root, built against the repo-pinned nightly
# nightly-2026-12-21; see ~/synthos-sweep-logs/kani-src-build*.log on
# fishtank) when present; every other host (CI included) uses the
# crates.io kani-verifier@0.69.0 install — the pin verification.yml
# now installs. The 0.67.0 fallback is RETIRED: its bundled rustc
# 1.93-nightly is the wall that blocked every catalyst compile
# (x86_64@0.16.0-rc.0 requires rustc 1.98 — issue #7); 0.69's
# bundled beta-2026-12-22 (Rust 1.102) clears it. The source-built
# tree stays preferred for the heavy sweeps (built against the
# repo-pinned nightly; parallel mode, corrected atomic model, no
# implicit default unwind bound — the pml4 CAS-loop divergence).
if [ -d "$HOME/kani-src-root/kani-0.69.0/bin" ]; then
    export KANI_HOME="${KANI_HOME:-$HOME/kani-src-root}"
    export PATH="$KANI_HOME/kani-0.69.0/bin:$PATH"
fi
EXPECTED_KANI_VERSION="0.69.0"

MEM_LIMIT="${KANI_MEM_LIMIT:-4G}"

# Wrap a command in a memory-limited, niced scope.
#
# OOM SAFETY (2026-12-01 finding): the systemd-run --user --scope
# wrapper CORRUPTS Kani builds on some hosts (cargo resolves TWO
# cores — E0152 duplicate lang item — observed identically on
# workstation and fishtank; suspected environment filtering in
# the scope unit changing sysroot resolution). But the uncapped
# fallback (nice only) OOM'd the WORKSTATION: an 11.3 GB cbmc hit
# the global OOM-killer (kernel log 2026-12-01 03:38). Neither
# extreme is acceptable.
#
# Resolution: a WATCHDOG — the command runs in its own session
# (setsid), and a monitor kills the whole process group if its
# summed RSS exceeds the limit. No environment filtering (the
# scope corruption), no unbounded memory (the OOM), at the cost
# of 5-second polling granularity. KANI_NO_CAP=1 still bypasses
# everything (nice only) — for the big-RAM host ONLY.
run_capped() {
    if [ "${KANI_NO_CAP:-0}" == "1" ]; then
        nice -n 19 "$@"
        return
    fi
    local limit_bytes
    limit_bytes=$(numfmt --from=iec "${KANI_MEM_LIMIT:-4G}" 2>/dev/null || echo 4294967296)
    nice -n 19 setsid "$@" &
    local pgid=$!
    (
        # STARTUP RACE (found 2026-12-22, the hard way): the first
        # kill -0 "-$pgid" can fire BEFORE setsid(2) has created
        # the process group — the child still lives in bash's
        # group — so the while-condition reads as "group gone" and
        # the watchdog exits WITHOUT EVER POLLING. This is why the
        # cap silently never fired (the 10.1GB cbmc against an 8G
        # cap). One second is ~1000x the window; if the command
        # died before setsid, the loop then exits correctly.
        sleep 1
        while kill -0 "-$pgid" 2>/dev/null; do
            # NOTE: no `local` here — the subshell is not a
            # function scope (defensive; some bash versions
            # error and kill the subshell).
            total_kb=$(ps -o rss= -g "$pgid" 2>/dev/null | awk '{s+=$1} END {print s+0}')
            if [ "$((total_kb * 1024))" -gt "$limit_bytes" ]; then
                echo "Kani watchdog: process group exceeded ${KANI_MEM_LIMIT:-4G} (${total_kb} KB RSS) — killing" >&2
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
    # FAIL CLOSED (the #7 round, 2027-01-01): this used to warn and
    # proceed — the exact path that let run 53055375839 sweep under a
    # stale cache-restored 0.67 binary after the workflow had pinned
    # 0.69 (that binary cannot compile catalyst: the MSRV wall this
    # round fixes). A mismatched binary refuses the run.
    echo "Error: Kani version mismatch — installed ${INSTALLED_VERSION}, expected ${EXPECTED_KANI_VERSION} — refusing to run (fail closed)" >&2
    echo "Install pinned version: cargo install kani-verifier@${EXPECTED_KANI_VERSION}" >&2
    exit 1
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
standalone_pkgs="catalyst-verified bootloader-uefi-verify polymer-format-verify harness-stubs libsynthos"

# SYNTHOS-088 (issue fix, 2026-12-21): local cargo-kani 0.67.0
# refuses to compile the catalyst BIN crate — "contains global
# ASM, which is not supported by Kani" (ap_trampoline.rs's
# core::arch::global_asm!, present since Phase 18C-F — the
# 2026-12-03 full-crate sweep that verified 479/479 ran on
# FISHTANK, whose environment built it; the local host did not).
# Kani's own error message prescribes the bypass:
#   -Z unstable-options --ignore-global-asm
# Soundness note: no catalyst harness touches the global asm
# (every harness is pure host-testable Rust); the flag only
# skips translating the asm itself. Applied to catalyst only —
# the other packages build without it.
CATALYST_KANI_EXTRA="-Z unstable-options --ignore-global-asm"

# KANI_HARNESS_TIMEOUT (the #7 round, 2027-01-01): when set, every
# sweep/single-package invocation passes -Z unstable-options
# --harness-timeout <value> — a harness that exceeds it defers
# LOUDLY ("CBMC timed out") and the batch continues. Motivation:
# the 0.69 bundle's CBMC 6.11 blows up ctp_protocol::proofs::
# token_service_match_found (0.24s under 0.67/CBMC 6.8 -> 51+ min
# under 0.19 on the CI runner — the version-bound wall class the
# org-wide Kani alignment round warned about); without a cap one
# pathological harness wedges the whole sweep. UNSET = the
# historical behavior (no flag) — fishtank's authoritative sweeps
# stay unbounded there (MPR legitimately runs 57m).
HARNESS_TIMEOUT_ARGS=()
if [ -n "${KANI_HARNESS_TIMEOUT:-}" ]; then
    HARNESS_TIMEOUT_ARGS=(-Z unstable-options --harness-timeout "$KANI_HARNESS_TIMEOUT")
fi

run_kani_pkg() {
    local pkg="$1"; shift
    if echo "$standalone_pkgs" | grep -qw "$pkg"; then
        echo "=== Verifying package: $pkg (standalone dir) ==="
        # Standalone crates may carry their OWN .cargo/config.toml
        # targeting the kernel custom target (build-std) — Kani
        # resolves TWO cores (E0152 duplicate lang item) unless it
        # is moved aside. OOM SAFETY (2026-12-01 finding): this
        # wrapper is the ONLY sanctioned local cargo-kani path —
        # it runs under the cgroup cap. A manual `nice`-only
        # invocation (no cap) OOM'd the workstation (11.3 GB cbmc,
        # global OOM-kill at 03:38). Heavy sweeps go to fishtank.
        local pkg_config="$pkg/.cargo/config.toml"
        local pkg_backup="$pkg/.cargo/config.toml.kani-backup"
        if [ -f "$pkg_config" ] && [ ! -f "$pkg_backup" ]; then
            mv "$pkg_config" "$pkg_backup"
            run_capped bash -c "cd '$pkg' && cargo kani $* --default-unwind '${KANI_DEFAULT_UNWIND:-10}' ${HARNESS_TIMEOUT_ARGS[*]-}" \
                || echo "Warning: $pkg verification failed"
            mv "$pkg_backup" "$pkg_config"
        else
            run_capped bash -c "cd '$pkg' && cargo kani $* --default-unwind '${KANI_DEFAULT_UNWIND:-10}' ${HARNESS_TIMEOUT_ARGS[*]-}" \
                || echo "Warning: $pkg verification failed"
        fi
    else
        echo "=== Verifying package: $pkg ==="
        if [ "$pkg" == "catalyst" ]; then
            run_capped cargo kani -p "$pkg" "$@" $CATALYST_KANI_EXTRA \
                --default-unwind "${KANI_DEFAULT_UNWIND:-10}" \
                "${HARNESS_TIMEOUT_ARGS[@]-}" \
                || echo "Warning: $pkg verification failed"
        else
            # --default-unwind 10: Kani 0.67's implicit default; 0.69
            # removed it (see run-kani-catalyst.sh note) — pinning it
            # keeps CAS-loop harnesses bounded on both versions.
            run_capped cargo kani -p "$pkg" "$@" \
                --default-unwind "${KANI_DEFAULT_UNWIND:-10}" \
                "${HARNESS_TIMEOUT_ARGS[@]-}" \
                || echo "Warning: $pkg verification failed"
        fi
    fi
}

# Run Kani with provided arguments or default to all harnesses
if [ $# -eq 0 ]; then
    # KANI_SWEEP_PKGS (the #7 round, 2027-01-01): override the
    # sweep's package set. Default = the full six-arm list (hosts
    # with the capacity for the catalyst arm — fishtank's Tier-2
    # recipe). CI sets the four CI-scale packages: under 0.69 the
    # catalyst arm COMPILES everywhere for the first time (the
    # #7 wall cleared), but the 16G/2-core runner cannot HOST it —
    # verify_multiple_process_registration alone peaks 31.9G (the
    # 093 slim model) and the 391-harness arm is hours of wall.
    # harness-stubs is a flat stub-file corpus, not a workspace
    # member — its sweep arm never resolved. The authoritative
    # catalyst sweep is fishtank's; per-commit catalyst deltas
    # gate via the tier-0 changed-file job.
    SWEEP_PKGS="${KANI_SWEEP_PKGS:-catalyst-verified catalyst bootloader-uefi-verify polymer-format-verify harness-stubs libdatapath}"
    echo "Running Kani harnesses across: $SWEEP_PKGS"
    # Run each package with harnesses sequentially
    for pkg in $SWEEP_PKGS; do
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
        # Standalone crates may carry their OWN .cargo/config.toml
        # (kernel target + build-std) — move it aside or Kani
        # resolves two cores (E0152). Same handling as
        # run_kani_pkg; the -p redirect path must not bypass it.
        #
        # --default-unwind pin (runaway audit, 2026-12-23): the
        # workspace single-harness path got this pin in 2adf786
        # (the verify_shared_memory_requires_capability pass/fail
        # anomaly); the standalone redirect path was missed. Under
        # Kani 0.69 (no implicit default bound) an unbounded
        # single-harness run can DIVERGE on CAS loops (the pml4
        # precedent: 439+ unwinds in 46 min) and never matches
        # sweep semantics for unannotated harnesses. Pin it here
        # too; per-harness #[kani::unwind(n)] still overrides.
        # KANI_HARNESS_TIMEOUT: see run_kani_pkg — env-gated deferral.
        pkg_config="$pkg/.cargo/config.toml"
        pkg_backup="$pkg/.cargo/config.toml.kani-backup"
        if [ -f "$pkg_config" ] && [ ! -f "$pkg_backup" ]; then
            mv "$pkg_config" "$pkg_backup"
            # EXIT-SAFE v2 (the #7 round, 2027-01-01 — two latent
            # bugs found in the run-51861888484 libsynthos rc=143
            # forensics): (1) `local` is invalid outside a function
            # — this block is top-level, so a SUCCESSFUL run died at
            # `local rc` under set -e (exit 1, restore skipped);
            # (2) set -e aborted a FAILING run at the run_capped
            # line BEFORE the restore — the package config stayed
            # moved-aside (only the ROOT config has a self-heal).
            # The if-shape suppresses set -e for the invocation,
            # captures the REAL exit code, and ALWAYS restores
            # before propagating it.
            if run_capped bash -c "cd '$pkg' && cargo kani ${args[*]} --default-unwind '${KANI_DEFAULT_UNWIND:-10}' ${HARNESS_TIMEOUT_ARGS[*]-}"; then
                rc=0
            else
                rc=$?
            fi
            mv "$pkg_backup" "$pkg_config"
            exit "$rc"
        else
            run_capped bash -c "cd '$pkg' && cargo kani ${args[*]} --default-unwind '${KANI_DEFAULT_UNWIND:-10}' ${HARNESS_TIMEOUT_ARGS[*]-}" || exit 1
        fi
    else
        # SYNTHOS-088: catalyst (workspace member) needs the
        # global-asm bypass — see CATALYST_KANI_EXTRA above.
        wants_catalyst=0
        for ((i=0; i<${#args[@]}-1; i++)); do
            if [ "${args[$i]}" == "-p" ] && [ "${args[$((i+1))]}" == "catalyst" ]; then
                wants_catalyst=1
            fi
        done
        if [ "$wants_catalyst" == "1" ]; then
            echo "Running: cargo kani $* $CATALYST_KANI_EXTRA"
            # --default-unwind (sweep-070 finding (Kani 0.69 sweep, 2026-12-23),
            # 2026-12-23): the single-harness path used to omit the
            # bound while the sweep pinned 10 — the SAME harness then
            # passed unbounded here and failed its unwinding assertion
            # in the sweep (the verify_shared_memory_requires_capability
            # pass/fail "anomaly" was exactly this flag gap, not
            # nondeterminism). Pin the same default so single-harness
            # invocations match sweep semantics; harness annotations
            # still override.
            run_capped cargo kani "$@" $CATALYST_KANI_EXTRA \
                --default-unwind "${KANI_DEFAULT_UNWIND:-10}" || exit 1
        else
            echo "Running: cargo kani $*"
            run_capped cargo kani "$@" \
                --default-unwind "${KANI_DEFAULT_UNWIND:-10}" || exit 1
        fi
    fi
fi
