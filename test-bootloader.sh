#!/bin/bash
# Test the UEFI bootloader in QEMU

set -e

# Get script directory
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR"

echo "Creating ESP image for UEFI bootloader test..."

# Create temporary directory structure
TMPDIR=$(mktemp -d)
mkdir -p "$TMPDIR/esp/EFI/BOOT"
mkdir -p "$TMPDIR/esp/EFI/SYNTHOS"

# Copy bootloader as default UEFI application
cp "$SCRIPT_DIR/bootloader-uefi/target/x86_64-unknown-uefi/release/synthos-boot.efi" "$TMPDIR/esp/EFI/BOOT/BOOTX64.EFI"

# Copy test Polymer kernel
cp "$SCRIPT_DIR/examples/trace-kernel.poly" "$TMPDIR/esp/EFI/SYNTHOS/CATALYST.POLY"

# Create FAT32 image (suppress output)
dd if=/dev/zero of="$TMPDIR/esp.img" bs=1M count=33 2>&1 > /dev/null
mkfs.fat -F 32 "$TMPDIR/esp.img" 2>&1 > /dev/null

# Copy files to image
mcopy -i "$TMPDIR/esp.img" -s "$TMPDIR/esp/EFI" :: 2>&1 > /dev/null

echo "Booting in QEMU..."
echo "Expected output: Polymer binary parsed and validated"
echo "Press Ctrl+C to exit"
echo "========================================="

# Boot in QEMU with OVMF (UEFI firmware)
# Use debugcon for UEFI debug output and serial for bootloader output
# Timeout after 3 seconds since bootloader loops forever
timeout 3 qemu-system-x86_64 \
    -drive if=pflash,format=raw,readonly=on,file=/usr/share/edk2/ovmf/OVMF_CODE.fd \
    -drive format=raw,file="$TMPDIR/esp.img" \
    -debugcon file:"$TMPDIR/debug.log" \
    -global isa-debugcon.iobase=0x402 \
    -serial file:"$TMPDIR/serial.log" \
    -nographic \
    -display none 2>&1 | head -5 || true  # Ignore timeout exit code

# Show the outputs
echo ""
echo "=== UEFI Debug Output ==="
[ -f "$TMPDIR/debug.log" ] && tail -50 "$TMPDIR/debug.log" | grep -A 999 "SynthOS" || echo "(no UEFI debug output)"
echo ""
echo "=== Serial Output ==="
[ -f "$TMPDIR/serial.log" ] && cat "$TMPDIR/serial.log" || echo "(no serial output)"

# Cleanup
rm -rf "$TMPDIR"
