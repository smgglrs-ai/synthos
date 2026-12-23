#!/bin/bash
# TIER 1 verification gate: per-merge, ~1h.
# Parallel targeted batch on the TOUCHED CRATES + ONE cells
# gauntlet run (1x — the 2x bar moved to Tier 2 / arc boundaries).
# See docs/VERIFICATION_TIERS.md for the tier policy.
#
# The catalyst batch runs in PARALLEL (Kani 0.69 --jobs, operator-
# sanctioned 2026-12-23) under the aggregate watchdog budget; the
# other Kani packages are small enough that their serial
# run-kani.sh invocations stay negligible.
#
# Usage:
#   ./scripts/kani-tier1.sh                # touched crates vs merge-base with main
#   ./scripts/kani-tier1.sh --base <ref>   # diff vs <ref>
#   ./scripts/kani-tier1.sh catalyst catalyst-verified   # explicit crates
#
# Environment: TIER1_JOBS (default 8), plus everything
# run-kani-catalyst.sh honors (KANI_MEM_LIMIT, STOP-SWEEP, ...).

set -u
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"

TIER1_JOBS="${TIER1_JOBS:-8}"
BASE=""
CRATES=()
while [ $# -gt 0 ]; do
    case "$1" in
        --base) BASE="$2"; shift 2 ;;
        *) CRATES+=("$1"); shift ;;
    esac
done

# Derive touched crates from the changed files.
if [ ${#CRATES[@]} -eq 0 ]; then
    if [ -z "$BASE" ]; then
        BASE=$(git merge-base HEAD main 2>/dev/null || echo "HEAD~1")
    fi
    echo "=== Tier 1: changed files vs $BASE ==="
    mapfile -t FILES < <(git diff --name-only "$BASE" 2>/dev/null)
    for f in "${FILES[@]}"; do
        case "$f" in
            catalyst/src/*|catalyst/Cargo.toml)              CRATES+=(catalyst) ;;
            catalyst-verified/*)                             CRATES+=(catalyst-verified) ;;
            libdatapath/*)                                   CRATES+=(libdatapath) ;;
            polymer-format-verify/*)                         CRATES+=(polymer-format-verify) ;;
            bootloader-uefi-verify/*)                        CRATES+=(bootloader-uefi-verify) ;;
            harness-stubs/*)                                 CRATES+=(harness-stubs) ;;
            libsynthos/*)                                    CRATES+=(libsynthos) ;;
        esac
    done
    # Deduplicate, preserving order.
    mapfile -t CRATES < <(printf '%s\n' "${CRATES[@]}" 2>/dev/null | awk '!seen[$0]++')
fi

if [ ${#CRATES[@]} -eq 0 ]; then
    echo "No Kani crates touched — Tier 1 Kani batch is a no-op."
fi

rc=0
for crate in "${CRATES[@]}"; do
    echo "=== Tier 1: verifying crate $crate (parallel, -j $TIER1_JOBS) ==="
    if [ "$crate" == "catalyst" ]; then
        # Full-crate -j8 needs the serial-equivalent memory ceiling (the
        # sweep-070p finding: the default min(64G, MemAvailable/2) budget
        # is too tight when the heavy tail runs 8-wide). See
        # docs/VERIFICATION_TIERS.md.
        KANI_MEM_LIMIT="${KANI_MEM_LIMIT:-64G}" KANI_JOBS="$TIER1_JOBS" "$SCRIPT_DIR/run-kani-catalyst.sh" || rc=1
    else
        "$SCRIPT_DIR/run-kani.sh" -p "$crate" || rc=1
    fi
done

echo "=== Tier 1: cells gauntlet (1x — the 2x bar is Tier 2 / arc boundary) ==="
"$SCRIPT_DIR/test-cells.sh" --headless || rc=1

if [ $rc -eq 0 ]; then
    echo "=== Tier 1: PASS ==="
else
    echo "=== Tier 1: FAIL ===" >&2
fi
exit $rc
