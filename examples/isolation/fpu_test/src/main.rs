//! FPU/SIMD context gauntlet — SYNTHOS-092 (parent).
//!
//! Boot-started ONLY by scripts/test-fpu-context.sh (examples/
//! isolation is not on any auto-boot disk). The red-team gap this
//! gates: the context switch used to save no FP state at all, so
//! interleaved FP-using processes silently corrupted each other's
//! xmm values — QEMU TCG masks the corruption (the emulated
//! register file is per-vCPU-thread and both processes' values
//! live in it across guest-process switches), which is why this
//! test ALSO asserts the mechanism directly instead of relying on
//! the corruption materializing:
//!
//!   1. PRIVATE-VALUE INTERLEAVING: the parent and the worker
//!      (fpu_worker.poly, spawned below) each hold magic values in
//!      xmm0..xmm3 across busy-spin stretches (timer preemption)
//!      and sleep(1) handoffs (block preemption), with xmm3
//!      EVOLVING every round (paddd) so a stale or lost restore
//!      cannot pass as "the same value was still there". On real
//!      hardware this is the corruption the bug caused; under
//!      QEMU it may pass either way — the serial log records the
//!      result honestly.
//!   2. FRESH-INIT ASSERTION (the worker's, mirrored here for the
//!      parent): a fresh process's first FP read must see the
//!      canonical init state (all zeros), not the spawner's live
//!      register file. The worker's variant is sharp (the parent's
//!      magic is in the file at spawn time); this one is recorded
//!      evidence.
//!   3. MECHANISM COUNTERS (INFO 0x47): the kernel reports mode,
//!      area size, save/restore counts, and areas allocated; the
//!      parent asserts a discipline is active (mode != none,
//!      area_size > 0), that per-process areas exist (>= 2), and
//!      that saves/restores strictly advanced across the
//!      interleaving (>= one of each per parent round — the eager
//!      implementation's funnel does exactly this).

#![no_std]
#![no_main]

use libsynthos::{ipc, process};

/// The worker binary, embedded at build time (build fpu_worker
/// first — scripts/test-fpu-context.sh does). Nested so the
/// boot-image globs never pick it up; only this parent is booted.
const WORKER_POLY: &[u8] = include_bytes!("../fpu_worker/fpu_worker.poly");

/// Interleave rounds. Each round: busy-spin (timer preemption) +
/// sleep(1) (block preemption) + private-value check.
const ROUNDS: u64 = 24;

/// Busy-spin iterations per round — long enough for the timer
/// (quantum 10 ticks) to preempt mid-spin on the gauntlet boot.
const SPIN_ITERS: usize = 120_000;

/// Parent's per-register magic tag (the worker uses a different
/// one — a cross-process leak cannot alias).
const PARENT_TAG: u64 = 0xA11C_0000_0000_0000;

/// Bounded wait for the worker's final report (ticks).
const WAIT_TIMEOUT_TICKS: u64 = 400;

/// Read xmm0..xmm3 into a 4x2-u64 buffer (no FP codegen — the
/// target is soft-float; these registers hold only what the asm
/// below put there).
#[inline]
fn fp_capture(out: &mut [[u64; 2]; 4]) {
    unsafe {
        core::arch::asm!(
            "movups [rdi], xmm0",
            "movups [rdi + 16], xmm1",
            "movups [rdi + 32], xmm2",
            "movups [rdi + 48], xmm3",
            in("rdi") out.as_mut_ptr() as usize,
            out("xmm0") _,
            out("xmm1") _,
            out("xmm2") _,
            out("xmm3") _,
            options(nostack, preserves_flags)
        );
    }
}

/// Load xmm0..xmm3 from a 4x2-u64 buffer.
#[inline]
fn fp_load(src: &[[u64; 2]; 4]) {
    unsafe {
        core::arch::asm!(
            "movups xmm0, [rdi]",
            "movups xmm1, [rdi + 16]",
            "movups xmm2, [rdi + 32]",
            "movups xmm3, [rdi + 48]",
            in("rdi") src.as_ptr() as usize,
            out("xmm0") _,
            out("xmm1") _,
            out("xmm2") _,
            out("xmm3") _,
            options(nostack, readonly, preserves_flags)
        );
    }
}

