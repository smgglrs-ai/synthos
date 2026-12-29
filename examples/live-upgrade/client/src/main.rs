//! Live-upgrade IPC client — SYNTHOS-086 slice (a).
//!
//! UNCOORDINATED ping traffic across the upgrade: the client knows
//! nothing about the supervisor's schedule. It resolves the service
//! name before every ping (the registry is the indirection layer),
//! and treats the whole boot-to-upgrade-to-v2 span as one
//! continuous sequence.
//!
//! Safety property it checks on the serial log (the gauntlet's
//! evidence): the reply counter equals the ping's sequence number
//! EXACTLY — every ping is served exactly once, by v1 or by v2,
//! with no gaps (lost service) and no duplicates (double service).
//!
//! Stale handling: a request that landed on the old PID during the
//! handoff window (or on v2 before its restore) gets REPLY_STALE —
//! the client re-resolves and retries the SAME logical ping. A
//! post-exit send error takes the same path. Retries are counted
//! and asserted bounded by the gauntlet script.

#![no_std]
#![no_main]

use libsynthos::{ipc, process, services, ProcessId};

const CMD_PING: u8 = 1;
const REPLY_STALE: u8 = 0xFE;

const SERVICE_NAME: &[u8] = b"counter0";

/// Total logical pings. At one ping per tick (~10 ms at 100 Hz)
/// this is ~30 s of traffic — the upgrade happens mid-flight
/// (the supervisor waits ~1 s before starting).
const TOTAL_PINGS: u64 = 3_000;

/// Per-ping retry cap: a ping that cannot be served after this
/// many re-resolutions is a failure, not a retry.
const MAX_RETRIES_PER_PING: u32 = 100;

fn print(s: &[u8]) {
    process::debug_print(s).ok();
}

/// Print "prefix value\n" without a formatting crate.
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

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print(b"[LUCLIENT] starting ping traffic\n");

    let mut seq: u64 = 0; // successful pings so far
    let mut retries: u64 = 0; // stale/error re-resolutions
    let mut stale: u64 = 0;
    let mut errors: u64 = 0;
    let mut saw_v1 = false;
    let mut saw_v2 = false;
    let mut upgrade_at: u64 = 0;

    while seq < TOTAL_PINGS {
        let ping_index = seq + 1; // expected counter value

        let mut attempt: u32 = 0;
        let mut served = false;
        while attempt < MAX_RETRIES_PER_PING {
            let pid = match services::lookup(SERVICE_NAME) {
                Ok(p) if p > 0 => p,
                _ => {
                    // Service not up yet (boot ordering): wait
                    // WITHOUT burning the retry budget — this is
                    // boot latency, not a handoff straggler.
                    process::yield_now();
                    continue;
                }
            };

            let mut req = [0u8; 64];
            req[0] = CMD_PING;
            attempt += 1;

            match ipc::call(ProcessId::new(pid), &req) {
                Ok(rep) if rep.data[0] == CMD_PING => {
                    let counter = u64::from_le_bytes([
                        rep.data[1],
                        rep.data[2],
                        rep.data[3],
                        rep.data[4],
                        rep.data[5],
                        rep.data[6],
                        rep.data[7],
                        rep.data[8],
                    ]);
                    let version = rep.data[9];

                    // The core assertion: exactly-once service, in
                    // sequence, across the version boundary.
                    if counter != ping_index {
                        print(b"LIVEUPGRADE: CLIENT_FAIL sequence break expected=");
                        print_u64(b" got=", counter);
                        process::exit(1);
                    }

                    seq += 1;
                    if seq == 1 {
                        print(b"[LUCLIENT] first ping ok counter=");
                        libsynthos::print::u64(counter);
                        print(b" version=");
                        libsynthos::print::u64(version as u64);
                        print(b"\n");
                    }
                    if version == 1 {
                        saw_v1 = true;
                    } else if version == 2 {
                        if !saw_v2 {
                            upgrade_at = seq;
                            print(b"[LUCLIENT] upgrade observed at ping ");
                            print_u64(b"", seq);
                        }
                        saw_v2 = true;
                    } else {
                        print(b"LIVEUPGRADE: CLIENT_FAIL bad version\n");
                        process::exit(1);
                    }
                    served = true;
                    break;
                }
                Ok(rep) if rep.data[0] == REPLY_STALE => {
                    stale += 1;
                    retries += 1;
                    // fall through: re-resolve and retry same ping
                }
                _ => {
                    // Send error (e.g. target retired between lookup
                    // and send) or malformed reply: re-resolve.
                    errors += 1;
                    retries += 1;
                }
            }
        }
        if !served {
            print(b"LIVEUPGRADE: CLIENT_FAIL retry budget exhausted at ping ");
            print_u64(b"", ping_index);
            process::exit(1);
        }

        if seq % 100 == 0 {
            print(b"LIVEUPGRADE: client seq=");
            print_u64(b"", seq);
        }

        process::sleep(1);
    }

    if !saw_v1 || !saw_v2 {
        print(b"LIVEUPGRADE: CLIENT_FAIL did not observe both versions v1=");
        print_u64(b" v2=", if saw_v2 { 1 } else { 0 });
        process::exit(1);
    }

    print(b"LIVEUPGRADE: CLIENT_DONE pings=");
    libsynthos::print::u64(seq);
    print(b" retries=");
    libsynthos::print::u64(retries);
    print(b" stale=");
    libsynthos::print::u64(stale);
    print(b" errors=");
    libsynthos::print::u64(errors);
    print(b" upgrade_at=");
    libsynthos::print::u64(upgrade_at);
    print(b"\n");
    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[LUCLIENT] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
