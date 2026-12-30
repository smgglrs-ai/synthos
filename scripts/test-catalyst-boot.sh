#!/bin/bash
# Test UEFI bootloader with full Catalyst kernel
# Usage: ./test-catalyst-boot.sh [--no-build] [--headless]
#   BOOT_PORT_A / BOOT_PORT_B (env): host-forward ports (default
#   17777/17778) — override when another session is booting concurrently.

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

    # SYNTHOS-087: the migrant — the boot-time AP-scheduling
    # evidence process (kernel_main migrates it into cell 1).
    # Same build/link chain as test-cells.sh's migrant step; a
    # stale/absent build only degrades the evidence (the ESP
    # copy below is skipped and the kernel skips the migration).
    echo "Building migrant (AP-scheduling evidence process)..."
    (cd examples/live-upgrade/migrant && \
     cargo build --release --target ../../../x86_64-synthos-catalyst.json \
          -Z build-std=core,compiler_builtins \
          -Z build-std-features=compiler-builtins-mem 2>&1 | grep -E "^error" -A4 && exit 1 || true)
    ./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
        link examples/live-upgrade/migrant/target/x86_64-synthos-catalyst/release/migrant \
        -o examples/live-upgrade/migrant/migrant.poly 2>&1 | grep -E "Successfully" || echo "  (migrant link skipped)"
    echo "✓ Migrant built"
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

# ESP: boot-critical services only (needed before disk is mounted)
echo "  ESP programs (boot-critical):"
ESP_PROGRAM_COUNT=0
for src_dst in \
    "examples/init/primer/primer.poly:PRIMER.POLY" \
    "monomers/policy-server/policy_server.poly:POLICY.POLY" \
    "monomers/blk-driver/blk_driver.poly:BLK_DRV.POLY" \
    "monomers/net-driver/net_driver.poly:NET_DRV.POLY" \
    "monomers/storage-server/storage_server.poly:STORAGE.POLY" \
    "examples/services/shm_server/shm_server.poly:SHM_SRV.POLY" \
    "examples/live-upgrade/migrant/migrant.poly:MIGRANT.POLY"; do
    src="${src_dst%%:*}"; dst="${src_dst##*:}"
    if [ -f "$PROJECT_ROOT/$src" ]; then
        cp "$PROJECT_ROOT/$src" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/$dst"
        echo "    $dst"
        ESP_PROGRAM_COUNT=$((ESP_PROGRAM_COUNT + 1))
    else
        echo "    MISSING: $src (skipped)"
    fi
done
# SYNTHOS-081: a silently-empty program set produces a confusing
# "No programs to load" failure far from the cause — fail loudly here.
if [ $ESP_PROGRAM_COUNT -lt 5 ]; then
    echo "✗ TEST FAILED (only $ESP_PROGRAM_COUNT boot-critical programs found; expected 6)"
    echo "  Build monomers first (scripts/build-monomers.sh) or check PROJECT_ROOT=$PROJECT_ROOT"
    rm -rf "$TMPDIR"
    exit 1
fi

