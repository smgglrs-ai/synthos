//! Flood child — stays alive (sleeping) so its PID slot is not recycled.
//!
//! Spawned only by flood_test via spawn_data (the .poly is embedded in
//! the flood_test binary); never loaded from the ESP or auto-started.
//! SYNTHOS-080 slice (a): the process-limit flood test.

#![no_std]
#![no_main]

use libsynthos::process;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    // Sleep 600 ticks (60 s at 10 Hz) — long enough to outlive the
    // flood spawn loop, so every child holds a distinct PID slot.
    process::sleep(600);
    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
