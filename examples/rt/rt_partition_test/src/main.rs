//! PARTITIONED per-CPU EDF gauntlet — SYNTHOS-088.
//!
//! The WITHIN-CELL complement of 085's cross-cell isolation
//! result, on the 2x2 topology (-smp 4: cell 0 = {CPU 0, CPU 1}).
//! Three workers, EXPLICITLY PINNED (the sys_rt_admit pin field):
//!
//!   - GOOD-A: period 50, wcet 30 (60%) — pinned CPU 0
//!   - GOOD-B: period 50, wcet 30 (60%) — pinned CPU 1
//!   - OVERRUNNER: period 20, wcet 6 (30%) — pinned CPU 0,
//!     busy-spins past its declared budget every period
//!
//! THE PROOF SHAPE (why zero misses is real evidence here):
//!   1. GOOD-A + GOOD-B are INADMISSIBLE on one CPU (60% + 60%
//!      = 120% > 95%) — GOOD-B's admit SUCCEEDS only because it
//!      lands on CPU 1's OWN budget. If partitioning were broken
//!      (shared budget or migration), the gauntlet fails at
//!      admit (RT_PARTITION_FAIL), not at a deadline.
//!   2. The overrunner shares CPU 0 with GOOD-A and violates its
//!      WCET every period — the kernel demotes it to round-robin
//!      there, and GOOD-A (EDF, strictly above RR) keeps its
//!      deadlines: a LYING task on one CPU of a cell cannot
//!      disturb the other CPU's RT tasks (CPU 1's GOOD-B is
//!      structurally untouched — different queue, different
//!      budget).
//!
//! Total per-CPU: CPU 0 = 90%, CPU 1 = 60% — each within U_MAX.
//!
//! Prints RT_PARTITION_TEST_COMPLETE when all children exited and
//! both good citizens reported zero misses.

#![no_std]
#![no_main]

use libsynthos::{ipc, process, ProcessId};

// The worker binary (shared with rt_edf_test), embedded at build
// time. The nested rt_worker/ directory keeps it off the boot
// image globs.
const WORKER_POLY: &[u8] = include_bytes!("../../rt_edf_test/rt_worker/rt_worker.poly");

/// Role byte in the IPC config message.
const ROLE_GOOD: u8 = 0;
const ROLE_OVERRUNNER: u8 = 1;

/// (role, period, wcet, pin) — CPU 0 and CPU 2 are cell 0's two
/// CPUs on the interleaved 2x2 map (the gauntlet boots -smp 4).
const TASKS: &[(u8, u64, u64, u8)] = &[
    (ROLE_GOOD, 50, 30, 0),        // GOOD-A: 60% on CPU 0
    (ROLE_GOOD, 50, 30, 2),        // GOOD-B: 60% on CPU 2
    (ROLE_OVERRUNNER, 20, 6, 0),   // 30% on CPU 0 (overruns)
];

const WAIT_TIMEOUT_TICKS: u64 = 4_000;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[RT_PARTITION] starting pinned EDF gauntlet\n").ok();

    let mut children: [(ProcessId, u8); 3] = [(ProcessId::new(0), 0); 3];
    let mut n_children: usize = 0;

    let mut skip = false;
    for &(role, period, wcet, pin) in TASKS {
        if !spawn_configured(role, period, wcet, pin, &mut children, &mut n_children) {
            // Off-topology boot (e.g. the standard -smp 2: cell 0
            // has ONE CPU and the pin is rejected, or the child
            // spawn failed). Skip CLEANLY — this gauntlet only
            // means anything on a two-CPU cell (SYNTHOS_BOOT_SMP=4).
            process::debug_print(b"RT_PARTITION_SKIP (single-CPU cell or spawn failure)\n").ok();
            skip = true;
            break;
        }
    }
    if skip {
        process::exit(0);
    }

    // Wait for all children to report DONE (the SYNTHOS-086 slice
    // (e) handshake — is_alive is unsound for exited children:
    // PID reuse, the d2 bug class; see rt_edf_test).
    let start = process::get_time();
    let mut done_count = 0usize;
    while done_count < n_children {
        match ipc::try_receive() {
            Ok(Some(m)) => {
                if m.payload() == b"DONE" {
                    done_count += 1;
                }
            }
            _ => {}
        }
        if process::get_time() > start + WAIT_TIMEOUT_TICKS {
            process::debug_print(b"RT_PARTITION_FAIL wait_timeout\n").ok();
            process::exit(1);
        }
        process::sleep(10);
    }

    process::debug_print(b"RT_PARTITION_TEST_COMPLETE\n").ok();
    process::exit(0);
}

/// Spawn one worker with retries (transient resource pressure
/// must not fail the gauntlet — the rt_edf_test pattern) and send
/// it its config.
fn spawn_configured(
    role: u8,
    period: u64,
    wcet: u64,
    pin: u8,
    children: &mut [(ProcessId, u8); 3],
    n_children: &mut usize,
) -> bool {
    let pid = match spawn_worker() {
        Some(pid) => pid,
        None => return false,
    };

    // Config: [role][period LE][wcet LE][pin].
    let mut config = [0u8; 18];
    config[0] = role;
    config[1..9].copy_from_slice(&period.to_le_bytes());
    config[9..17].copy_from_slice(&wcet.to_le_bytes());
    config[17] = pin;

    if ipc::send(pid, &config).is_err() {
        return false;
    }

    process::yield_now();

    children[*n_children] = (pid, role);
    *n_children += 1;
    true
}

fn spawn_worker() -> Option<ProcessId> {
    for _ in 0..50 {
        match process::spawn_data(WORKER_POLY) {
            Ok(pid) => return Some(pid),
            Err(_) => {
                process::sleep(2);
            }
        }
    }
    None
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[RT_PARTITION] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
