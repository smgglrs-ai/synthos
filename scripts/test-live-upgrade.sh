#!/bin/bash
# SYNTHOS-086 slice (a): live-upgrade gauntlet.
#
# Boots the standard catalyst environment as a regression health
# gate (the kernel changes — service-transfer syscall — must not
# disturb a normal boot), then boots a dedicated quiet QEMU with
# the live-upgrade example set on its disk (the primer auto-starts
# them: victim v1 provides "counter0", the client and the
# supervisor require it) and asserts the serial evidence of a
# supervised monomer upgrade under sustained, uncoordinated IPC
# traffic:
#
#   - the client's ping sequence is EXACT across the swap: every
#     ping served exactly once, no gaps, no duplicates, by v1
#     before the upgrade and v2 after ("LIVEUPGRADE: CLIENT_DONE")
#   - the checkpoint/restore pair carries the same counter across
#     the version boundary (state migration)
#   - the kernel re-bound the service name (SERVICE_TRANSFER)
#   - the state ABI was validated on restore (no RESTORE_REJECTED)
#   - both versions were observed by the client (v1 then v2)
#   - retries (stale stragglers in the handoff window) are bounded
#
# Usage: ./scripts/test-live-upgrade.sh [--no-build] [--headless]

set -e

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
PROJECT_ROOT=$(cd "$SCRIPT_DIR/.." && pwd)
cd "$PROJECT_ROOT"

export PATH="$HOME/.cargo/bin:$PATH"

ARGS=()
BUILD=1
for arg in "$@"; do
    case $arg in
        --no-build) BUILD=0 ;;
        --headless) ARGS+=("$arg") ;;
    esac
done

LU_DIR="$PROJECT_ROOT/examples/live-upgrade"
V2_DIR="$LU_DIR/supervisor/victim_v2"
V2_POLY="$V2_DIR/lu_victim_v2.poly"

if [ $BUILD -eq 1 ]; then
    echo "=== Building live-upgrade gauntlet programs ==="
    # v2 first: its .poly is embedded in the supervisor binary
    # (RT-gauntlet pattern — nested so the boot-image glob never
    # picks it up).
    (cd "$V2_DIR" && \
     RUSTFLAGS='--cfg getrandom_backend="custom" -C link-arg=--script=../../../user.ld' \
     cargo build --release --target ../../../../x86_64-synthos-catalyst.json \
          -Z build-std=core,compiler_builtins \
          -Z build-std-features=compiler-builtins-mem 2>&1 | grep -E "error|Finished" || true)
    "$PROJECT_ROOT/tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link" \
        link "$V2_DIR/target/x86_64-synthos-catalyst/release/lu_victim_v2" \
        -o "$V2_POLY" --sign "$PROJECT_ROOT/examples/test.key" 2>&1 | grep -E "Successfully" || true

    # victim/client/supervisor: link script via each crate's
    # .cargo/config.toml (rt_edf_test pattern).
    for crate in victim client supervisor; do
        case $crate in
            victim) pkg=lu_victim ;;
            client) pkg=lu_client ;;
            supervisor) pkg=lu_supervisor ;;
        esac
        (cd "$LU_DIR/$crate" && \
         cargo build --release --target ../../../x86_64-synthos-catalyst.json \
              -Z build-std=core,compiler_builtins \
              -Z build-std-features=compiler-builtins-mem 2>&1 | grep -E "error|Finished" || true)
        # No --manifest: example programs follow the RT-gauntlet
        # precedent (absent manifest = unrestricted IPC). A minimal
        # [manifest]-only toml produces a present-but-EMPTY IPC
        # target list, which the kernel DENIES — observed as the
        # supervisor's calls erroring and the victim's replies
        # being dropped (client blocked).
        "$PROJECT_ROOT/tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link" \
            link "$LU_DIR/$crate/target/x86_64-synthos-catalyst/release/$pkg" \
            -o "$LU_DIR/$crate/$pkg.poly" 2>&1 | grep -E "Successfully" || true
    done
fi

for f in "$V2_POLY" "$LU_DIR/victim/lu_victim.poly" \
         "$LU_DIR/client/lu_client.poly" "$LU_DIR/supervisor/lu_supervisor.poly"; do
    if [ ! -f "$f" ]; then
        echo "Error: missing $f (run without --no-build)"
        exit 1
    fi
done

echo ""
echo "=== SYNTHOS-086 live-upgrade gauntlet: boot test (health gate) ==="
./scripts/test-catalyst-boot.sh "${ARGS[@]}"

# The boot test caps QEMU at 60 s — enough to prove a healthy boot
# with the gauntlet on disk, but the client's ~30 s traffic run
# needs its own window. Boot a dedicated QEMU (test-rt-deadlines.sh
# pattern) on a quiet minimal disk and wait for the markers.

