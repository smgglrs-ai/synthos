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

# Standalone (workspace-excluded) crates verified from their own
# directories — the single source of truth for both the self-heal
# below and run_kani_pkg's config handling.
standalone_pkgs="catalyst-verified bootloader-uefi-verify polymer-format-verify harness-stubs libsynthos"

# Self-heal: a previous run killed with SIGKILL (e.g. OOM) cannot
# run its restore trap. If a backup exists without a live config,
# restore it before doing anything else.
if [ -f "$PROJECT_ROOT/.cargo/config.toml.kani-backup" ] && [ ! -f "$PROJECT_ROOT/.cargo/config.toml" ]; then
    echo "WARNING: found orphaned Kani backup — restoring .cargo/config.toml"
    mv "$PROJECT_ROOT/.cargo/config.toml.kani-backup" "$PROJECT_ROOT/.cargo/config.toml"
fi

# Self-heal, PACKAGE level (the #12 hygiene finding, found live): the
# same SIGKILL window exists for each standalone package's config —
# the root self-heal above covers only the workspace config, and a
# killed sweep left e.g. catalyst-verified/.cargo/config.toml.kani-backup
# orphaned (reproduced: the framebuffer repro kill). The next run's
# `if [ -f $pkg_config ] && [ ! -f $pkg_backup ]` guard then silently
# runs WITHOUT the kernel-target config moved aside — restoring the
# E0152 duplicate-core wall as a confusing per-crate failure instead
# of the honest stale-state report.
for spkg in $standalone_pkgs; do
    if [ -f "$PROJECT_ROOT/$spkg/.cargo/config.toml.kani-backup" ] && [ ! -f "$PROJECT_ROOT/$spkg/.cargo/config.toml" ]; then
        echo "WARNING: found orphaned Kani backup for $spkg — restoring $spkg/.cargo/config.toml"
        mv "$PROJECT_ROOT/$spkg/.cargo/config.toml.kani-backup" "$PROJECT_ROOT/$spkg/.cargo/config.toml"
    fi
done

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
# them ("not found in this workspace"). Defined above the self-heal
# so both share the one list.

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

# Sweep RED accounting (the #12 fail-closed coverage work): an arm
# that dies mid-run must never exit as a silent "Warning" — every
# unwritten/unstarted harness is a RED, and the sweep's exit code
# says so.
SWEEP_RED_ARMS=""
SWEEP_RED_COUNT=0
sweep_record_red() {
    SWEEP_RED_ARMS="${SWEEP_RED_ARMS:+$SWEEP_RED_ARMS }$1"
    SWEEP_RED_COUNT=$((SWEEP_RED_COUNT + 1))
}

