#!/bin/bash
# Test full UEFI Secure Boot chain with SynthOS
#
# Trust chain:
#   UEFI Secure Boot (RSA-2048) → verifies bootloader
#   Bootloader (Dilithium2/PQ) → verifies kernel
#
# Prerequisites:
#   - Run setup-keys.sh to generate UEFI keys
#   - Build bootloader and kernel
#   - Dilithium2 keys in examples/test.{key,pub}
set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
KEYDIR="$SCRIPT_DIR/keys"

if [ ! -f "$KEYDIR/db.key" ]; then
    echo "UEFI keys not found. Run setup-keys.sh first."
    exit 1
fi

BOOTLOADER="$PROJECT_ROOT/bootloader-uefi/target/x86_64-unknown-uefi/release/synthos-boot.efi"
PQ_KEY="$PROJECT_ROOT/examples/test.key"

if [ ! -f "$BOOTLOADER" ]; then
    echo "Build bootloader first: cd bootloader-uefi && cargo build --release"
    exit 1
fi

TMPDIR=$(mktemp -d)
trap "rm -rf $TMPDIR" EXIT

# Sign kernel with Dilithium2
echo "=== Signing kernel (Dilithium2) ==="
"$PROJECT_ROOT/tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link" \
    link "$PROJECT_ROOT/target/x86_64-synthos-catalyst/debug/catalyst" \
    -o "$TMPDIR/catalyst-signed.poly" --sign "$PQ_KEY" 2>&1 | tail -1

# Sign bootloader with RSA for UEFI Secure Boot
echo "=== Signing bootloader (RSA-2048) ==="
sbsign --key "$KEYDIR/db.key" --cert "$KEYDIR/db.crt" \
    --output "$TMPDIR/synthos-boot-signed.efi" "$BOOTLOADER" 2>/dev/null
echo "  Signed: $(stat -c%s "$TMPDIR/synthos-boot-signed.efi") bytes"

# Create ESP
mkdir -p "$TMPDIR/esp/EFI/BOOT" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS"
dd if=/dev/zero of="$TMPDIR/esp.img" bs=1M count=33 2>/dev/null
mkfs.fat -F 32 "$TMPDIR/esp.img" 2>/dev/null

# Enroll custom keys into OVMF VARS
echo "=== Enrolling Secure Boot keys ==="
GUID=$(python3 -c "import uuid; print(str(uuid.uuid4()))")
cp /usr/share/edk2/ovmf/OVMF_VARS_4M.secboot.qcow2 "$TMPDIR/vars.qcow2"
virt-fw-vars --input "$TMPDIR/vars.qcow2" --output "$TMPDIR/vars.qcow2" \
    --set-pk "$GUID" "$KEYDIR/PK.crt" \
    --add-kek "$GUID" "$KEYDIR/KEK.crt" \
    --add-db "$GUID" "$KEYDIR/db.crt" 2>&1 | grep -E 'INFO|ERROR'

# Copy user programs
for poly in "$PROJECT_ROOT"/examples/stress/cpu_loop*/cpu_loop*.poly; do
    name=$(basename "$poly" | tr '[:lower:]' '[:upper:]')
    cp "$poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/$name" 2>/dev/null || true
done

# ----- Test 1: UNSIGNED bootloader → REJECTED -----
echo ""
echo "=== Test 1: Unsigned bootloader (should be REJECTED) ==="
cp "$BOOTLOADER" "$TMPDIR/esp/EFI/BOOT/BOOTX64.EFI"
cp "$TMPDIR/catalyst-signed.poly" "$TMPDIR/esp/EFI/SYNTHOS/CATALYST.POLY"
mcopy -i "$TMPDIR/esp.img" -s "$TMPDIR/esp/EFI" :: 2>/dev/null

cp /tmp/OVMF_VARS_ENROLLED.qcow2 "$TMPDIR/test_vars.qcow2" 2>/dev/null || \
    cp "$TMPDIR/vars.qcow2" "$TMPDIR/test_vars.qcow2"

