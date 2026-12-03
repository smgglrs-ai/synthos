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

# SYNTHOS-086 note: kernel builds need cargo on PATH.
export PATH="$HOME/.cargo/bin:$PATH"

ARGS=()
NO_BUILD=0
for arg in "$@"; do
    case $arg in
        --no-build)
            ARGS+=("$arg")
            NO_BUILD=1
            ;;
        --headless)
            ARGS+=("$arg")
            ;;
    esac
done

SERIAL=/tmp/opencode/last-serial.log

# =====================================================================
# SYNTHOS-086 slice (c2c): the patched-image build chain. ORDER
# MATTERS: (a) build catalyst with --features gen2 — from catalyst/
# so catalyst/.cargo/config.toml applies the linker script that
# pins .cell_info at its fixed vaddr (a root-dir build does NOT
# pick up that config; the vaddr is the entry ABI the staging
# loader searches for); (b) polymer-link --sign -> catalyst-gen2.poly;
# (c) build the patch agent (it EMBEDS the gen2 poly via
# include_bytes); (d) link the agent (unsigned — the agent is an
# ordinary example program; the IMAGE it embeds is signed). The
# normal catalyst build happens inside test-catalyst-boot.sh below
# (it overwrites target/.../debug/catalyst — the gen2 poly is
# already on disk by then, so that is harmless).
# =====================================================================
if [ $NO_BUILD -eq 0 ]; then
    echo "=== Building gen2 (patched) catalyst image ==="
    # polymer-link first (the boot test builds it too, but the
    # gen2 poly needs it NOW).
    (cd tools/polymer-link && cargo build --release 2>&1 | grep -E "Compiling polymer-link|Finished" || echo "  (cached)")
    (cd catalyst && cargo build --features gen2 2>&1 | grep -E "^error" -A4 && exit 1 || true)
    (cd catalyst && cargo build --features gen2 2>&1 | tail -1)
    ./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
        link target/x86_64-synthos-catalyst/debug/catalyst \
        -o catalyst-gen2.poly --sign examples/test.key 2>&1 | grep -E "Successfully" || true
    if [ ! -s catalyst-gen2.poly ]; then
        echo "✗ CELL TEST FAILED: catalyst-gen2.poly was not produced"
        exit 1
    fi
    echo "✓ catalyst-gen2.poly created and signed ($(ls -lh catalyst-gen2.poly | awk '{print $5}'))"

    echo "=== Building patch agent ==="
    (cd examples/live-upgrade/patch_agent && \
     cargo build --release --target ../../../x86_64-synthos-catalyst.json \
          -Z build-std=core,compiler_builtins \
          -Z build-std-features=compiler-builtins-mem 2>&1 | grep -E "^error" -A4 && exit 1 || true)
    ./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
        link examples/live-upgrade/patch_agent/target/x86_64-synthos-catalyst/release/patch_agent \
        -o examples/live-upgrade/patch_agent/patch_agent.poly 2>&1 | grep -E "Successfully" || true
    if [ ! -s examples/live-upgrade/patch_agent/patch_agent.poly ]; then
        echo "✗ CELL TEST FAILED: patch_agent.poly was not produced"
        exit 1
    fi
    echo "✓ patch_agent.poly created"
    echo ""
fi

echo "=== SYNTHOS-085 cell gauntlet: boot test (includes gauntlet) ==="
# SYNTHOS-086 slice (c2c): opt the standard disk into the patched
# rotation for THIS gauntlet only (see the gate in
# test-catalyst-boot.sh — other gauntlets share that script and
# must keep their boots unchanged).
export SYNTHOS_CELLS_PATCHED_ROTATION=1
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
# SYNTHOS-089: the memory-grant split — cell 1's own frame grant
# and PT pool exist from memory::init, and its AP stacks are
# provisioned from ITS grant (not cell 0's).
grep -q "CELL 1: frame grant \[" "$SERIAL" \
    || fail "cell 1 frame grant not established at boot"
grep -q "CELL 1: PT pool .0xb00000, 0x1000000)" "$SERIAL" \
    || fail "cell 1 PT pool grant not established at boot"