/// paddd xmm3, [ones] — adds 1 to each of xmm3's four u32 lanes,
/// so each u64 lane gains 0x1_0000_0001. The state EVOLVES every
/// round; a restore that replays yesterday's values fails.
#[inline]
fn fp_evolve() {
    static ONES: [u64; 2] = [0x0000_0001_0000_0001; 2];
    unsafe {
        core::arch::asm!(
            "paddd xmm3, [rdi]",
            in("rdi") &ONES as *const [u64; 2] as usize,
            out("xmm3") _,
            options(nostack, readonly, preserves_flags)
        );
    }
}

fn fail(msg: &[u8]) -> ! {
    process::debug_print(b"FPU_TEST_FAIL: ").ok();
    process::debug_print(msg).ok();
    process::debug_print(b"\n").ok();
    process::exit(1);
}

fn spin() {
    let mut acc: u64 = 0;
    for i in 0..SPIN_ITERS {
        acc =
            acc.wrapping_add(unsafe { core::ptr::read_volatile(&i as *const usize as *const u64) });
    }
    if acc == u64::MAX {
        process::debug_print(b"").ok(); // keep acc live
    }
}

fn print_u64(mut v: u64) {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    let _ = process::debug_print(&buf[i..]);
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[FPU_TEST] starting FPU/SIMD context gauntlet\n").ok();

    // --- Mechanism sanity: a discipline must be active at all. ---
    let stats0 = match process::fpu_stats() {
        Ok(s) => s,
        Err(_) => fail(b"info_0x47_unavailable"),
    };
    if stats0.mode == 0 {
        fail(b"kernel_running_no_fpu_discipline");
    }
    if stats0.area_size == 0 {
        fail(b"zero_area_size");
    }

    // --- The parent is itself a fresh process: its entry FP state
    // must be the canonical init (all zero), not the leftovers of
    // primer/boot code. (Under QEMU this can pass pre-fix by luck
    // if the prior file happened to be zero — the WORKER's check
    // is the sharp one; this one is recorded evidence.) ---
    let mut init_probe = [[0u64; 2]; 4];
    fp_capture(&mut init_probe);
    let mut parent_init_zero = true;
    for lane in init_probe.iter() {
        if lane[0] != 0 || lane[1] != 0 {
            parent_init_zero = false;
            break;
        }
    }
    if !parent_init_zero {
        process::debug_print(b"[FPU_TEST] NOTE: parent entry xmm not zero (recorded)\n").ok();
    }

    // --- Load the parent's private values. ---
    let initial = [
        [PARENT_TAG, 0],
        [PARENT_TAG, 1],
        [PARENT_TAG, 2],
        [PARENT_TAG, 3],
    ];
    fp_load(&initial);
    // The evolving lane's expected value: xmm3 starts at
    // [PARENT_TAG, 3] and gains 0x1_0000_0001 per lane per round.
    let mut expected_lo = PARENT_TAG;
    let mut expected_hi = 3u64;

    // --- Spawn the worker (retry under boot-storm contention, the
    // flood-churn pattern). ---
    let mut worker_pid = None;
    for _ in 0..50 {
        match process::spawn_data(WORKER_POLY) {
            Ok(pid) => {
                worker_pid = Some(pid);
                break;
            }
            Err(_) => process::sleep(2),
        }
    }
    let worker_pid = match worker_pid {
        Some(p) => p,
        None => fail(b"worker_spawn"),
    };

    // Kick the worker: its receive() learns our PID from this.
    if ipc::send(worker_pid, b"GO").is_err() {
        fail(b"worker_kick");
    }
    // Give the child a scheduling slot to reach its receive()
    // (rt_edf_test pattern).
    process::yield_now();

    let mut worker_init_ok = false;
    let mut worker_ok = false;
    let mut worker_msg = [0u8; 64];

    for _round in 0..ROUNDS {
        // Busy stretch: the timer preempts mid-spin.
        spin();

        // Block handoff: the worker gets scheduling turns.
        process::sleep(1);

        // Private-value check AFTER the round trips.
        let mut vals = [[0u64; 2]; 4];
        fp_capture(&mut vals);
        if vals[0][0] != PARENT_TAG
            || vals[0][1] != 0
            || vals[1][0] != PARENT_TAG
            || vals[1][1] != 1
            || vals[2][0] != PARENT_TAG
            || vals[2][1] != 2
            || vals[3][0] != expected_lo
            || vals[3][1] != expected_hi
        {
            process::debug_print(b"[FPU_TEST] parent xmm0..3 after round trip:\n").ok();
            for lane in vals.iter() {
                print_u64(lane[0]);
                process::debug_print(b" ").ok();
                print_u64(lane[1]);
                process::debug_print(b"\n").ok();
            }
            fail(b"parent_xmm_corrupted");
        }
        // Evolve for the next round (register state persists; only
        // the integer expectation mirrors it).
        fp_evolve();
        expected_lo = expected_lo.wrapping_add(0x1_0000_0001);
        expected_hi = expected_hi.wrapping_add(0x1_0000_0001);

        // Drain worker messages non-blockingly as they arrive.
        match ipc::try_receive() {
            Ok(Some(m)) => {
                let p = m.payload();
                if p == b"FPU_INIT_OK" {
                    worker_init_ok = true;
                } else if p.starts_with(b"FPU_WORKER_OK") {
                    worker_ok = true;
                    let n = core::cmp::min(p.len(), 64);
                    worker_msg[..n].copy_from_slice(&p[..n]);
                } else if p.starts_with(b"FPU_FAIL:") {
                    process::debug_print(b"FPU_TEST_FAIL: worker reported: ").ok();
                    process::debug_print(p).ok();
                    process::debug_print(b"\n").ok();
                    process::exit(1);
                }
            }
            _ => {}
        }
    }

    // --- Bounded wait for the worker's verdict. ---
    let start = process::get_time();
    while !worker_ok && process::get_time() < start + WAIT_TIMEOUT_TICKS {
        match ipc::try_receive() {
            Ok(Some(m)) => {
                let p = m.payload();
                if p == b"FPU_INIT_OK" {
                    worker_init_ok = true;
                } else if p.starts_with(b"FPU_WORKER_OK") {
                    worker_ok = true;
                    let n = core::cmp::min(p.len(), 64);
                    worker_msg[..n].copy_from_slice(&p[..n]);
                } else if p.starts_with(b"FPU_FAIL:") {
                    process::debug_print(b"FPU_TEST_FAIL: worker reported: ").ok();
                    process::debug_print(p).ok();
                    process::debug_print(b"\n").ok();
                    process::exit(1);
                }
            }
            _ => process::sleep(1),
        }
    }

    if !worker_init_ok {
        fail(b"worker_init_report_missing");
    }
    if !worker_ok {
        fail(b"worker_timeout");
    }

    // --- Mechanism counters: the interleaving must have driven
    // save/restore through the funnel — at least one save and one
    // restore per parent round. ---
    let stats1 = match process::fpu_stats() {
        Ok(s) => s,
        Err(_) => fail(b"info_0x47_unavailable_2"),
    };
    let d_save = stats1.save_count.saturating_sub(stats0.save_count);
    let d_restore = stats1.restore_count.saturating_sub(stats0.restore_count);
    if stats1.areas_allocated < 2 {
        fail(b"areas_allocated_lt_2");
    }
    if d_save < ROUNDS {
        fail(b"save_count_did_not_advance");
    }
    if d_restore < ROUNDS {
        fail(b"restore_count_did_not_advance");
    }
    if stats1.mode != stats0.mode || stats1.area_size != stats0.area_size {
        fail(b"discipline_changed_mid_test");
    }

    // --- Verdict with the evidence on the serial log. ---
    process::debug_print(b"[FPU_TEST] mode=").ok();
    print_u64(stats1.mode);
    process::debug_print(b" area=").ok();
    print_u64(stats1.area_size);
    process::debug_print(b" saves+").ok();
    print_u64(d_save);
    process::debug_print(b" restores+").ok();
    print_u64(d_restore);
    process::debug_print(b" areas=").ok();
    print_u64(stats1.areas_allocated);
    process::debug_print(b"\n").ok();
    process::debug_print(b"[FPU_TEST] worker: ").ok();
    process::debug_print(&worker_msg).ok();
    process::debug_print(b"\n").ok();
    process::debug_print(b"FPU_TEST_PASS\n").ok();
    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[FPU_TEST] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
