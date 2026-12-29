//! EDF deadline gauntlet — SYNTHOS-082 slice (b).
//!
//! Auto-started by the primer from the boot disk (examples/rt is on
//! the standard program set). Spawns four copies of its embedded
//! rt_worker (via spawn_data + IPC config, the flood_churn pattern):
//!
//!   - three good citizens with staggered periods (30/50/80 ticks,
//!     WCET 3/4/5) — each must complete every job by its deadline
//!     (RT_WORKER_OK ... n_misses=0)
//!   - one overrunner (period 20, WCET 2) that busy-spins past its
//!     budget every period — the kernel must demote it to
//!     round-robin while the good citizens still meet deadlines
//!
//! Total utilization: 3/30 + 4/50 + 5/80 + 2/20 = 0.3425 <= 0.95.
//!
//! Prints RT_TEST_COMPLETE when all children have exited.

#![no_std]
#![no_main]

use libsynthos::{ipc, process, ProcessId};

// The worker binary, embedded at build time (build rt_worker first).
// It lives in the nested rt_worker/ directory so the boot-image glob
// (examples/rt/*/*.poly) never picks it up — only this parent goes
// on the disk, and the worker is never auto-started by the primer.
const WORKER_POLY: &[u8] = include_bytes!("../rt_worker/rt_worker.poly");

/// Role byte in the IPC config message.
const ROLE_GOOD: u8 = 0;
const ROLE_OVERRUNNER: u8 = 1;

/// Good-citizen task set: (period, wcet) in ticks.
/// Utilization: 0.1 + 0.08 + 0.0625 = 0.2425.
const GOOD_TASKS: &[(u64, u64)] = &[(30, 3), (50, 4), (80, 5)];

/// Overrunner: (period, wcet). Utilization: 0.1.
/// Total: 0.3425 <= U_MAX (0.95).
const OVERRUNNER: (u64, u64) = (20, 2);

/// Safety cap on the wait-for-children loop (ticks). The longest
/// child run is ~900 ticks (overrunner); past this the parent gives
/// up and reports failure rather than hanging the gauntlet.
const WAIT_TIMEOUT_TICKS: u64 = 3_000;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[RT_TEST] starting EDF deadline gauntlet\n").ok();

    let mut children: [(ProcessId, u8); 4] = [(ProcessId::new(0), 0); 4];
    let mut n_children: usize = 0;

    // Spawn + configure the three good citizens.
    for &(period, wcet) in GOOD_TASKS {
        if !spawn_configured(ROLE_GOOD, period, wcet, &mut children, &mut n_children) {
            process::debug_print(b"RT_TEST_FAIL spawn\n").ok();
            process::exit(1);
        }
    }

    // Spawn + configure the overrunner.
    if !spawn_configured(
        ROLE_OVERRUNNER,
        OVERRUNNER.0,
        OVERRUNNER.1,
        &mut children,
        &mut n_children,
    ) {
        process::debug_print(b"RT_TEST_FAIL spawn\n").ok();
        process::exit(1);
    }

    // Wait for all children to report DONE (the SYNTHOS-086 slice
    // (e) handshake — is_alive is unsound for exited children:
    // PIDs get REUSED by later spawns, the d2 bug class; observed
    // as a spurious wait_timeout on the cells disk once the probe
    // added mid-boot spawns).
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
            process::debug_print(b"RT_TEST_FAIL wait_timeout\n").ok();
            process::exit(1);
        }
        process::sleep(10);
    }

    process::debug_print(b"RT_TEST_COMPLETE\n").ok();
    process::exit(0);
}

/// Spawn one worker with retries: transient PID/PT-slot pressure
/// (other boot programs spawning concurrently) must not fail the
/// gauntlet — retry with a short sleep, flood-churn style.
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

/// Spawn one worker and send it its config message.
fn spawn_configured(
    role: u8,
    period: u64,
    wcet: u64,
    children: &mut [(ProcessId, u8); 4],
    n_children: &mut usize,
) -> bool {
    let pid = match spawn_worker() {
        Some(pid) => pid,
        None => return false,
    };

    // Config: [role][period LE][wcet LE][pin]. SYNTHOS-088: pin
    // 0xFF = first-fit (the parent's layout must not depend on
    // the boot topology — the pinned variant lives in
    // rt_partition_test).
    let mut config = [0u8; 18];
    config[0] = role;
    config[1..9].copy_from_slice(&period.to_le_bytes());
    config[9..17].copy_from_slice(&wcet.to_le_bytes());
    config[17] = 0xFF;

    if ipc::send(pid, &config).is_err() {
        return false;
    }

    // Give the child a scheduling slot to reach its receive().
    process::yield_now();

    children[*n_children] = (pid, role);
    *n_children += 1;
    true
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[RT_TEST] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
