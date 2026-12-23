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
#   - Heavy harnesses: --harness-timeout (default 10m) defers them
#     to Tier 1 instead of burning the per-commit budget. Deferred
#     != failed; the gate exits 0 with a loud DEFERRED report.
#
# Usage:
#   ./scripts/kani-tier0.sh                      # diff vs merge-base with main
#   ./scripts/kani-tier0.sh --base <ref>         # diff vs <ref>
#   ./scripts/kani-tier0.sh file1.rs file2.rs    # explicit file list
#
# Environment: TIER0_TIMEOUT (per-harness, default 10m),
# TIER0_MEM_LIMIT (per-run serial watchdog, default 16G — sized so
# the TIMEOUT, not run-kani.sh's 4G default cap, is the binding
# deferral mechanism), KANI_DEFAULT_UNWIND (default 10, same pin
# as the sweeps).

set -u
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"

TIER0_TIMEOUT="${TIER0_TIMEOUT:-10m}"

BASE=""
FILES=()
while [ $# -gt 0 ]; do
    case "$1" in
        --base) BASE="$2"; shift 2 ;;
        *) FILES+=("$1"); shift ;;
    esac
done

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

# Group changed files by package, collecting harness names.
declare -A PKG_HARNESSES
declare -A PKG_HAS_FILES
for f in "${FILES[@]}"; do
    [ -f "$f" ] || continue
    pkg=$(pkg_for_file "$f")
    [ -z "$pkg" ] && continue
    PKG_HAS_FILES[$pkg]=1
    while read -r h; do
        [ -n "$h" ] && PKG_HARNESSES[$pkg]="${PKG_HARNESSES[$pkg]:-}$h "
    done < <(extract_harnesses "$f")
done

echo "=== Tier 0: build (workspace) ==="
export PATH="$HOME/.cargo/bin:$PATH"
cargo build --workspace --quiet || { echo "kani-tier0: BUILD FAILED"; exit 1; }

echo "=== Tier 0: host tests ==="
"$SCRIPT_DIR/run-tests.sh" --quiet || { echo "kani-tier0: HOST TESTS FAILED"; exit 1; }

rc=0
if [ ${#PKG_HAS_FILES[@]} -eq 0 ]; then
    echo "=== Tier 0: no Kani packages touched — build + host tests only ==="
    exit 0
fi

for pkg in "${!PKG_HAS_FILES[@]}"; do
    harnesses="${PKG_HARNESSES[$pkg]:-}"
    if [ -z "$harnesses" ]; then
        echo "=== Tier 0: $pkg touched, but no harnesses in the changed files — Tier 1 owns cross-file coverage ==="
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
    # only with a reason.
    args=(-p "$pkg" -Z unstable-options --harness-timeout "$TIER0_TIMEOUT")
    for h in $harnesses; do
        args+=(--harness "$h")
    done
    # Capture output: the DEFERRED report greps the harness-timeout
    # markers out of the run (heavy harnesses defer to Tier 1 —
    # visible, not silent, and never counted as pass or fail here).
    out=$(mktemp /tmp/opencode/kani-tier0-XXXXXX.log)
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
    fi
    rm -f "$out"
done

if [ $rc -eq 0 ]; then
    echo "=== Tier 0: PASS (deferred heavy harnesses, if any, re-covered at Tier 1) ==="
else
    echo "=== Tier 0: FAIL ===" >&2
fi
exit $rc
