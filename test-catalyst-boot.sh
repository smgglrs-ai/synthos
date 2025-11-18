#!/bin/bash
# Test UEFI bootloader with full Catalyst kernel
# Always rebuilds everything to ensure testing latest code
set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR"

echo "========================================="
echo "Testing UEFI Bootloader with Catalyst"
echo "========================================="
echo

# Rebuild polymer-link (linker tool)
echo "Building polymer-link..."
cd tools/polymer-link
cargo build --release 2>&1 | grep -E "Compiling polymer-link|Finished" || echo "  (cached)"
cd ../..
echo "✓ Polymer-link built"
echo

# Rebuild catalyst kernel
echo "Building Catalyst kernel..."
cargo build --package catalyst 2>&1 | grep -E "Compiling catalyst|Finished" || echo "  (cached)"
echo "✓ Catalyst built"
echo

# Convert to Polymer format
echo "Converting Catalyst to Polymer format..."
./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
    link target/x86_64-synthos-catalyst/debug/catalyst \
    -o catalyst.poly 2>&1 | grep -E "Successfully|Entry point|Total size" || true
echo "✓ Catalyst.poly created ($(ls -lh catalyst.poly | awk '{print $5}'))"
echo

# Rebuild bootloader
echo "Building UEFI bootloader..."
cd bootloader-uefi
cargo build --release 2>&1 | grep -E "Compiling synthos-boot|Finished" || echo "  (cached)"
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
echo "Note: QEMU should exit automatically via isa-debug-exit"
echo "========================================="
echo

# Find 4M OVMF firmware (Ubuntu vs Fedora paths)
OVMF_CODE=""
OVMF_FORMAT="raw"

# Ubuntu 24.04: /usr/share/OVMF/OVMF_CODE_4M.fd (raw format)
# Fedora: /usr/share/edk2/ovmf/OVMF_CODE_4M.qcow2 (qcow2 format)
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

echo "Using OVMF: $OVMF_CODE (format: $OVMF_FORMAT)"
echo

qemu-system-x86_64 \
    -drive if=pflash,format=$OVMF_FORMAT,readonly=on,file="$OVMF_CODE" \
    -drive format=raw,file="$TMPDIR/esp.img" \
    -serial stdio \
    -display none \
    -m 256M \
    -device isa-debug-exit,iobase=0xf4,iosize=0x04 || QEMU_EXIT=$?

# Capture exit code (default to 1 if not set by || above)
QEMU_EXIT=${QEMU_EXIT:-$?}

echo
echo "========================================="
echo "Test complete"
echo "QEMU exit code: $QEMU_EXIT (expected: 33 for success)"
echo "========================================="

if [ $QEMU_EXIT -eq 33 ]; then
    echo "✓ ALL TESTS PASSED"
    rm -rf "$TMPDIR"
    exit 0
else
    echo "✗ TEST FAILED (wrong exit code)"
    rm -rf "$TMPDIR"
    exit 1
fi