OVMF_CODE=""
OVMF_FORMAT="raw"
# NOTE: test-rt-deadlines.sh's elif-chain silently picks a
# nonexistent path on hosts that only have /usr/share/edk2/ovmf/
# (observed here) — probe each candidate instead.
for cand in /usr/share/OVMF/OVMF_CODE_4M.fd \
            /usr/share/edk2-ovmf/OVMF_CODE_4M.qcow2 \
            /usr/share/edk2/ovmf/OVMF_CODE_4M.qcow2 \
            /usr/share/edk2/ovmf/OVMF_CODE_4M.fd; do
    if [ -f "$cand" ]; then
        OVMF_CODE="$cand"
        case "$cand" in *.qcow2) OVMF_FORMAT="qcow2" ;; esac
        break
    fi
done
if [ -z "$OVMF_CODE" ]; then
    echo "ERROR: 4M OVMF firmware not found"
    exit 1
fi

TMPDIR=$(mktemp -d /tmp/opencode/synthos-lu-XXXXXX)
mkdir -p "$TMPDIR/esp/EFI/BOOT" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS"

cp "$PROJECT_ROOT/bootloader-uefi/target/x86_64-unknown-uefi/release/synthos-boot.efi" \
   "$TMPDIR/esp/EFI/BOOT/BOOTX64.EFI"
cp "$PROJECT_ROOT/catalyst.poly" "$TMPDIR/esp/EFI/SYNTHOS/CATALYST.POLY"

for src_dst in \
    "examples/init/primer/primer.poly:PRIMER.POLY" \
    "monomers/policy-server/policy_server.poly:POLICY.POLY" \
    "monomers/blk-driver/blk_driver.poly:BLK_DRV.POLY" \
    "monomers/net-driver/net_driver.poly:NET_DRV.POLY" \
    "monomers/storage-server/storage_server.poly:STORAGE.POLY" \
    "examples/services/shm_server/shm_server.poly:SHM_SRV.POLY"; do
    src="${src_dst%%:*}"; dst="${src_dst##*:}"
    [ -f "$PROJECT_ROOT/$src" ] && cp "$PROJECT_ROOT/$src" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/$dst"
done

