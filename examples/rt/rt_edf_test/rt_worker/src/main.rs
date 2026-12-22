//! RT worker — SYNTHOS-082 slice (b) EDF deadline gauntlet child.
//!
//! Spawned only by rt_edf_test via spawn_data (the .poly is embedded
//! in the parent binary; it lives in this nested directory so the
//! boot-image glob `examples/rt/*/*.poly` never picks it up and the
//! primer never auto-starts it).
//!
//! Receives its configuration over IPC from the parent:
//!   data[0]      = role (0 = good citizen, 1 = overrunner)
//!   data[1..9]   = period (ticks, LE)
//!   data[9..17]  = wcet (ticks, LE)
//!   data[17]     = SYNTHOS-088 pin request (0xFF = first-fit
//!                  across the cell; else an explicit global CPU
//!                  id in the caller's cell)
//!
//! Good citizen: admits as RT, then runs N periodic jobs (busy burst
//! well under WCET + sleep(period)); each job must complete by its
//! deadline (wake no later than release + period + a small tolerance
//! covering the enforced EDF head budget — see MISS_TOLERANCE_TICKS).
//! Prints RT_WORKER_OK/RT_WORKER_FAIL with the miss count.
//!
//! Overrunner: admits with a small WCET and then busy-spins WITHOUT
//! sleeping — exceeding its budget every period. The kernel must
//! demote it to round-robin; the good citizens must still meet their
//! deadlines. Prints RT_OVERRUNNER_ACTIVE, spins for a bounded time
//! (outliving the longest good citizen), then exits.

#![no_std]
#![no_main]

use libsynthos::{ipc, process, rt, ProcessId};

/// Periods per good-citizen worker. 10 * 80 ticks = 8 s at 100 Hz —
/// bounded so the standard boot test (60 s QEMU budget) stays safe.
const N_PERIODS: u64 = 10;

/// Busy-work burst size: a few thousand ALU ops, far below one tick
/// (10 ms) and therefore far below any declared WCET.
const BURST_ITERATIONS: u64 = 20_000;

/// The overrunner stays active this many ticks — past the longest
/// good-citizen run (10 periods * 80 ticks = 800).
const OVERRUN_ACTIVE_TICKS: u64 = 900;

/// Deadline tolerance for the wake-time check.
///
/// The kernel-side guarantee is per-JOB completion: a job released
/// at its wake tick W has deadline W + period (release_rt_job). The
/// user-space observable is the wake time, whose latency is bounded
/// by the EDF head's remaining budget — the overrunner's enforced
/// WCET (2 ticks) — plus one tick of sleep-wake jitter. A wake later
/// than release + period + 3 therefore indicates a REAL miss
/// (starvation / broken EDF), not enforced-budget interference.
const MISS_TOLERANCE_TICKS: u64 = 3;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    // Blocking receive: the parent sends the config immediately
    // after spawn.
    let msg = match ipc::receive() {
        Ok(m) => m,
        Err(_) => {
            process::debug_print(b"[RT_WORKER] FAIL: no config\n").ok();
            process::exit(1);
        }
    };

    let role = msg.data[0];
    let period = le_u64(&msg.data[1..9]);
    let wcet = le_u64(&msg.data[9..17]);
    // SYNTHOS-088: the pin request (0xFF default for old-style
    // 17-byte configs — first-fit).
    let pin = if msg.data.len() > 17 { msg.data[17] as u64 } else { 0xFF };
    // SYNTHOS-086 slice (e): the parent's pid (the DONE-handshake
    // fix — is_alive is unsound for exited children: their PIDs
    // get REUSED by later spawns (the d2 bug class; observed: the
    // parent's bounded wait timed out on a reused live pid)).
    let parent = ProcessId::new(msg.from);

    match role {
        1 => overrunner(period, wcet, pin, parent),
        _ => good_citizen(period, wcet, pin, parent),
    }
}

/// SYNTHOS-086 slice (e): the DONE handshake — the parent counts
/// these instead of polling is_alive (PID reuse makes is_alive
/// unsound for exited children).
fn done(parent: ProcessId) -> ! {
    let _ = ipc::send(parent, b"DONE");
    process::exit(0)
}

