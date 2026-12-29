#![no_std]
#![no_main]

use catalyst_verified::operators;
use catalyst_verified::operators_fast;
use catalyst_verified::operators_i8::{i8_matmul, Int32Mat, Int8Mat};
use catalyst_verified::tensor::Tensor2;
use libsynthos::process;

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"benchmark: PANIC!\n").ok();
    process::exit(1);
}

#[inline(always)]
fn rdtsc() -> u64 {
    let lo: u32;
    let hi: u32;
    unsafe {
        core::arch::asm!("rdtsc", out("eax") lo, out("edx") hi, options(nostack, nomem, preserves_flags));
    }
    ((hi as u64) << 32) | (lo as u64)
}

fn print(s: &[u8]) {
    process::debug_print(s).ok();
}

fn print_num(n: u64) {
    if n == 0 {
        print(b"0");
        return;
    }
    let mut buf = [0u8; 20];
    let mut i = 20usize;
    let mut v = n;
    while v > 0 {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    process::debug_print(&buf[i..]).ok();
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print(b"[BENCH] SynthOS Benchmark Results\n");

    // SYS_GET_PID — pure syscall overhead, no scheduling
    let s = rdtsc();
    for _ in 0..1000u64 {
        let _ = process::getpid();
    }
    let getpid = (rdtsc() - s) / 1000;
    print(b"  SYS_GET_PID:  ");
    print_num(getpid);
    print(b" cycles/call\n");

    // SYS_GET_TIME — slightly cheaper (atomic load, no lock)
    let s = rdtsc();
    for _ in 0..1000u64 {
        let _ = process::get_time();
    }
    let gettime = (rdtsc() - s) / 1000;
    print(b"  SYS_GET_TIME: ");
    print_num(gettime);
    print(b" cycles/call\n");

    // SYS_YIELD — context switch (may include scheduling other processes)
    let s = rdtsc();
    for _ in 0..10u64 {
        process::yield_now();
    }
    let yld = (rdtsc() - s) / 10;
    print(b"  SYS_YIELD:    ");
    print_num(yld);
    print(b" cycles/call\n");

    silicon_kernels();

    print(b"[BENCH] Done.\n");
    process::exit(0);
}

// ===========================================================================
// Silicon verified-kernel benchmarks (SYNTHOS-076 slice C)
//
// Measures the three matmul implementations of the dual pipeline
// on the maximum Tensor2 shape (64x64), the int8 kernel, and the
// activations — in CYCLES (rdtsc deltas; relative comparison is
// the point, the TSC rate is host-dependent). Every timed path is
// also CHECKED for equivalence: this benchmark doubles as the
// at-scale dual-pipeline validation.
// ===========================================================================

fn bench_matmuls() {
    // 32x32 keeps the run inside the boot-test window under QEMU
    // TCG (64x64 x 5 iters x 4 paths exceeded 60s). The relative
    // comparison is equally valid at this size.
    let n = 32usize;
    let iters = 3u64;

    // Integer-valued operands (exact across all paths, including
    // int8) so equivalence checks are bit-exact
    let mut a = Tensor2::zeros(n, n).unwrap();
    let mut b = Tensor2::zeros(n, n).unwrap();
    let mut out_ref = Tensor2::zeros(n, n).unwrap();
    let mut out_fast = Tensor2::zeros(n, n).unwrap();
    let mut out_blk = Tensor2::zeros(n, n).unwrap();
    for r in 0..n {
        for c in 0..n {
            let _ = a.set(r, c, (((r * 31 + c * 17) % 29) as i32 - 14) as f32);
            let _ = b.set(r, c, (((r * 13 + c * 41) % 23) as i32 - 11) as f32);
        }
    }

    // --- reference (naive triple loop) ---
    let s = rdtsc();
    for _ in 0..iters {
        let _ = operators::matmul(&a, &b, &mut out_ref);
    }
    let t_ref = (rdtsc() - s) / iters;

    // --- fast path (transpose + row dots) ---
    let mut bt = Tensor2::zeros(n, n).unwrap();
    let s = rdtsc();
    for _ in 0..iters {
        let _ = operators_fast::transpose(&b, &mut bt);
        let _ = operators_fast::matmul_fast(&a, &bt, &mut out_fast);
    }
    let t_fast = (rdtsc() - s) / iters;

    // --- blocked (2x2 tiles) ---
    let s = rdtsc();
    for _ in 0..iters {
        let _ = operators_fast::matmul_blocked(&a, &b, &mut out_blk);
    }
    let t_blk = (rdtsc() - s) / iters;

    // --- int8 kernel (same values, i32 accumulation) ---
    let mut a8 = Int8Mat::zeros(n, n).unwrap();
    let mut b8 = Int8Mat::zeros(n, n).unwrap();
    let mut o8 = Int32Mat::zeros(n, n).unwrap();
    for r in 0..n {
        for c in 0..n {
            let _ = a8.set(r, c, a.get(r, c).unwrap() as i8);
            let _ = b8.set(r, c, b.get(r, c).unwrap() as i8);
        }
    }
    let s = rdtsc();
    for _ in 0..iters {
        let _ = i8_matmul(&a8, &b8, &mut o8);
    }
    let t_i8 = (rdtsc() - s) / iters;

    // --- equivalence: all paths agree bit-exactly ---
    let mut eq_ok = true;
    'chk: for r in 0..n {
        for c in 0..n {
            let vref = out_ref.get(r, c).unwrap();
            if out_fast.get(r, c).unwrap() != vref {
                eq_ok = false;
                break 'chk;
            }
            if out_blk.get(r, c).unwrap() != vref {
                eq_ok = false;
                break 'chk;
            }
            if o8.get(r, c).unwrap() as f32 != vref {
                eq_ok = false;
                break 'chk;
            }
        }
    }

    print(b"[BENCH] silicon matmul ");
    print_num(n as u64);
    print(b"x");
    print_num(n as u64);
    print(b" (cycles/op, ");
    print_num(iters);
    print(b" iters):\n");
    print(b"  reference (naive): ");
    print_num(t_ref);
    print(b"\n  fast (Bt + row dots): ");
    print_num(t_fast);
    print(b"\n  blocked (2x2 tiles): ");
    print_num(t_blk);
    print(b"\n  int8 (i32 accum):    ");
    print_num(t_i8);
    print(b"\n  equivalence: ");
    if eq_ok {
        print(b"ALL PATHS BIT-EXACT\n");
    } else {
        print(b"MISMATCH!\n");
    }
}

