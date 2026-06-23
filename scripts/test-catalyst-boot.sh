#!/bin/bash
# Test UEFI bootloader with full Catalyst kernel
# Usage: ./test-catalyst-boot.sh [--no-build] [--headless]

set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"

# Parse arguments
NO_BUILD=0
HEADLESS=0
INJECT_KEYS=0

for arg in "$@"; do
    case $arg in
        --no-build)
            NO_BUILD=1
            shift
            ;;
        --headless)
            HEADLESS=1
            shift
            ;;
        --inject-keys)
            INJECT_KEYS=1
            shift
            ;;
    esac
done

echo "========================================="
echo "Testing UEFI Bootloader with Catalyst"
echo "Options: No-Build=$NO_BUILD, Headless=$HEADLESS"
echo "========================================="
echo 

if [ $NO_BUILD -eq 0 ]; then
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

    # Convert to Polymer format and sign with ML-DSA-44
    echo "Converting Catalyst to Polymer format..."
    if [ -f examples/test.key ]; then
        ./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
            link target/x86_64-synthos-catalyst/debug/catalyst \
            -o catalyst.poly --sign examples/test.key 2>&1 | grep -E "Successfully|Entry point|Total size|signature" || true
        echo "✓ Catalyst.poly created and signed ($(ls -lh catalyst.poly | awk '{print $5}'))"
    else
        ./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
            link target/x86_64-synthos-catalyst/debug/catalyst \
            -o catalyst.poly 2>&1 | grep -E "Successfully|Entry point|Total size" || true
        echo "✓ Catalyst.poly created UNSIGNED ($(ls -lh catalyst.poly | awk '{print $5}'))"
        echo "  WARNING: Bootloader requires signed kernel. Generate keys with: polymer-link keygen"
    fi
    echo 

    # Rebuild bootloader
    echo "Building UEFI bootloader..."
    cd bootloader-uefi
    cargo build --release 2>&1 | grep -E "Compiling synthos-boot|Finished" || echo "  (cached)"
    cd ..
    echo "✓ Bootloader built"
    echo 
else
    echo "Skipping build steps..."
fi

# Create test image (Always needed to pack the latest binary)
echo "Creating ESP image..."
TMPDIR=$(mktemp -d)
mkdir -p "$TMPDIR/esp/EFI/BOOT"
mkdir -p "$TMPDIR/esp/EFI/SYNTHOS"
mkdir -p "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS"

# Check if files exist
if [ ! -f bootloader-uefi/target/x86_64-unknown-uefi/release/synthos-boot.efi ]; then
    echo "Error: bootloader binary missing. Run without --no-build first."
    exit 1
fi
if [ ! -f catalyst.poly ]; then
    echo "Error: catalyst.poly missing. Run without --no-build first."
    exit 1
fi

cp bootloader-uefi/target/x86_64-unknown-uefi/release/synthos-boot.efi \
   "$TMPDIR/esp/EFI/BOOT/BOOTX64.EFI"

cp catalyst.poly "$TMPDIR/esp/EFI/SYNTHOS/CATALYST.POLY"

# Copy user programs from project examples
if [ -f "$PROJECT_ROOT/examples/stress/cpu_loop1/cpu_loop1.poly" ]; then
    cp "$PROJECT_ROOT/examples/stress/cpu_loop1/cpu_loop1.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/CPU_LOOP1.POLY"
    echo "  Copied cpu_loop1.poly"
fi
if [ -f "$PROJECT_ROOT/examples/stress/cpu_loop2/cpu_loop2.poly" ]; then
    cp "$PROJECT_ROOT/examples/stress/cpu_loop2/cpu_loop2.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/CPU_LOOP2.POLY"
    echo "  Copied cpu_loop2.poly"
fi
if [ -f "$PROJECT_ROOT/examples/memory/mem_test/mem_test.poly" ]; then
    cp "$PROJECT_ROOT/examples/memory/mem_test/mem_test.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/MEM_TEST.POLY"
    echo "  Copied mem_test.poly"
