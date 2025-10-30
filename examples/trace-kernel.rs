#![no_std]
#![no_main]

use core::panic::PanicInfo;

/// QEMU debug port (port 0xE9 - always available, not UEFI-dependent)
const DEBUGCON: u16 = 0xE9;

/// Entry point - trace execution step by step
#[no_mangle]
pub extern "C" fn _start() -> ! {
    // Step 1: We got here!
    unsafe {
        outb(DEBUGCON, b'A');  // Single byte test
    }

    // Step 2: Try a loop
    unsafe {
        outb(DEBUGCON, b'B');
        outb(DEBUGCON, b'C');
        outb(DEBUGCON, b'\n');
    }

    // Step 3: Disable interrupts explicitly
    unsafe {
        core::arch::asm!("cli");
        outb(DEBUGCON, b'D');
        outb(DEBUGCON, b'E');
        outb(DEBUGCON, b'F');
        outb(DEBUGCON, b'\n');
    }

    // Step 4: Write full message byte by byte
    let msg = b"[KERNEL] Boot successful!\n";
    for &byte in msg {
        unsafe {
            outb(DEBUGCON, byte);
        }
    }

    // Halt
    loop {
        unsafe {
            core::arch::asm!("hlt");
        }
    }
}

#[inline(always)]
unsafe fn outb(port: u16, value: u8) {
    core::arch::asm!(
        "out dx, al",
        in("dx") port,
        in("al") value,
        options(nomem, nostack, preserves_flags)
    );
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    unsafe {
        outb(DEBUGCON, b'P');
        outb(DEBUGCON, b'A');
        outb(DEBUGCON, b'N');
        outb(DEBUGCON, b'I');
        outb(DEBUGCON, b'C');
        outb(DEBUGCON, b'\n');
    }
    loop {
        unsafe {
            core::arch::asm!("hlt");
        }
    }
}
