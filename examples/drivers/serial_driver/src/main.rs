//! User-space serial driver — writes directly to COM1 via I/O port capabilities
//!
//! 1. Requests I/O capability for COM1 ports (0x3F8-0x3FF)
//! 2. Writes "SERIAL_DRIVER_OK\n" to serial port via SYS_IO_OUT
//! 3. Exits

#![no_std]
#![no_main]

use libsynthos::{io, process};

const COM1_DATA: u16 = 0x3F8;
const COM1_LSR: u16 = 0x3FD;

fn serial_write_byte(b: u8) {
    // Wait for transmit buffer empty (bit 5 of LSR)
    loop {
        if let Ok(lsr) = io::port_in_u8(COM1_LSR) {
            if lsr & 0x20 != 0 {
                break;
            }
        }
    }
    io::port_out_u8(COM1_DATA, b).ok();
}

fn serial_write(s: &[u8]) {
    for &b in s {
        serial_write_byte(b);
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[SERIAL-DRV] Starting serial driver\n").ok();

    // Request I/O capability for COM1 (0x3F8-0x3FF)
    match io::request_ports(0x3F8, 0x3FF) {
        Ok(()) => process::debug_print(b"[SERIAL-DRV] Got COM1 ports\n").ok(),
        Err(_) => {
            process::debug_print(b"[SERIAL-DRV] FAIL: request_ports\n").ok();
            process::exit(1);
        }
    };

    // Write directly to serial port via I/O port syscalls
    serial_write(b"SERIAL_DRIVER_OK\n");

    process::debug_print(b"[SERIAL-DRV] Done\n").ok();
    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[SERIAL-DRV] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
