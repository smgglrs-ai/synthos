#!/bin/bash
# MNIST inference test (SYNTHOS-076 slice D)
#
# Boots a LEAN system image (boot-critical services + silicon +
# infer only — no test programs, so no shutdown race) and waits for
# infer's MNIST results on the serial console. The XOR and region
# suites run first as part of infer.
#
# Usage: ./scripts/test-mnist.sh [--timeout SECONDS]

set -e

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
PROJECT_ROOT=$(cd "$SCRIPT_DIR/.." && pwd)
cd "$PROJECT_ROOT"

TIMEOUT=${TIMEOUT:-300}
for arg in "$@"; do
    case $arg in
        --timeout) shift; TIMEOUT="$1" ;;
    esac
done

# --- artifacts -----------------------------------------------------------
for f in bootloader-uefi/target/x86_64-unknown-uefi/release/synthos-boot.efi \
         catalyst.poly \
         examples/init/primer/primer.poly \
         monomers/policy-server/policy_server.poly \
         monomers/blk-driver/blk_driver.poly \
         monomers/net-driver/net_driver.poly \
         monomers/storage-server/storage_server.poly \
         examples/services/shm_server/shm_server.poly \
         monomers/silicon/silicon.poly \
         programs/infer/infer.poly; do
    if [ ! -f "$f" ]; then
        echo "Error: missing $f — run scripts/build-monomers.sh and the kernel build first"
        exit 1
    fi
done

SYNTHFS_TOOL="$PROJECT_ROOT/tools/synthfs-tool/target/x86_64-unknown-linux-gnu/release/synthfs-tool"
if [ ! -x "$SYNTHFS_TOOL" ]; then
    (cd /tmp && cargo build --manifest-path "$PROJECT_ROOT/tools/synthfs-tool/Cargo.toml" --release --target x86_64-unknown-linux-gnu)
fi

# --- lean image -----------------------------------------------------------
# 2026-12-30 fix: the scratch parent (/tmp/opencode — the house scratch
# dir on the dev hosts) does not exist on CI runners, and mktemp -d with a
# template whose parent is missing FAILS, killing the script at line 47 of
# the old version before any test ran. Create-or-fall-back.
mkdir -p /tmp/opencode 2>/dev/null || true
TMPDIR=$(mktemp -d /tmp/opencode/mnist-run.XXXX 2>/dev/null) || TMPDIR=$(mktemp -d)
KEEP_LOG=""
trap 'if [ -n "$KEEP_LOG" ]; then cp "$SERIAL" "$KEEP_LOG" 2>/dev/null; fi; rm -rf "$TMPDIR"; [ -n "$QEMU_PID" ] && kill $QEMU_PID 2>/dev/null || true' EXIT

