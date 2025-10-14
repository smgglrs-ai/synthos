#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![feature(abi_x86_interrupt)]
#![test_runner(crate::test_runner)]
#![reexport_test_harness_main = "test_main"]

extern crate alloc;

use alloc::alloc::{GlobalAlloc, Layout};
use core::ptr::null_mut;

/// Simple global allocator that just panics
struct DummyAllocator;

unsafe impl GlobalAlloc for DummyAllocator {
    unsafe fn alloc(&self, _layout: Layout) -> *mut u8 {
        null_mut()
    }

    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {
        // Do nothing
    }
}

#[global_allocator]
static ALLOCATOR: DummyAllocator = DummyAllocator;

// Catalyst - The SynthOS Microkernel
//
// The minimal, formally verified core of SynthOS.
// Responsibilities:
// - Process scheduling and management
// - Memory management
// - Interrupt handling
// - IPC send()/receive() primitives
// - Capability enforcement

use core::panic::PanicInfo;
use bootloader_api::{BootInfo, config::Mapping};
use uart_16550::SerialPort;
use spin::Mutex;

// Serial port for debugging output
static SERIAL: Mutex<Option<SerialPort>> = Mutex::new(None);

// Bootloader configuration for 0.11
pub static BOOTLOADER_CONFIG: bootloader_api::BootloaderConfig = {
    let mut config = bootloader_api::BootloaderConfig::new_default();
    config.mappings.physical_memory = Some(Mapping::Dynamic);
    config
};

bootloader_api::entry_point!(kernel_main, config = &BOOTLOADER_CONFIG);

/// Initialize serial port
fn init_serial() {
    let mut serial_port = unsafe { SerialPort::new(0x3F8) };
    serial_port.init();
    *SERIAL.lock() = Some(serial_port);
}

/// Print to serial port
#[macro_export]
macro_rules! serial_print {
    ($($arg:tt)*) => {
        {
            use core::fmt::Write;
            if let Some(ref mut serial) = *$crate::SERIAL.lock() {
                let _ = write!(serial, $($arg)*);
            }
        }
    };
}

/// Print to serial port with newline
#[macro_export]
macro_rules! serial_println {
    () => ($crate::serial_print!("\n"));
    ($($arg:tt)*) => ($crate::serial_print!("{}\n", format_args!($($arg)*)));
}

// mod boot;  // Temporarily disabled
// mod memory;  // Temporarily disabled
// mod process;
mod ipc;
// mod capabilities;
// mod scheduler;
// mod interrupts;  // Temporarily disabled
// mod serial;  // Temporarily disabled
// mod getrandom_impl;
mod compiler_builtins;

#[cfg(kani)]
mod verification;

/// Exit codes for QEMU
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum ExitCode {
    Success = 0x10,
    Failed = 0x11,
}

/// Exit QEMU using isa-debug-exit device
pub fn exit_qemu(exit_code: ExitCode) -> ! {
    use x86_64::instructions::port::Port;

    serial_println!("Attempting QEMU exit with code {:?}...", exit_code);

    unsafe {
        let mut port = Port::new(0xf4);
        port.write(exit_code as u32);
    }

    serial_println!("Exit port write completed, waiting for QEMU...");

    // If exit fails, halt forever
    loop {
        x86_64::instructions::hlt();
    }
}

/// The kernel's main entry point after bootloader setup
fn kernel_main(boot_info: &'static mut BootInfo) -> ! {
    // Initialize serial port
    init_serial();

    serial_println!("========================================");
    serial_println!("SynthOS Catalyst Microkernel v0.1.0");
    serial_println!("========================================");
    serial_println!();
    serial_println!("Boot complete. Entry point reached.");
    serial_println!("Boot info: {:?}", boot_info as *const _);
    serial_println!();

    // Initialize IPC subsystem
    ipc::init();

    serial_println!("Running IPC ping-pong test...");
    if run_ipc_test() {
        serial_println!("✓ IPC test PASSED");
    } else {
        serial_println!("✗ IPC test FAILED");
        exit_qemu(ExitCode::Failed);
    }

    serial_println!();
    serial_println!("All tests passed. Shutting down...");

    // Clean exit
    exit_qemu(ExitCode::Success);
}

/// Simple IPC ping-pong test
/// Process 1 sends "ping" to Process 2, Process 2 sends "pong" back
fn run_ipc_test() -> bool {
    use catalyst_verified::{ProcessId, Capability, Message};

    let p1 = ProcessId::new(1);
    let p2 = ProcessId::new(2);

    // Register test processes
    if ipc::register_process(p1).is_err() {
        serial_println!("  Failed to register P1");
        return false;
    }
    if ipc::register_process(p2).is_err() {
        serial_println!("  Failed to register P2");
        return false;
    }

    // Create capabilities
    let cap_1to2 = Capability::new(p1, p2);  // P1 can send to P2
    let cap_2to1 = Capability::new(p2, p1);  // P2 can send to P1

    // P1 sends "ping" to P2
    serial_println!("  P1 -> P2: ping");
    let ping = Message::new(p1, p2);
    if ipc::send(ping, &cap_1to2).is_err() {
        serial_println!("  Failed to send ping");
        return false;
    }

    // P2 receives ping
    let received = match ipc::receive(p2) {
        Ok(Some(msg)) => msg,
        Ok(None) => {
            serial_println!("  P2 received nothing");
            return false;
        }
        Err(_) => {
            serial_println!("  P2 receive failed");
            return false;
        }
    };

    if received.from != p1 || received.to != p2 {
        serial_println!("  Message mismatch");
        return false;
    }

    serial_println!("  P2 received ping from P1");

    // P2 sends "pong" back to P1
    serial_println!("  P2 -> P1: pong");
    let pong = Message::new(p2, p1);
    if ipc::send(pong, &cap_2to1).is_err() {
        serial_println!("  Failed to send pong");
        return false;
    }

    // P1 receives pong
    let received = match ipc::receive(p1) {
        Ok(Some(msg)) => msg,
        Ok(None) => {
            serial_println!("  P1 received nothing");
            return false;
        }
        Err(_) => {
            serial_println!("  P1 receive failed");
            return false;
        }
    };

    if received.from != p2 || received.to != p1 {
        serial_println!("  Message mismatch");
        return false;
    }

    serial_println!("  P1 received pong from P2");

    true
}

/// Panic handler - in a real kernel this would do more sophisticated error handling
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_println!();
    serial_println!("KERNEL PANIC!");
    serial_println!("{}", info);

    // Exit with failure code
    exit_qemu(ExitCode::Failed);
}

/// Test runner for kernel tests
#[cfg(test)]
fn test_runner(tests: &[&dyn Fn()]) {
    // Simple test runner without println
    for test in tests {
        test();
    }
    exit_qemu(ExitCode::Success);
}

/// Simple test to verify the kernel can boot
#[test_case]
fn trivial_assertion() {
    assert_eq!(1, 1);
}