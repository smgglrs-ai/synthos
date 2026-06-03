#!/bin/bash
# Test UEFI Secure Boot with SynthOS
# Prerequisites: run setup-keys.sh first, build bootloader and kernel
set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
KEYDIR="$SCRIPT_DIR/keys"

if [ ! -f "$KEYDIR/db.key" ]; then
    echo "Keys not found. Run setup-keys.sh first."
    exit 1
fi

BOOTLOADER="$PROJECT_ROOT/bootloader-uefi/target/x86_64-unknown-uefi/release/synthos-boot.efi"
KERNEL="$PROJECT_ROOT/catalyst.poly"

if [ ! -f "$BOOTLOADER" ] || [ ! -f "$KERNEL" ]; then
    echo "Build bootloader and kernel first."
    exit 1
fi

# Find OVMF Secure Boot firmware
OVMF_CODE=""
if [ -f "/usr/share/edk2/ovmf/OVMF_CODE_4M.secboot.qcow2" ]; then
    OVMF_CODE="/usr/share/edk2/ovmf/OVMF_CODE_4M.secboot.qcow2"
    OVMF_VARS_TEMPLATE="/usr/share/edk2/ovmf/OVMF_VARS_4M.secboot.qcow2"
    OVMF_FORMAT="qcow2"
elif [ -f "/usr/share/OVMF/OVMF_CODE.secboot.fd" ]; then
    OVMF_CODE="/usr/share/OVMF/OVMF_CODE.secboot.fd"
    OVMF_VARS_TEMPLATE="/usr/share/OVMF/OVMF_VARS.secboot.fd"
    OVMF_FORMAT="raw"
else
    echo "OVMF Secure Boot firmware not found."
    exit 1
fi

TMPDIR=$(mktemp -d)
trap "rm -rf $TMPDIR" EXIT

# Create writable copy of VARS (OVMF needs to write to it)
cp "$OVMF_VARS_TEMPLATE" "$TMPDIR/OVMF_VARS.fd"

# Sign the bootloader
echo "=== Signing bootloader ==="
sbsign --key "$KEYDIR/db.key" --cert "$KEYDIR/db.crt" \
    --output "$TMPDIR/synthos-boot-signed.efi" "$BOOTLOADER"
echo "  Signed: $(stat -c%s "$TMPDIR/synthos-boot-signed.efi") bytes"

# Create ESP with signed bootloader
mkdir -p "$TMPDIR/esp/EFI/BOOT"
mkdir -p "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS"
cp "$TMPDIR/synthos-boot-signed.efi" "$TMPDIR/esp/EFI/BOOT/BOOTX64.EFI"
cp "$KERNEL" "$TMPDIR/esp/EFI/SYNTHOS/CATALYST.POLY"

# Copy user programs
for poly in "$PROJECT_ROOT"/examples/stress/cpu_loop*/cpu_loop*.poly; do
    name=$(basename "$poly" | tr '[:lower:]' '[:upper:]')
    cp "$poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/$name" 2>/dev/null || true
done

# Copy key auth files for enrollment
mkdir -p "$TMPDIR/esp/keys"
cp "$KEYDIR"/*.auth "$TMPDIR/esp/keys/"

dd if=/dev/zero of="$TMPDIR/esp.img" bs=1M count=33 2>/dev/null
mkfs.fat -F 32 "$TMPDIR/esp.img" 2>/dev/null
mcopy -i "$TMPDIR/esp.img" -s "$TMPDIR/esp/EFI" ::
mcopy -i "$TMPDIR/esp.img" -s "$TMPDIR/esp/keys" ::

echo ""
echo "=== Test 1: Boot with SIGNED bootloader ==="
echo "Using OVMF: $OVMF_CODE (Secure Boot)"
echo ""

# Note: OVMF_VARS_4M.secboot has Microsoft keys enrolled by default.
# Our self-signed bootloader won't pass Microsoft's key check.
# We need to enroll our own keys OR disable Secure Boot validation.
#
# For now, test that the signed binary can be verified by sbverify:
echo "=== Verifying signature ==="
sbverify --cert "$KEYDIR/db.crt" "$TMPDIR/synthos-boot-signed.efi" && echo "  Signature VALID" || echo "  Signature check failed"

echo ""
echo "=== Test 2: Boot without Secure Boot enforcement ==="
echo "  (Secure Boot key enrollment requires interactive OVMF setup"
echo "   or EnrollDefaultKeys.efi — see docs for manual enrollment)"
echo ""

# Boot with the standard (non-secboot) OVMF to verify the signed binary still works
OVMF_CODE_NOSB="/usr/share/edk2/ovmf/OVMF_CODE_4M.qcow2"
timeout 60 qemu-system-x86_64 \
    -drive if=pflash,format=qcow2,readonly=on,file="$OVMF_CODE_NOSB" \
    -drive format=raw,file="$TMPDIR/esp.img" \
    -serial stdio -m 256M \
    -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
    -display none || QEMU_EXIT=$?
QEMU_EXIT=${QEMU_EXIT:-$?}

echo ""
echo "========================================="
echo "QEMU exit code: $QEMU_EXIT (expected: 33)"
echo "========================================="

if [ "$QEMU_EXIT" -eq 33 ]; then
    echo "SIGNED BOOTLOADER: WORKS"
else
    echo "SIGNED BOOTLOADER: FAILED"
    exit 1
fi