grep -q "CELL 0: frame grant frames=" "$SERIAL" \
    || fail "cell 0 grant boundary not reported"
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
# NOTE (SYNTHOS-089): concurrent multi-cell serial writes can
# BYTE-INTERLEAVE on the shared UART (observed: cell 1's echo
# confirmation and cell 0's round-trip report raced mid-line once
# cell 1's stacks moved to its own high-region grant). The
# evidence is present but the "CELL 0: post-recovery" prefix may
# be mangled — assert on the round-trip payload + channel-intact
# fragments, which survived intact in the observed interleave.
# Line-atomic serial is recorded as an honest gap (a serial lock
# must never be held by a cell that can go dark — ISR safety).
grep -q "round trip (payload=0x00000000feedc0de)" "$SERIAL" \
    || fail "post-recovery round trip not proven (payload mismatch)"
grep -q "channel intact" "$SERIAL" \
    || fail "post-recovery channel-intact confirmation missing"
grep -q "CELL 1: echo sen" "$SERIAL" \
    || fail "cell 1 post-recovery echo missing"
# SYNTHOS-086 slice (c1): CELL ROTATION — the restart primitive.
grep -q "CELL 0: rotation begin (generation 1 -> 2)" "$SERIAL" \
    || fail "rotation never began"
grep -q "CELL 1: rotation ACK (quiescing for handoff)" "$SERIAL" \
    || fail "cell 1 never acked the rotation quiesce"
grep -q "CELL 0: rotation ack received — cell 1 quiesced" "$SERIAL" \
    || fail "authority never observed the quiesce ack"
grep -q "CELL 1: initializing tables" "$SERIAL" \
    || fail "replacement cell did not re-carve its tables"
grep -q "CELL 0: cell 1 re-SIPI complete (generation 2)" "$SERIAL" \
    || fail "re-SIPI never completed"
grep -q "post-rotation round trip (payload=0x00000000feedc0d2)" "$SERIAL" \
    || fail "post-rotation round trip not proven"
grep -q "ROTATION COMPLETE (generation 2)" "$SERIAL" \
    || fail "rotation never completed"
# SYNTHOS-086 slice (c2a): the inter-cell shared region (fixed
# physical state shared across kernel images) is initialized.
grep -q "SharedRegion: handoff=" "$SERIAL" \
    || fail "shared region not initialized"

# =====================================================================
# SYNTHOS-086 slice (c2c): the PATCHED-IMAGE rotation. The patch
# agent (spawned by the primer from the standard disk) stages the
# signed gen2 image and requests the rotation; cell 1 reboots INTO
# THE GEN2 IMAGE (its serial marker proves different code is
# running on the rotated core), and the fresh epoch's round trip
# completes. NOTE: this is a SECOND rotation (generation 3) — the
# boot-time same-image rotation above (generation 2) is the c1
# fallback and still runs first: user processes cannot run before
# start_scheduler(), so a patch agent can never stage before the
# boot-time rotation block (deviation recorded in the item notes).
# =====================================================================
grep -q "PATCHAGENT: staging gen2 image (" "$SERIAL" \
    || fail "patch agent never staged the gen2 image"
grep -q "CELLIMAGE: staged (pml4=" "$SERIAL" \
    || fail "kernel never staged the cell image (signature/parse/grant failure?)"
grep -q "CELLIMAGE: REJECTED" "$SERIAL" && fail "cell image was rejected (fail-closed fired)"
grep -q "CELL 1: PATCHED IMAGE online (generation 2)" "$SERIAL" \
    || fail "rotated cell 1 is not running the patched (gen2) image"
grep -q "GEN2: ap_entry reached" "$SERIAL" \
    || fail "gen2 image's early AP marker missing"
grep -q "CELL 0: rotation onto PATCHED image" "$SERIAL" \
    || fail "rotation was not steered onto the staged image"
grep -q "rotation begin (generation 2 -> 3)" "$SERIAL" \
    || fail "patched rotation never began"
grep -q "post-rotation round trip (payload=0x00000000feedc0d3)" "$SERIAL" \
    || fail "post-patched-rotation round trip not proven"
grep -q "ROTATION COMPLETE (generation 3)" "$SERIAL" \
    || fail "patched rotation never completed"
grep -q "PATCHAGENT: rotation complete" "$SERIAL" \
    || fail "patch agent did not observe the rotation completing"

echo "✓ PASS: two-cell boot, capability-gated round trip, stall detection,"
echo "✓       temporal isolation (cell 0 unaffected), recovery, channel intact,"
echo "✓       and CELL ROTATION (quiesce-ack, state reset, re-SIPI, re-mint, gen-2 round trip)"
echo "✓       and PATCHED-IMAGE ROTATION (agent stages signed image, kernel verifies"
echo "✓       + loads it, cell 1 reboots into the gen2 image, gen-3 round trip)"
