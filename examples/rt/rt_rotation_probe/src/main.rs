//! RT rotation probe — SYNTHOS-086 slice (e): the BOUNDED-STALL
//! THEOREM's gauntlet witness (config-over-IPC, the rt_edf_test
//! pattern).
//!
//! Keeps admitted RT workers on EVERY cell-0 CPU through the full
//! patch chain (stage -> migrate -> rotate -> rollback), so the
//! gauntlet can assert the theorem in both directions:
//!
//!   - HARD misses (a deadline missed while an RT guarantee was
//!     outstanding) must be ZERO everywhere — the kernel's gate
//!     (rt_release_cpu at staging/rotation entry) demotes exactly
//!     the CPUs that host the window's kernel-mode stretches, and
//!     sys_rt_admit is refused while the window is open;
//!   - the worker pinned to a cell-0 CPU that hosts NO stretch
//!     (the sibling, at -smp 4) must additionally report ZERO
//!     TOTAL misses — the strong "deadlines met THROUGH a
//!     rotation" form (asserted on the quiet disk by
//!     scripts/test-rt-rotation.sh).
//!
//! The parent registers b"rt-rot-probe"; the patch agent sends
//! START (workers spawn + admit), the parent answers READY, and
//! after the rollback the agent sends STOP — the workers' reports
//! land after ROLLBACK COMPLETE with the full window behind them.
//!
//! The worker .poly is embedded at build time and lives in the
//! nested rt_rot_worker/ directory so the boot-image glob
//! (examples/rt/*/*.poly) never picks it up.

#![no_std]
#![no_main]

use libsynthos::{ipc, process, ProcessId};

const WORKER_POLY: &[u8] = include_bytes!("../rt_rot_worker/rt_rot_worker.poly");

/// (period, wcet) in ticks — one modest 10% task per cell-0 CPU.
const PERIOD: u64 = 30;
const WCET: u64 = 3;

/// The pins to cover cell 0's CPUs on BOTH topologies: {0} at
/// -smp 2 (the pin-2 worker's admit is refused — clean skip) and
/// {0, 2} at -smp 4 (the interleaved 2x2 map).
const PINS: &[u8] = &[0, 2];

/// Bounded wait for the agent's START (ticks). The agent spawns
/// before this parent on the disk (dedicated add order) but its
/// own lookups (migrant) run first; 300 s is the whole-boot scale.
const START_TIMEOUT_TICKS: u64 = 30_000;

/// Bounded wait for the agent's STOP (ticks) — the full patch
/// chain (two stagings + two rotations + the bounded bad window +
/// rollback) must fit inside this.
const STOP_TIMEOUT_TICKS: u64 = 45_000;

