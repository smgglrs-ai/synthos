//! Timer interrupt test — receives timer ticks in user-space
//!
//! 1. Registers for timer IRQ (vector 32)
//! 2. Waits for 3 timer ticks via SYS_IRQ_WAIT
//! 3. Acknowledges each tick
//! 4. Prints INTERRUPT_OK

#![no_std]
#![no_main]

use libsynthos::{irq, process};

const TIMER_VECTOR: u8 = 32;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[TIMER] Starting timer interrupt test\n").ok();

    // Register for timer interrupts
    match irq::register(TIMER_VECTOR) {
        Ok(()) => process::debug_print(b"[TIMER] Registered for timer IRQ\n").ok(),
        Err(_) => {
            process::debug_print(b"[TIMER] FAIL: register\n").ok();
            process::exit(1);
        }
    };

    // Wait for 3 timer ticks
    let mut tick_count: u32 = 0;
    while tick_count < 3 {
        match irq::wait() {
            Ok(vector) => {
                if vector == TIMER_VECTOR {
                    tick_count += 1;
                    irq::ack(TIMER_VECTOR).ok();
                }
            }
            Err(_) => {
                process::debug_print(b"[TIMER] FAIL: wait\n").ok();
                process::exit(1);
            }
        }
    }

    process::debug_print(b"[TIMER] Got 3 timer ticks\n").ok();
    process::debug_print(b"INTERRUPT_OK\n").ok();
    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[TIMER] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
