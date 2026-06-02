//! Victim — runs normally alongside the attacker.
//! Should complete successfully even when the attacker is killed.

#![no_std]
#![no_main]

use libsynthos::process;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[VICTIM] Running normally\n").ok();

    // Do some work
    let mut sum: u64 = 0;
    for i in 0..100000u64 {
        sum = sum.wrapping_add(i);
    }

    process::debug_print(b"[VICTIM] Work complete, exiting\n").ok();
    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[VICTIM] PANIC\n").ok();
    process::exit(1);
}