# Create test disk with SynthFS — all non-boot programs go here
SYNTHFS_TOOL="$PROJECT_ROOT/tools/synthfs-tool/target/x86_64-unknown-linux-gnu/release/synthfs-tool"
if [ -x "$SYNTHFS_TOOL" ]; then
    echo "Creating SynthFS disk image..."
    # SYNTHOS-086 slice (c2c): 64MB — the patch agent embeds the
    # ~600KB gen2 kernel poly, which overflowed the old 32MB disk
    # (shell.poly/sysinfo.poly were silently skipped).
    $SYNTHFS_TOOL create "$TMPDIR/test-disk.raw" --size 64

    echo "  Disk programs:"

    # Monomers that load after storage is up
    for src in \
        "monomers/input-router/input_router.poly" \
        "monomers/compositor/compositor.poly" \
        "monomers/ctp-server/ctp_server.poly" \
        "monomers/kbd-driver/kbd_driver.poly" \
        "monomers/mouse-driver/mouse_driver.poly" \
        "monomers/console-server/console_server.poly" \
        "monomers/credential-store/credential_store.poly" \
        "monomers/login-service/login_service.poly" \
        "monomers/gpu-driver/gpu_driver.poly" \
        "programs/tui-dashboard/tui_dashboard.poly" \
        "monomers/desktop-session/desktop_session.poly" \
        "monomers/silicon/silicon.poly" \
        "monomers/accel-hal/accel_hal.poly"; do
        if [ -f "$PROJECT_ROOT/$src" ]; then
            name=$(basename "$src")
            $SYNTHFS_TOOL add "$TMPDIR/test-disk.raw" "programs/${name}" "$PROJECT_ROOT/$src"
            echo "    $name"
        fi
    done

    # SYNTHOS-086 slice (e): the STRICT quiet-disk variant
    # (SYNTHOS_RT_ROTATION_STRICT, scripts/test-rt-rotation.sh):
    # drop ALL example/user programs — the disk carries only the
    # ESP boot-critical services + the patch chain (agent,
    # migrant, rogue) + the RT rotation probe. The strict
    # zero-miss assertion needs a quiet system: on the full cells
    # disk the boot storm's dispatch jitter (the recorded TCG
    # honest gap) would blur hard/soft miss attribution.
    if [ -z "$SYNTHOS_RT_ROTATION_STRICT" ]; then
    # Test programs and examples
    # SYNTHOS-086 slice (e)-rollback: the CELLS gauntlet's disk
    # drops the spawn-storm programs (examples/stress = flood/
    # churn, examples/spawn, examples/rt) — the patch agent is
    # now ~1.2MB (two embedded kernel images) and its spawn
    # contended with the storm's process-table/frame peak: the
    # primer's spawn_data hit resource exhaustion and the disk
    # scan SKIPPED the agent entirely (the rotation never ran).
    # The cells gauntlet asserts nothing on those programs, and
    # the inverse perturbation is already gated the same way
    # (the rotation must not perturb the RT gauntlets' boots —
    # see the SYNTHOS_CELLS_PATCHED_ROTATION note above); their
    # load must not perturb the rotation gauntlet either.
    if [ -n "$SYNTHOS_CELLS_PATCHED_ROTATION" ]; then
        EXAMPLE_DIRS="examples/memory examples/capabilities \
                      examples/heap examples/services examples/drivers \
                      examples/filesystem examples/storage \
                      examples/security examples/network examples/display \
                      examples/manifest examples/input examples/shm \
                      examples/rt"
    # SYNTHOS-088: examples/rt is back ON the cells disk — the
    # within-rotation RT evidence (cell-0 RT workers meeting
    # deadlines THROUGH the cell-1 rotations + rollback) needs RT
    # load running while the rotations happen. The 086-era
    # exclusion targeted the SPAWN-STORM programs (flood/churn/
    # spawn); rt_edf_test is 4 small workers with spawn retry —
    # the agent keeps its disk-scan priority (added above, before
    # the examples loop).
    else
        EXAMPLE_DIRS="examples/stress examples/memory examples/capabilities \
                      examples/heap examples/services examples/drivers \
                      examples/spawn examples/filesystem examples/storage \
                      examples/security examples/network examples/display \
                      examples/manifest examples/input examples/shm examples/rt"
    fi
    for dir in $EXAMPLE_DIRS; do
        for poly in "$PROJECT_ROOT"/$dir/*/*.poly; do
            [ -f "$poly" ] || continue
            name=$(basename "$poly")
            # SYNTHOS-088: rt_partition_test rides ONLY its own
            # dedicated -smp 4 disk (test-rt-deadlines.sh phase 2) —
            # its explicitly-pinned workers are meaningless (and
            # noisy-failing) on every other boot's topology.
            if [ "$name" == "rt_partition_test.poly" ]; then
                continue
            fi
            # SYNTHOS-083: rt_hetero_test rides ONLY its own
            # dedicated -smp 4 test-topology disk
            # (test-rt-deadlines.sh phase 3) — its class-mask and
            # slow-class-pin probes are meaningless (and
            # noisy-failing) on every other boot's UNIFORM
            # topology, and its extra RT_WORKER lines break the
            # cells gauntlet's exact-3 assertion.
            if [ "$name" == "rt_hetero_test.poly" ]; then
                continue
            fi
            # SYNTHOS-086 slice (e): rt_rotation_probe is NEVER a
            # disk program — the patch agent EMBEDS and spawns it
            # (the primer's disk-scan enumeration proved unreliable
            # for late-added files: a readdir pagination quirk with
            # doubled/skipped entries, observed in a gauntlet run
            # and recorded in the item notes).
            if [ "$name" == "rt_rotation_probe.poly" ]; then
                continue
            fi
            $SYNTHFS_TOOL add "$TMPDIR/test-disk.raw" "programs/${name}" "$poly" 2>/dev/null && \
                echo "    $name" || echo "    SKIP: $name (synthfs-tool error)"
        done
    done

    # User programs (shell, ping, arp, ifconfig)
    for dir in "$PROJECT_ROOT"/programs/*/; do
        name=$(basename "$dir")
        poly="$dir/${name}.poly"
        if [ -f "$poly" ]; then
            $SYNTHFS_TOOL add "$TMPDIR/test-disk.raw" "programs/${name}.poly" "$poly" 2>/dev/null && \
                echo "    ${name}.poly" || echo "    SKIP: ${name}.poly (synthfs-tool error)"
        fi
    done
    fi
    # (end SYNTHOS_RT_ROTATION_STRICT quiet-disk gate)

    # SYNTHOS-086 slice (c2c): the PATCH AGENT (stages the signed
    # gen2 image + requests the patched rotation). Added as a
    # dedicated line — NOT via the live-upgrade dir glob, which
    # would drag the whole lu gauntlet set (victim/client/
    # supervisor) onto every boot. Built by scripts/test-cells.sh
    # BEFORE this script runs (build order: gen2 poly first — the
    # agent embeds it). GATED on SYNTHOS_CELLS_PATCHED_ROTATION:
    # only the cells gauntlet wants the patched rotation — every
    # other gauntlet that boots the standard disk (rt-deadlines,
    # shell, console-fb, ...) must keep its boot unchanged (the
    # rotation stalls the system for its duration; RT deadline
    # assertions would be perturbed).
    if [ -n "$SYNTHOS_CELLS_PATCHED_ROTATION" ] \
       && [ -f "$PROJECT_ROOT/examples/live-upgrade/patch_agent/patch_agent.poly" ]; then
        $SYNTHFS_TOOL add "$TMPDIR/test-disk.raw" "programs/patch_agent.poly" \
            "$PROJECT_ROOT/examples/live-upgrade/patch_agent/patch_agent.poly" 2>/dev/null && \
            echo "    patch_agent.poly" || echo "    SKIP: patch_agent.poly (synthfs-tool error)"
        # SYNTHOS-086 slice (c3): the MIGRANT (the trivial
        # heartbeat process the patch agent migrates across the
        # patched rotation). Same gate as the patch agent (only
        # the cells gauntlet wants it — it runs forever).
        if [ -f "$PROJECT_ROOT/examples/live-upgrade/migrant/migrant.poly" ]; then
            $SYNTHFS_TOOL add "$TMPDIR/test-disk.raw" "programs/migrant.poly" \
                "$PROJECT_ROOT/examples/live-upgrade/migrant/migrant.poly" 2>/dev/null && \
                echo "    migrant.poly" || echo "    SKIP: migrant.poly (synthfs-tool error)"
        fi
        # SYNTHOS-086 slice (d2): the ROGUE (negative control for
        # the patch-authority gate). Same gate as the patch agent
        # (only the cells gauntlet wants it). Added AFTER the agent
        # so disk-discovery spawn order favors the agent; the rogue
        # itself never registers, so the order is belt-and-braces
        # only (see its header comment).
        if [ -f "$PROJECT_ROOT/examples/live-upgrade/rogue/rogue.poly" ]; then
            $SYNTHFS_TOOL add "$TMPDIR/test-disk.raw" "programs/rogue.poly" \
                "$PROJECT_ROOT/examples/live-upgrade/rogue/rogue.poly" 2>/dev/null && \
                echo "    rogue.poly" || echo "    SKIP: rogue.poly (synthfs-tool error)"
        fi
        $SYNTHFS_TOOL list "$TMPDIR/test-disk.raw" 2>/dev/null | grep -E "Catalog|patch_agent|rogue|migrant" | head -6
    fi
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