fi
if [ -f "$PROJECT_ROOT/examples/capabilities/cap_test/cap_test.poly" ]; then
    cp "$PROJECT_ROOT/examples/capabilities/cap_test/cap_test.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/CAP_TEST.POLY"
    echo "  Copied cap_test.poly"
fi
if [ -f "$PROJECT_ROOT/examples/heap/heap_test/heap_test.poly" ]; then
    cp "$PROJECT_ROOT/examples/heap/heap_test/heap_test.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/HEAP_TEST.POLY"
    echo "  Copied heap_test.poly"
fi
if [ -f "$PROJECT_ROOT/examples/services/echo_server/echo_server.poly" ]; then
    cp "$PROJECT_ROOT/examples/services/echo_server/echo_server.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/ECHO_SRV.POLY"
    echo "  Copied echo_server.poly"
fi
if [ -f "$PROJECT_ROOT/examples/services/echo_client/echo_client.poly" ]; then
    cp "$PROJECT_ROOT/examples/services/echo_client/echo_client.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/ECHO_CLI.POLY"
    echo "  Copied echo_client.poly"
fi
if [ -f "$PROJECT_ROOT/examples/drivers/serial_driver/serial_driver.poly" ]; then
    cp "$PROJECT_ROOT/examples/drivers/serial_driver/serial_driver.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/SERIAL_DRV.POLY"
    echo "  Copied serial_driver.poly"
fi
if [ -f "$PROJECT_ROOT/examples/drivers/timer_test/timer_test.poly" ]; then
    cp "$PROJECT_ROOT/examples/drivers/timer_test/timer_test.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/TIMER_TST.POLY"
    echo "  Copied timer_test.poly"
fi
if [ -f "$PROJECT_ROOT/examples/spawn/spawn_test/spawn_test.poly" ]; then
    cp "$PROJECT_ROOT/examples/spawn/spawn_test/spawn_test.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/SPAWN_TST.POLY"
    echo "  Copied spawn_test.poly"
fi
if [ -f "$PROJECT_ROOT/examples/spawn/spawn_child/spawn_child.poly" ]; then
    cp "$PROJECT_ROOT/examples/spawn/spawn_child/spawn_child.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/SPAWN_CLD.POLY"
    echo "  Copied spawn_child.poly"
fi
if [ -f "$PROJECT_ROOT/examples/memory/demand_test/demand_test.poly" ]; then
    cp "$PROJECT_ROOT/examples/memory/demand_test/demand_test.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/DEMAND_TST.POLY"
    echo "  Copied demand_test.poly"
fi
if [ -f "$PROJECT_ROOT/examples/filesystem/fs_test/fs_test.poly" ]; then
    cp "$PROJECT_ROOT/examples/filesystem/fs_test/fs_test.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/FS_TEST.POLY"
    echo "  Copied fs_test.poly"
fi
if [ -f "$PROJECT_ROOT/examples/services/shm_server/shm_server.poly" ]; then
    cp "$PROJECT_ROOT/examples/services/shm_server/shm_server.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/SHM_SRV.POLY"
    echo "  Copied shm_server.poly"
fi
if [ -f "$PROJECT_ROOT/examples/shm/shm_writer/shm_writer.poly" ]; then
    cp "$PROJECT_ROOT/examples/shm/shm_writer/shm_writer.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/SHM_WRITE.POLY"
    echo "  Copied shm_writer.poly"
fi
if [ -f "$PROJECT_ROOT/examples/shm/shm_reader/shm_reader.poly" ]; then
    cp "$PROJECT_ROOT/examples/shm/shm_reader/shm_reader.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/SHM_READ.POLY"
    echo "  Copied shm_reader.poly"
fi
if [ -f "$PROJECT_ROOT/examples/manifest/intent_test/intent_test.poly" ]; then
    cp "$PROJECT_ROOT/examples/manifest/intent_test/intent_test.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/INTENT_TST.POLY"
    echo "  Copied intent_test.poly"
fi
if [ -f "$PROJECT_ROOT/monomers/policy-server/policy_server.poly" ]; then
    cp "$PROJECT_ROOT/monomers/policy-server/policy_server.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/POLICY.POLY"
    echo "  Copied policy_server.poly"
