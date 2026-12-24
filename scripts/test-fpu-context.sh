#!/bin/bash
# SYNTHOS-092 gauntlet: per-process FPU/SIMD context state.
#
# Boots a MINIMAL disk (boot-critical ESP services + fpu_test only)
# and runs the two-FP-process preemption gate
# (examples/isolation/fpu_test): the parent and the spawned worker
# hold evolving private values in xmm0..xmm3 across timer
# preemption (busy spins) and block preemption (sleep handoffs),
# each asserting its values survive; the worker additionally
# asserts its FIRST FP read sees the canonical init state (not the
# parent's live register file), and the parent asserts the kernel's
# mechanism counters (INFO 0x47): a discipline is active, >= 2
# per-process areas exist, and saves/restores advanced across the
# interleaving.
#
# HONEST SCOPE (recorded per the red-team finding): QEMU TCG masks
# the raw corruption (the emulated register file is per-vCPU-thread
# and survives guest-process switches), so the private-value
# assertions may pass even without the fix under QEMU — the
# init-state and mechanism-counter assertions are what make this
# gate red pre-fix under QEMU, and the private-value assertions are
# what makes it the regression gate on real hardware
# (SYNTHOS-071). On real HW the pre-fix behavior is interleaved
# corruption: a resumed process sees its preemptor's xmm values.
#
# TWO PHASES exercise both save mechanisms the kernel probes:
#   phase 1 (default qemu64 CPU model, no XSAVE CPUID bit): the
#           FXSAVE fallback (mode=2, 512-byte areas)
#   phase 2 (-cpu max): the XSAVE path (mode=1, CPUID 0xD-sized
#           areas, XSAVEOPT when reported)
#
# Usage: ./test-fpu-context.sh [--no-build]

set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"

export PATH="$HOME/.cargo/bin:$PATH"

BUILD=1
for arg in "$@"; do
    case $arg in
        --no-build) BUILD=0 ;;
    esac
done

FPU_DIR="$PROJECT_ROOT/examples/isolation/fpu_test"
WORKER_POLY="$FPU_DIR/fpu_worker/fpu_worker.poly"
TEST_POLY="$FPU_DIR/fpu_test.poly"

if [ $BUILD -eq 1 ]; then
    echo "=== Building the FPU gauntlet (kernel + programs) ==="
    # Kernel + bootloader + tools (same chain as the standard boot test).
    (cd tools/polymer-link && cargo build --release 2>&1 | grep -E "Compiling polymer-link|Finished" || echo "  (cached)")
    cargo build --package catalyst 2>&1 | grep -E "Compiling catalyst|Finished" || echo "  (cached)"
    if [ -f examples/test.key ]; then
        ./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
            link target/x86_64-synthos-catalyst/debug/catalyst \
            -o catalyst.poly --sign examples/test.key 2>&1 | grep -E "Successfully" || true
        echo "✓ catalyst.poly created and signed"
    else
        ./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
            link target/x86_64-synthos-catalyst/debug/catalyst \
            -o catalyst.poly 2>&1 | grep -E "Successfully" || true
        echo "✓ catalyst.poly created UNSIGNED (bootloader requires signing — expect boot failure)"
    fi
    (cd bootloader-uefi && cargo build --release 2>&1 | grep -E "Compiling synthos-boot|Finished" || echo "  (cached)")

    # The worker first: its .poly is embedded in the parent binary
    # (rt_worker pattern).
    (cd "$FPU_DIR/fpu_worker" && \
     RUSTFLAGS='--cfg getrandom_backend="custom" -C link-arg=--script=../../../user.ld' \
     cargo build --release --target ../../../../x86_64-synthos-catalyst.json \
          -Z build-std=core,compiler_builtins \
          -Z build-std-features=compiler-builtins-mem 2>&1 | grep -E "^error" -A4 && exit 1 || true)
    ./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
        link "$FPU_DIR/fpu_worker/target/x86_64-synthos-catalyst/release/fpu_worker" \
        -o "$WORKER_POLY" 2>&1 | grep -E "Successfully" || echo "  (worker link skipped)"
    # The parent links via its crate-local .cargo/config.toml
    # (../../user.ld) — do NOT pass RUSTFLAGS: the env var
    # REPLACES config rustflags and silently drops the link script
    # (found by the first gauntlet boot: sections landed at the
    # kernel base and spawn_data refused them).
    (cd "$FPU_DIR" && \
     cargo build --release --target ../../../x86_64-synthos-catalyst.json \
          -Z build-std=core,compiler_builtins \
          -Z build-std-features=compiler-builtins-mem 2>&1 | grep -E "^error" -A4 && exit 1 || true)
    ./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
        link "$FPU_DIR/target/x86_64-synthos-catalyst/release/fpu_test" \
        -o "$TEST_POLY" 2>&1 | grep -E "Successfully" || echo "  (test link skipped)"
    echo "✓ Gauntlet programs built"