# Build QEMU args. SYNTHOS-088: the CPU count is a gauntlet
# parameter (SYNTHOS_BOOT_SMP, default 2) — the cells
# gauntlet boots -smp 4 for the 2x2 partitioned topology
# (cell 0 = {0,1}, cell 1 = {2,3}); every other gauntlet
# keeps the historical -smp 2 (both CPUs in cell 0 on the
# 2x2 map — the in-cell parallel world).
SMP="${SYNTHOS_BOOT_SMP:-2}"
QEMU_ARGS=(
    -drive if=pflash,format=$OVMF_FORMAT,readonly=on,file="$OVMF_CODE"
    -drive format=raw,file="$TMPDIR/esp.img"
    -serial stdio
    -m 1G
    -smp $SMP
    -device isa-debug-exit,iobase=0xf4,iosize=0x04
    -device nvme,serial=synthos0,drive=disk0
    -drive id=disk0,file="$TMPDIR/test-disk.raw",format=raw,if=none
    -device igb,netdev=net0
    -netdev user,id=net0,hostfwd=tcp::${BOOT_PORT_A:-17777}-:7777,hostfwd=tcp::${BOOT_PORT_B:-17778}-:7778
    -vga none
    -device virtio-keyboard-pci
    -device virtio-tablet-pci
)

