//! SYNTHOS-083 slice (a): the HETEROGENEOUS-CLASS admission
//! gauntlet — class-aware RT admission on the SYNTHETIC
//! asymmetric test topology (kernel built with
//! `--features rt-test-topology`: CPU 0/1 = class 0 fast 1.0x,
//! CPU 2/3 = class 1 slow 0.5x; on the 2x2 cell map cell 0 =
//! {CPU 0 fast, CPU 2 slow}).
//!
//! THE HONEST QEMU NOTE: TCG executes both classes at the SAME
//! real speed. This gauntlet proves the ADMISSION ARITHMETIC
//! (wcet_eff = ceil(wcet * 2) on the slow class breaks the U_MAX
//! ceiling where the reference-speed arithmetic admits) and the
//! PINNING/mask behavior — NOT real speed differences. Real
//! heterogeneous validation is SYNTHOS-071/084 territory.
//!
//! Three probes, SEQUENCED (probe 1 must release its budget
//! before probe 2 runs, so each admission decision is
//! deterministic):
//!
//!   PROBE 1 (role 3, the mask probe — runs FIRST on a clean
//!   budget): wcet 30 / period 50 = 60% at reference speed.
//!     - admit with class mask = FAST ONLY, pin AUTO: MUST
//!       succeed — and can only land on CPU 0 (the mask excludes
//!       the slow CPU structurally; had it been admitted against
//!       the slow class's budget the normalized share 120% would
//!       have broken the ceiling).
//!     - release; admit with mask = SLOW ONLY: MUST be refused
//!       (120% > 95% even on the empty slow budget).
//!   PROBE 2 (role 2, expected-reject): the SAME wcet 30 /
//!   period 50 pinned to CPU 2 (slow class): MUST be refused —
//!   the same task that just admitted on the fast class.
//!   PROBE 3 (role 0, good citizen): wcet 30 / period 50 pinned
//!   to CPU 0 (fast): MUST admit and meet every deadline (60%
//!   normalized load on the fast CPU; the TCG-executed burst is
//!   far below wcet either way).
//!
//! Prints RT_HETERO_TEST_COMPLETE when all probes reported their
//! expected evidence.

#![no_std]
#![no_main]

use libsynthos::{ipc, process, ProcessId};

// The worker binary (shared with rt_edf_test), embedded at build
// time.
const WORKER_POLY: &[u8] = include_bytes!("../../rt_edf_test/rt_worker/rt_worker.poly");

/// Role byte in the IPC config message (rt_worker's protocol).
const ROLE_GOOD: u8 = 0;
const ROLE_EXPECT_REJECT: u8 = 2;
const ROLE_MASK_PROBE: u8 = 3;

const PIN_AUTO: u64 = 0xFF;

/// (role, period, wcet, pin, class_mask)
const PROBE_MASK: (u8, u64, u64, u64, u64) = (ROLE_MASK_PROBE, 50, 30, PIN_AUTO, 0);
const PROBE_SLOW_REJECT: (u8, u64, u64, u64, u64) = (ROLE_EXPECT_REJECT, 50, 30, 2, 0);
const PROBE_GOOD_FAST: (u8, u64, u64, u64, u64) = (ROLE_GOOD, 50, 30, 0, 0);

const WAIT_TIMEOUT_TICKS: u64 = 6_000;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[RT_HETERO] starting class-aware admission gauntlet\n").ok();

    // Probe 1 alone first (it needs a clean budget), then 2+3.
    if !run_probe(PROBE_MASK) {
        process::exit(1);
    }
    for probe in [PROBE_SLOW_REJECT, PROBE_GOOD_FAST] {
        if !run_probe(probe) {
            process::exit(1);
        }
    }

    process::debug_print(b"RT_HETERO_TEST_COMPLETE\n").ok();
    process::exit(0);
}

/// Spawn the probe's worker, send its config, wait for DONE.
fn run_probe(probe: (u8, u64, u64, u64, u64)) -> bool {
    let (role, period, wcet, pin, mask) = probe;
    let pid = match spawn_worker() {
        Some(pid) => pid,
        None => {
            process::debug_print(b"RT_HETERO_FAIL spawn\n").ok();
            return false;
        }
    };

    // Config: [role][period LE][wcet LE][pin][mask].
    let mut config = [0u8; 19];
    config[0] = role;
    config[1..9].copy_from_slice(&period.to_le_bytes());
    config[9..17].copy_from_slice(&wcet.to_le_bytes());
    config[17] = pin as u8;
    config[18] = mask as u8;

    if ipc::send(pid, &config).is_err() {
        process::debug_print(b"RT_HETERO_FAIL config_send\n").ok();
        return false;
    }

    process::yield_now();

    // The DONE handshake (the rt_partition_test pattern —
    // is_alive is unsound for exited children).
    let start = process::get_time();
    loop {
        match ipc::try_receive() {
            Ok(Some(m)) => {
                if m.payload() == b"DONE" {
                    return true;
                }
            }
            _ => {}
        }
        if process::get_time() > start + WAIT_TIMEOUT_TICKS {
            process::debug_print(b"RT_HETERO_FAIL wait_timeout\n").ok();
            return false;
        }
        process::sleep(10);
    }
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
    process::debug_print(b"[RT_HETERO] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