fi

for f in bootloader-uefi/target/x86_64-unknown-uefi/release/synthos-boot.efi \
         catalyst.poly "$TEST_POLY"; do
    if [ ! -f "$f" ]; then
        echo "Error: $f missing. Run without --no-build first."
        exit 1
    fi
done

SYNTHFS_TOOL="$PROJECT_ROOT/tools/synthfs-tool/target/x86_64-unknown-linux-gnu/release/synthfs-tool"
if [ ! -x "$SYNTHFS_TOOL" ]; then
    echo "Error: synthfs-tool missing (scripts/build-monomers.sh builds it)."
    exit 1
fi

# Find 4M OVMF firmware (same probe as test-catalyst-boot.sh).
OVMF_CODE=""
OVMF_FORMAT="raw"
if [ -f "/usr/share/OVMF/OVMF_CODE_4M.fd" ]; then
    OVMF_CODE="/usr/share/OVMF/OVMF_CODE_4M.fd"
elif [ -f "/usr/share/edk2/ovmf/OVMF_CODE_4M.qcow2" ]; then
    OVMF_CODE="/usr/share/edk2/ovmf/OVMF_CODE_4M.qcow2"
    OVMF_FORMAT="qcow2"
elif [ -f "/usr/share/edk2/ovmf/OVMF_CODE_4M.fd" ]; then
    OVMF_CODE="/usr/share/edk2/ovmf/OVMF_CODE_4M.fd"
else
    echo "ERROR: 4M OVMF firmware not found."
    exit 1
fi