fi
if [ -f "$PROJECT_ROOT/examples/init/primer/primer.poly" ]; then
    cp "$PROJECT_ROOT/examples/init/primer/primer.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/PRIMER.POLY"
    echo "  Copied primer.poly"
fi
if [ -f "$PROJECT_ROOT/monomers/blk-driver/blk_driver.poly" ]; then
    cp "$PROJECT_ROOT/monomers/blk-driver/blk_driver.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/BLK_DRV.POLY"
    echo "  Copied blk_driver.poly"
fi
if [ -f "$PROJECT_ROOT/monomers/net-driver/net_driver.poly" ]; then
    cp "$PROJECT_ROOT/monomers/net-driver/net_driver.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/NET_DRV.POLY"
    echo "  Copied net_driver.poly"
fi
if [ -f "$PROJECT_ROOT/examples/network/net_test/net_test.poly" ]; then
    cp "$PROJECT_ROOT/examples/network/net_test/net_test.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/NET_TEST.POLY"
    echo "  Copied net_test.poly"
fi
if [ -f "$PROJECT_ROOT/examples/storage/blk_test/blk_test.poly" ]; then
    cp "$PROJECT_ROOT/examples/storage/blk_test/blk_test.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/BLK_TEST.POLY"
    echo "  Copied blk_test.poly"
fi
if [ -f "$PROJECT_ROOT/monomers/storage-server/storage_server.poly" ]; then
    cp "$PROJECT_ROOT/monomers/storage-server/storage_server.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/STORAGE.POLY"
    echo "  Copied storage_server.poly"
fi
if [ -f "$PROJECT_ROOT/examples/storage/fs_test/fs_test.poly" ]; then
    cp "$PROJECT_ROOT/examples/storage/fs_test/fs_test.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/FS_TEST.POLY"
    echo "  Copied fs_test.poly"
fi
if [ -f "$PROJECT_ROOT/examples/security/ifc_test/ifc_test.poly" ]; then
    cp "$PROJECT_ROOT/examples/security/ifc_test/ifc_test.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/IFC_TEST.POLY"
    echo "  Copied ifc_test.poly"
fi
if [ -f "$PROJECT_ROOT/examples/storage/fs_stress/fs_stress.poly" ]; then
    cp "$PROJECT_ROOT/examples/storage/fs_stress/fs_stress.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/FS_STRESS.POLY"
    echo "  Copied fs_stress.poly"
fi
if [ -f "$PROJECT_ROOT/examples/display/fb_test/fb_test.poly" ]; then
    cp "$PROJECT_ROOT/examples/display/fb_test/fb_test.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/FB_TEST.POLY"
    echo "  Copied fb_test.poly"
fi
if [ -f "$PROJECT_ROOT/monomers/kbd-driver/kbd_driver.poly" ]; then
    cp "$PROJECT_ROOT/monomers/kbd-driver/kbd_driver.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/KBD_DRV.POLY"
    echo "  Copied kbd_driver.poly"
fi
if [ -f "$PROJECT_ROOT/examples/input/kbd_test/kbd_test.poly" ]; then
    cp "$PROJECT_ROOT/examples/input/kbd_test/kbd_test.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/KBD_TEST.POLY"
    echo "  Copied kbd_test.poly"
fi
if [ -f "$PROJECT_ROOT/monomers/console-server/console_server.poly" ]; then
    cp "$PROJECT_ROOT/monomers/console-server/console_server.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/CONSOLE.POLY"
    echo "  Copied console_server.poly"
fi
if [ -f "$PROJECT_ROOT/examples/display/console_test/console_test.poly" ]; then
    cp "$PROJECT_ROOT/examples/display/console_test/console_test.poly" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/CON_TEST.POLY"
    echo "  Copied console_test.poly"
fi
# Shell is interactive (never exits) — excluded from automated boot test.
# Use test-console-fb.sh or manual QEMU for shell testing.