SYNTHFS_TOOL="$PROJECT_ROOT/tools/synthfs-tool/target/x86_64-unknown-linux-gnu/release/synthfs-tool"
$SYNTHFS_TOOL create "$TMPDIR/test-disk.raw" --size 32 >/dev/null
# Quiet disk: ONLY the live-upgrade set (victim v1, client,
# supervisor). v2 is embedded in the supervisor binary — the glob
# one level down never sees it, so the primer never auto-starts it.
for poly in "$LU_DIR"/*/*.poly; do
    [ -f "$poly" ] || continue
    $SYNTHFS_TOOL add "$TMPDIR/test-disk.raw" "programs/$(basename "$poly")" "$poly" >/dev/null 2>&1 || true
done

dd if=/dev/zero of="$TMPDIR/esp.img" bs=1M count=33 >/dev/null 2>&1
mkfs.fat -F 32 "$TMPDIR/esp.img" >/dev/null 2>&1
mcopy -i "$TMPDIR/esp.img" -s "$TMPDIR/esp/EFI" :: >/dev/null 2>&1

echo ""
echo "=== Booting dedicated live-upgrade QEMU (waiting for CLIENT_DONE + SUPERVISOR_DONE) ==="
qemu-system-x86_64 \
    -drive if=pflash,format=$OVMF_FORMAT,readonly=on,file="$OVMF_CODE" \
    -drive format=raw,file="$TMPDIR/esp.img" \
    -serial file:"$TMPDIR/serial.log" \
    -m 1G -smp 1 \
    -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
    -device nvme,serial=synthos0,drive=disk0 \
    -drive id=disk0,file="$TMPDIR/test-disk.raw",format=raw,if=none \
    -display none &
QPID=$!

# Wait up to 240 s for both markers.
DONE=0
for _ in $(seq 1 480); do
    kill -0 $QPID 2>/dev/null || break
    if [ -f "$TMPDIR/serial.log" ]; then
        if grep -q "LIVEUPGRADE: CLIENT_FAIL\|LIVEUPGRADE: SUPERVISOR_FAIL\|LIVEUPGRADE: RESTORE_REJECTED" "$TMPDIR/serial.log" 2>/dev/null; then
            break
        fi
        if grep -q "LIVEUPGRADE: CLIENT_DONE" "$TMPDIR/serial.log" 2>/dev/null && \
           grep -q "LIVEUPGRADE: SUPERVISOR_DONE" "$TMPDIR/serial.log" 2>/dev/null; then
            DONE=1
            sleep 2
            break
        fi
    fi
    sleep 0.5
done
kill $QPID 2>/dev/null || true
wait $QPID 2>/dev/null || true

cp "$TMPDIR/serial.log" /tmp/opencode/last-lu-serial.log
SERIAL=/tmp/opencode/last-lu-serial.log

echo ""
echo "=== Asserting live-upgrade evidence ==="
fail() {
    echo "✗ LIVE-UPGRADE TEST FAILED: $1"
    echo "--- serial tail ---"
    tail -25 "$SERIAL" 2>/dev/null
    rm -rf "$TMPDIR"
    exit 1
}

[ -f "$SERIAL" ] || fail "no serial log"
grep -q "SynthOS Catalyst Microkernel" "$SERIAL" || fail "kernel did not boot"
grep -q "\[PRIMER\] Starting" "$SERIAL" || fail "primer did not start"

# The upgrade sequence, in order. Patch admission (slice (d)):
# rejections BEFORE any quiesce — the client's traffic is
# unaffected by refused patches.
grep -q "LIVEUPGRADE: ADMISSION_REJECTED patch=v3-drop reason=GUARANTEE_DROPPED" "$SERIAL" \
    || fail "guarantee-dropping patch was not refused at admission"
grep -q "LIVEUPGRADE: ADMISSION_REJECTED patch=v3-badabi reason=STATE_ABI_DISCONTINUITY" "$SERIAL" \
    || fail "state-ABI-discontinuous patch was not refused at admission"
grep -q "LIVEUPGRADE: ADMISSION_OK patch=v2" "$SERIAL" \
    || fail "the good patch was not admitted"
grep -q "LIVEUPGRADE: SPAWN_REJECTED corrupted-payload signature-invalid" "$SERIAL" \
    || fail "corrupted payload was not refused by the signature-verified loader"
grep -q "LIVEUPGRADE: v2 spawned pid=" "$SERIAL" || fail "v2 was never spawned"
grep -q "LIVEUPGRADE: checkpoint counter=" "$SERIAL" || fail "checkpoint was never taken"
grep -q "SERVICE_TRANSFER: PID .* -> .* (live upgrade)" "$SERIAL" \
    || fail "kernel did not re-bind the service name"
grep -q "LIVEUPGRADE: restored counter=" "$SERIAL" || fail "restore never completed"
grep -q "LIVEUPGRADE: v2 serving" "$SERIAL" || fail "v2 never confirmed serving"
grep -q "LIVEUPGRADE: v1 retired" "$SERIAL" || fail "v1 was never retired"
grep -q "LIVEUPGRADE: SUPERVISOR_DONE" "$SERIAL" || fail "supervisor never completed"

# State migration: the checkpointed and restored counters match.
CKPT=$(grep -oP "LIVEUPGRADE: checkpoint counter=\K\d+" "$SERIAL" | head -1)
REST=$(grep -oP "LIVEUPGRADE: restored counter=\K\d+" "$SERIAL" | head -1)
[ -n "$CKPT" ] && [ -n "$REST" ] || fail "missing counter evidence"
[ "$CKPT" -eq "$REST" ] || fail "state migration mismatch: checkpoint=$CKPT restored=$REST"
[ "$CKPT" -gt 0 ] || fail "checkpoint happened before any traffic (upgrade too early?)"

# Traffic continuity: the client completed the full sequence and
# observed both versions.
grep -q "LIVEUPGRADE: CLIENT_DONE pings=3000" "$SERIAL" || fail "client did not complete 3000 pings"
grep -q "LIVEUPGRADE: CLIENT_FAIL" "$SERIAL" && fail "client sequence broke"
grep -q "upgrade observed at ping" "$SERIAL" || fail "client never observed the version switch"
grep -q "LIVEUPGRADE: SUPERVISOR_FAIL" "$SERIAL" && fail "supervisor failed"
grep -q "LIVEUPGRADE: RESTORE_REJECTED" "$SERIAL" && fail "state-ABI validation rejected a valid blob"

# Straggler retries bounded (single synchronous client: at most a
# handful of stale re-resolutions across the handoff window).
RETRIES=$(grep -oP "LIVEUPGRADE: CLIENT_DONE pings=3000 retries=\K\d+" "$SERIAL" | head -1)
[ -n "$RETRIES" ] || fail "missing retry evidence"
[ "$RETRIES" -le 16 ] || fail "unbounded retries across the swap: $RETRIES"

echo ""
echo "=== Live-upgrade gauntlet serial evidence ==="
grep -E "LUV1|LUV2|LUCLIENT|LUSUP|LIVEUPGRADE|SERVICE_TRANSFER" "$SERIAL"

echo ""
echo "✓ LIVE-UPGRADE TEST PASSED: counter0 upgraded v1->v2 under sustained IPC, state migrated (counter=$CKPT), sequence exact, 3 bad patches refused (2 at admission, 1 at signature)"
rm -rf "$TMPDIR"
exit 0