if [ $HEADLESS -eq 1 ]; then
    # Headless: try EGL for virgl, fall back to plain 2D.
    # PROBE FIX (2026-12-30): `-display help` listing egl-headless only
    # proves QEMU was COMPILED with EGL support — a bare CI runner lists
    # it and still fails at runtime ("failed to initialize EGL", exit 1
    # instantly: the forced-run finding at 0dd1ed4 — the boot test died
    # before the first serial byte on the GH runner while the identical
    # script passes on fishtank). Probe for real: a throwaway -machine
    # none instance that SURVIVES its 2s timeout (rc=124) proves the EGL
    # stack actually initializes; QEMU's own startup error exits != 124
    # and the 2D fallback takes over.
    egl_probe_rc=0
    timeout 2 qemu-system-x86_64 -display egl-headless -machine none \
        -nodefaults >/dev/null 2>&1 || egl_probe_rc=$?
    if qemu-system-x86_64 -display help 2>&1 | grep -q egl-headless \
       && [ "$egl_probe_rc" -eq 124 ]; then
        QEMU_ARGS+=(-device virtio-gpu-gl-pci,xres=1920,yres=1080)
        QEMU_ARGS+=(-display egl-headless)
    else
        QEMU_ARGS+=(-device virtio-gpu-pci,xres=1920,yres=1080)
        QEMU_ARGS+=(-display none)
    fi
else
    # Interactive: use GTK with GL if available, plain 2D otherwise
    QEMU_ARGS+=(-device virtio-gpu-pci,xres=1920,yres=1080)
    QEMU_ARGS+=(-display gtk)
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

    # Wait for QEMU to exit (set -e: guard the wait — QEMU's nonzero
    # exit code must be captured, not kill the script)
    QEMU_EXIT=0
    wait $QEMU_PID || QEMU_EXIT=$?
    kill $INJECT_PID 2>/dev/null
    wait $INJECT_PID 2>/dev/null || true
