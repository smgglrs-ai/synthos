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

TIER2_JOBS="${TIER2_JOBS:-8}"

rc=0

echo "=== Tier 2: full parallel catalyst sweep (-j $TIER2_JOBS) ==="
# Full-sweep memory note (sweep-070p attempt 1, 2026-12-23): -j8 runs
# the heavy tail (12 harnesses >= 800s, the 10-16G class) CONCURRENTLY
# and summed 53.3G — the script's shared-box default budget
# min(64G, MemAvailable/2) was 50.5G and the watchdog killed the run
# 22 min in. The serial sweep's own cap was 64G; a full -j8 sweep
# needs at least that. Default 64G here unless the caller set one.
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
