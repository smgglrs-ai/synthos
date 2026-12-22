//! RT rotation probe worker — SYNTHOS-086 slice (e).
//!
//! Spawned only by rt_rotation_probe via spawn_data (the .poly is
//! embedded in the parent; the nested directory keeps it off the
//! boot-image globs). Config over IPC:
//!   data[0..8]  = period (ticks, LE)
//!   data[8..16] = wcet (ticks, LE)
//!   data[16]    = explicit pin (global CPU id)
//!
//! Runs periodic jobs until the parent's STOP, tracking deadline
//! misses with the theorem's two-class accounting:
//!
//!   - HARD: a deadline missed while an RT guarantee was
//!     outstanding. The bounded-stall theorem says this is
//!     impossible — the kernel's gate demotes the workers on
//!     exactly the CPUs that host the patch window's kernel-mode
//!     stretches (staging / the rotation sequence) before the
//!     stretch begins, and refuses re-admission while the window
//!     is open. A hard miss is a REAL violation (or storm jitter
//!     outside the margin — the gauntlet's quiet disk exists to
//!     keep that class empty).
//!   - SOFT: a deadline missed while DEMOTED (the gate stripped
//!     the guarantee — the documented policy, mirroring the 088
//!     target-cell gate). Expected for the worker sharing the
//!     stretch-hosting CPU; the strong-form assertion (zero TOTAL
//!     misses) applies only to the sibling worker.
//!
//! Demotion detection (the re-admit heuristic, the migrant
//! pattern): the worker calls sys_rt_admit every period. Ok =>
//! (re-)admitted (a previous demotion ended); PermissionDenied =>
//! still admitted ("already RT"); anything else (the window's
//! fail-closed refusal / budget) => NOT admitted. A miss is
//! classified with the NEXT period's admit evidence: still
//! admitted => HARD; otherwise => SOFT.
//!
//! HONEST GAP (recorded): a miss in the one period STRADDLING the
//! window's open moment (missed under a guarantee just before the
//! gate fired) is classified SOFT by this heuristic — a
//! one-period ambiguity, conservative in the worker's favor; the
//! strong-form assertion (zero total) closes it from above on the
//! quiet disk.

#![no_std]
#![no_main]

use libsynthos::{ipc, process, rt, ProcessId};

/// Busy burst far below the declared WCET (the rt_worker pattern).
const BURST_ITERATIONS: u64 = 20_000;

/// Wake-latency tolerance (the rt_worker precedent: enforced EDF
/// head budget + one tick of sleep-wake jitter).
const MISS_TOLERANCE_TICKS: u64 = 3;

/// Safety cap only — the run is STOP-bounded in practice.
const MAX_PERIODS: u64 = 6_000;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let msg = match ipc::receive() {
        Ok(m) => m,
        Err(_) => {
            process::debug_print(b"[RT_ROT_WORKER] FAIL: no config\n").ok();
            process::exit(1);
        }
    };
    let mut parent_pid = msg.from;
    let period = le_u64(&msg.data[0..8]);
    let wcet = le_u64(&msg.data[8..16]);
    let pin = msg.data[16] as u64;

    // Initial admission: a refusal here means the pin is invalid
    // for this topology (e.g. pin 2 at -smp 2 — offline CPU) — a
    // clean skip, not a failure. The DONE message lets the parent
    // count us out WITHOUT is_alive (PID REUSE makes is_alive
    // unsound for exited children — the d2 bug class).
    if rt::admit_pinned(period, wcet, pin).is_err() {
        process::debug_print(b"RT_ROTATION_SKIP pin=").ok();
        print_u64(pin);
        process::debug_print(b"\n").ok();
        let _ = ipc::send(ProcessId::new(parent_pid), b"DONE");
        process::exit(0);
    }

    let mut hard: u64 = 0;
    let mut soft: u64 = 0;
    let mut max_late: u64 = 0;
    let mut pending_hard = false;
    let mut admitted = true;
    let mut periods: u64 = 0;

    loop {
        periods += 1;
        if periods > MAX_PERIODS {
            break;
        }

        // (Re-)admit probe + classification of last period's
        // pending miss. The admit result is the EVIDENCE:
        //   PermissionDenied ("already RT") => the task was
        //     CONTINUOUSLY admitted — a pending miss was under an
        //     outstanding guarantee: HARD.
        //   Ok => the task was DEMOTED at some point (a fresh
        //     admit only succeeds after a demotion) — the miss
        //     overlapped a relinquished guarantee: SOFT.
        //   anything else (the window's fail-closed refusal /
        //     budget) => not admitted now: SOFT.
        // (The Ok-as-soft rule is the run-1 fix: the first
        //  post-window re-admit wrongly hardened the last
        //  in-window miss — the demotion proves the guarantee
        //  was gone. Residual one-period straddle ambiguity at
        //  the window's OPEN boundary: recorded in the header.)
        let continuously_admitted = match rt::admit_pinned(period, wcet, pin) {
            Ok(()) => {
                admitted = true;
                false
            }
            Err(rt::RtError::PermissionDenied) => {
                admitted = true; // already RT
                true
            }
            Err(_) => {
                admitted = false; // window open / no budget
                false
            }
        };
        if pending_hard {
            if continuously_admitted {
                hard += 1; // guarantee outstanding through the miss
            } else {
                soft += 1; // demoted at some point: guarantee gone
            }
            pending_hard = false;
        }

        let release = process::get_time();
        let deadline = release + period;

        busy_work(BURST_ITERATIONS);

        process::sleep(period);
        let wake = process::get_time();
        let late = wake.saturating_sub(deadline);
        if late > max_late {
            max_late = late;
        }
        if late > MISS_TOLERANCE_TICKS {
            if admitted {
                pending_hard = true; // classified next period
            } else {
                soft += 1;
            }
        }

        // STOP from the parent: report and exit.
        if let Ok(Some(_)) = ipc::try_receive() {
            break;
        }
    }

    // The report is printed TWICE (one tick apart): a single long
    // line can byte-interleave with the kernel's direct serial
    // writes (the recorded 089 line-atomicity gap — observed: a
    // "Process N exited" line landed mid-report). Two independent
    // copies make a total loss vanishingly unlikely; the gauntlet
    // greps either.
    for _copy in 0..2 {
        process::debug_print(b"RT_ROTATION_WORKER pin=").ok();
        print_u64(pin);
        process::debug_print(b" hard=").ok();
        print_u64(hard);
        process::debug_print(b" soft=").ok();
        print_u64(soft);
        process::debug_print(b" total=").ok();
        print_u64(hard + soft);
        process::debug_print(b" max_late=").ok();
        print_u64(max_late);
        process::debug_print(b"\n").ok();
        process::sleep(1);
    }
    // DONE handshake (is_alive is unsound for exited children —
    // PID reuse; the d2 bug class).
    let _ = ipc::send(ProcessId::new(parent_pid), b"DONE");
    process::exit(0);
}

fn busy_work(iters: u64) {
    let mut x: u64 = 1;
    for _ in 0..iters {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
    }
    core::hint::black_box(x);
}

fn le_u64(b: &[u8]) -> u64 {
    let mut v = 0u64;
    for i in (0..8).rev() {
        v = (v << 8) | b[i] as u64;
    }
    v
}

fn print_u64(v: u64) {
    let mut buf = [0u8; 20];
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
    process::debug_print(&buf[i..]).ok();
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[RT_ROT_WORKER] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