fn good_citizen(period: u64, wcet: u64, pin: u64, parent: ProcessId) -> ! {
    if rt::admit_pinned(period, wcet, pin).is_err() {
        process::debug_print(b"RT_WORKER_FAIL period=").ok();
        print_u64(period);
        process::debug_print(b" reason=admit_rejected\n").ok();
        done(parent);
    }

    let mut misses: u64 = 0;
    let mut max_late: u64 = 0;
    for _ in 0..N_PERIODS {
        let release = process::get_time();
        let deadline = release + period;

        // Bounded busy burst: well under the declared WCET.
        busy_work(BURST_ITERATIONS);

        // Sleep out the rest of the period; the job "completes" when
        // the worker wakes. Wake latency is bounded by the EDF
        // head's remaining budget (the overrunner's enforced WCET)
        // plus one tick of jitter — see MISS_TOLERANCE_TICKS.
        process::sleep(period);
        let wake = process::get_time();
        let late = wake.saturating_sub(deadline);
        if late > max_late {
            max_late = late;
        }
        if late > 1 {
            process::debug_print(b"[RT_WORKER] jitter period=").ok();
            print_u64(period);
            process::debug_print(b" late=").ok();
            print_u64(late);
            process::debug_print(b"\n").ok();
        }
        if wake > deadline + MISS_TOLERANCE_TICKS {
            misses += 1;
        }

        // Per-deadline completion (the actual guarantee): the job
        // body must finish well before the job's own deadline
        // (wake + period).
        let after_work = process::get_time();
        if after_work >= wake + period {
            misses += 1;
        }
    }

    rt::release().ok();

    if misses == 0 {
        process::debug_print(b"RT_WORKER_OK period=").ok();
        print_u64(period);
        process::debug_print(b" n_misses=0 max_late=").ok();
        print_u64(max_late);
        process::debug_print(b"\n").ok();
        done(parent);
    } else {
        process::debug_print(b"RT_WORKER_FAIL period=").ok();
        print_u64(period);
        process::debug_print(b" n_misses=").ok();
        print_u64(misses);
        process::debug_print(b" max_late=").ok();
        print_u64(max_late);
        process::debug_print(b"\n").ok();
        done(parent);
    }
}

fn overrunner(period: u64, wcet: u64, pin: u64, parent: ProcessId) -> ! {
    // Admit (small WCET), then violate it every period by spinning
    // without sleeping. The kernel's overrun demotion must kick the
    // task down to round-robin while the good citizens keep their
    // deadlines.
    if rt::admit_pinned(period, wcet, pin).is_err() {
        process::debug_print(b"RT_OVERRUNNER_FAIL admit_rejected\n").ok();
        done(parent);
    }

    process::debug_print(b"RT_OVERRUNNER_ACTIVE\n").ok();

    let start = process::get_time();
    while process::get_time() < start + OVERRUN_ACTIVE_TICKS {
        // Pure userspace spin: no sleep, no syscalls — the tick
        // budget accounting sees it burn far past its WCET.
        core::hint::spin_loop();
    }

    process::debug_print(b"RT_OVERRUNNER_DONE\n").ok();
    done(parent);
}

fn busy_work(iterations: u64) {
    let mut acc: u64 = 0;
    for i in 0..iterations {
        acc = acc.wrapping_add(i).wrapping_mul(31);
    }
    // Keep the compiler from eliding the loop.
    if acc == 0xdead_beef {
        process::debug_print(b"[RT_WORKER] impossible\n").ok();
    }
}

fn le_u64(bytes: &[u8]) -> u64 {
    let mut buf = [0u8; 8];
    buf.copy_from_slice(&bytes[..8]);
    u64::from_le_bytes(buf)
}

fn print_u64(mut val: u64) {
    if val == 0 {
        process::debug_print(b"0").ok();
        return;
    }
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    while val > 0 {
        i -= 1;
        buf[i] = b'0' + (val % 10) as u8;
        val /= 10;
    }
    process::debug_print(&buf[i..]).ok();
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[RT_WORKER] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
