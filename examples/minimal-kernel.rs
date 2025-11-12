//! Minimal test kernel for Phase 4D bootloader verification
//!
//! This kernel has NO dependencies on bootloader_api.
//! It just prints to serial and halts.

#![no_std]
#![no_main]

use core::panic::PanicInfo;

/// Serial port (COM1)
const SERIAL_PORT: u16 = 0x3F8;

/// Write byte to serial port
unsafe fn serial_write(byte: u8) {
    core::arch::asm!(
        "out dx, al",
        in("dx") SERIAL_PORT,
        in("al") byte,
    );
}

/// Write string to serial
unsafe fn serial_print(s: &str) {
    for &byte in s.as_bytes() {
        serial_write(byte);
    }
}

/// Kernel entry point (called by bootloader with no arguments)
#[no_mangle]
pub extern "C" fn _start() -> ! {
    unsafe {
        serial_print("\n");
        serial_print("========================================\n");
        serial_print("Minimal Test Kernel v0.1.0\n");
        serial_print("========================================\n");
        serial_print("\n");
        serial_print("SUCCESS: Kernel entry point reached!\n");
        serial_print("Bootloader -> Kernel transition works!\n");
        serial_print("\n");
        serial_print("Phase 4D: Custom UEFI Bootloader COMPLETE\n");
        serial_print("\n");
        serial_print("Halting...\n");
    }

    // Halt forever
    loop {
        unsafe {
            core::arch::asm!("hlt");
        }
    }
}

/// Panic handler
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    unsafe {
        serial_print("\n[PANIC] Kernel panic!\n");
    }
    loop {
        unsafe {
            core::arch::asm!("hlt");
        }
    }
}
