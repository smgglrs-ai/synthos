#!/bin/bash
# Net-driver benchmark + TX checksum-offload validation in the SynthOS
# VM (QEMU igb emulation).
#
# Boots the same image test-catalyst-boot.sh uses, with a QEMU
# filter-dump capturing the emulated wire. The net-driver's boot-time
# self-tests print:
#   [NET] BENCH router core: <tsc/pkt> tsc/pkt, ~<pps> pkt/s
#   [NET] OFFLOAD software ICMP checksum: 0x<hi><lo>
#   [NET] OFFLOAD frame transmitted; check the capture
# This script then parses the capture and checks that the
# NIC-transmitted echo reply carries the checksum (zero means the
# emulator does not perform insertion).
#
# Usage: ./scripts/bench-net-router.sh
set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"

if [ ! -f catalyst.poly ]; then
    echo "Error: catalyst.poly missing. Run test-catalyst-boot.sh first."
    exit 1
fi

TMPDIR=$(mktemp -d)
cleanup() { rm -rf "$TMPDIR"; }
trap cleanup EXIT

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
    "examples/init/primer/primer.poly:PRIMER.POLY" \
    "monomers/policy-server/policy_server.poly:POLICY.POLY" \
    "monomers/blk-driver/blk_driver.poly:BLK_DRV.POLY" \
    "monomers/net-driver/net_driver.poly:NET_DRV.POLY" \
    "monomers/storage-server/storage_server.poly:STORAGE.POLY"; do
    src="${src_dst%%:*}"; dst="${src_dst##*:}"
    [ -f "$PROJECT_ROOT/$src" ] && cp "$PROJECT_ROOT/$src" "$TMPDIR/esp/EFI/SYNTHOS/PROGRAMS/$dst"
done

dd if=/dev/zero of="$TMPDIR/esp.img" bs=1M count=33 2>/dev/null
mkfs.vfat "$TMPDIR/esp.img" >/dev/null 2>&1
mcopy -s -i "$TMPDIR/esp.img" "$TMPDIR/esp/EFI" ::/ 2>/dev/null

echo "Booting SynthOS with igb emulation and wire capture..."
qemu-system-x86_64 \
    -drive if=pflash,format=$OVMF_FORMAT,readonly=on,file="$OVMF_CODE" \
    -drive format=raw,file="$TMPDIR/esp.img" \
    -serial file:"$TMPDIR/serial.log" \
    -m 256M -smp 1 \
    -device igb,netdev=net0 \
    -netdev user,id=net0 \
    -object filter-dump,id=dump0,netdev=net0,file="$TMPDIR/net.pcap" \
    -display none \
    -monitor unix:"$TMPDIR/monitor.sock",server,nowait &

QEMU_PID=$!

# Wait for the offload line (the last marker the driver prints).
echo "Waiting for the net-driver markers..."
for _ in $(seq 1 120); do
    grep -q "OFFLOAD frame transmitted\|OFFLOAD FAIL" "$TMPDIR/serial.log" 2>/dev/null && break
    sleep 1
done

# Give the wire a moment, then stop.
sleep 2
kill $QEMU_PID 2>/dev/null
wait $QEMU_PID 2>/dev/null || true

echo
echo "=============== Serial output ==============="
grep -E "\[NET\]" "$TMPDIR/serial.log" || echo "(no [NET] lines)"

echo
echo "=============== Sharding + redirect benchmarks (SYNTHOS-079) ==============="
python3 - "$TMPDIR/serial.log" <<'PYEOF'
import re, sys

log = open(sys.argv[1], errors="replace").read()

def grab(pat):
    m = re.search(pat, log)
    return int(m.group(1)) if m else None

core = grab(r"BENCH router core: (\d+) tsc/pkt")
shard_matches = re.findall(r"BENCH shard(\d+) transit: (\d+) tsc/pkt", log)
shard_tsc = {int(i): int(t) for i, t in shard_matches}
redirect = grab(r"BENCH redirect fast path: (\d+) tsc/pkt")

# The single-core baseline from f00f9d4 (QEMU TCG, transit path):
# ~4000 tsc/pkt with wide run-to-run noise; 2x is the noise margin.
BASELINE_TSC = 4000

print(f"single-core baseline (f00f9d4): ~{BASELINE_TSC} tsc/pkt (TCG, noisy)")
print(f"router core (instance 0):        {core} tsc/pkt")
for i in sorted(shard_tsc):
    print(f"shard {i} transit:               {shard_tsc[i]} tsc/pkt")
print(f"redirect fast path:              {redirect} tsc/pkt")

ok = True
if core is None or redirect is None or not shard_tsc:
    print("BENCH RESULT: FAIL — missing benchmark lines")
    sys.exit(1)
if core > 2 * BASELINE_TSC:
    print(f"BENCH RESULT: FAIL — transit {core} exceeds 2x baseline {2*BASELINE_TSC}")
    ok = False
worst_shard = max(shard_tsc.values())
if worst_shard > 2 * core:
    print(f"BENCH RESULT: FAIL — shard transit {worst_shard} exceeds 2x core {core} (interference?)")
    ok = False
if redirect >= core:
    print(f"BENCH RESULT: FAIL — redirect fast path {redirect} not cheaper than transit {core}")
    ok = False
if ok:
    ratio = core / redirect
    print(f"BENCH RESULT: PASS — no sharding regression; redirect fast path {ratio:.1f}x cheaper than transit")
PYEOF

echo
echo "=============== Wire capture check ==============="
python3 - "$TMPDIR/net.pcap" <<'PYEOF'
import struct, sys

data = open(sys.argv[1], 'rb').read()
# pcap global header: 24 bytes; records: ts(4) ts_usec(4) incl_len(4) orig_len(4)
off = 24
replies = []
while off + 16 <= len(data):
    _, _, incl, _ = struct.unpack('<IIII', data[off:off+16])
    off += 16
    frame = data[off:off+incl]
    off += incl
    if len(frame) >= 42 and frame[12:14] == b'\x08\x00' and frame[23] == 1 and frame[34] == 0:
        replies.append(frame)

if not replies:
    print("OFFLOAD RESULT: no ICMP echo reply on the wire — FAIL")
    sys.exit(1)

def ones_complement_sum(buf):
    s = 0
    for i in range(0, len(buf) - 1, 2):
        s += (buf[i] << 8) | buf[i+1]
    if len(buf) % 2:
        s += buf[-1] << 8
    while s >> 16:
        s = (s & 0xFFFF) + (s >> 16)
    return s

f = replies[0]
icmp = f[34:42]
have = (icmp[2] << 8) | icmp[3]
total = ones_complement_sum(icmp)
print(f"reply ICMP checksum on wire: 0x{have:04x}")
print(f"ICMP message one's-complement sum: 0x{total:04x} (0xffff/0x0000 means valid)")
if have == 0:
    print("OFFLOAD RESULT: checksum is ZERO — the emulator did NOT insert it")
    sys.exit(1)
if total in (0xFFFF, 0x0000):
    print("OFFLOAD RESULT: PASS — the NIC (emulated) inserted a valid checksum")
else:
    print("OFFLOAD RESULT: FAIL — inserted checksum is invalid")
    sys.exit(1)
PYEOF
