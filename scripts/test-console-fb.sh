#!/bin/bash
# Framebuffer verification for console server
# Runs QEMU, captures a screendump via monitor, validates pixel content
set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"

# Require pre-built binaries
if [ ! -f catalyst.poly ]; then
    echo "Error: catalyst.poly missing. Run test-catalyst-boot.sh first."
    exit 1
fi

TMPDIR=$(mktemp -d)
KEEP_SCREENSHOT="${KEEP_SCREENSHOT:-}"
cleanup() {
    if [ -n "$KEEP_SCREENSHOT" ] && [ -f "$SCREENDUMP" ]; then
        cp "$SCREENDUMP" "$PROJECT_ROOT/console-screenshot.ppm"
        if command -v convert &>/dev/null; then
            convert "$PROJECT_ROOT/console-screenshot.ppm" "$PROJECT_ROOT/console-screenshot.png"
            rm "$PROJECT_ROOT/console-screenshot.ppm"
            echo "Screenshot saved: console-screenshot.png"
        else
            echo "Screenshot saved: console-screenshot.ppm"
        fi
    fi
    rm -rf "$TMPDIR"
}
trap cleanup EXIT

# Build ESP
mkdir -p "$TMPDIR/esp/EFI/BOOT" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS"

OVMF_CODE=""
OVMF_FORMAT=""
for f in /usr/share/edk2/ovmf/OVMF_CODE_4M.qcow2 /usr/share/OVMF/OVMF_CODE_4M.fd /usr/share/edk2/ovmf/OVMF_CODE_4M.fd; do
    if [ -f "$f" ]; then
        OVMF_CODE="$f"
        [[ "$f" == *.qcow2 ]] && OVMF_FORMAT="qcow2" || OVMF_FORMAT="raw"
        break
    fi
done
[ -z "$OVMF_CODE" ] && { echo "OVMF not found"; exit 1; }

cp bootloader-uefi/target/x86_64-unknown-uefi/release/synthos-boot.efi "$TMPDIR/esp/EFI/BOOT/BOOTX64.EFI"
cp catalyst.poly "$TMPDIR/esp/EFI/SYNTHOS/CATALYST.POLY"

# ESP: boot-critical only
for src_dst in \
    "examples/init/primer/primer.poly:PRIMER.POLY" \
    "monomers/policy-server/policy_server.poly:POLICY.POLY" \
    "monomers/blk-driver/blk_driver.poly:BLK_DRV.POLY" \
    "monomers/storage-server/storage_server.poly:STORAGE.POLY"; do
    src="${src_dst%%:*}"; dst="${src_dst##*:}"
    [ -f "$PROJECT_ROOT/$src" ] && cp "$PROJECT_ROOT/$src" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/$dst"
done

dd if=/dev/zero of="$TMPDIR/esp.img" bs=1M count=33 2>/dev/null
mkfs.vfat "$TMPDIR/esp.img" >/dev/null 2>&1
mcopy -s -i "$TMPDIR/esp.img" "$TMPDIR/esp/EFI" ::/ 2>/dev/null

# Disk: kbd, console, test programs
SYNTHFS_TOOL="$PROJECT_ROOT/tools/synthfs-tool/target/x86_64-unknown-linux-gnu/release/synthfs-tool"
if [ -x "$SYNTHFS_TOOL" ]; then
    $SYNTHFS_TOOL create "$TMPDIR/disk.raw" --size 16
    for src in \
        "monomers/kbd-driver/kbd_driver.poly" \
        "monomers/console-server/console_server.poly" \
        "examples/display/console_test/console_test.poly"; do
        [ -f "$PROJECT_ROOT/$src" ] && \
            $SYNTHFS_TOOL add "$TMPDIR/disk.raw" "programs/$(basename "$src")" "$PROJECT_ROOT/$src"
    done
else
    dd if=/dev/zero of="$TMPDIR/disk.raw" bs=1M count=1 2>/dev/null
fi

SCREENDUMP="$TMPDIR/framebuffer.ppm"

echo "Starting QEMU for framebuffer capture..."
qemu-system-x86_64 \
    -drive if=pflash,format=$OVMF_FORMAT,readonly=on,file="$OVMF_CODE" \
    -drive format=raw,file="$TMPDIR/esp.img" \
    -serial file:$TMPDIR/serial.log \
    -m 256M -smp 1 \
    -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
    -device nvme,serial=synthos0,drive=disk0 \
    -drive id=disk0,file="$TMPDIR/disk.raw",format=raw,if=none \
    -vga std \
    -device virtio-keyboard-pci \
    -display none \
    -monitor unix:$TMPDIR/monitor.sock,server,nowait \
    &
QEMU_PID=$!

# Wait for monitor socket
for i in $(seq 1 100); do
    [ -S "$TMPDIR/monitor.sock" ] && break
    sleep 0.1
done

