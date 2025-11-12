#!/bin/bash
# Test UEFI bootloader with full Catalyst kernel
set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR"

echo "========================================="
echo "Testing UEFI Bootloader with Catalyst"
echo "========================================="
echo

# Rebuild catalyst if needed
echo "Building Catalyst kernel..."
cargo build --package catalyst
echo "✓ Catalyst built"
echo

# Convert to Polymer format
echo "Converting Catalyst to Polymer format..."
./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
    link target/x86_64-synthos-catalyst/debug/catalyst \
    -o catalyst.poly | grep -E "Successfully|Entry point|Total size"
echo "✓ Catalyst.poly created ($(ls -lh catalyst.poly | awk '{print $5}'))"
echo

# Rebuild bootloader if needed
echo "Building UEFI bootloader..."
cd bootloader-uefi && cargo build --release 2>&1 | grep -E "Compiling synthos|Finished" || true
cd ..
echo "✓ Bootloader built"
echo

# Create test image
echo "Creating ESP image..."
TMPDIR=$(mktemp -d)
mkdir -p "$TMPDIR/esp/EFI/BOOT"
mkdir -p "$TMPDIR/esp/EFI/SYNTHOS"

cp bootloader-uefi/target/x86_64-unknown-uefi/release/synthos-boot.efi \
   "$TMPDIR/esp/EFI/BOOT/BOOTX64.EFI"

cp catalyst.poly "$TMPDIR/esp/EFI/SYNTHOS/CATALYST.POLY"

dd if=/dev/zero of="$TMPDIR/esp.img" bs=1M count=33 2>&1 > /dev/null
mkfs.fat -F 32 "$TMPDIR/esp.img" 2>&1 > /dev/null
mcopy -i "$TMPDIR/esp.img" -s "$TMPDIR/esp/EFI" :: 2>&1 > /dev/null

echo "✓ ESP image created"
echo

# Boot in QEMU
echo "========================================="
echo "Booting Catalyst in QEMU (UEFI)"
echo "Expected: Kernel initialization messages"
echo "Press Ctrl+C to exit"
echo "========================================="
echo

timeout 10 qemu-system-x86_64 \
    -drive if=pflash,format=raw,readonly=on,file=/usr/share/edk2/ovmf/OVMF_CODE.fd \
    -drive format=raw,file="$TMPDIR/esp.img" \
    -debugcon file:"$TMPDIR/debug.log" \
    -global isa-debugcon.iobase=0x402 \
    -serial file:"$TMPDIR/serial.log" \
    -nographic \
    -display none 2>&1 | head -10 || true

echo
echo "========================================="
echo "UEFI Debug Output:"
echo "========================================="
if [ -f "$TMPDIR/debug.log" ]; then
    tail -100 "$TMPDIR/debug.log" | grep -A 999 "SynthOS" || echo "(no output)"
else
    echo "(no debug.log)"
fi

echo
echo "========================================="
echo "Serial Output (Kernel):"
echo "========================================="
if [ -f "$TMPDIR/serial.log" ]; then
    cat "$TMPDIR/serial.log"
else
    echo "(no serial.log)"
fi

echo
echo "Test complete. Temporary files in: $TMPDIR"
