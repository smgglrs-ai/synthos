#!/bin/bash
# Interactive shell test — boots with shell, injects commands, captures screenshot
set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"

if [ ! -f catalyst.poly ]; then
    echo "Error: catalyst.poly missing. Run test-catalyst-boot.sh first."
    exit 1
fi

TMPDIR=$(mktemp -d)
SCREENDUMP="$TMPDIR/framebuffer.ppm"
cleanup() {
    if [ -f "$SCREENDUMP" ]; then
        if command -v magick &>/dev/null; then
            magick "$SCREENDUMP" "$PROJECT_ROOT/shell-screenshot.png"
        elif command -v convert &>/dev/null; then
            convert "$SCREENDUMP" "$PROJECT_ROOT/shell-screenshot.png" 2>/dev/null
        else
            cp "$SCREENDUMP" "$PROJECT_ROOT/shell-screenshot.ppm"
        fi
        echo "Screenshot saved"
    fi
    rm -rf "$TMPDIR"
}
trap cleanup EXIT

# Build minimal ESP: policy, kbd, console, shell, primer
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
    "monomers/policy-server/policy_server.poly:POLICY.POLY" \
    "monomers/blk-driver/blk_driver.poly:BLK_DRV.POLY" \
    "monomers/net-driver/net_driver.poly:NET_DRV.POLY" \
    "monomers/storage-server/storage_server.poly:STORAGE.POLY" \
    "monomers/kbd-driver/kbd_driver.poly:KBD_DRV.POLY" \
    "monomers/console-server/console_server.poly:CONSOLE.POLY" \
    "monomers/credential-store/credential_store.poly:CREDS.POLY" \
    "monomers/login-service/login_service.poly:LOGIN.POLY" \
    "programs/shell/shell.poly:SHELL.POLY" \
    "examples/init/primer/primer.poly:PRIMER.POLY"; do
    src="${src_dst%%:*}"
    dst="${src_dst##*:}"
    [ -f "$PROJECT_ROOT/$src" ] && cp "$PROJECT_ROOT/$src" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/$dst"
done

dd if=/dev/zero of="$TMPDIR/esp.img" bs=1M count=33 2>/dev/null
mkfs.vfat "$TMPDIR/esp.img" >/dev/null 2>&1
mcopy -s -i "$TMPDIR/esp.img" "$TMPDIR/esp/EFI" ::/ 2>/dev/null
SYNTHFS_TOOL="$PROJECT_ROOT/tools/synthfs-tool/target/x86_64-unknown-linux-gnu/release/synthfs-tool"
if [ -x "$SYNTHFS_TOOL" ]; then
    $SYNTHFS_TOOL create "$TMPDIR/disk.raw" --size 16
    # Add ping and other network tools
    for poly in "$PROJECT_ROOT"/programs/ping/ping.poly \
                "$PROJECT_ROOT"/programs/arp/arp.poly \
                "$PROJECT_ROOT"/programs/ifconfig/ifconfig.poly; do
        if [ -f "$poly" ]; then
            name=$(basename "$poly")
            base="${name%.poly}"
            $SYNTHFS_TOOL add "$TMPDIR/disk.raw" "programs/${name}" "$poly"
        fi
    done
else
    dd if=/dev/zero of="$TMPDIR/disk.raw" bs=1M count=16 2>/dev/null
fi

echo "Starting QEMU with shell..."
qemu-system-x86_64 \
    -drive if=pflash,format=$OVMF_FORMAT,readonly=on,file="$OVMF_CODE" \
    -drive format=raw,file="$TMPDIR/esp.img" \
    -serial file:$TMPDIR/serial.log \
    -m 256M -smp 1 \
    -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
    -device nvme,serial=synthos0,drive=disk0 \
    -drive id=disk0,file="$TMPDIR/disk.raw",format=raw,if=none \
    -device igb,netdev=net0 \
    -netdev user,id=net0 \
    -vga std \
    -device virtio-keyboard-pci \
    -display none \
    -monitor unix:$TMPDIR/monitor.sock,server,nowait \
    &
QEMU_PID=$!

# Wait for monitor
for i in $(seq 1 100); do
    [ -S "$TMPDIR/monitor.sock" ] && break
    sleep 0.1
done

if ! [ -S "$TMPDIR/monitor.sock" ]; then
    echo "Monitor not available"
    kill $QEMU_PID 2>/dev/null || true
    wait $QEMU_PID 2>/dev/null || true
    exit 1
fi

# Wait for login service to be ready
echo "Waiting for login service..."
for i in $(seq 1 200); do
    if [ -f "$TMPDIR/serial.log" ] && grep -q "\[LOGIN\] Service ready" "$TMPDIR/serial.log" 2>/dev/null; then
        echo "Login ready"
        break
    fi
    sleep 0.2
done

if ! grep -q "\[LOGIN\] Service ready" "$TMPDIR/serial.log" 2>/dev/null; then
    echo "Login service did not start. Serial:"
    cat "$TMPDIR/serial.log" 2>/dev/null | tail -30
    kill $QEMU_PID 2>/dev/null || true
    wait $QEMU_PID 2>/dev/null || true
    exit 1
fi

sleep 2

inject_key() {
    printf "sendkey $1\n" | socat - UNIX-CONNECT:$TMPDIR/monitor.sock >/dev/null 2>&1 || true
    sleep 0.15
}

inject_string() {
    for (( i=0; i<${#1}; i++ )); do
        local ch="${1:$i:1}"
        case "$ch" in
            [a-z]) inject_key "$ch" ;;
            [A-Z]) inject_key "shift-$(echo $ch | tr 'A-Z' 'a-z')" ;;
            ' ')   inject_key "spc" ;;
            '/')   inject_key "slash" ;;
            '.')   inject_key "dot" ;;
            '-')   inject_key "minus" ;;
            '_')   inject_key "shift-minus" ;;
            '0')   inject_key "0" ;;
            [1-9]) inject_key "$ch" ;;
            *)     ;;
        esac
    done
}

inject_enter() {
    inject_key "ret"
    sleep 0.5
}

echo "Injecting commands..."

# Login first
inject_string "admin"
inject_enter

inject_string "admin"
inject_enter

sleep 2

# Type "whoami"
inject_string "whoami"
inject_enter

# Type "help"
inject_string "help"
inject_enter

# Type "info"
inject_string "info"
inject_enter

# Run ping from disk
inject_string "run ping.poly"
inject_enter

sleep 5

# Capture screenshot
echo "QEMU PID: $QEMU_PID, socket: $(test -S "$TMPDIR/monitor.sock" && echo YES || echo NO)"
if kill -0 $QEMU_PID 2>/dev/null; then
    if [ -S "$TMPDIR/monitor.sock" ]; then
        printf "screendump $SCREENDUMP\n" | socat - UNIX-CONNECT:$TMPDIR/monitor.sock >/dev/null 2>&1
        sleep 1
        echo "Screenshot captured ($(stat -c%s "$SCREENDUMP" 2>/dev/null || echo 0) bytes)"
    else
        echo "No monitor socket"
    fi
else
    echo "QEMU not running"
fi

echo
echo "Serial log:"
grep -E "SHELL|CONSOLE" "$TMPDIR/serial.log" 2>/dev/null

kill $QEMU_PID 2>/dev/null || true
wait $QEMU_PID 2>/dev/null || true
