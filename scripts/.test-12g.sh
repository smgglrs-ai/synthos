#!/bin/bash
# SYNTHOS-080 slice (a): end-to-end spawn-past-64 validation.
#
# The boot-derived process limit (system_limits::max_processes) is
# derived from managed RAM: 64 at <= 1GB, then 64 + 32/GB, capped at
# 256. This script boots the system at two memory sizes with the
# flood test on the ESP (auto-started as PID 2 by the bootloader):
#
#   -m 12G -> effective limit 64 -> flood spawns ~61 children
#   -m 3G -> effective limit 96 -> flood spawns ~90 children
#
# The flood test (examples/spawn/flood_test) spawns its embedded
# sleeping child until the kernel refuses (PID exhaustion) and prints
# "[FLOOD] spawned <n> children". The DIFFERENCE between the counts
# is the proof that the boot-derived limit governs how many processes
# the system actually admits on larger machines.
#
# Usage: ./scripts/test-process-limit.sh [--no-build]
# Assumes artifacts already built (bootloader, catalyst.poly, monomers,
# flood_test.poly) unless building.

set -e

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

BUILD=1
if [ "$1" == "--no-build" ]; then
    BUILD=0
fi

# ---- Checks ----
EFI_BIN="$PROJECT_ROOT/bootloader-uefi/target/x86_64-unknown-uefi/release/synthos-boot.efi"
POLY="$PROJECT_ROOT/catalyst.poly"
FLOOD_POLY="$PROJECT_ROOT/examples/spawn/flood_test/flood_test.poly"

if [ $BUILD -eq 1 ]; then
    echo "Building bootloader..."
    (cd "$PROJECT_ROOT/bootloader-uefi" && \
     PATH="$HOME/.rustup/toolchains/nightly-2026-12-21-x86_64-unknown-linux-gnu/bin:$PATH" \
     cargo build --release 2>&1 | grep -E "Compiling synthos-boot|Finished" || echo "  (cached)")
    echo "Building catalyst.poly..."
    (cd "$PROJECT_ROOT" && \
     PATH="$HOME/.rustup/toolchains/nightly-2026-12-21-x86_64-unknown-linux-gnu/bin:$PATH" \
     cargo build --package catalyst 2>&1 | grep -E "Compiling catalyst|Finished" || echo "  (cached)")
    "$PROJECT_ROOT/tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link" \
        link "$PROJECT_ROOT/target/x86_64-synthos-catalyst/debug/catalyst" \
        -o "$POLY" --sign "$PROJECT_ROOT/examples/test.key" 2>&1 | grep -E "Successfully|Total" || true
    echo "Building flood test..."
    for PROG in flood_child flood_test; do
        (cd "$PROJECT_ROOT/examples/spawn/$PROG" && \
         PATH="$HOME/.rustup/toolchains/nightly-2026-12-21-x86_64-unknown-linux-gnu/bin:$PATH" \
         cargo build --release --target ../../../x86_64-synthos-catalyst.json \
              -Z build-std=core,compiler_builtins \
              -Z build-std-features=compiler-builtins-mem 2>&1 | grep -E "error|Finished" || true)
    done
    "$PROJECT_ROOT/tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link" \
        link "$PROJECT_ROOT/examples/spawn/flood_child/target/x86_64-synthos-catalyst/release/flood_child" \
        -o "$PROJECT_ROOT/examples/spawn/flood_child/flood_child.poly" 2>&1 | grep Successfully || true
    "$PROJECT_ROOT/tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link" \
        link "$PROJECT_ROOT/examples/spawn/flood_test/target/x86_64-synthos-catalyst/release/flood_test" \
        -o "$FLOOD_POLY" 2>&1 | grep Successfully || true
fi

for f in "$EFI_BIN" "$POLY" "$FLOOD_POLY"; do
    if [ ! -f "$f" ]; then
        echo "Error: missing $f (run without --no-build)"
        exit 1
    fi
done

OVMF_CODE="/usr/share/edk2/ovmf/OVMF_CODE_4M.qcow2"
if [ ! -f "$OVMF_CODE" ]; then
    OVMF_CODE="/usr/share/OVMF/OVMF_CODE.fd"
fi

