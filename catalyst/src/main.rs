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

// Bootloader configuration for 0.11
pub static BOOTLOADER_CONFIG: bootloader_api::BootloaderConfig = {
    let mut config = bootloader_api::BootloaderConfig::new_default();
    config.mappings.physical_memory = Some(Mapping::Dynamic);
    config
};

bootloader_api::entry_point!(kernel_main, config = &BOOTLOADER_CONFIG);

// mod boot;  // Temporarily disabled
// mod memory;  // Temporarily disabled
// mod process;
// mod ipc;
// mod capabilities;
// mod scheduler;
// mod interrupts;  // Temporarily disabled
// mod serial;  // Temporarily disabled
// mod getrandom_impl;

/// The kernel's main entry point after bootloader setup
fn kernel_main(_boot_info: &'static mut BootInfo) -> ! {
    // Write to VGA text buffer to show we're running
    unsafe {
        let vga_buffer = 0xb8000 as *mut u16;
        let message = "SynthOS Kernel Running!";
        let mut offset = 0;
        
        for byte in message.bytes() {
            *vga_buffer.add(offset) = byte as u16 | 0x0F00; // White on black
            offset += 1;
        }
    }
    
    // Infinite loop
    loop {}
}

/// Panic handler - in a real kernel this would do more sophisticated error handling
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    // Simple panic - just infinite loop
    loop {}
}

/// Test runner for kernel tests
#[cfg(test)]
fn test_runner(tests: &[&dyn Fn()]) {
    // Simple test runner without println
    for test in tests {
        test();
    }
    exit_qemu(QemuExitCode::Success);
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum QemuExitCode {
    Success = 0x10,
    Failed = 0x11,
}

#[cfg(test)]
pub fn exit_qemu(exit_code: QemuExitCode) {
    use x86_64::instructions::port::Port;

    unsafe {
        let mut port = Port::new(0xf4);
        port.write(exit_code as u32);
    }
}

/// Simple test to verify the kernel can boot
#[test_case]
fn trivial_assertion() {
    assert_eq!(1, 1);
}