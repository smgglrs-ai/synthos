//! FPU/SIMD context gauntlet — SYNTHOS-092 (worker).
//!
//! Spawned only by fpu_test via spawn_data (the .poly is embedded
//! in the parent binary; it lives in this nested directory so the
//! boot-image globs never pick it up and the primer never
//! auto-starts it).
//!
//! Contract (see the parent's doc for the full gauntlet story):
//!
//!   1. INIT CHECK FIRST: before ANY FP write, xmm0..xmm3 must
//!      read as the canonical init state (all zeros). The parent's
//!      magic values are live in the register file at spawn time —
//!      a nonzero read means the fresh process inherited the
//!      spawner's state instead of the architected reset state.
//!   2. Private-value rounds: load child magic into xmm0..xmm3,
//!      then spin (timer preemption) + sleep(1) (block
//!      preemption), checking every round that the private values
//!      survived — with xmm3 EVOLVING (paddd) so a stale restore
//!      cannot pass.
//!   3. Report FPU_INIT_OK / FPU_WORKER_OK (or FPU_FAIL:reason)
//!      to the parent over IPC.

#![no_std]
#![no_main]

use libsynthos::{ipc, process, ProcessId};

/// Rounds — mirrors the parent so both sides interleave the same
/// number of preemption cycles.
const ROUNDS: u64 = 24;

/// Busy-spin iterations per round (timer preemption mid-spin).
const SPIN_ITERS: usize = 120_000;

/// The child's magic tag — distinct from the parent's so a
/// cross-process leak cannot alias.
const CHILD_TAG: u64 = 0xBEEF_0000_0000_0000;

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

/// paddd xmm3, [ones] — each u64 lane gains 0x1_0000_0001.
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

fn report(parent: ProcessId, msg: &[u8]) {
    // Retries: the parent may be mid-round (not in try_receive)
    // when we report — SYS_SEND to a full queue would block
    // forever on a dead parent; sleep-retry keeps it bounded.
    for _ in 0..50 {
        if ipc::send(parent, msg).is_ok() {
            return;
        }
        process::sleep(1);
    }
}

fn spin() {
    let mut acc: u64 = 0;
    for i in 0..SPIN_ITERS {
        acc =
            acc.wrapping_add(unsafe { core::ptr::read_volatile(&i as *const usize as *const u64) });
    }
    if acc == u64::MAX {
        process::debug_print(b"").ok();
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
    // Wait for the parent's kick; its message carries the parent's
    // PID (the reply address).
    let parent = match ipc::receive() {
        Ok(m) => ProcessId::new(m.from),
        Err(_) => {
            process::debug_print(b"FPU_FAIL:worker_receive\n").ok();
            process::exit(1);
        }
    };

    // --- INIT CHECK: the FIRST FP read of a fresh process. ---
    let mut probe = [[0u64; 2]; 4];
    fp_capture(&mut probe);
    let mut init_zero = true;
    for lane in probe.iter() {
        if lane[0] != 0 || lane[1] != 0 {
            init_zero = false;
            break;
        }
    }
    if !init_zero {
        process::debug_print(b"FPU_FAIL:worker_init_nonzero xmm0..3 at entry:\n").ok();
        for lane in probe.iter() {
            print_u64(lane[0]);
            process::debug_print(b" ").ok();
            print_u64(lane[1]);
            process::debug_print(b"\n").ok();
        }
        report(parent, b"FPU_FAIL:worker_init_nonzero");
        process::exit(1);
    }
    report(parent, b"FPU_INIT_OK");

    // --- Load the child's private values. ---
    let initial = [
        [CHILD_TAG, 0],
        [CHILD_TAG, 1],
        [CHILD_TAG, 2],
        [CHILD_TAG, 3],
    ];
    fp_load(&initial);
    let mut expected_lo = CHILD_TAG;
    let mut expected_hi = 3u64;

    for _round in 0..ROUNDS {
        spin();
        process::sleep(1);

        let mut vals = [[0u64; 2]; 4];
        fp_capture(&mut vals);
        if vals[0][0] != CHILD_TAG
            || vals[0][1] != 0
            || vals[1][0] != CHILD_TAG
            || vals[1][1] != 1
            || vals[2][0] != CHILD_TAG
            || vals[2][1] != 2
            || vals[3][0] != expected_lo
            || vals[3][1] != expected_hi
        {
            process::debug_print(b"FPU_FAIL:worker_xmm_corrupted\n").ok();
            report(parent, b"FPU_FAIL:worker_xmm_corrupted");
            process::exit(1);
        }
        fp_evolve();
        expected_lo = expected_lo.wrapping_add(0x1_0000_0001);
        expected_hi = expected_hi.wrapping_add(0x1_0000_0001);
    }

    process::debug_print(b"[FPU_WORKER] rounds ok, private state intact\n").ok();
    report(parent, b"FPU_WORKER_OK rounds=24 evolving_lane_intact");
    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[FPU_WORKER] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
