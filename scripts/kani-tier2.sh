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
# Environment: TIER2_JOBS (default 3), plus everything
# run-kani-catalyst.sh honors (KANI_MEM_LIMIT, KANI_EXPORT_JSON,
# STOP-SWEEP, KANI_RSS_TRACE, ...).

set -u
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"

TIER2_JOBS="${TIER2_JOBS:-3}"

rc=0

echo "=== Tier 2: full parallel catalyst sweep (-j $TIER2_JOBS) ==="
# Full-sweep memory note — TWO measurements now:
#   sweep-070p A/B (2026-12-23): -j8 killed at 53.3G (50.5G budget),
#   67.9G (64G), 86.3G (80G) — ~136G theoretical, beyond the 125G box;
#   -j4 killed at 67.6G against the 64G cap; -j3 completed all 487
#   harnesses at a 58.3G peak, 4h01m wall, verdict-identical to the
#   5h39m serial baseline (zero flips).
#   arc-sweep refresh (2026-12-30, the org #10 sweep — Epic U's RSS
#   trace arc-sweep-20261230-rss.tsv on fishtank): -j3/64G KILLED at
#   a 67,495,144 KB (64.37 GiB / 67.5 GB decimal) aggregate peak,
#   1h58m in, 391 verdicts — MPR's 31.9G rejoin (the SYNTHOS-093
#   rescope) POSTDATES the 58.3G-peak measurement, so the heavy
#   tail's giants now sum past 64G when three align. -j3 needs an
#   80G budget on 125G hosts (or -j2/64G on smaller ones) — the
#   default below is the refreshed pair for the 125G class.
# TIER2_JOBS=8 only on hosts where 8 x ~20G fits both the budget
# and physical RAM.
KANI_MEM_LIMIT="${KANI_MEM_LIMIT:-80G}" KANI_JOBS="$TIER2_JOBS" "$SCRIPT_DIR/run-kani-catalyst.sh" || rc=1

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
