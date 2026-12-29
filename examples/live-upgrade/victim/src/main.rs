//! Live-upgrade victim v1 — SYNTHOS-086 slice (a).
//!
//! A counter service ("counter0"): every CMD_PING increments the
//! counter and replies with (counter, version). The counter IS the
//! migrated state: after the upgrade, the v2 process continues the
//! exact sequence, which the client checks with no gaps and no
//! duplicates.
//!
//! Upgrade protocol (the supervised-reincarnation sequence):
//!   CMD_PREPARE   — supervisor marker; v1 ACKs and KEEPS SERVING
//!                   (traffic must continue through the checkpoint
//!                   window — the real state snapshot is taken at
//!                   HANDOFF, not here).
//!   CMD_HANDOFF   — data[1..9] = new PID. v1 freezes its state,
//!                   serializes it into the reply (the checkpoint
//!                   blob), transfers the service name to the new
//!                   PID (kernel re-bind), then LINGERS: any
//!                   in-flight straggler request that was routed to
//!                   the old PID gets a REPLY_STALE so the client
//!                   re-resolves and retries against the new owner.
//!   CMD_FINALIZE  — supervisor confirms the replacement is serving;
//!                   v1 exits (its registry entry was already
//!                   transferred, so exit does not unregister the
//!                   name).
//!
//! Checkpoint blob layout (reply payload, offsets from data[0]):
//!   data[0]     = CMD_HANDOFF (ack)
//!   data[1..9]  = magic  b"SYNUPv1\0"
//!   data[9..17] = service tag b"counter0\0"
//!   data[17]    = state ABI version (1)
//!   data[18..26]= counter, u64 LE

#![no_std]
#![no_main]

use libsynthos::{ipc, process, services, ProcessId};

const CMD_PING: u8 = 1;
const CMD_VERSION: u8 = 2;
const CMD_PREPARE: u8 = 3;
const CMD_HANDOFF: u8 = 4;
const CMD_FINALIZE: u8 = 5;
const CMD_RESTORE: u8 = 6;
const REPLY_STALE: u8 = 0xFE;

const SERVICE_NAME: &[u8] = b"counter0";
const STATE_MAGIC: &[u8; 8] = b"SYNUPv1\0";
const STATE_TAG: &[u8; 8] = b"counter0";
const STATE_ABI: u8 = 1;

static mut COUNTER: u64 = 0;

fn reply_ping(caller: ProcessId, counter: u64) {
    let mut d = [0u8; 64];
    d[0] = CMD_PING;
    d[1..9].copy_from_slice(&counter.to_le_bytes());
    d[9] = 1; // version
    ipc::reply(caller, &d[..10]).ok();
}

fn reply_stale(caller: ProcessId) {
    ipc::reply(caller, &[REPLY_STALE]).ok();
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[LUV1] counter service v1 starting\n").ok();

    if services::register(SERVICE_NAME).is_err() {
        process::debug_print(b"LIVEUPGRADE: V1_FAIL register\n").ok();
        process::exit(1);
    }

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
                reply_ping(caller, c);
            }
            CMD_VERSION => {
                ipc::reply(caller, &[CMD_VERSION, 1]).ok();
            }
            CMD_PREPARE => {
                // ACK only — state snapshot happens at HANDOFF so
                // pings answered in between are not lost from the
                // migrated sequence.
                ipc::reply(caller, &[CMD_PREPARE]).ok();
            }
            CMD_HANDOFF => {
                if msg.len < 9 {
                    ipc::reply(caller, &[0xFF]).ok();
                    continue;
                }
                let new_pid = u64::from_le_bytes([
                    msg.data[1],
                    msg.data[2],
                    msg.data[3],
                    msg.data[4],
                    msg.data[5],
                    msg.data[6],
                    msg.data[7],
                    msg.data[8],
                ]);

                // Freeze state HERE: the counter value in this reply
                // is the exact sequence position the replacement
                // must continue from.
                let frozen = unsafe { COUNTER };

                if services::transfer(SERVICE_NAME, new_pid).is_err() {
                    process::debug_print(b"LIVEUPGRADE: V1_FAIL transfer\n").ok();
                    ipc::reply(caller, &[0xFF]).ok();
                    continue;
                }

                // Checkpoint blob as the HANDOFF reply.
                let mut d = [0u8; 64];
                d[0] = CMD_HANDOFF;
                d[1..9].copy_from_slice(STATE_MAGIC);
                d[9..17].copy_from_slice(STATE_TAG);
                d[17] = STATE_ABI;
                d[18..26].copy_from_slice(&frozen.to_le_bytes());
                ipc::reply(caller, &d[..26]).ok();

                process::debug_print(b"[LUV1] handoff complete, lingering\n").ok();

                // Linger: answer stragglers with STALE until the
                // supervisor finalizes. A straggler is a request a
                // client routed to us (via a pre-transfer lookup)
                // that landed after the re-bind.
                loop {
                    match ipc::try_receive() {
                        Ok(Some(m)) => {
                            if m.data[0] == CMD_FINALIZE {
                                // Reply BEFORE exiting — the
                                // supervisor's synchronous call
                                // must not block on a dead process.
                                ipc::reply(m.sender(), &[CMD_FINALIZE]).ok();
                                process::debug_print(b"[LUV1] finalized, exiting\n").ok();
                                process::exit(0);
                            }
                            reply_stale(m.sender());
                        }
                        _ => process::yield_now(),
                    }
                }
            }
            // Any other request during the (pre-handoff) steady
            // state: generic error reply.
            _ => {
                ipc::reply(caller, &[0xFF]).ok();
            }
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[LUV1] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
