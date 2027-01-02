#!/bin/bash
# TIER 0 verification gate: per-commit, minutes-scale.
# Build + host tests + the Kani harnesses defined in the CHANGED
# FILES. See docs/VERIFICATION_TIERS.md for the tier policy.
#
# The mapping is deliberately simple and conservative: SynthOS
# harnesses are inline `#[kani::proof]` fns in the SAME FILE as the
# code they verify (e.g. scheduler::verification inside
# catalyst/src/scheduler.rs), so "touched harnesses" = the harness
# fn names extracted from the changed files. Honest gaps, by design:
#   - Cross-file effects (a change in capability.rs feeding a
#     harness in ipc.rs) are NOT covered here — Tier 1 (touched
#     crates) and Tier 2 (full sweep) own that.
#   - Name-collision: --harness filters are substring matches, so a
#     bare name colliding across modules runs BOTH harnesses —
#     more work, never less coverage.
#   - Heavy harnesses are DEFERRED to Tier 1, never silently:
#       * default (Kani 0.69, --harness-timeout capable):
#         TIER0_TIMEOUT (default 10m) is the binding deferral
#         mechanism — a harness that times out is reported loudly
#         and re-covered at Tier 1.
#       * KANI_COMPAT=0.67 (the CI-budget mode; the selector name
#         is historical — the 091 flag archaeology retired with
#         the 0.67 binary in the #7 round, 2027-01-01): defers via
#         the explicit in-repo TIER0_DEFERRED skip list below with
#         a loud per-harness report — the tempura kani.yml
#         SKIP-table pattern. THIS IS THE CI MODE, AND THE LIST IS
#         LOAD-BEARING FOR THE JOB BUDGET, not a version shim: the
#         45m tier-0 job cannot host dynamic-timeout deferral of
#         the 19 measured giants (each burns its full
#         --harness-timeout before deferring — 19 x 10m alone
#         busts the budget), while the static list defers them at
#         zero cost. An UNKNOWN giant not in the list breaches
#         TIER0_MEM_LIMIT or the job budget and fails the gate
#         CLOSED; the fix is recording it here with its measured
#         reason.
#
# Usage:
#   ./scripts/kani-tier0.sh                      # diff vs merge-base with main
#   ./scripts/kani-tier0.sh --base <ref>         # diff vs <ref> (must resolve — fail closed)
#   ./scripts/kani-tier0.sh file1.rs file2.rs    # explicit file list
#   ./scripts/kani-tier0.sh --dry-run [...]      # resolve + report the run/deferred
#                                                 # sets only: no build, no tests, no Kani
#
# Environment: TIER0_TIMEOUT (per-harness, default 10m — default
# mode only), TIER0_MEM_LIMIT (per-run serial watchdog, default 16G —
# sized so the TIMEOUT, not run-kani.sh's 4G default cap, is the
# binding deferral mechanism), KANI_DEFAULT_UNWIND (default 10,
# same pin as the sweeps), KANI_COMPAT=0.67 (the CI-budget
# skip-list mode, see above).

set -u
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"

TIER0_TIMEOUT="${TIER0_TIMEOUT:-10m}"

BASE=""
FILES=()
DRY_RUN=0
while [ $# -gt 0 ]; do
    case "$1" in
        --base) BASE="$2"; shift 2 ;;
        --dry-run) DRY_RUN=1; shift ;;
        *) FILES+=("$1"); shift ;;
    esac
done

# FAIL CLOSED: an explicit --base that does not resolve would make
# the diff below silently enumerate nothing — a vacuous pass. A
# base that cannot be resolved refuses the run instead.
if [ -n "$BASE" ] && ! git rev-parse --verify --quiet "${BASE}^{commit}" >/dev/null 2>&1; then
    echo "kani-tier0: explicit base '$BASE' does not resolve to a commit — refusing to run an empty enumeration (fail closed)" >&2
    exit 1
fi