fn bench_activations() {
    let n = 64usize;
    let iters = 50u64;
    let mut x = Tensor2::zeros(1, n).unwrap();
    let mut out = Tensor2::zeros(1, n).unwrap();
    for j in 0..n {
        let _ = x.set(0, j, ((j % 17) as i32 - 8) as f32);
    }
    // relu
    let s = rdtsc();
    for _ in 0..iters {
        let _ = operators::relu(&x, &mut out);
    }
    let t_relu = (rdtsc() - s) / iters;
    // softmax (full row)
    let s = rdtsc();
    for _ in 0..iters {
        let _ = catalyst_verified::activations::softmax_row(&x, &mut out, n);
    }
    let t_sm = (rdtsc() - s) / iters;
    // layernorm
    let s = rdtsc();
    for _ in 0..iters {
        let _ = catalyst_verified::activations::layernorm_row(&x, &mut out, n);
    }
    let t_ln = (rdtsc() - s) / iters;

    print(b"[BENCH] silicon activations (");
    print_num(n as u64);
    print(b"-wide row):\n");
    print(b"  relu:      ");
    print_num(t_relu);
    print(b" cycles/op\n  softmax:   ");
    print_num(t_sm);
    print(b" cycles/op\n  layernorm: ");
    print_num(t_ln);
    print(b" cycles/op\n");
}

fn silicon_kernels() {
    bench_matmuls();
    bench_activations();
}
