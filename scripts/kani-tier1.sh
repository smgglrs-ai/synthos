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
# JOBS DEFAULT = 3, MEASURED (sweep-070p A/B series, 2026-12-23):
# the heavy-tail giants cost ~17G RSS each, so the aggregate peak is
# roughly jobs x 17G — the A/B kill ladder: -j8 died at 53.3G (50.5G
# budget), 67.9G (64G) and 86.3G (80G) — ~136G theoretical, beyond
# the 125G box; -j4 died at 67.6G against the 64G cap; -j3 COMPLETED
# all 487 harnesses at a 58.3G observed peak inside the sanctioned
# 64G. REFRESH (2026-12-30, the org #10 arc-sweep — Epic U's RSS
# trace): -j3/64G now KILLS at a 64.37 GiB (67.5 GB) aggregate peak —
# MPR's 31.9G rejoin (SYNTHOS-093) postdates the 58.3G measurement,
# so the population no longer fits 64G at -j3. The budget default is
# refreshed to 80G for the 125G host class; -j2/64G is the
# smaller-host alternative. -j8 remains available (TIER1_JOBS=8)
# only on hosts where jobs x ~20G fits both the budget and RAM.
#
# Usage:
#   ./scripts/kani-tier1.sh                # touched crates vs merge-base with main
#   ./scripts/kani-tier1.sh --base <ref>   # diff vs <ref>
#   ./scripts/kani-tier1.sh catalyst catalyst-verified   # explicit crates
#
# Environment: TIER1_JOBS (default 3), plus everything
# run-kani-catalyst.sh honors (KANI_MEM_LIMIT, STOP-SWEEP, ...).

set -u
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"

TIER1_JOBS="${TIER1_JOBS:-3}"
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
        # Full-crate parallel needs the measured-safe jobs/budget pair
        # (the refreshed recipe: -j3 at 80G — sweep-070p's -j3/64G
        # pair no longer fits the population; see the header note and
        # docs/VERIFICATION_TIERS.md).
        KANI_MEM_LIMIT="${KANI_MEM_LIMIT:-80G}" KANI_JOBS="$TIER1_JOBS" "$SCRIPT_DIR/run-kani-catalyst.sh" || rc=1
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