# Also copy from legacy location if present
if [ -d "/tmp/synthos-esp/EFI/SYNTHOS/PROGRAMS" ]; then
    cp /tmp/synthos-esp/EFI/SYNTHOS/PROGRAMS/*.POLY "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/" 2>/dev/null || true
    echo "  Copied user programs from /tmp/synthos-esp"
fi

# Create test disk with SynthFS and pre-loaded programs
SYNTHFS_TOOL="$PROJECT_ROOT/tools/synthfs-tool/target/x86_64-unknown-linux-gnu/release/synthfs-tool"
if [ -x "$SYNTHFS_TOOL" ]; then
    echo "Creating SynthFS disk image..."
    $SYNTHFS_TOOL create "$TMPDIR/test-disk.raw" --size 16

    # Add test programs to disk
    for poly in "$PROJECT_ROOT"/examples/storage/fs_test/fs_test.poly; do
        if [ -f "$poly" ]; then
            basename=$(basename "$poly")
            name="${basename%.poly}"
            $SYNTHFS_TOOL add "$TMPDIR/test-disk.raw" "programs/${name}.poly" "$poly"
        fi
    done

    # Add user programs from programs/ directory
    for dir in "$PROJECT_ROOT"/programs/*/; do
        name=$(basename "$dir")
        poly="$dir/${name}.poly"
        if [ -f "$poly" ]; then
            $SYNTHFS_TOOL add "$TMPDIR/test-disk.raw" "programs/${name}.poly" "$poly"
            echo "  Disk: added ${name}.poly"
        fi
    done
else
    echo "synthfs-tool not found, creating empty disk"
    dd if=/dev/zero of="$TMPDIR/test-disk.raw" bs=1M count=16 2>&1 > /dev/null
fi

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

# Build QEMU args
QEMU_ARGS=(
    -drive if=pflash,format=$OVMF_FORMAT,readonly=on,file="$OVMF_CODE"
    -drive format=raw,file="$TMPDIR/esp.img"
    -serial stdio
    -m 256M
    -smp 2
    -device isa-debug-exit,iobase=0xf4,iosize=0x04
    -device nvme,serial=synthos0,drive=disk0
    -drive id=disk0,file="$TMPDIR/test-disk.raw",format=raw,if=none
    -device igb,netdev=net0
    -netdev user,id=net0
    -vga std
    -device virtio-keyboard-pci
)

if [ $HEADLESS -eq 1 ]; then
    QEMU_ARGS+=(-display none)
fi

if [ $INJECT_KEYS -eq 1 ]; then
    QEMU_ARGS+=(-monitor unix:$TMPDIR/monitor.sock,server,nowait)
fi

echo "Using OVMF: $OVMF_CODE (format: $OVMF_FORMAT)"
echo "Command: qemu-system-x86_64 ${QEMU_ARGS[*]}"
echo

if [ $INJECT_KEYS -eq 1 ] && command -v socat &>/dev/null; then
    # Background QEMU + inject keystrokes via monitor
    qemu-system-x86_64 "${QEMU_ARGS[@]}" &
    QEMU_PID=$!

    # Wait for monitor socket
    for i in $(seq 1 50); do
        [ -S "$TMPDIR/monitor.sock" ] && break
        sleep 0.1
    done

    # Inject keystrokes in background, then exit subshell
    (
        sleep 1
        for attempt in 1 2 3 4 5 6 7 8; do
            [ -S "$TMPDIR/monitor.sock" ] || break
            printf "sendkey a\n" | socat - UNIX-CONNECT:$TMPDIR/monitor.sock >/dev/null 2>&1 || break
            sleep 0.2
            printf "sendkey ret\n" | socat - UNIX-CONNECT:$TMPDIR/monitor.sock >/dev/null 2>&1 || break
            sleep 0.5
        done
    ) &
    INJECT_PID=$!

    # Wait for QEMU to exit
    wait $QEMU_PID
    QEMU_EXIT=$?
    kill $INJECT_PID 2>/dev/null
    wait $INJECT_PID 2>/dev/null
else
    qemu-system-x86_64 "${QEMU_ARGS[@]}" || QEMU_EXIT=$?
    QEMU_EXIT=${QEMU_EXIT:-$?}
fi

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