else
    # SYNTHOS-080: capture serial output so the timeout fallback below can
    # check whether the kernel actually booted (it used to blindly assume
    # exit 33, turning a dead kernel into a false PASS).
    # SYNTHOS-086 slice (c2c): 240 ticks (120 s) — the cells gauntlet's
    # patched rotation (agent staging + second rotation) pushes the full
    # standard-disk boot past the old 60 s cap.
    # SYNTHOS-086 slice (e)-rollback: the cap is now ENV-PARAMETERIZED
    # (SYNTHOS_BOOT_TIMEOUT_TICKS, 0.5 s per tick) — the rollback gauntlet
    # embeds TWO kernel images in the patch agent (~1.2 MB through the
    # per-page disk-read path) plus a second staging and the bounded
    # bad-rotation window, pushing past the 120 s default.
    BOOT_TIMEOUT_TICKS="${SYNTHOS_BOOT_TIMEOUT_TICKS:-240}"
    qemu-system-x86_64 "${QEMU_ARGS[@]}" > "$TMPDIR/serial.log" 2>&1 &
    QEMU_PID=$!

    # Wait up to the timeout for QEMU to exit, then check serial for results
    for _tick in $(seq 1 "$BOOT_TIMEOUT_TICKS"); do
        kill -0 $QEMU_PID 2>/dev/null || break
        sleep 0.5
    done

    if kill -0 $QEMU_PID 2>/dev/null; then
        # QEMU didn't exit (isa-debug-exit timing issue on QEMU 10.x)
        # Check serial output for test results
        kill $QEMU_PID 2>/dev/null
        wait $QEMU_PID 2>/dev/null
        # SYNTHOS-080: assume success only if the kernel AND user space
        # actually booted ([PRIMER] Starting is the first user-process
        # output — its absence caught a real regression where the kernel
        # booted but every user process died) and no fatal marker appears.
        if grep -q "SynthOS Catalyst Microkernel" "$TMPDIR/serial.log" \
           && grep -q "\[PRIMER\] Starting" "$TMPDIR/serial.log" \
           && ! grep -qE "X64 Exception|ERROR:|Can't find image|PANIC" "$TMPDIR/serial.log"; then
            QEMU_EXIT=33  # Serial confirms a healthy boot
        else
            echo "Serial log does not confirm a healthy boot:"
            grep -m5 -E "X64 Exception|ERROR:|Can't find image|PANIC" "$TMPDIR/serial.log" || true
            QEMU_EXIT=1
        fi
    else
        QEMU_EXIT=0
        wait $QEMU_PID || QEMU_EXIT=$?
    fi
fi

echo
echo "========================================="
echo "Test complete"
echo "QEMU exit code: $QEMU_EXIT (expected: 33 for success)"
echo "========================================="

if [ $QEMU_EXIT -eq 33 ]; then
    echo "✓ ALL TESTS PASSED"
    # SYNTHOS-080: show the serial tail as evidence (the full log lives in
    # $TMPDIR/serial.log, which is removed below)
    if [ -f "$TMPDIR/serial.log" ]; then
        # Operator-convenience copy (2026-12-30 fix): the old unguarded
        # `cp ... /tmp/opencode/last-serial.log` is FATAL under set -e on
        # any host without the house scratch dir (CI runners) — it killed
        # the script mid-report on the FAIL path (losing the serial tail
        # evidence) and would have turned a PASSING boot into a failed
        # step on the success path. Best-effort now; the tee'd stdout
        # (boot-test.log, uploaded as the CI artifact) is the evidence
        # of record.
        mkdir -p /tmp/opencode 2>/dev/null || true
        cp "$TMPDIR/serial.log" /tmp/opencode/last-serial.log 2>/dev/null || true
        echo "--- serial tail ---"
        tail -10 "$TMPDIR/serial.log"
    fi
    rm -rf "$TMPDIR"
    exit 0
else
    echo "✗ TEST FAILED (wrong exit code)"
    # SYNTHOS-080: the serial log is the failure evidence — show it
    # on real failure exits too, not just the timeout path
    if [ -f "$TMPDIR/serial.log" ]; then
        # Same 2026-12-30 fix as the success path: best-effort copy —
        # an unguarded cp to /tmp/opencode is fatal under set -e on
        # hosts without the house scratch dir (CI runners), and it
        # destroyed the failure evidence in the 0dd1ed4 forced run.
        mkdir -p /tmp/opencode 2>/dev/null || true
        cp "$TMPDIR/serial.log" /tmp/opencode/last-serial-fail.log 2>/dev/null || true
        echo "--- serial tail (failure) ---"
        tail -25 "$TMPDIR/serial.log"
    fi
    rm -rf "$TMPDIR"
    exit 1
fi