if ! [ -S "$TMPDIR/monitor.sock" ]; then
    echo "Monitor socket not available"
    kill $QEMU_PID 2>/dev/null
    wait $QEMU_PID 2>/dev/null
    exit 1
fi

# Poll for console_test output in serial log, then screendump while QEMU is still alive
for i in $(seq 1 80); do
    if [ -f "$TMPDIR/serial.log" ] && grep -q "CON_TEST.*ALL TESTS" "$TMPDIR/serial.log" 2>/dev/null; then
        break
    fi
    sleep 0.25
done

if [ -S "$TMPDIR/monitor.sock" ] && kill -0 $QEMU_PID 2>/dev/null; then
    printf "screendump $SCREENDUMP\n" | socat - UNIX-CONNECT:$TMPDIR/monitor.sock >/dev/null 2>&1
    sleep 0.5
else
    echo "WARN: QEMU exited before screendump (boot too fast or crash)"
fi

# Wait for QEMU (it may have already exited via isa-debug-exit)
kill $QEMU_PID 2>/dev/null || true
wait $QEMU_PID 2>/dev/null || true

echo
echo "Serial output:"
cat "$TMPDIR/serial.log" 2>/dev/null | grep -E "CONSOLE|CON_TEST|Test [0-9]"
echo

if [ ! -f "$SCREENDUMP" ]; then
    echo "FAIL: No screendump captured"
    exit 1
fi

echo "Screendump: $(stat -c%s "$SCREENDUMP") bytes"

# Verify pixels with python3
python3 -c "
import sys
data = open('$SCREENDUMP', 'rb').read()
# Parse PPM P6 header
lines = data.split(b'\n', 3)
if lines[0] != b'P6':
    print('FAIL: not a PPM file')
    sys.exit(1)
dims = lines[1].decode().split()
width, height = int(dims[0]), int(dims[1])
# maxval on line 2, binary data starts after line 2's newline
pos = len(lines[0]) + 1 + len(lines[1]) + 1 + len(lines[2]) + 1
print(f'Resolution: {width}x{height}')

def pixel(x, y):
    idx = pos + (y * width + x) * 3
    if idx + 2 < len(data):
        return data[idx], data[idx+1], data[idx+2]
    return 0, 0, 0

# noto-sans-mono-bitmap Size16 Regular: glyph height 16px
# Test 10 scrolls up by 1 row, shifting content. After all tests:
#   grid row 1 (y=16..31): green bold text (was row 2 before scroll)
#   grid row 3 (y=48..63): red underlined text (was row 4)
#   grid row 8 (y=128..143): fill region '#' (was row 9)
#   grid row 15 (y=240..255): dim text (written after scroll)
#   grid row 17 (y=272..287): true color gradient (written after scroll)

# Check green text at grid row 1 (y ~22)
green_count = 0
for x in range(5, min(120, width)):
    r, g, b = pixel(x, 22)
    if g > 80 and g > r and g > b:
        green_count += 1

# Check red text at grid row 3 (y ~54)
red_count = 0
for x in range(5, min(200, width)):
    r, g, b = pixel(x, 54)
    if r > 80 and r > g and r > b:
        red_count += 1

# Check fill region at grid row 8 (y ~134)
fill_count = 0
for x in range(5, min(140, width)):
    r, g, b = pixel(x, 134)
    if r > 80 or g > 80:
        fill_count += 1

# Check dim text at grid row 15 (y ~246)
dim_count = 0
for x in range(5, min(180, width)):
    r, g, b = pixel(x, 246)
    if r > 15 or g > 15 or b > 15:
        dim_count += 1

# Check gradient at grid row 17 (y ~278) — varied colors
gradient_count = 0
for x in range(5, min(150, width)):
    r, g, b = pixel(x, 278)
    if r > 10 or g > 10 or b > 10:
        gradient_count += 1

results = []
if green_count > 10:
    results.append(f'PASS: green text at row 1 ({green_count} green pixels)')
else:
    results.append(f'FAIL: no green at row 1 ({green_count} pixels)')

if red_count > 10:
    results.append(f'PASS: red text at row 3 ({red_count} red pixels)')
else:
    results.append(f'FAIL: no red at row 3 ({red_count} pixels)')

if fill_count > 10:
    results.append(f'PASS: fill region at row 8 ({fill_count} colored pixels)')
else:
    results.append(f'FAIL: fill not detected at row 8 ({fill_count} pixels)')

if dim_count > 5:
    results.append(f'PASS: dim text at row 15 ({dim_count} pixels)')
else:
    results.append(f'WARN: dim text not detected ({dim_count} pixels)')

if gradient_count > 5:
    results.append(f'PASS: gradient at row 17 ({gradient_count} pixels)')
else:
    results.append(f'WARN: gradient not detected ({gradient_count} pixels)')

for r in results:
    print(f'  {r}')

passes = sum(1 for r in results if r.startswith('PASS'))
total = len(results)
print(f'\n{passes}/{total} framebuffer checks passed')
sys.exit(0 if passes >= 3 else 1)
"