# ---- One boot at a given memory size; echoes the flood count ----
run_flood() {
    local MEM=$1
    local TMPDIR
    TMPDIR=$(mktemp -d /tmp/opencode/synthos-flood-XXXXXX)

    # ESP: kernel + bootloader + boot-critical programs + the flood test
    mkdir -p "$TMPDIR/esp/EFI/BOOT" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS"
    cp "$EFI_BIN" "$TMPDIR/esp/EFI/BOOT/BOOTX64.EFI"
    cp "$POLY" "$TMPDIR/esp/EFI/SYNTHOS/CATALYST.POLY"

    local ESP_COUNT=0
    for src_dst in \
        "examples/init/primer/primer.poly:PRIMER.POLY" \
        "monomers/policy-server/policy_server.poly:POLICY.POLY" \
        "monomers/blk-driver/blk_driver.poly:BLK_DRV.POLY" \
        "monomers/net-driver/net_driver.poly:NET_DRV.POLY" \
        "monomers/storage-server/storage_server.poly:STORAGE.POLY" \
        "examples/services/shm_server/shm_server.poly:SHM_SRV.POLY" \
        "examples/spawn/flood_test/flood_test.poly:FLOOD_TST.POLY"; do
        src="${src_dst%%:*}"; dst="${src_dst##*:}"
        if [ -f "$PROJECT_ROOT/$src" ]; then
            cp "$PROJECT_ROOT/$src" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/$dst"
        else
            echo "  MISSING: $src"
        fi
    done
    if [ ! -f "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/FLOOD_TST.POLY" ]; then
        echo "Error: flood test missing from ESP"
        rm -rf "$TMPDIR"
        exit 1
    fi

    # Minimal test disk with the standard program set (same as
    # test-catalyst-boot.sh; the flood runs early, but the full
    # environment keeps the boot sequence on its known-good path)
    SYNTHFS_TOOL="$PROJECT_ROOT/tools/synthfs-tool/target/x86_64-unknown-linux-gnu/release/synthfs-tool"
    if [ -x "$SYNTHFS_TOOL" ]; then
        $SYNTHFS_TOOL create "$TMPDIR/test-disk.raw" --size 32 >/dev/null
        for dir in examples/stress examples/memory examples/capabilities \
                   examples/heap examples/services examples/drivers \
                   examples/spawn examples/filesystem examples/storage \
                   examples/security examples/network examples/display \
                   examples/manifest examples/input examples/shm; do
            for poly in "$PROJECT_ROOT"/$dir/*/*.poly; do
                [ -f "$poly" ] || continue
                $SYNTHFS_TOOL add "$TMPDIR/test-disk.raw" "programs/$(basename "$poly")" "$poly" >/dev/null 2>&1 || true
            done
        done
        for dir in "$PROJECT_ROOT"/programs/*/; do
            name=$(basename "$dir")
            poly="$dir/${name}.poly"
            if [ -f "$poly" ]; then
                $SYNTHFS_TOOL add "$TMPDIR/test-disk.raw" "programs/${name}.poly" "$poly" >/dev/null 2>&1 || true
            fi
        done
    else
        dd if=/dev/zero of="$TMPDIR/test-disk.raw" bs=1M count=16 2>/dev/null
    fi

    dd if=/dev/zero of="$TMPDIR/esp.img" bs=1M count=33 2>/dev/null
    # stdout must stay clean: run_flood's stdout is captured by command
    # substitution (the count), and mkfs.fat prints its banner to stdout
    mkfs.fat -F 32 "$TMPDIR/esp.img" >/dev/null 2>&1
    mcopy -i "$TMPDIR/esp.img" -s "$TMPDIR/esp/EFI" :: 2>/dev/null

    echo "Booting at -m $MEM (waiting for flood result)..." >&2
    qemu-system-x86_64 \
        -drive if=pflash,format=qcow2,readonly=on,file="$OVMF_CODE" \
        -drive format=raw,file="$TMPDIR/esp.img" \
        -serial file:"$TMPDIR/serial.log" \
        -m "$MEM" -smp 2 \
        -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
        -device nvme,serial=synthos0,drive=disk0 \
        -drive id=disk0,file="$TMPDIR/test-disk.raw",format=raw,if=none \
        -display none &
    local QPID=$!

    # Wait up to 120s for the flood result line
    local COUNT=""
    for _ in $(seq 1 240); do
        kill -0 $QPID 2>/dev/null || break
        if [ -f "$TMPDIR/serial.log" ] && \
           grep -q "\[FLOOD\] spawned" "$TMPDIR/serial.log" 2>/dev/null; then
            COUNT=$(grep -o "\[FLOOD\] spawned [0-9]* children" "$TMPDIR/serial.log" | head -1 | grep -o "[0-9]*")
            break
        fi
        sleep 0.5
    done
    kill $QPID 2>/dev/null
    wait $QPID 2>/dev/null || true

    if [ -z "$COUNT" ]; then
        echo "FAIL: no flood result at -m $MEM; serial tail:" >&2
        tail -15 "$TMPDIR/serial.log" 2>/dev/null >&2
        rm -rf "$TMPDIR"
        exit 1
    fi
    grep -m1 "max_processes" "$TMPDIR/serial.log" | sed 's/^/  /' >&2 || true
    rm -rf "$TMPDIR"
    echo "$COUNT"
}

echo "========================================="
echo "SYNTHOS-080: process limit flood test"
echo "========================================="

C1=$(run_flood 1G)
echo "-> -m 12G: $C1 children"
C2=$(run_flood 3G)
echo "-> -m 3G: $C2 children"

echo "========================================="
PASS=1
if [ "$C1" -gt 63 ]; then
    echo "✗ FAIL: -m 12G spawned $C1 children (limit should be 64)"
    PASS=0
fi
if [ "$C2" -lt 64 ]; then
    echo "✗ FAIL: -m 3G spawned only $C2 children (must exceed the old 64 cap)"
    PASS=0
fi
if [ "$C2" -le "$C1" ]; then
    echo "✗ FAIL: -m 3G ($C2) did not admit more processes than -m 12G ($C1)"
    PASS=0
fi
if [ $PASS -eq 1 ]; then
    echo "✓ PASS: boot-derived limit governs spawning ($C1 at 1G -> $C2 at 3G)"
    exit 0
else
    exit 1
fi
