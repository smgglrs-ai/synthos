//! CPU Loop 2 - CPU-bound stress test
//!
//! Demonstrates preemptive multitasking by:
//! 1. Never yielding voluntarily (no yield_now() calls)
//! 2. Doing pure CPU work until 500000 iterations
//! 3. Printing periodic output to show progress
//! 4. Exiting cleanly via SYS_EXIT
//!
//! Timer must preempt this process to allow others to run.

#![no_std]
#![no_main]

use libsynthos::process;

const MAX_ITERATIONS: u64 = 500_000;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[CPU-LOOP-2] Starting CPU stress test...\n").ok();
    process::debug_print(b"[CPU-LOOP-2] Never yields - timer must preempt!\n").ok();

    let mut counter = 0u64;

    while counter < MAX_ITERATIONS {
        counter = counter.wrapping_add(1);

        if counter % 100000 == 0 {
            process::debug_print(b"[CPU-LOOP-2] Counter: ").ok();
            print_u64(counter);
            process::debug_print(b"\n").ok();
        }
    }

    process::debug_print(b"[CPU-LOOP-2] Done! Exiting.\n").ok();
    process::exit(0);
}

/// Print u64 value (simple decimal)
fn print_u64(mut n: u64) {
    if n == 0 {
        process::debug_print(b"0").ok();
        return;
    }

    let mut buf = [0u8; 20];
    let mut i = 0;
    while n > 0 {
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        i += 1;
    }

    // Reverse and print
    for j in (0..i).rev() {
        process::debug_print(&buf[j..j + 1]).ok();
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[CPU-LOOP-2] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
