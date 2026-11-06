#!/bin/bash
# Build a bootable SynthOS USB image (SYNTHOS-071 phase 0)
#
# Produces a raw FAT32 ESP image containing the UEFI bootloader,
# signed Catalyst kernel, and boot-critical monomers. The image is
# directly dd-able to a USB stick:
#
#   sudo dd if=synthos-boot.img of=/dev/sdX bs=4M status=progress conv=fsync
#
# UEFI firmware finds it via the removable-media boot path
# (\EFI\BOOT\BOOTX64.EFI). No partition table needed — the whole
# stick is one FAT filesystem.
#
# Usage:
#   ./scripts/make-boot-usb.sh [--no-build] [--out PATH]
#
# Options:
#   --no-build    Reuse existing build artifacts (bootloader .efi,
#                 catalyst.poly, monomer .poly files)
#   --out PATH    Output image path (default: synthos-boot.img)
#
# Requirements: mkfs.fat, mcopy (mtools), xorriso NOT required.

set -e

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
PROJECT_ROOT=$(cd "$SCRIPT_DIR/.." && pwd)
cd "$PROJECT_ROOT"

NO_BUILD=0
OUT="synthos-boot.img"

for arg in "$@"; do
    case $arg in
        --no-build) NO_BUILD=1 ;;
        --out) shift; OUT="$1" ;;
        *) echo "Unknown option: $arg"; exit 1 ;;
    esac
done

# ---------------------------------------------------------------------------
# Build
# ---------------------------------------------------------------------------
if [ $NO_BUILD -eq 0 ]; then
    echo "Building bootloader..."
    cd bootloader-uefi && cargo build --release && cd "$PROJECT_ROOT"

    echo "Building Catalyst kernel..."
    cargo build --package catalyst

    echo "Converting Catalyst to Polymer format..."
    if [ -f examples/test.key ]; then
        ./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
            link target/x86_64-synthos-catalyst/debug/catalyst \
            -o catalyst.poly --sign examples/test.key 2>&1 | grep -E "Successfully|signature" || true
    else
        echo "WARNING: no signing key (examples/test.key); building UNSIGNED kernel"
        ./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
            link target/x86_64-synthos-catalyst/debug/catalyst \
            -o catalyst.poly 2>&1 | grep -E "Successfully" || true
    fi
fi

# ---------------------------------------------------------------------------
# Verify artifacts
# ---------------------------------------------------------------------------
BOOTLOADER="bootloader-uefi/target/x86_64-unknown-uefi/release/synthos-boot.efi"
if [ ! -f "$BOOTLOADER" ]; then
    echo "Error: bootloader missing ($BOOTLOADER). Run without --no-build."
    exit 1
fi
if [ ! -f catalyst.poly ]; then
    echo "Error: catalyst.poly missing. Run without --no-build."
    exit 1
fi

# ---------------------------------------------------------------------------
# Assemble ESP content
# ---------------------------------------------------------------------------
echo "Assembling ESP contents..."
TMPDIR=$(mktemp -d)
trap 'rm -rf "$TMPDIR"' EXIT

mkdir -p "$TMPDIR/esp/EFI/BOOT"
mkdir -p "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS"

cp "$BOOTLOADER" "$TMPDIR/esp/EFI/BOOT/BOOTX64.EFI"
cp catalyst.poly "$TMPDIR/esp/EFI/SYNTHOS/CATALYST.POLY"

# Boot-critical monomers (same set as scripts/test-catalyst-boot.sh)
for src_dst in \
    "examples/init/primer/primer.poly:PRIMER.POLY" \
    "monomers/policy-server/policy_server.poly:POLICY.POLY" \
    "monomers/blk-driver/blk_driver.poly:BLK_DRV.POLY" \
    "monomers/net-driver/net_driver.poly:NET_DRV.POLY" \
    "monomers/storage-server/storage_server.poly:STORAGE.POLY" \
    "examples/services/shm_server/shm_server.poly:SHM_SRV.POLY"; do
    src="${src_dst%%:*}"; dst="${src_dst##*:}"
    if [ -f "$PROJECT_ROOT/$src" ]; then
        cp "$PROJECT_ROOT/$src" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/$dst"
        echo "  + $dst"
    else
        echo "  ! SKIP (missing): $src"
    fi
done

# ---------------------------------------------------------------------------
# Create image
# ---------------------------------------------------------------------------
echo "Creating FAT32 image..."
dd if=/dev/zero of="$TMPDIR/esp.img" bs=1M count=64 2>/dev/null
mkfs.fat -F 32 "$TMPDIR/esp.img" >/dev/null 2>&1
mcopy -i "$TMPDIR/esp.img" -s "$TMPDIR/esp/EFI" :: >/dev/null 2>&1

mv "$TMPDIR/esp.img" "$OUT"
echo "✓ Boot image created: $OUT ($(du -h "$OUT" | cut -f1))"

echo ""
echo "Write to USB (destructive, double-check the device!):"
echo "  sudo dd if=$OUT of=/dev/sdX bs=4M status=progress conv=fsync"
echo ""
echo "Serial console: 115200 8N1 on COM1 (a USB-TTL 3.3V adapter on the"
echo "motherboard's serial header). All kernel diagnostics go to serial."
echo "See docs/content/docs/development/hardware-bringup.md for the"
echo "bring-up procedure and troubleshooting matrix."
