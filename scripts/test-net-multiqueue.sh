#!/bin/bash
# Multi-queue RSS steering + redirect-verdict validation for the
# net-driver in the SynthOS VM (QEMU igb emulation) — SYNTHOS-079
# slices 1 and 2.
#
# Boots the same image test-catalyst-boot.sh uses. The net-driver's
# boot-time self-tests print:
#   [NET] MSI-X: <n> RX queue vectors
#   [NET] MQ self-test: RSS steering across <n> queues
#   [NET] MQ replies: total <t> | q0: <a> | q1: <b>
#   [NET] MQ hash sample: 0x<hash>
#   [NET] MQ self-test PASSED (spread across <k> queues)
#   [NET] REDIRECT self-test: hash-class steering
#   [NET] REDIRECT verdicts: <r> redirected, <f> forwarded
#   [NET] REDIRECT self-test PASSED
# This script greps for the pass/fail markers. The spoofed-source ICMP
# exchange exercises the full steering contract (MRQC/RETA/RSSRK
# programming, Toeplitz hashing in the NIC model, per-queue descriptor
# writeback, and the RSS hash landing in the writeback descriptor);
# the redirect self-test exercises the control-plane-installed
# hash-class cross-connect verdict end to end.
#
# Usage: ./scripts/test-net-multiqueue.sh
set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"

if [ ! -f catalyst.poly ]; then
    echo "Error: catalyst.poly missing. Run test-catalyst-boot.sh first."
    exit 1
fi

TMPDIR=$(mktemp -d)
cleanup() { rm -rf "$TMPDIR"; }
trap cleanup EXIT

mkdir -p "$TMPDIR/esp/EFI/BOOT" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS"

OVMF_CODE=""
OVMF_FORMAT=""
for f in /usr/share/edk2/ovmf/OVMF_CODE_4M.qcow2 /usr/share/OVMF/OVMF_CODE_4M.fd /usr/share/edk2/ovmf/OVMF_CODE_4M.fd; do
    [ -f "$f" ] && OVMF_CODE="$f" && { [[ "$f" == *.qcow2 ]] && OVMF_FORMAT="qcow2" || OVMF_FORMAT="raw"; break; }
done
[ -z "$OVMF_CODE" ] && { echo "OVMF not found"; exit 1; }

cp bootloader-uefi/target/x86_64-unknown-uefi/release/synthos-boot.efi "$TMPDIR/esp/EFI/BOOT/BOOTX64.EFI"
cp catalyst.poly "$TMPDIR/esp/EFI/SYNTHOS/CATALYST.POLY"

for src_dst in \
    "examples/init/primer/primer.poly:PRIMER.POLY" \
    "monomers/policy-server/policy_server.poly:POLICY.POLY" \
    "monomers/blk-driver/blk_driver.poly:BLK_DRV.POLY" \
    "monomers/net-driver/net_driver.poly:NET_DRV.POLY" \
    "monomers/storage-server/storage_server.poly:STORAGE.POLY"; do
    src="${src_dst%%:*}"; dst="${src_dst##*:}"
    [ -f "$PROJECT_ROOT/$src" ] && cp "$PROJECT_ROOT/$src" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/$dst"
done

dd if=/dev/zero of="$TMPDIR/esp.img" bs=1M count=33 2>/dev/null
mkfs.vfat "$TMPDIR/esp.img" >/dev/null 2>&1
mcopy -s -i "$TMPDIR/esp.img" "$TMPDIR/esp/EFI" ::/ 2>/dev/null

echo "Booting SynthOS with igb multi-queue emulation..."
qemu-system-x86_64 \
    -drive if=pflash,format=$OVMF_FORMAT,readonly=on,file="$OVMF_CODE" \
    -drive format=raw,file="$TMPDIR/esp.img" \
    -serial file:"$TMPDIR/serial.log" \
    -m 256M -smp 1 \
    -device igb,netdev=net0 \
    -netdev user,id=net0 \
    -display none \
    -monitor unix:"$TMPDIR/monitor.sock",server,nowait &

QEMU_PID=$!

echo "Waiting for the multi-queue, redirect, and shard self-test markers..."
for _ in $(seq 1 120); do
    grep -q "SHARD self-test PASSED\|SHARD self-test FAILED" "$TMPDIR/serial.log" 2>/dev/null && break
    sleep 1
done

# Give the wire a moment, then stop.
sleep 2
kill $QEMU_PID 2>/dev/null
wait $QEMU_PID 2>/dev/null || true

echo
echo "=============== Serial output ==============="
grep -E "\[NET\]" "$TMPDIR/serial.log" || echo "(no [NET] lines)"

echo
echo "=============== Result ==============="
if grep -q "MQ self-test PASSED" "$TMPDIR/serial.log" \
    && grep -q "REDIRECT self-test PASSED" "$TMPDIR/serial.log" \
    && grep -q "SHARD self-test PASSED" "$TMPDIR/serial.log"; then
    echo "MULTI-QUEUE RESULT: PASS"
elif grep -qE "MQ self-test FAILED|REDIRECT self-test FAILED|SHARD self-test FAILED" "$TMPDIR/serial.log"; then
    echo "MULTI-QUEUE RESULT: FAIL"
    exit 1
else
    echo "MULTI-QUEUE RESULT: no marker found (driver did not reach the self-tests)"
    exit 1
fi