run_phase() {
    local PHASE_NAME="$1"; shift
    local EXPECT_MODE="$1"; shift
    local EXTRA_CPU_ARGS=("$@")

    local TMPDIR
    TMPDIR=$(mktemp -d)
    mkdir -p "$TMPDIR/esp/EFI/BOOT" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS"

    cp bootloader-uefi/target/x86_64-unknown-uefi/release/synthos-boot.efi \
       "$TMPDIR/esp/EFI/BOOT/BOOTX64.EFI"
    cp catalyst.poly "$TMPDIR/esp/EFI/SYNTHOS/CATALYST.POLY"

    # Boot-critical ESP services (same set as the standard boot test
    # — the primer + policy server are load-bearing for any spawn).
    for src_dst in \
        "examples/init/primer/primer.poly:PRIMER.POLY" \
        "monomers/policy-server/policy_server.poly:POLICY.POLY" \
        "monomers/blk-driver/blk_driver.poly:BLK_DRV.POLY" \
        "monomers/net-driver/net_driver.poly:NET_DRV.POLY" \
        "monomers/storage-server/storage_server.poly:STORAGE.POLY" \
        "examples/services/shm_server/shm_server.poly:SHM_SRV.POLY"; do
        src="${src_dst%%:*}"; dst="${src_dst##*:}"
        cp "$PROJECT_ROOT/$src" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/$dst" \
            || { echo "✗ missing boot-critical $src"; rm -rf "$TMPDIR"; exit 1; }
    done

    # The gauntlet disk: ONLY fpu_test — the preemption interleaving
    # must be the parent/worker pair, not the full boot storm.
    $SYNTHFS_TOOL create "$TMPDIR/test-disk.raw" --size 16
    $SYNTHFS_TOOL add "$TMPDIR/test-disk.raw" "programs/fpu_test.poly" "$TEST_POLY" \
        || { echo "✗ fpu_test.poly add failed"; rm -rf "$TMPDIR"; exit 1; }

    dd if=/dev/zero of="$TMPDIR/esp.img" bs=1M count=33 2>&1 > /dev/null
    mkfs.fat -F 32 "$TMPDIR/esp.img" 2>&1 > /dev/null
    mcopy -i "$TMPDIR/esp.img" -s "$TMPDIR/esp/EFI" :: 2>&1 > /dev/null

    local QEMU_ARGS=(
        -drive if=pflash,format=$OVMF_FORMAT,readonly=on,file="$OVMF_CODE"
        -drive format=raw,file="$TMPDIR/esp.img"
        -serial stdio
        -m 1G
        -smp 2
        -device isa-debug-exit,iobase=0xf4,iosize=0x04
        -device nvme,serial=synthos0,drive=disk0
        -drive id=disk0,file="$TMPDIR/test-disk.raw",format=raw,if=none
        -display none
        -device virtio-gpu-pci,xres=1024,yres=768
    )
    # Phase 2 passes -cpu max as the extra arg(s).
    if [ ${#EXTRA_CPU_ARGS[@]} -gt 0 ]; then
        QEMU_ARGS+=("${EXTRA_CPU_ARGS[@]}")
    fi

    echo "--- $PHASE_NAME (expect kernel FPU mode=$EXPECT_MODE) ---"
    qemu-system-x86_64 "${QEMU_ARGS[@]}" > "$TMPDIR/serial.log" 2>&1 &
    local QEMU_PID=$!

    local BOOT_TIMEOUT_TICKS="${SYNTHOS_FPU_BOOT_TIMEOUT_TICKS:-240}"
    local QEMU_EXIT=0
    for _tick in $(seq 1 "$BOOT_TIMEOUT_TICKS"); do
        kill -0 $QEMU_PID 2>/dev/null || break
        sleep 0.5
    done
    if kill -0 $QEMU_PID 2>/dev/null; then
        kill $QEMU_PID 2>/dev/null
        wait $QEMU_PID 2>/dev/null
        QEMU_EXIT=1
    else
        wait $QEMU_PID || QEMU_EXIT=$?
    fi

    cp "$TMPDIR/serial.log" "/tmp/opencode/fpu-gauntlet-${PHASE_NAME// /_}.log"
    echo "    exit=$QEMU_EXIT serial=$(wc -l < "$TMPDIR/serial.log") lines (log: /tmp/opencode/fpu-gauntlet-${PHASE_NAME// /_}.log)"

    local FAILED=0
    if [ "$QEMU_EXIT" -ne 33 ]; then
        echo "✗ $PHASE_NAME: QEMU exit $QEMU_EXIT (expected 33)"
        FAILED=1
    fi
    if ! grep -q "FPU_TEST_PASS" "$TMPDIR/serial.log"; then
        echo "✗ $PHASE_NAME: FPU_TEST_PASS missing"
        FAILED=1
    fi
    if grep -q "FPU_TEST_FAIL\|FPU_FAIL:" "$TMPDIR/serial.log"; then
        echo "✗ $PHASE_NAME: gauntlet failure marker present:"
        grep -m5 "FPU_TEST_FAIL\|FPU_FAIL:" "$TMPDIR/serial.log"
        FAILED=1
    fi
    if grep -qE "X64 Exception|PANIC|Can't find image" "$TMPDIR/serial.log"; then
        echo "✗ $PHASE_NAME: fatal kernel marker present:"
        grep -m5 -E "X64 Exception|PANIC|Can't find image" "$TMPDIR/serial.log"
        FAILED=1
    fi
    if ! grep -q "FPU: mode=$EXPECT_MODE" "$TMPDIR/serial.log"; then
        echo "✗ $PHASE_NAME: kernel FPU mode line mismatch (expected mode=$EXPECT_MODE):"
        grep -m2 "FPU: mode=" "$TMPDIR/serial.log" || echo "    (no FPU mode line at all — fpu::init never ran?)"
        FAILED=1
    fi
    # The mechanism evidence: the kernel must report its discipline.
    grep -m1 "FPU: mode=" "$TMPDIR/serial.log" | sed 's/^/    /'

    rm -rf "$TMPDIR"
    if [ $FAILED -ne 0 ]; then
        return 1
    fi
    echo "✓ $PHASE_NAME PASSED"
    return 0
}

echo "========================================="
echo "SYNTHOS-092 FPU/SIMD context gauntlet"
echo "========================================="

FAILED_TOTAL=0
run_phase "phase1 fxsave (default cpu)" 2 || FAILED_TOTAL=1
run_phase "phase2 xsave (-cpu max)" 1 -cpu max || FAILED_TOTAL=1

echo
if [ $FAILED_TOTAL -eq 0 ]; then
    echo "✓ FPU CONTEXT GAUNTLET PASSED (both save mechanisms)"
    exit 0
else
    echo "✗ FPU CONTEXT GAUNTLET FAILED"
    exit 1
fi
