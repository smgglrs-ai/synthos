//! Live-upgrade supervisor — SYNTHOS-086 slice (a).
//!
//! Orchestrates the supervised reincarnation of the counter0
//! service while an uncoordinated client sustains ping traffic:
//!
//!   1. wait for the service, let traffic establish
//!   2. CMD_PREPARE  — marker (v1 keeps serving)
//!   3. spawn v2 from the embedded .poly (spawn_data: the binary
//!      goes through the same signature-verified loader as a cold
//!      boot — proofs-on-the-running-binary survive the upgrade)
//!   4. CMD_HANDOFF  — v1 freezes state, replies with the
//!      checkpoint blob, and transfers the service name to v2
//!      (kernel re-bind; serial evidence SERVICE_TRANSFER)
//!   5. CMD_RESTORE  — v2 validates the blob's state ABI and
//!      continues the counter sequence
//!   6. confirm v2 serving (non-mutating CMD_VERSION probes —
//!      the supervisor must not perturb the client's sequence)
//!   7. CMD_FINALIZE — v1 exits; the name stays bound to v2
//!
//! The v2 binary is embedded at build time (RT-gauntlet pattern):
//! the gauntlet keeps the upgrade deterministic; the disk-load
//! path (storage server + FS read) is exercised by the primer on
//! every boot and is recorded as a slice-(a) honest gap.

#![no_std]
#![no_main]

use libsynthos::{ipc, process, services, ProcessId};

// Built first (see scripts/test-live-upgrade.sh); nested so the
// boot-image glob never picks it up and the primer never
// auto-starts it.
const V2_POLY: &[u8] = include_bytes!("../victim_v2/lu_victim_v2.poly");

const CMD_PING: u8 = 1;
const CMD_VERSION: u8 = 2;
const CMD_PREPARE: u8 = 3;
const CMD_HANDOFF: u8 = 4;
const CMD_FINALIZE: u8 = 5;
const CMD_RESTORE: u8 = 6;

const SERVICE_NAME: &[u8] = b"counter0";

/// Ticks to let the client's traffic establish before upgrading
/// (~1 s at 100 Hz).
const SETTLE_TICKS: u64 = 100;

fn print(s: &[u8]) {
    process::debug_print(s).ok();
}

fn print_u64(prefix: &[u8], v: u64) {
    let mut buf = [0u8; 24];
    let mut i = buf.len();
    let mut n = v;
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    print(prefix);
    print(&buf[i..]);
    print(b"\n");
}

