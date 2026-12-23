#!/bin/bash
# TIER 2 verification gate: per-arc / per-refresh-cycle, overnight.
# The FULL parallel sweep (catalyst, all ~490 harnesses) + the rest
# of the Kani packages + the cells gauntlet 2x CONSECUTIVE (the
# merge bar for scheduler/cells-touching arcs). See
# docs/VERIFICATION_TIERS.md for the tier policy.
#
# Usage:
#   ./scripts/kani-tier2.sh
#
# Environment: TIER2_JOBS (default 8), plus everything
# run-kani-catalyst.sh honors (KANI_MEM_LIMIT, KANI_EXPORT_JSON,
# STOP-SWEEP, KANI_RSS_TRACE, ...).

set -u
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"

TIER2_JOBS="${TIER2_JOBS:-3}"

rc=0

echo "=== Tier 2: full parallel catalyst sweep (-j $TIER2_JOBS) ==="
# Full-sweep memory note (the sweep-070p A/B series, 2026-12-23 — the
# complete kill ladder): the heavy tail's giants cost ~17G RSS each
# and Kani's cheap-first ordering runs them ALL CONCURRENTLY at the
# end, so the aggregate peak is ~jobs x 17G. Measured: -j8 killed at
# 53.3G (50.5G budget), 67.9G (64G), 86.3G (80G) — ~136G theoretical,
# beyond the 125G box, so -j8 can NEVER complete a full sweep here;
# -j4 killed at 67.6G against the 64G cap; **-j3 completed all 487
# harnesses at a 58.3G peak, 4h01m wall (contended box; ~2-2.5h
# quiet-box projection), verdict-identical to the 5h39m serial
# baseline (487/487, zero flips).** Budget stays 64G (in-policy);
# TIER2_JOBS=8 only on hosts where 8 x ~20G fits RAM.
KANI_MEM_LIMIT="${KANI_MEM_LIMIT:-64G}" KANI_JOBS="$TIER2_JOBS" "$SCRIPT_DIR/run-kani-catalyst.sh" || rc=1

echo "=== Tier 2: remaining Kani packages (serial per package) ==="
"$SCRIPT_DIR/run-kani.sh" -p catalyst-verified || rc=1
"$SCRIPT_DIR/run-kani.sh" -p bootloader-uefi-verify || rc=1
"$SCRIPT_DIR/run-kani.sh" -p polymer-format-verify || rc=1
"$SCRIPT_DIR/run-kani.sh" -p harness-stubs || rc=1
"$SCRIPT_DIR/run-kani.sh" -p libdatapath || rc=1

echo "=== Tier 2: cells gauntlet 2x consecutive (the arc-boundary bar) ==="
"$SCRIPT_DIR/test-cells.sh" --headless || { rc=1; echo "=== Tier 2: FAIL (cells run 1) ===" >&2; exit $rc; }
"$SCRIPT_DIR/test-cells.sh" --headless || { rc=1; echo "=== Tier 2: FAIL (cells run 2) ===" >&2; exit $rc; }

if [ $rc -eq 0 ]; then
    echo "=== Tier 2: PASS ==="
else
    echo "=== Tier 2: FAIL ===" >&2
fi
exit $rc
