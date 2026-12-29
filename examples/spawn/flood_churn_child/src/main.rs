//! Churn child — SYNTHOS-080 slice (n) PT-recycling flood test.
//!
//! Unlike flood_child (which sleeps 60 s to hold its PID slot and PT
//! frames for the CONCURRENT-limit test), the churn child exits
//! IMMEDIATELY: it is scheduled once, exits, and its page-table frames
//! must come back to the pool at PID reuse for the spawn loop to
//! continue. Without recycling the pool is exhausted (leaked per
//! process) after ~315 total spawns; with recycling the loop sustains
//! arbitrary process churn.
//!
//! The child SLEEPS before exiting — the sleep/wake resume path used
//! to lose the process's per_cpu_current entry (SYNTHOS-080 bug (a),
//! fixed via scheduler::idle_wait_for_switch): a process that slept
//! while no other process was Runnable returned to user mode
//! unscheduled, its exit then skipped cleanup and fell through to the
//! panic handler (blank-PID "Process exited" serial lines). The sleep
//! here is the regression test for that fix: every child must wake
//! with its identity intact and exit through the clean path.

#![no_std]
#![no_main]

use libsynthos::process;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    // Sleep first: exercises the block-then-schedule path (and the
    // Idle arm when the parent is momentarily blocked in its own
    // spawn syscall), then the wake-with-identity path.
    process::sleep(2);
    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