RESULT=$(timeout 15 qemu-system-x86_64 \
    -machine q35,smm=on \
    -global driver=cfi.pflash01,property=secure,value=on \
    -drive if=pflash,format=qcow2,readonly=on,file=/usr/share/edk2/ovmf/OVMF_CODE_4M.secboot.qcow2 \
    -drive if=pflash,format=qcow2,file="$TMPDIR/test_vars.qcow2" \
    -drive if=none,format=raw,id=disk0,file="$TMPDIR/esp.img" \
    -device virtio-blk-pci,drive=disk0 \
    -serial stdio -m 256M \
    -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
    -display none 2>/dev/null | grep -c "Access Denied")

if [ "$RESULT" -gt 0 ]; then
    echo "  PASS: Unsigned bootloader rejected by Secure Boot"
else
    echo "  FAIL: Unsigned bootloader was not rejected"
fi

# ----- Test 2: Unsigned kernel → REJECTED by bootloader -----
echo ""
echo "=== Test 2: Unsigned kernel (should be REJECTED by bootloader) ==="

# Use non-secboot OVMF to test bootloader-level verification only
cp "$BOOTLOADER" "$TMPDIR/esp/EFI/BOOT/BOOTX64.EFI"
"$PROJECT_ROOT/tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link" \
    link "$PROJECT_ROOT/target/x86_64-synthos-catalyst/debug/catalyst" \
    -o "$TMPDIR/unsigned.poly" 2>/dev/null
cp "$TMPDIR/unsigned.poly" "$TMPDIR/esp/EFI/SYNTHOS/CATALYST.POLY"

dd if=/dev/zero of="$TMPDIR/esp2.img" bs=1M count=33 2>/dev/null
mkfs.fat -F 32 "$TMPDIR/esp2.img" 2>/dev/null
mcopy -i "$TMPDIR/esp2.img" -s "$TMPDIR/esp/EFI" :: 2>/dev/null

RESULT2=$(timeout 15 qemu-system-x86_64 \
    -drive if=pflash,format=qcow2,readonly=on,file=/usr/share/edk2/ovmf/OVMF_CODE_4M.qcow2 \
    -drive format=raw,file="$TMPDIR/esp2.img" \
    -serial stdio -m 256M \
    -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
    -display none 2>/dev/null | grep -c "Unsigned or invalid kernel rejected")

if [ "$RESULT2" -gt 0 ]; then
    echo "  PASS: Unsigned kernel rejected by bootloader"
else
    echo "  FAIL: Unsigned kernel was not rejected"
fi

# ----- Test 3: FULL CHAIN — signed bootloader + signed kernel -----
echo ""
echo "=== Test 3: Full chain (signed bootloader + signed kernel) ==="
cp "$TMPDIR/synthos-boot-signed.efi" "$TMPDIR/esp/EFI/BOOT/BOOTX64.EFI"
cp "$TMPDIR/catalyst-signed.poly" "$TMPDIR/esp/EFI/SYNTHOS/CATALYST.POLY"

dd if=/dev/zero of="$TMPDIR/esp3.img" bs=1M count=33 2>/dev/null
mkfs.fat -F 32 "$TMPDIR/esp3.img" 2>/dev/null
mcopy -i "$TMPDIR/esp3.img" -s "$TMPDIR/esp/EFI" :: 2>/dev/null

cp "$TMPDIR/vars.qcow2" "$TMPDIR/test_vars3.qcow2"

timeout 60 qemu-system-x86_64 \
    -machine q35,smm=on \
    -global driver=cfi.pflash01,property=secure,value=on \
    -drive if=pflash,format=qcow2,readonly=on,file=/usr/share/edk2/ovmf/OVMF_CODE_4M.secboot.qcow2 \
    -drive if=pflash,format=qcow2,file="$TMPDIR/test_vars3.qcow2" \
    -drive if=none,format=raw,id=disk0,file="$TMPDIR/esp3.img" \
    -device virtio-blk-pci,drive=disk0 \
    -serial stdio -m 256M \
    -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
    -display none 2>/dev/null || QEMU_EXIT=$?
QEMU_EXIT=${QEMU_EXIT:-$?}

if [ "$QEMU_EXIT" -eq 33 ]; then
    echo "  PASS: Full Secure Boot chain verified (exit 33)"
else
    echo "  FAIL: Expected exit 33, got $QEMU_EXIT"
fi

echo ""
echo "========================================="
echo "Trust chain:"
echo "  UEFI Secure Boot (RSA-2048) → bootloader"
echo "  Bootloader (Dilithium2/PQ) → kernel"
echo "========================================="
