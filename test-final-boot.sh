#!/bin/bash
set -e

cd /home/fabiendupont/Code/github.com/fabiendupont/synthos

TMPDIR=/tmp/boottest-final
rm -rf "$TMPDIR"
mkdir -p "$TMPDIR/esp/EFI/BOOT" "$TMPDIR/esp/EFI/SYNTHOS"

cp bootloader-uefi/target/x86_64-unknown-uefi/release/synthos-boot.efi "$TMPDIR/esp/EFI/BOOT/BOOTX64.EFI"
cp catalyst.poly "$TMPDIR/esp/EFI/SYNTHOS/CATALYST.POLY"

dd if=/dev/zero of="$TMPDIR/esp.img" bs=1M count=33 2>&1 > /dev/null
mkfs.fat -F 32 "$TMPDIR/esp.img" 2>&1 > /dev/null
mcopy -i "$TMPDIR/esp.img" -s "$TMPDIR/esp/EFI" :: 2>&1

timeout 20 qemu-system-x86_64 \
    -drive if=pflash,format=raw,readonly=on,file=/usr/share/edk2/ovmf/OVMF_CODE.fd \
    -drive format=raw,file="$TMPDIR/esp.img" \
    -debugcon file:"$TMPDIR/debug.log" -global isa-debugcon.iobase=0x402 \
    -serial file:"$TMPDIR/serial.log" \
    -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
    -nographic -display none 2>&1 > /dev/null || true

echo "Test complete"
echo ""

if grep -q "SynthOS Catalyst" "$TMPDIR/serial.log"; then
    echo "=== KERNEL BOOTED SUCCESSFULLY ==="
    echo ""
    grep -A 100 "SynthOS Catalyst" "$TMPDIR/serial.log"
else
    echo "Not booted. Last 45 lines:"
    tail -45 "$TMPDIR/serial.log"
fi