mkdir -p "$TMPDIR/esp/EFI/BOOT" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS"
cp bootloader-uefi/target/x86_64-unknown-uefi/release/synthos-boot.efi "$TMPDIR/esp/EFI/BOOT/BOOTX64.EFI"
cp catalyst.poly "$TMPDIR/esp/EFI/SYNTHOS/CATALYST.POLY"
for src_dst in \
    "examples/init/primer/primer.poly:PRIMER.POLY" \
    "monomers/policy-server/policy_server.poly:POLICY.POLY" \
    "monomers/blk-driver/blk_driver.poly:BLK_DRV.POLY" \
    "monomers/net-driver/net_driver.poly:NET_DRV.POLY" \
    "monomers/storage-server/storage_server.poly:STORAGE.POLY" \
    "examples/services/shm_server/shm_server.poly:SHM_SRV.POLY"; do
    cp "${src_dst%%:*}" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/${src_dst##*:}"
done

"$SYNTHFS_TOOL" create "$TMPDIR/disk.raw" --size 8
"$SYNTHFS_TOOL" add "$TMPDIR/disk.raw" programs/silicon/silicon.poly monomers/silicon/silicon.poly
"$SYNTHFS_TOOL" add "$TMPDIR/disk.raw" programs/infer/infer.poly programs/infer/infer.poly

dd if=/dev/zero of="$TMPDIR/esp.img" bs=1M count=33 2>/dev/null
mkfs.fat -F 32 "$TMPDIR/esp.img" 2>/dev/null
mcopy -i "$TMPDIR/esp.img" -s "$TMPDIR/esp/EFI" :: 2>/dev/null

# --- run -------------------------------------------------------------------
SERIAL="$TMPDIR/serial.log"
echo "Booting lean image (silicon + infer), timeout ${TIMEOUT}s..."

# Find 4M OVMF firmware (2026-12-30 fix): was HARDCODED to the Fedora
# qcow2 path — on the Ubuntu CI runner (/usr/share/OVMF/OVMF_CODE_4M.fd,
# raw) QEMU died before the first serial byte ("Could not open
# /usr/share/edk2/ovmf/OVMF_CODE_4M.qcow2"). Same lookup + fallbacks as
# test-catalyst-boot.sh.
OVMF_CODE=""
OVMF_FORMAT="raw"
if [ -f "/usr/share/OVMF/OVMF_CODE_4M.fd" ]; then
    OVMF_CODE="/usr/share/OVMF/OVMF_CODE_4M.fd"
    OVMF_FORMAT="raw"
elif [ -f "/usr/share/edk2/ovmf/OVMF_CODE_4M.qcow2" ]; then
    OVMF_CODE="/usr/share/edk2/ovmf/OVMF_CODE_4M.qcow2"
    OVMF_FORMAT="qcow2"
elif [ -f "/usr/share/edk2/ovmf/OVMF_CODE_4M.fd" ]; then
    OVMF_CODE="/usr/share/edk2/ovmf/OVMF_CODE_4M.fd"
    OVMF_FORMAT="raw"
else
    echo "ERROR: 4M OVMF firmware not found. Install with:"
    echo "  Ubuntu/Debian: sudo apt install ovmf"
    echo "  Fedora/RHEL:   sudo dnf install edk2-ovmf"
    exit 1
fi

qemu-system-x86_64 \
    -drive if=pflash,format=$OVMF_FORMAT,readonly=on,file="$OVMF_CODE" \
    -drive format=raw,file="$TMPDIR/esp.img" \
    -drive id=disk0,file="$TMPDIR/disk.raw",format=raw,if=none \
    -device nvme,serial=synthos0,drive=disk0 \
    -device igb,netdev=net0 -netdev user,id=net0 \
    -device virtio-keyboard-pci -device virtio-tablet-pci \
    -display none -serial file:"$SERIAL" \
    -m 1G -smp 2 &
QEMU_PID=$!

# Wait for the result line (or timeout)
RESULT=""
for ((i=0; i<TIMEOUT; i++)); do
    if ! kill -0 $QEMU_PID 2>/dev/null; then
        break
    fi
    if grep -q "MNIST result:" "$SERIAL" 2>/dev/null; then
        RESULT=$(grep "MNIST result:" "$SERIAL" | tail -1)
        # give it a moment to print the final verdict
        sleep 2
        break
    fi
    sleep 1
done

kill $QEMU_PID 2>/dev/null
wait $QEMU_PID 2>/dev/null
QEMU_PID=""

echo "========================================="
if [ -n "$RESULT" ]; then
    echo "MNIST: $RESULT"
    grep -E "INFER.*PASS|INFER.*FAIL" "$SERIAL" | tail -20
    if grep -q "ALL TESTS PASS" "$SERIAL"; then
        echo "✓ MNIST TEST PASSED"
        exit 0
    fi
fi
echo "✗ MNIST TEST FAILED (or timed out)"
KEEP_LOG="/tmp/opencode/mnist-serial-failed.log"
cp "$SERIAL" "$KEEP_LOG" 2>/dev/null
echo "Full serial log preserved: $KEEP_LOG"
grep -E "INFER|SILICON" "$SERIAL" | tail -20
exit 1