fn fail(what: &[u8]) -> ! {
    print(b"LIVEUPGRADE: SUPERVISOR_FAIL ");
    print(what);
    print(b"\n");
    process::exit(1);
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print(b"[LUSUP] live-upgrade supervisor starting\n");

    // 1. Wait for the victim service.
    let mut lookup_misses: u64 = 0;
    let victim = loop {
        match services::lookup(SERVICE_NAME) {
            Ok(p) if p > 0 && p < 0xFFFF_0000_0000_0000 => break ProcessId::new(p),
            Ok(p) => {
                // Defensive: an error-range value must never be
                // treated as a PID (this exact bug produced the
                // FFFC-target sys_call during bring-up).
                print(b"[LUSUP] lookup returned error-range value: ");
                libsynthos::print::hex(p);
                print(b"\n");
                process::sleep(2);
            }
            Err(_) => {
                lookup_misses += 1;
                if lookup_misses <= 3 {
                    print(b"[LUSUP] lookup miss\n");
                }
                process::sleep(2);
            }
        }
    };
    print(b"[LUSUP] victim pid=");
    libsynthos::print::u64(victim.as_u64());
    print(b" (after ");
    libsynthos::print::u64(lookup_misses);
    print(b" misses)\n");

    process::sleep(SETTLE_TICKS);

    // 2. PREPARE (marker; v1 keeps serving).
    let mut req = [0u8; 64];
    req[0] = CMD_PREPARE;
    match ipc::call(victim, &req) {
        Ok(rep) if rep.data[0] == CMD_PREPARE => {}
        Ok(rep) => {
            print(b"LIVEUPGRADE: SUPERVISOR_FAIL prepare bad-reply cmd=");
            libsynthos::print::hex(rep.data[0] as u64);
            print(b" len=");
            libsynthos::print::u64(rep.len);
            print(b"\n");
            process::exit(1);
        }
        Err(e) => {
            print(b"LIVEUPGRADE: SUPERVISOR_FAIL prepare error ");
            let tag: &[u8] = match e {
                libsynthos::types::SyscallError::ManifestDenied => b"ManifestDenied",
                libsynthos::types::SyscallError::PermissionDenied => b"PermissionDenied",
                libsynthos::types::SyscallError::OutOfResources => b"OutOfResources",
                libsynthos::types::SyscallError::InvalidArgument => b"InvalidArgument",
                libsynthos::types::SyscallError::InvalidCapability => b"InvalidCapability",
                libsynthos::types::SyscallError::InvalidSyscall => b"InvalidSyscall",
                libsynthos::types::SyscallError::Unknown(c) => {
                    print(b"Unknown code=");
                    libsynthos::print::hex(c);
                    b""
                }
            };
            print(tag);
            print(b"\n");
            process::exit(1);
        }
    }

    // 3. Spawn v2 (signature-verified through spawn_data).
    let new_pid = match process::spawn_data(V2_POLY) {
        Ok(p) => p,
        Err(_) => fail(b"spawn v2"),
    };
    print(b"LIVEUPGRADE: v2 spawned pid=");
    print_u64(b"", new_pid.as_u64());

    // 4. HANDOFF: freeze + checkpoint blob + name transfer.
    let mut req = [0u8; 64];
    req[0] = CMD_HANDOFF;
    req[1..9].copy_from_slice(&new_pid.as_u64().to_le_bytes());
    let handoff = match ipc::call(victim, &req) {
        Ok(rep) if rep.data[0] == CMD_HANDOFF => rep,
        _ => fail(b"handoff"),
    };
    let checkpointed = u64::from_le_bytes([
        handoff.data[18], handoff.data[19], handoff.data[20], handoff.data[21],
        handoff.data[22], handoff.data[23], handoff.data[24], handoff.data[25],
    ]);
    print(b"LIVEUPGRADE: checkpoint counter=");
    print_u64(b"", checkpointed);

    // 5. RESTORE: v2 validates the state ABI and continues.
    let mut req = [0u8; 64];
    req[0] = CMD_RESTORE;
    req[1..26].copy_from_slice(&handoff.data[1..26]);
    match ipc::call(new_pid, &req) {
        Ok(rep) if rep.data[0] == CMD_RESTORE => {
            let restored = u64::from_le_bytes([
                rep.data[1], rep.data[2], rep.data[3], rep.data[4],
                rep.data[5], rep.data[6], rep.data[7], rep.data[8],
            ]);
            if restored != checkpointed {
                print(b"LIVEUPGRADE: SUPERVISOR_FAIL restore mismatch ckpt=");
                print_u64(b" restored=", restored);
                process::exit(1);
            }
        }
        _ => fail(b"restore"),
    }
    print(b"LIVEUPGRADE: restored counter=");
    print_u64(b"", checkpointed);

    // 6. Confirm v2 is serving (non-mutating probes only — the
    // client owns the counter sequence).
    let mut req = [0u8; 64];
    req[0] = CMD_VERSION;
    match ipc::call(new_pid, &req) {
        Ok(rep) if rep.data[0] == CMD_VERSION && rep.data[1] == 2 => {}
        _ => fail(b"v2 serving probe"),
    }
    // And the service name resolves to v2.
    match services::lookup(SERVICE_NAME) {
        Ok(p) if p == new_pid.as_u64() => {}
        _ => fail(b"name does not resolve to v2"),
    }
    print(b"LIVEUPGRADE: v2 serving\n");

    // 7. Finalize v1.
    let mut req = [0u8; 64];
    req[0] = CMD_FINALIZE;
    // v1 exits on FINALIZE; the call may return an error once the
    // process is gone — that is the expected exit path.
    let _ = ipc::call(victim, &req);
    print(b"LIVEUPGRADE: v1 retired\n");

    print(b"LIVEUPGRADE: SUPERVISOR_DONE\n");
    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[LUSUP] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
