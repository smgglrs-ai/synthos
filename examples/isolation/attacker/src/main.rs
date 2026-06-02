//! Attacker — attempts to read kernel memory.
//! Should be killed by page fault handler, proving isolation works.

#![no_std]
#![no_main]

use libsynthos::process;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[ATTACKER] Starting isolation test\n").ok();
    process::debug_print(b"[ATTACKER] Attempting to read kernel memory at 0x200000...\n").ok();

    // Try to read kernel code at 0x200000 — should page fault
    let kernel_ptr = 0x200000 as *const u64;
    let value = unsafe { core::ptr::read_volatile(kernel_ptr) };

    // If we reach here, isolation is BROKEN
    process::debug_print(b"[ATTACKER] BUG: Read kernel memory without fault!\n").ok();
    let _ = value;
    process::exit(1);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[ATTACKER] PANIC\n").ok();
    process::exit(1);
}
