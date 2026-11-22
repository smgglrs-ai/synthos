#!/bin/bash
# SYNTHOS-085: two-cell boot + temporal-isolation gauntlet.
#
# Runs the standard catalyst boot test (the gauntlet is
# kernel-autonomous — cell 1 goes interrupt-dark mid-boot, the
# authority's health monitor detects and reports it, cell 0's
# boot is unaffected, and the channel is proven intact after
# recovery), then asserts the per-cell serial evidence.
#
# Usage: ./scripts/test-cells.sh [--headless] [--no-build]

set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"

ARGS=()
for arg in "$@"; do
    case $arg in
        --no-build|--headless)
            ARGS+=("$arg")
            ;;
    esac
done

SERIAL=/tmp/opencode/last-serial.log

echo "=== SYNTHOS-085 cell gauntlet: boot test (includes gauntlet) ==="
./scripts/test-catalyst-boot.sh "${ARGS[@]}"

echo ""
echo "=== Asserting per-cell serial evidence ==="
fail() {
    echo "✗ CELL TEST FAILED: $1"
    exit 1
}

grep -q "CELL 1: initializing tables" "$SERIAL" \
    || fail "cell 1 tables not carved from its own grant"
grep -q "CELL 1: ready" "$SERIAL" \
    || fail "cell 1 not ready"
grep -q "CellProtocol: channels minted" "$SERIAL" \
    || fail "channels not minted"
grep -q "CELL 0: ping sent over cell protocol" "$SERIAL" \
    || fail "no ping sent"
grep -q "CELL 1: received ping" "$SERIAL" \
    || fail "cell 1 did not receive the ping"
grep -q "CELL 1 health: ONLINE" "$SERIAL" \
    || fail "cell 1 heartbeat never observed online"
grep -q "CELL 1: load engaged" "$SERIAL" \
    || fail "dark-cell load never engaged"
grep -q "CELL 1 health: STALLED" "$SERIAL" \
    || fail "health monitor did not detect the dark-cell stall"
grep -q "CELL 0: gauntlet stall DETECTED" "$SERIAL" \
    || fail "stall detection evidence missing"
grep -q "CELL 1: load released, heartbeat resumed" "$SERIAL" \
    || fail "dark cell never released"
grep -c "CELL 1 health: ONLINE" "$SERIAL" | grep -q "^[2-9]" \
    || fail "no recovery-to-online transition (need >= 2 ONLINE lines)"
grep -q "CELL 0: post-recovery round trip (payload=0x00000000feedc0de)" "$SERIAL" \
    || fail "post-recovery round trip not proven (payload mismatch)"

echo "✓ PASS: two-cell boot, capability-gated round trip, stall detection,"
echo "✓       temporal isolation (cell 0 unaffected), recovery, channel intact"
