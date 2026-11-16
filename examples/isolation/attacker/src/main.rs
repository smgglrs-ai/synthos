//! Attacker — tests memory isolation.
//! Test 1: Read kernel memory at 0x200000 → should page fault
//! Test 2: Write to own code at 0x1000000 → should page fault (W^X)

#![no_std]
#![no_main]

use libsynthos::process;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[ATTACKER] Test 1: read kernel memory\n").ok();

    let kernel_ptr = 0x200000 as *const u8;
    let value = unsafe { core::ptr::read_volatile(kernel_ptr) };

    // Should never reach here
    process::debug_print(b"[ATTACKER] BUG: read kernel succeeded\n").ok();
    let _ = value;
    process::exit(1);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::exit(1);
}