run_kani_pkg() {
    local pkg="$1"; shift
    local pkg_config="$pkg/.cargo/config.toml"
    local pkg_backup="$pkg/.cargo/config.toml.kani-backup"
    local is_standalone=0
    if echo "$standalone_pkgs" | grep -qw "$pkg"; then
        is_standalone=1
    fi

    # ONE cargo-kani invocation for this package, under the cap, with
    # the standalone package config ALWAYS restored and the REAL exit
    # code returned. Fail-closed (#12): the old `|| echo "Warning:
    # $pkg verification failed"` swallowed the arm's rc — a package
    # arm that died mid-run (watchdog kill, timeout wall) exited as a
    # warning and the sweep reported rc=0, vacuous-passing every
    # unstarted harness behind the kill point (~120 catalyst-verified
    # + ~115 libdatapath harnesses never ran in both authoritative
    # sweeps; the #7 round's LEG 2 + CI 53077315552). Callers record
    # REDs; nothing is swallowed.
    #
    # Standalone crates may carry their OWN .cargo/config.toml
    # targeting the kernel custom target (build-std) — Kani resolves
    # TWO cores (E0152 duplicate lang item) unless it is moved aside.
    # OOM SAFETY (2026-12-01 finding): this wrapper is the ONLY
    # sanctioned local cargo-kani path — it runs under the watchdog
    # cap. A manual `nice`-only invocation (no cap) OOM'd the
    # workstation (11.3 GB cbmc, global OOM-kill at 03:38). Heavy
    # sweeps go to fishtank.
    kani_pkg_invoke() {
        local rc=0
        if [ "$is_standalone" == "1" ]; then
            if [ -f "$pkg_config" ] && [ ! -f "$pkg_backup" ]; then
                mv "$pkg_config" "$pkg_backup"
                # EXIT-SAFE (the #7 round's libsynthos forensics): the
                # if-shape suppresses set -e for the invocation, captures
                # the REAL exit code, and ALWAYS restores before
                # propagating it.
                if run_capped bash -c "cd '$pkg' && cargo kani $* --default-unwind '${KANI_DEFAULT_UNWIND:-10}' ${HARNESS_TIMEOUT_ARGS[*]-}"; then
                    rc=0
                else
                    rc=$?
                fi
                mv "$pkg_backup" "$pkg_config"
            else
                if run_capped bash -c "cd '$pkg' && cargo kani $* --default-unwind '${KANI_DEFAULT_UNWIND:-10}' ${HARNESS_TIMEOUT_ARGS[*]-}"; then
                    rc=0
                else
                    rc=$?
                fi
            fi
        else
            if [ "$pkg" == "catalyst" ]; then
                if run_capped cargo kani -p "$pkg" "$@" $CATALYST_KANI_EXTRA \
                    --default-unwind "${KANI_DEFAULT_UNWIND:-10}" \
                    "${HARNESS_TIMEOUT_ARGS[@]-}"; then
                    rc=0
                else
                    rc=$?
                fi
            else
                # --default-unwind 10: Kani 0.67's implicit default; 0.69
                # removed it (see run-kani-catalyst.sh note) — pinning it
                # keeps CAS-loop harnesses bounded on both versions.
                if run_capped cargo kani -p "$pkg" "$@" \
                    --default-unwind "${KANI_DEFAULT_UNWIND:-10}" \
                    "${HARNESS_TIMEOUT_ARGS[@]-}"; then
                    rc=0
                else
                    rc=$?
                fi
            fi
        fi
        return $rc
    }

    # Per-harness discovery for KANI_PER_HARNESS mode. Primary: kani's
    # OWN list (the same metadata collection the run uses — the +92
    # class of #11 proved source-grepping #[kani::proof] can drift
    # from what the pinned binary actually runs). Fallback: the
    # tier-0 awk extraction (bare fn names; run WITHOUT --exact since
    # they are not fully qualified). Emits one harness name per line.
    discover_harnesses() {
        local list_json="target/kani/kani-list.json"
        local out list_rc=1
        if [ "$is_standalone" == "1" ]; then
            out="$pkg/$list_json"
            rm -f "$out"
            if run_capped bash -c "cd '$pkg' && cargo kani list --format json" >/dev/null 2>&1; then
                list_rc=0
            fi
        else
            out="$list_json"
            rm -f "$out"
            if run_capped cargo kani -p "$pkg" list --format json >/dev/null 2>&1; then
                list_rc=0
            fi
        fi
        if [ "$list_rc" -eq 0 ] && [ -f "$out" ]; then
            if python3 - "$out" <<'PYEOF' 2>/dev/null
import json, sys
names = []
def walk(o):
    if isinstance(o, dict):
        for k, v in o.items():
            if k == "harnesses" and isinstance(v, list):
                names.extend(str(h) for h in v if isinstance(h, str))
            else:
                walk(v)
    elif isinstance(o, list):
        for x in o:
            walk(x)
walk(json.load(open(sys.argv[1])))
for n in names:
    print(n)
PYEOF
            then
                return 0
            fi
        fi
        # Fallback: source extraction (tier-0's awk). Names are BARE fn
        # names — the caller must not pass --exact for these.
        echo "__BARE_NAMES__"
        find "$pkg/src" -name '*.rs' -print0 2>/dev/null | xargs -0 awk '
            /#[[]kani::proof[]]/ { wait=1; next }
            wait && match($0, /fn [A-Za-z0-9_]+\(/) {
                print substr($0, RSTART+3, RLENGTH-4); wait=0
            }
        ' 2>/dev/null
    }

    echo "=== Verifying package: $pkg ==="
    mkdir -p /tmp/opencode 2>/dev/null || true
    local arm_log
    arm_log=$(mktemp /tmp/opencode/kani-arm-XXXXXX.log 2>/dev/null || mktemp)

    if [ "${KANI_PER_HARNESS:-0}" == "1" ]; then
        # PER-HARNESS ISOLATION (the #12 sweep-robustness mechanism):
        # each harness runs in its OWN run_capped process group, so a
        # watchdog kill (memory) or a crash costs exactly ONE harness
        # verdict — recorded RED — instead of silencing the arm's
        # module-order tail. Every discovered harness MUST end the run
        # classified (S / F / timeout-deferred / DIED); an
        # unclassified harness is a RED, never a silent skip.
        echo "--- $pkg: per-harness isolation (KANI_PER_HARNESS=1) ---"
        local names exact_flag arm_rc=0 n_ok=0 n_fail=0 n_defer=0 n_died=0
        local discovered
        discovered=$(discover_harnesses)
        exact_flag="--exact"
        if printf '%s\n' "$discovered" | grep -q "^__BARE_NAMES__$"; then
            exact_flag=""
            echo "--- $pkg: cargo kani list unavailable — source-grep fallback (no --exact) ---" >&2
        fi
        local total
        total=$(printf '%s\n' "$discovered" | grep -v "^__BARE_NAMES__$" | grep -c . || true)
        if [ "$total" -eq 0 ]; then
            echo "SWEEP-ARM-RED: $pkg — harness discovery found ZERO harnesses (discovery failure is a RED, never a green arm)" >&2
            sweep_record_red "$pkg(discovery)"
            rm -f "$arm_log"
            return 1
        fi
        echo "--- $pkg: discovered $total harness(es) ---"
        local h h_log h_rc verdict
        while IFS= read -r h; do
            [ -z "$h" ] && continue
            [ "$h" == "__BARE_NAMES__" ] && continue
            h_log=$(mktemp /tmp/opencode/kani-h-XXXXXX.log 2>/dev/null || mktemp)
            # RC CAPTURE FIX (the 0.70 round, 2027-01-01): the old
            # if-shape branched on TEE's exit status — tee succeeds even
            # when the harness died — so h_rc never carried the real rc
            # (the DIED forensics line printed rc=0 for killed
            # harnesses). Bare pipeline + immediate PIPESTATUS[0] read,
            # the kani-tier0.sh:303 idiom. set -e suspended for the
            # pair so the isolation loop keeps classifying neighbors.
            set +e
            kani_pkg_invoke --harness "$h" $exact_flag 2>&1 | tee "$h_log" >> "$arm_log"
            h_rc=${PIPESTATUS[0]}
            set -e
            if grep -q "CBMC timed out" "$h_log"; then
                verdict="DEFERRED"
                n_defer=$((n_defer + 1))
                echo "--- $pkg: $h DEFERRED (CBMC timed out — re-covered by the unbounded authoritative sweep)" >&2
            elif grep -q "VERIFICATION:- SUCCESSFUL" "$h_log"; then
                verdict="SUCCESS"
                n_ok=$((n_ok + 1))
            elif grep -q "VERIFICATION:- FAILED" "$h_log"; then
                verdict="FAIL"
                n_fail=$((n_fail + 1))
                echo "SWEEP-HARNESS-RED: $pkg :: $h — VERIFICATION FAILED (recorded finding)" >&2
            else
                # No verdict line at all: the invocation died (watchdog
                # kill, crash, compile error). The harness is UNVERDICTED
                # — a RED, never a silent skip.
                verdict="DIED"
                n_died=$((n_died + 1))
                echo "SWEEP-HARNESS-RED: $pkg :: $h — DIED rc=$h_rc without a verdict (watchdog kill / crash — recorded, neighbors still run)" >&2
            fi
            # Machine-readable per-harness marker (distinct namespace:
            # the raw kani stream in arm_log stays reconcile-sweeps.py
            # compatible; DIED harnesses are intentionally ABSENT from
            # that stream — reconciliation reports them as missing).
            echo "SWEEP-HARNESS-VERDICT: $pkg :: $h $verdict" >> "$arm_log"
            rm -f "$h_log"
        done <<< "$discovered"
        # Coverage assertion: every discovered harness classified.
        local classified=$((n_ok + n_fail + n_defer + n_died))
        if [ "$classified" -ne "$total" ]; then
            echo "SWEEP-ARM-RED: $pkg — $((total - classified)) discovered harness(es) never classified (unrun = RED, never a silent skip)" >&2
            n_died=$((n_died + (total - classified)))
            arm_rc=1
        fi
        if [ $n_fail -gt 0 ] || [ $n_died -gt 0 ]; then
            arm_rc=1
            sweep_record_red "$pkg(F=$n_fail,DIED=$n_died)"
        fi
        echo "=== $pkg ARM SUMMARY: $total harnesses — $n_ok SUCCESS, $n_fail FAIL, $n_defer DEFERRED(timeout), $n_died DIED ==="
        cat "$arm_log" >> "${KANI_ARM_APPEND:-/dev/null}" 2>/dev/null || true
        rm -f "$arm_log"
        return $arm_rc
    fi

    # BATCH mode (default): one invocation, fail-closed accounting.
    # RC CAPTURE FIX (the 0.70 round's probe finding, 2027-01-01): the
    # old if-shape branched on TEE's exit status — tee succeeds even
    # when the arm died or failed, so rc was ALWAYS 0, the
    # completed-with-failures class never fired, and SWEEP-GREEN could
    # print over FAILED verdicts (live: the sweep12 catalyst-verified
    # arm — 305 verdicts, 2 F — classified GREEN; only the count-based
    # classes fired; CI's own VERIFICATION:- FAILED grep is what kept
    # the job honestly red). The bare pipeline + immediate
    # PIPESTATUS[0] read mirrors kani-tier0.sh:303. set -e is suspended
    # for the pair: a tee failure (broken artifact write) must not
    # abort the remaining arms — it lands in this arm's counts and the
    # arm is RED.
    local rc=0
    set +e
    kani_pkg_invoke "$@" 2>&1 | tee "$arm_log"
    rc=${PIPESTATUS[0]}
    set -e
    local n_checks n_verdicts
    n_checks=$(grep -c "^Checking harness " "$arm_log" || true)
    n_verdicts=$(grep -c "^VERIFICATION:- " "$arm_log" || true)
    # Three RED classes, each loud and each distinct:
    #   (1) nothing ran (compile/launch failure) — the WHOLE arm is unrun;
    #   (2) mid-arm death (watchdog kill, timeout wall) — checks exist
    #       without verdicts: the tail after the last verdict is UNRUN;
    #   (3) completed with failures — every verdict present, some are
    #       FAILED (recorded findings, the standing-red class).
    # The old code exited 0 through all three (the `|| echo` swallow).
    if [ "$n_checks" -eq 0 ]; then
        echo "SWEEP-ARM-RED: $pkg — rc=$rc and ZERO harnesses ran (compile/launch failure — the whole arm is unrun = RED, never a silent skip)" >&2
        sweep_record_red "$pkg(no-run)"
        cat "$arm_log" >> "${KANI_ARM_APPEND:-/dev/null}" 2>/dev/null || true
        rm -f "$arm_log"
        return 1
    fi
    if [ "$n_verdicts" -lt "$n_checks" ]; then
        echo "SWEEP-ARM-RED: $pkg — rc=$rc, $n_checks checked but only $n_verdicts verdicted: the arm DIED mid-run and the tail after the last verdict is UNRUN = RED, never a silent skip" >&2
        sweep_record_red "$pkg(coverage)"
        cat "$arm_log" >> "${KANI_ARM_APPEND:-/dev/null}" 2>/dev/null || true
        rm -f "$arm_log"
        return 1
    fi
    if [ "$rc" -ne 0 ]; then
        echo "SWEEP-ARM-RED: $pkg — arm completed all $n_verdicts verdicts but exited rc=$rc (recorded findings — see the FAILED lines)" >&2
        sweep_record_red "$pkg(rc=$rc)"
        cat "$arm_log" >> "${KANI_ARM_APPEND:-/dev/null}" 2>/dev/null || true
        rm -f "$arm_log"
        return 1
    fi
    cat "$arm_log" >> "${KANI_ARM_APPEND:-/dev/null}" 2>/dev/null || true
    rm -f "$arm_log"
    return 0
}

# Run Kani with provided arguments or default to all harnesses
if [ $# -eq 0 ]; then
    # KANI_SWEEP_PKGS (the #7 round, 2027-01-01): override the
    # sweep's package set. Default = the five real arms (hosts with
    # the capacity for the catalyst arm — fishtank's Tier-2 recipe).
    # CI sets the four CI-scale packages: under 0.69 the catalyst arm
    # COMPILES everywhere for the first time (the #7 wall cleared),
    # but the 16G/2-core runner cannot HOST it —
    # verify_multiple_process_registration alone peaks 31.9G (the
    # 093 slim model) and the 391-harness arm is hours of wall.
    # harness-stubs was REMOVED from the default list (the #12
    # fail-closed accounting): it is a flat stub-file corpus with no
    # Cargo.toml — its arm can never resolve (the #7 round's
    # "never resolved" finding) — and under the RED-accounting sweep
    # a permanently-dead arm would make every sweep rc meaningless.
    # The authoritative catalyst sweep is fishtank's; per-commit
    # catalyst deltas gate via the tier-0 changed-file job.
    SWEEP_PKGS="${KANI_SWEEP_PKGS:-catalyst-verified catalyst bootloader-uefi-verify polymer-format-verify libdatapath}"
    echo "Running Kani harnesses across: $SWEEP_PKGS"
    # Run each package with harnesses sequentially. An arm failure
    # (death, coverage hole, or real proof failures) is RECORDED and
    # the sweep continues — the arms are independent — but the sweep's
    # exit code is fail-closed: any RED arm makes the sweep non-zero
    # (the #12 vacuous-pass fix; the old `|| echo` shape let a
    # watchdog-killed four-package leg report rc=0).
    for pkg in $SWEEP_PKGS; do
        if ! run_kani_pkg "$pkg"; then
            # run_kani_pkg already recorded the RED and said why.
            :
        fi
    done
    if [ "$SWEEP_RED_COUNT" -gt 0 ]; then
        echo "SWEEP-RED: $SWEEP_RED_COUNT arm(s) with RED findings: $SWEEP_RED_ARMS — unrun/failed harnesses are recorded, never a silent skip" >&2
        exit 1
    fi
    echo "SWEEP-GREEN: every arm completed with zero RED findings"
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
