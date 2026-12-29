//! Spawn child — prints SPAWN_OK and exits
//!
//! Loaded into BootInfo but not auto-started. The spawn_test
//! program creates this process dynamically via SYS_SPAWN.

#![no_std]
#![no_main]

use libsynthos::process;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"SPAWN_OK\n").ok();
    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[SPAWN-CHILD] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