/// Bounded wait for the children to exit after STOP.
const CHILD_EXIT_TIMEOUT_TICKS: u64 = 2_000;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[RT_ROT_PROBE] starting\n").ok();

    if libsynthos::services::register(b"rt-rot-probe").is_err() {
        process::debug_print(b"RT_ROT_PROBE_FAIL register\n").ok();
        process::exit(1);
    }

    // Bounded wait for the agent's START.
    let mut done_early = 0usize;
    let start_msg = bounded_receive(START_TIMEOUT_TICKS, b"START", &mut done_early);
    let agent_pid = match start_msg {
        Some(m) => m.from,
        None => {
            process::debug_print(b"RT_ROT_PROBE_TIMEOUT no START\n").ok();
            process::exit(1);
        }
    };

    // Spawn one worker per candidate pin (retry: the
    // flood-churn/rt_edf_test pattern for transient pressure).
    let mut children: [ProcessId; 2] = [ProcessId::new(0); 2];
    let mut n_children: usize = 0;
    for &pin in PINS {
        let pid = match spawn_worker() {
            Some(pid) => pid,
            None => {
                process::debug_print(b"RT_ROT_PROBE_FAIL spawn\n").ok();
                process::exit(1);
            }
        };
        // Config: [period LE][wcet LE][pin].
        let mut config = [0u8; 17];
        config[0..8].copy_from_slice(&PERIOD.to_le_bytes());
        config[8..16].copy_from_slice(&WCET.to_le_bytes());
        config[16] = pin;
        if ipc::send(pid, &config).is_err() {
            process::debug_print(b"RT_ROT_PROBE_FAIL config\n").ok();
            process::exit(1);
        }
        process::yield_now();
        children[n_children] = pid;
        n_children += 1;
    }

    // Tell the agent the workers are spawned. It proceeds to
    // STAGING (opening the bounded-stall window) only after this.
    if ipc::send(ProcessId::new(agent_pid), b"READY").is_err() {
        process::debug_print(b"RT_ROT_PROBE_FAIL ready\n").ok();
        process::exit(1);
    }

    // Bounded wait for the post-rollback STOP.
    match bounded_receive(STOP_TIMEOUT_TICKS, b"STOP", &mut done_early) {
        Some(_) => {}
        None => {
            process::debug_print(b"RT_ROT_PROBE_TIMEOUT no STOP\n").ok();
            process::exit(1);
        }
    }

    // Relay STOP to the children; each then reports its hard/soft
    // miss accounting (the gauntlet's assertion targets — the
    // WORKER report lines) and exits, bounded by its period.
    // The parent waits for their DONEs while staying RUNNABLE:
    // sleeping makes it idle-eligible (the primer's shutdown
    // signal ends the boot inside the sleep gap), and sys_yield
    // parks it in the kernel idle path when nothing else is
    // runnable. A USER-MODE spin between try_receive polls keeps
    // it current/runnable (the timer preemption requeues it, the
    // RR quantum shares the CPU) — the boot cannot end before the
    // children's evidence lands.
    for i in 0..n_children {
        let _ = ipc::send(children[i], b"STOP");
    }
    let start = process::get_time();
    let mut done_count = done_early.min(n_children);
    while done_count < n_children {
        match ipc::try_receive() {
            Ok(Some(m)) => {
                if m.payload() == b"DONE" {
                    done_count += 1;
                }
            }
            _ => {}
        }
        if process::get_time() > start + CHILD_EXIT_TIMEOUT_TICKS {
            process::debug_print(b"RT_ROT_PROBE_TIMEOUT children\n").ok();
            process::exit(1);
        }
        // User-mode spin (NO yield/sleep syscall — see above).
        for _ in 0..20_000 {
            core::hint::spin_loop();
        }
    }

    process::debug_print(b"RT_ROTATION_PROBE_DONE\n").ok();
    process::exit(0);
}

/// Poll-receive until a message whose payload equals `expect`
/// arrives, or the tick budget expires (the parent must never
/// hang the gauntlet: every wait is bounded). DONE handshakes from
/// the (already-exited) pin-skip child are COUNTED, not dropped —
/// they can arrive long before the STOP this wait is for.
fn bounded_receive(
    timeout_ticks: u64,
    expect: &[u8],
    done_count: &mut usize,
) -> Option<libsynthos::Message> {
    let start = process::get_time();
    loop {
        match ipc::try_receive() {
            Ok(Some(m)) => {
                if m.payload() == expect {
                    return Some(m);
                }
                if m.payload() == b"DONE" {
                    *done_count += 1;
                }
                // Anything else: drop (the probe expects no other traffic).
            }
            Ok(None) => {}
            Err(_) => {}
        }
        if process::get_time() > start + timeout_ticks {
            return None;
        }
        process::sleep(5);
    }
}

fn spawn_worker() -> Option<ProcessId> {
    for _ in 0..50 {
        match process::spawn_data(WORKER_POLY) {
            Ok(pid) => return Some(pid),
            Err(_) => process::sleep(2),
        }
    }
    None
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[RT_ROT_PROBE] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
