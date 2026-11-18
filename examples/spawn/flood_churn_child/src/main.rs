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
//! NOTE: the child deliberately does NOT sleep — the sleep/wake
//! resume path loses the process's per_cpu_current entry (pre-existing
//! bug, reproduced identically on the pre-(n) kernel: a process that
//! sleeps and resumes finds current() == None, its exit then skips
//! cleanup and falls through to the panic handler). Immediate exit
//! takes the clean path.

#![no_std]
#![no_main]

use libsynthos::process;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop { core::hint::spin_loop(); }
}