# Which files changed?
if [ ${#FILES[@]} -eq 0 ]; then
    if [ -z "$BASE" ]; then
        BASE=$(git merge-base HEAD main 2>/dev/null || echo "")
        if [ -z "$BASE" ]; then
            echo "kani-tier0: no main merge-base (detached/initial?) — falling back to HEAD~1" >&2
            BASE="HEAD~1"
        fi
    fi
    echo "=== Tier 0: changed files vs $BASE ==="
    mapfile -t FILES < <(git diff --name-only "$BASE" -- '*.rs' 2>/dev/null)
else
    echo "=== Tier 0: explicit file list ==="
fi

if [ ${#FILES[@]} -eq 0 ]; then
    echo "No changed .rs files — nothing to do."
    exit 0
fi

# File -> Kani package. Files outside these prefixes carry no
# Kani harnesses (host tests cover them; run-tests.sh below).
pkg_for_file() {
    case "$1" in
        catalyst/src/*)                 echo catalyst ;;
        catalyst-verified/src/*)        echo catalyst-verified ;;
        libdatapath/src/*)              echo libdatapath ;;
        polymer-format-verify/src/*)    echo polymer-format-verify ;;
        bootloader-uefi-verify/src/*)   echo bootloader-uefi-verify ;;
        harness-stubs/src/*)            echo harness-stubs ;;
        libsynthos/src/*)               echo libsynthos ;;
        *)                              echo "" ;;
    esac
}

# Extract harness fn names from a file: the next `fn <name>(` after
# each #[kani::proof] attribute (attributes/comments may sit between).
extract_harnesses() {
    awk '
        /#[[]kani::proof[]]/ { wait=1; next }
        wait && match($0, /fn [A-Za-z0-9_]+\(/) {
            print substr($0, RSTART+3, RLENGTH-4); wait=0
        }
    ' "$1"
}

# TIER0_DEFERRED — the KANI_COMPAT=0.67 skip list (see header).
# Criterion: harnesses that cannot fit the per-commit CI budget —
# VT-class giants AND asm-barrier harnesses (unrunnable-by-
# construction at any budget: the proof path crosses real inline
# asm, Kani aborts UNDETERMINED; the extraction fix is owed on
# the tracking issue, issue #6).
# Every entry is MEASURED (Kani 0.69, fishtank, the sweep-070 tree —
# the runaway-audit top-20 VT table, docs/content/docs/verification/
# runaway-audit.md): each is >=400 s VT, and the top-20 class is 91%
# of total sweep VT — exactly what --harness-timeout would defer
# dynamically on 0.69. The two top-20 runaways that were RE-SCOPED
# to concrete periods (verify_admission_accepts,
# verify_task_utilization_fp) are deliberately NOT here: they
# complete in seconds now. Keep entries one line, reason included.
declare -A TIER0_DEFERRED
TIER0_DEFERRED[verify_capability_table_capacity]="measured VT 2,575s under Kani 0.69 (top-20 #1; SSA/model size, 2,992 VCCs) — alone it consumes the CI tier-0 job budget"
TIER0_DEFERRED[verify_quantum_reset_on_schedule]="measured VT 1,259s under Kani 0.69 (top-20 #3; SSA/model size, 3,797 VCCs)"
TIER0_DEFERRED[verify_edf_queue_symbolic_deadlines]="measured VT 1,096s under Kani 0.69 (top-20 #4; SSA-bound)"
TIER0_DEFERRED[verify_smp_yield_returns_to_queue]="measured VT 1,060s under Kani 0.69 (top-20 #6; SSA/model size)"
TIER0_DEFERRED[verify_block_removes_current]="measured VT 1,030s under Kani 0.69 (top-20 #7; SSA/model size)"
TIER0_DEFERRED[verify_yield_requeues]="measured VT 1,023s under Kani 0.69 (top-20 #8; SSA/model size)"
TIER0_DEFERRED[verify_block_requires_current]="measured VT 863s under Kani 0.69 (top-20 #9; SSA/model size)"
TIER0_DEFERRED[verify_end_to_end_syscall_ipc_workflow]="measured VT 820s under Kani 0.69 (top-20 #10; SSA/model size; hit 4.24G RSS in the 2026-12-23 tier-0 sanity run)"
TIER0_DEFERRED[verify_max_processes_limit]="measured VT 809s under Kani 0.69 (top-20 #11; SSA/model size)"
TIER0_DEFERRED[verify_clear_resets_per_cpu]="measured VT 807s under Kani 0.69 (top-20 #12; SSA/model size)"
TIER0_DEFERRED[verify_smp_block_clears_per_cpu]="measured VT 796s under Kani 0.69 (top-20 #13; SSA/model size)"
TIER0_DEFERRED[verify_no_double_scheduling]="measured VT 581s under Kani 0.69 (top-20 #14; SSA/model size)"
TIER0_DEFERRED[verify_unblock_adds_to_queue]="measured VT 557s under Kani 0.69 (top-20 #15; SSA/model size)"
TIER0_DEFERRED[verify_send_unblocks_to_runnable_not_running]="measured VT 555s under Kani 0.69 (top-20 #16; SSA/model size)"
TIER0_DEFERRED[verify_block_clears_current]="measured VT 550s under Kani 0.69 (top-20 #17; SSA/model size)"
TIER0_DEFERRED[verify_block_sets_state]="measured VT 543s under Kani 0.69 (top-20 #18; SSA/model size)"
TIER0_DEFERRED[verify_unblock_sets_state]="measured VT 543s under Kani 0.69 (top-20 #19; SSA/model size)"
TIER0_DEFERRED[verify_receive_returns_none_on_empty_queue]="measured VT 402s under Kani 0.69 (top-20 #20; SSA/model size)"
TIER0_DEFERRED[verify_activations_totality]="measured VT 430s under Kani 0.69 on fishtank (2027-01-01, the finite-domain input-model fix: 8 symbolic f32s through softmax/layernorm float arithmetic; was 484s with 5 reachable NaN-check failures under the raw any-bit-pattern model) — float-solver-bound, projects over the CI 2-core tier-0 budget; the fishtank sweep arm is authoritative"
TIER0_DEFERRED[verify_multiple_process_registration]="structural giant — the SYNTHOS-093 cfg(kani)-slim model COMPLETES at 57m17s wall / 31.9G peak (sweep-budget-class; fat model never completed: 32G/48G watchdog kills) but the CI tier-0 budget still kills the slim model (16G: 24m34s / 17.5G) — the authoritative sweep owns it"
TIER0_DEFERRED[verify_getpid_returns_valid_pid]="asm-barrier harness — the proof path crosses syscall::invoke's real asm!(syscall) (Kani aborts UNDETERMINED); unrunnable-by-construction at ANY budget, extraction fix owed (#6); proven pre-existing: identical 2-verified/2-failed verdict at main e46652d and the fpu-context tip (2026-12-25 direct runs, ~/synthos-sweep-logs/fpu-tier1-20261225-A.log)"
TIER0_DEFERRED[verify_debug_print_valid_message]="asm-barrier harness — the proof path crosses syscall::invoke's real asm!(syscall) (Kani aborts UNDETERMINED); unrunnable-by-construction at ANY budget, extraction fix owed (#6); proven pre-existing: identical 2-verified/2-failed verdict at main e46652d and the fpu-context tip (2026-12-25 direct runs, ~/synthos-sweep-logs/fpu-tier1-20261225-A.log)"
TIER0_DEFERRED[verify_pixel_offset_within_fb]="SAT-backend multiplier wall (minimized 2027-01-02, the #11 round 2): the two-product assert (y*stride + 4x + 3 < height*stride) is the upstream-documented CDCL-hard class (kani#5447 open; cbmc#1649 closed-as-known) — Minisat/CaDiCaL/Kissat/Z3 all spin >=150s on a zero-Kani plain-C repro (built-in OpenSMT2 errors; --no-sat-preprocessor no help), the width-ladder cliff sits between 7- and 9-bit operands (25s at b=7, >90s at b=9; the harness is b=11); the spin is the SAT SOLVE (SSA-to-SAT conversion measures 5.0-5.7ms — the 2027-01-01 conversion-pipeline mechanism was a low-verbosity artifact, and its slack probe failed by keeping both products); the factored one-product restructure ((height-y)*stride - 4x > 3) verifies in <1s on Minisat and CaDiCaL and is the owner-gated fix path (bitwuzla is no alternative: kani#5096 unsoundness on checked arith); property mathematically proven (slack >= 4), all 6 peripheral overflow checks UNSAT in ms"

# SKIP-table hygiene (tempura pattern): a stale entry — a harness
# renamed or deleted in-tree — would rot the table silently. Refuse
# the run so the table gets pruned. Consulted in 0.67 mode only
# (the only mode that filters with it).
if [ "${KANI_COMPAT:-}" = "0.67" ]; then
    declare -A __in_tree=()
    while IFS= read -r -d '' f; do
        while read -r h; do
            [ -n "$h" ] && __in_tree[$h]=1
        done < <(extract_harnesses "$f")
    done < <(find catalyst/src catalyst-verified/src libdatapath/src \
        polymer-format-verify/src bootloader-uefi-verify/src harness-stubs/src \
        libsynthos/src -name '*.rs' -print0 2>/dev/null)
    __stale=()
    for h in "${!TIER0_DEFERRED[@]}"; do
        [ -z "${__in_tree[$h]:-}" ] && __stale+=("$h")
    done
    if [ ${#__stale[@]} -gt 0 ]; then
        echo "kani-tier0: TIER0_DEFERRED lists harnesses that do not exist in-tree: ${__stale[*]} — prune the table (fail closed)" >&2
        exit 1
    fi
fi

# Group changed files by package, collecting harness names. In
# KANI_COMPAT=0.67 mode the skip list splits each package's set into
# RUN (PKG_HARNESSES) and DEFERRED (PKG_DEFERRED), reported loudly
# per harness — deferred != failed; the gate exits 0 and Tier 1 /
# the authoritative sweep own the deferred coverage.
declare -A PKG_HARNESSES
declare -A PKG_DEFERRED
declare -A PKG_HAS_FILES
# TOTAL_PKGS (the #7 round): a scalar emptiness counter. bash 5.3
# under `set -u` treats a declared-but-empty associative array as
# UNBOUND in ${#arr[@]} — the dry-run and post-build emptiness
# checks printed "unbound variable" errors into an otherwise-green
# log whenever the changed-file set mapped to zero Kani packages
# (found live 2027-01-01 via a --dry-run with a non-package file
# list). The scalar is version-agnostic; the arrays stay as they
# were for the non-empty paths.
TOTAL_PKGS=0
TOTAL_DEFERRED=0
for f in "${FILES[@]}"; do
    [ -f "$f" ] || continue
    pkg=$(pkg_for_file "$f")
    [ -z "$pkg" ] && continue
    if [ -z "${PKG_HAS_FILES[$pkg]:-}" ]; then
        PKG_HAS_FILES[$pkg]=1
        TOTAL_PKGS=$((TOTAL_PKGS + 1))
    fi
    while read -r h; do
        [ -n "$h" ] || continue
        if [ "${KANI_COMPAT:-}" = "0.67" ] && [ -n "${TIER0_DEFERRED[$h]:-}" ]; then
            echo "kani-tier0: DEFERRED (recorded, not run at Tier 0): $h — ${TIER0_DEFERRED[$h]}"
            PKG_DEFERRED[$pkg]="${PKG_DEFERRED[$pkg]:-}$h "
            TOTAL_DEFERRED=$((TOTAL_DEFERRED + 1))
        else
            PKG_HARNESSES[$pkg]="${PKG_HARNESSES[$pkg]:-}$h "
        fi
    done < <(extract_harnesses "$f")
done

# --dry-run: report the resolution (base -> files -> run/deferred
# sets) without building, testing, or invoking Kani. The fail-closed
# checks above (unresolvable base, stale table) still fire.
if [ "$DRY_RUN" = "1" ]; then
    echo "=== Tier 0: DRY RUN — no build, no host tests, no Kani ==="
    if [ "$TOTAL_PKGS" -eq 0 ]; then
        echo "=== Tier 0: no Kani packages touched — build + host tests only ==="
    else
        for pkg in "${!PKG_HAS_FILES[@]}"; do
            run_list="${PKG_HARNESSES[$pkg]:-}"
            def_list="${PKG_DEFERRED[$pkg]:-}"
            echo "--- $pkg: $(echo "$run_list" | wc -w) to run, $(echo "$def_list" | wc -w) deferred"
            [ -n "$run_list" ] && echo "    RUN: $run_list"
            [ -n "$def_list" ] && echo "    DEFERRED: $def_list"
        done
    fi
    echo "=== Tier 0: dry run complete (mode: KANI_COMPAT=${KANI_COMPAT:-0.69-default}) ==="
    exit 0
fi

echo "=== Tier 0: build (workspace) ==="
export PATH="$HOME/.cargo/bin:$PATH"
cargo build --workspace --quiet || { echo "kani-tier0: BUILD FAILED"; exit 1; }

echo "=== Tier 0: host tests ==="
"$SCRIPT_DIR/run-tests.sh" --quiet || { echo "kani-tier0: HOST TESTS FAILED"; exit 1; }

rc=0
if [ "$TOTAL_PKGS" -eq 0 ]; then
    echo "=== Tier 0: no Kani packages touched — build + host tests only ==="
    exit 0
fi

for pkg in "${!PKG_HAS_FILES[@]}"; do
    harnesses="${PKG_HARNESSES[$pkg]:-}"
    deferred="${PKG_DEFERRED[$pkg]:-}"
    if [ -n "$deferred" ]; then
        nd=$(echo "$deferred" | wc -w)
        echo "kani-tier0: NOTE — $nd heavy harness(es) in $pkg DEFERRED by the 0.67-mode skip list (see the DEFERRED lines above); Tier 1 / the authoritative sweep own them" >&2
    fi
    if [ -z "$harnesses" ]; then
        if [ -n "$deferred" ]; then
            echo "=== Tier 0: $pkg — every touched harness DEFERRED (build + host tests above still gated) ==="
        else
            echo "=== Tier 0: $pkg touched, but no harnesses in the changed files — Tier 1 owns cross-file coverage ==="
        fi
        continue
    fi
    n=$(echo "$harnesses" | wc -w)
    echo "=== Tier 0: $pkg — $n touched harness(es) ==="
    # TIER0_MEM_LIMIT (default 16G): run-kani.sh's own watchdog defaults
    # to 4G (the historical single-harness cap) — a touched-file batch
    # can legitimately include a multi-GB giant, and a watchdog kill is
    # a WHOLE-RUN kill that also takes out every harness queued behind
    # it (found live in the 2026-12-23 sanity run: verify_end_to_end_
    # syscall_ipc_workflow hit 4.24G during SSA conversion and the 4G
    # kill pre-empted the graceful 10m --harness-timeout deferral).
    # 16G keeps the TIMEOUT the binding deferral mechanism; raise it
    # only with a reason. In KANI_COMPAT=0.67 mode the skip list has
    # already removed the known giants, so a breach here is an UNKNOWN
    # giant — the honest red gate that gets it recorded.
    if [ "${KANI_COMPAT:-}" = "0.67" ]; then
        args=(-p "$pkg")
    else
        args=(-p "$pkg" -Z unstable-options --harness-timeout "$TIER0_TIMEOUT")
    fi
    for h in $harnesses; do
        args+=(--harness "$h")
    done
    # Capture output: the DEFERRED report greps the harness-timeout
    # markers out of the run (heavy harnesses defer to Tier 1 —
    # visible, not silent, and never counted as pass or fail here).
    # /tmp/opencode exists on the agent hosts but NOT on CI runners —
    # create it (or fall back to a plain mktemp) so the capture works
    # everywhere.
    mkdir -p /tmp/opencode 2>/dev/null || true
    out=$(mktemp /tmp/opencode/kani-tier0-XXXXXX.log 2>/dev/null || mktemp)
    KANI_MEM_LIMIT="${TIER0_MEM_LIMIT:-16G}" \
        "$SCRIPT_DIR/run-kani.sh" "${args[@]}" 2>&1 | tee "$out"
    prc=${PIPESTATUS[0]}
    # DEFERRED != FAILED: a harness that times out is Tier 1's work,
    # not a Tier 0 failure. Kani's timeout victims print the SAME
    # failure lines as real failures ("VERIFICATION:- FAILED" +
    # "Verification failed for - <name>") plus one distinguishing
    # "CBMC timed out." marker each (verified live 2026-12-23: 49
    # touched harnesses, 48 pass, the giant times out at 3m and is
    # the only "failure"). Only real failures — or an errored/kill'd
    # run that never finished the batch — fail the gate.
    nfailed=$(grep -c "^Verification failed for" "$out" || true)
    ntimedout=$(grep -c "CBMC timed out" "$out" || true)
    real_failed=$(( nfailed > ntimedout ? nfailed - ntimedout : 0 ))
    if [ "$real_failed" -gt 0 ]; then
        echo "kani-tier0: $pkg verification FAILED ($real_failed harness(es)) — see above" >&2
        rc=1
    elif [ $prc -ne 0 ] && [ "$ntimedout" -eq 0 ]; then
        # Nonzero rc with no timeouts and no failures: the run itself
        # errored or was watchdog-killed before finishing the batch.
        echo "kani-tier0: $pkg run errored/killed (rc=$prc) before completing the batch — see above" >&2
        rc=1
    fi
    if [ "$ntimedout" -gt 0 ]; then
        echo "kani-tier0: NOTE — $ntimedout harness(es) in $pkg exceeded the ${TIER0_TIMEOUT} timeout (see 'CBMC timed out' above); DEFERRED to Tier 1" >&2
        TOTAL_DEFERRED=$((TOTAL_DEFERRED + ntimedout))
    fi
    rm -f "$out"
done

if [ $rc -eq 0 ]; then
    if [ "$TOTAL_DEFERRED" -gt 0 ]; then
        echo "=== Tier 0: PASS — $TOTAL_DEFERRED heavy harness(es) DEFERRED (loudly above; re-covered at Tier 1 / the authoritative sweep) ==="
    else
        echo "=== Tier 0: PASS (deferred heavy harnesses, if any, re-covered at Tier 1) ==="
    fi
else
    echo "=== Tier 0: FAIL ===" >&2
fi
exit $rc
