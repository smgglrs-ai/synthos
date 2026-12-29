//! Live-upgrade victim v2 — SYNTHOS-086 slice (a).
//!
//! The replacement counter service. Spawned only by the supervisor
//! via spawn_data (the .poly is embedded in the supervisor binary;
//! this nested directory keeps the boot-image glob
//! `examples/live-upgrade/*/*.poly` from ever picking it up, so the
//! primer never auto-starts it).
//!
//! It does NOT register the service name: the registry entry is
//! inherited from v1 via the kernel-side service transfer. Boot
//! sequence:
//!
//!   1. Wait for CMD_RESTORE from the supervisor. The message
//!      carries v1's checkpoint blob; the state-ABI tag is VALIDATED
//!      before restoring (magic + service tag + ABI version). A
//!      mismatched blob is REJECTED — this is the seed of patch
//!      admission: an incompatible state ABI refuses to run rather
//!      than corrupting state.
//!   2. Reply READY with the restored counter.
//!   3. Serve CMD_PING with version=2, continuing the counter
//!      sequence exactly where v1 left it.
//!
//! Requests that arrive before the RESTORE (a client that resolved
//! the name in the transfer window) get REPLY_STALE — the client
//! retries and the sequence is preserved.

#![no_std]
#![no_main]

use libsynthos::{ipc, process};

const CMD_PING: u8 = 1;
const CMD_VERSION: u8 = 2;
const CMD_RESTORE: u8 = 6;
const REPLY_STALE: u8 = 0xFE;

const STATE_MAGIC: &[u8; 8] = b"SYNUPv1\0";
const STATE_TAG: &[u8; 8] = b"counter0";
const STATE_ABI: u8 = 1;

static mut COUNTER: u64 = 0;

/// Validate and extract the counter from a checkpoint blob
/// (payload offsets match v1's HANDOFF reply layout).
fn blob_counter(data: &[u8; 64]) -> Option<u64> {
    if data[1..9] != *STATE_MAGIC {
        return None;
    }
    if data[9..17] != *STATE_TAG {
        return None;
    }
    if data[17] != STATE_ABI {
        return None;
    }
    Some(u64::from_le_bytes([
        data[18], data[19], data[20], data[21], data[22], data[23], data[24], data[25],
    ]))
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    // Phase 1: wait for the restore blob.
    let restored = loop {
        let msg = match ipc::receive() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let caller = msg.sender();

        if msg.data[0] == CMD_RESTORE {
            match blob_counter(&msg.data) {
                Some(counter) => {
                    unsafe {
                        COUNTER = counter;
                    }
                    let mut d = [0u8; 64];
                    d[0] = CMD_RESTORE;
                    d[1..9].copy_from_slice(&counter.to_le_bytes());
                    ipc::reply(caller, &d[..9]).ok();
                    process::debug_print(b"[LUV2] state restored, serving\n").ok();
                    break counter;
                }
                None => {
                    // State-ABI mismatch: refuse to run with foreign
                    // state. This is the admission seed — an
                    // incompatible patch does not corrupt state.
                    process::debug_print(b"LIVEUPGRADE: RESTORE_REJECTED abi mismatch\n").ok();
                    ipc::reply(caller, &[0xFF]).ok();
                    process::exit(1);
                }
            }
        } else {
            // Pre-restore straggler: stale, retry against us once
            // we are serving (the name already points here).
            ipc::reply(caller, &[REPLY_STALE]).ok();
        }
    };
    let _ = restored;

    // Phase 2: serve with version=2.
    loop {
        let msg = match ipc::receive() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let caller = msg.sender();

        match msg.data[0] {
            CMD_PING => {
                let c = unsafe {
                    COUNTER += 1;
                    COUNTER
                };
                let mut d = [0u8; 64];
                d[0] = CMD_PING;
                d[1..9].copy_from_slice(&c.to_le_bytes());
                d[9] = 2; // version
                ipc::reply(caller, &d[..10]).ok();
            }
            CMD_VERSION => {
                ipc::reply(caller, &[CMD_VERSION, 2]).ok();
            }
            _ => {
                ipc::reply(caller, &[0xFF]).ok();
            }
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[LUV2] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
