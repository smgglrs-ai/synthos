//! Victim — runs normally alongside the attacker.
//! Tests that it can read its own memory but the attacker's
//! faults don't affect it.

#![no_std]
#![no_main]

use libsynthos::process;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[VICTIM] Running\n").ok();

    // Read own code at 0x1000000 — should succeed
    let own_code = 0x1000000 as *const u8;
    let byte = unsafe { core::ptr::read_volatile(own_code) };
    if byte != 0 {
        process::debug_print(b"[VICTIM] Read own code OK\n").ok();
    }

    process::debug_print(b"[VICTIM] Done\n").ok();
    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::exit(1);
}
