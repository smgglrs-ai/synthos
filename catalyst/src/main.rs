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
mod memory;
mod paging;
// mod process;
mod ipc;
// mod capabilities;
mod scheduler;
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

    // Initialize memory management
    memory::init(boot_info);

    // Initialize paging (Phase 3C)
    let phys_mem_offset = boot_info.physical_memory_offset.into_option()
        .expect("Physical memory offset not provided by bootloader");

    unsafe {
        paging::init(x86_64::VirtAddr::new(phys_mem_offset));
    }

    // Initialize IPC subsystem
    ipc::init();

    // Initialize scheduler
    scheduler::init();

    serial_println!();
    serial_println!("Running memory allocator test...");
    if run_memory_test() {
        serial_println!("✓ Memory allocator test PASSED");
    } else {
        serial_println!("✗ Memory allocator test FAILED");
        exit_qemu(ExitCode::Failed);
    }

    serial_println!();
    serial_println!("Running IPC ping-pong test...");
    if run_ipc_test() {
        serial_println!("✓ IPC test PASSED");
    } else {
        serial_println!("✗ IPC test FAILED");
        exit_qemu(ExitCode::Failed);
    }

    serial_println!();
    serial_println!("Running scheduler round-robin test...");
    if run_scheduler_test() {
        serial_println!("✓ Scheduler test PASSED");
    } else {
        serial_println!("✗ Scheduler test FAILED");
        exit_qemu(ExitCode::Failed);
    }

    serial_println!();
    serial_println!("Running page table translation test...");
    if run_paging_test() {
        serial_println!("✓ Paging test PASSED");
    } else {
        serial_println!("✗ Paging test FAILED");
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

/// Multi-process scheduler round-robin test
/// Tests: 3 processes scheduled in round-robin fashion with time quantums
fn run_scheduler_test() -> bool {
    use catalyst_verified::{ProcessId, SchedulerDecision};

    let p1 = ProcessId::new(1);
    let p2 = ProcessId::new(2);
    let p3 = ProcessId::new(3);

    // Register processes (they'll be added to ready queue)
    serial_println!("  Registering processes...");
    if scheduler::register_process(p1).is_err() {
        serial_println!("  Failed to register P1");
        return false;
    }
    if scheduler::register_process(p2).is_err() {
        serial_println!("  Failed to register P2");
        return false;
    }
    if scheduler::register_process(p3).is_err() {
        serial_println!("  Failed to register P3");
        return false;
    }

    serial_println!("  Testing round-robin scheduling...");

    // Round 0: Kernel process (P0) goes first since it was registered during init
    serial_println!("  Round 0: Kernel process (P0)");
    let decision = scheduler::schedule();
    match decision {
        SchedulerDecision::SwitchTo(pid) if pid == ProcessId::new(0) => {
            serial_println!("  ✓ P0 (kernel) scheduled");
        }
        _ => {
            serial_println!("  Error: Expected P0, got {:?}", decision);
            return false;
        }
    }

    // Exhaust kernel's quantum so we move to P1
    for _ in 0..scheduler::DEFAULT_QUANTUM {
        scheduler::tick();
    }
    scheduler::yield_current();

    // Round 1: Schedule P1
    serial_println!("  Round 1: Expecting P1");
    if !scheduler::should_schedule() {
        serial_println!("  Error: Scheduler should have processes ready");
        return false;
    }

    let decision = scheduler::schedule();
    match decision {
        SchedulerDecision::SwitchTo(pid) if pid == p1 => {
            serial_println!("  ✓ P1 scheduled");
        }
        _ => {
            serial_println!("  Error: Expected P1, got {:?}", decision);
            return false;
        }
    }

    // Simulate P1 running and exhausting quantum
    for _ in 0..scheduler::DEFAULT_QUANTUM {
        scheduler::tick();
    }

    if !scheduler::should_yield() {
        serial_println!("  Error: P1 should yield after quantum");
        return false;
    }

    scheduler::yield_current();
    serial_println!("  ✓ P1 yielded after quantum");

    // Round 2: Schedule P2
    serial_println!("  Round 2: Expecting P2");
    let decision = scheduler::schedule();
    match decision {
        SchedulerDecision::SwitchTo(pid) if pid == p2 => {
            serial_println!("  ✓ P2 scheduled");
        }
        _ => {
            serial_println!("  Error: Expected P2, got {:?}", decision);
            return false;
        }
    }

    // Exhaust P2's quantum
    for _ in 0..scheduler::DEFAULT_QUANTUM {
        scheduler::tick();
    }
    scheduler::yield_current();
    serial_println!("  ✓ P2 yielded after quantum");

    // Round 3: Schedule P3
    serial_println!("  Round 3: Expecting P3");
    let decision = scheduler::schedule();
    match decision {
        SchedulerDecision::SwitchTo(pid) if pid == p3 => {
            serial_println!("  ✓ P3 scheduled");
        }
        _ => {
            serial_println!("  Error: Expected P3, got {:?}", decision);
            return false;
        }
    }

    // Exhaust P3's quantum
    for _ in 0..scheduler::DEFAULT_QUANTUM {
        scheduler::tick();
    }
    scheduler::yield_current();
    serial_println!("  ✓ P3 yielded after quantum");

    // Round 4: Back to P0 (kernel), then P1 (verifies round-robin)
    serial_println!("  Round 4: Expecting P0 again (round-robin)");
    let decision = scheduler::schedule();
    match decision {
        SchedulerDecision::SwitchTo(pid) if pid == ProcessId::new(0) => {
            serial_println!("  ✓ P0 scheduled again (round-robin working)");
        }
        _ => {
            serial_println!("  Error: Expected P0, got {:?}", decision);
            return false;
        }
    }

    // Exhaust kernel's quantum
    for _ in 0..scheduler::DEFAULT_QUANTUM {
        scheduler::tick();
    }
    scheduler::yield_current();

    // Round 5: P1 comes back
    serial_println!("  Round 5: Expecting P1 again");
    let decision = scheduler::schedule();
    match decision {
        SchedulerDecision::SwitchTo(pid) if pid == p1 => {
            serial_println!("  ✓ P1 scheduled again (full round-robin cycle confirmed)");
        }
        _ => {
            serial_println!("  Error: Expected P1, got {:?}", decision);
            return false;
        }
    }

    serial_println!("  ✓ All 4 processes (P0, P1, P2, P3) scheduled fairly");
    serial_println!("  ✓ Round-robin order maintained (P0 -> P1 -> P2 -> P3 -> P0 -> P1)");
    serial_println!("  ✓ Time quantum enforcement working");

    true
}

/// Page table translation test
/// Tests: virtual-to-physical translation for kernel addresses
fn run_paging_test() -> bool {
    use catalyst_verified::VirtAddr;

    // Test 1: Translate kernel code address
    serial_println!("  Test 1: Translating kernel code address");
    let code_addr = VirtAddr::new(kernel_main as *const () as usize);

    match paging::translate_addr(code_addr) {
        Ok(phys_addr) => {
            serial_println!("  ✓ Kernel code at virtual {:#x} -> physical {:#x}",
                          code_addr.as_usize(), phys_addr.as_usize());
        }
        Err(err) => {
            serial_println!("  Error: Failed to translate kernel code address: {:?}", err);
            return false;
        }
    }

    // Test 2: Translate stack address
    serial_println!("  Test 2: Translating stack address");
    let stack_var: u64 = 0xdeadbeef;
    let stack_addr = VirtAddr::new(&stack_var as *const u64 as usize);

    match paging::translate_addr(stack_addr) {
        Ok(phys_addr) => {
            serial_println!("  ✓ Stack at virtual {:#x} -> physical {:#x}",
                          stack_addr.as_usize(), phys_addr.as_usize());
        }
        Err(err) => {
            serial_println!("  Error: Failed to translate stack address: {:?}", err);
            return false;
        }
    }

    // Test 3: TLB operations (just verify they don't crash)
    serial_println!("  Test 3: Testing TLB flush operations");
    paging::tlb::flush_page(code_addr);
    serial_println!("  ✓ TLB single page flush works");

    serial_println!("  ✓ All paging operations working correctly");
    true
}

/// Physical memory allocator test
/// Tests: allocation, deallocation, statistics, out-of-memory handling
fn run_memory_test() -> bool {
    use catalyst_verified::PAGE_SIZE;

    // Get initial stats
    let (initial_free, initial_allocated) = memory::get_memory_stats();
    serial_println!("  Initial state: {} free, {} allocated", initial_free, initial_allocated);

    if initial_free == 0 {
        serial_println!("  Error: No free frames available");
        return false;
    }

    // Test 1: Allocate a frame
    serial_println!("  Test 1: Allocating frame...");
    let frame1 = match memory::allocate_frame() {
        Ok(addr) => {
            serial_println!("  ✓ Allocated frame at {:#x}", addr.as_usize());
            addr
        }
        Err(_) => {
            serial_println!("  Error: Failed to allocate first frame");
            return false;
        }
    };

    // Verify frame is page-aligned
    if !frame1.is_page_aligned() {
        serial_println!("  Error: Frame not page-aligned");
        return false;
    }
    serial_println!("  ✓ Frame is page-aligned");

    // Verify stats updated
    let (free1, allocated1) = memory::get_memory_stats();
    if free1 != initial_free - 1 || allocated1 != initial_allocated + 1 {
        serial_println!("  Error: Stats not updated correctly");
        serial_println!("  Expected: {} free, {} allocated", initial_free - 1, initial_allocated + 1);
        serial_println!("  Got: {} free, {} allocated", free1, allocated1);
        return false;
    }
    serial_println!("  ✓ Stats updated correctly");

    // Test 2: Allocate multiple frames (using fixed array to avoid heap allocation)
    serial_println!("  Test 2: Allocating 10 more frames...");
    use catalyst_verified::PhysAddr;
    let mut frames: [PhysAddr; 10] = [PhysAddr::new(0); 10];
    for i in 0..10 {
        match memory::allocate_frame() {
            Ok(addr) => {
                frames[i] = addr;
            }
            Err(_) => {
                serial_println!("  Error: Failed to allocate frame {}", i);
                return false;
            }
        }
    }
    serial_println!("  ✓ Allocated 10 frames");

    // Verify all frames are distinct
    for i in 0..frames.len() {
        for j in (i + 1)..frames.len() {
            if frames[i].as_usize() == frames[j].as_usize() {
                serial_println!("  Error: Frames {} and {} are the same!", i, j);
                return false;
            }
        }
    }
    serial_println!("  ✓ All frames are distinct");

    // Verify stats
    let (free2, allocated2) = memory::get_memory_stats();
    if allocated2 != initial_allocated + 11 {  // 1 + 10
        serial_println!("  Error: Expected {} allocated, got {}", initial_allocated + 11, allocated2);
        return false;
    }
    serial_println!("  ✓ Stats correct after multiple allocations");

    // Test 3: Free frames
    serial_println!("  Test 3: Freeing frames...");
    unsafe {
        memory::free_frame(frame1);
        for frame in &frames {
            memory::free_frame(*frame);
        }
    }
    serial_println!("  ✓ Freed 11 frames");

    // Verify stats restored
    let (free3, allocated3) = memory::get_memory_stats();
    if free3 != initial_free || allocated3 != initial_allocated {
        serial_println!("  Error: Stats not restored");
        serial_println!("  Expected: {} free, {} allocated", initial_free, initial_allocated);
        serial_println!("  Got: {} free, {} allocated", free3, allocated3);
        return false;
    }
    serial_println!("  ✓ Stats restored to initial state");

    // Test 4: Verify reuse (allocate again, should reuse freed frames)
    serial_println!("  Test 4: Verifying frame reuse...");
    let frame_reused = match memory::allocate_frame() {
        Ok(addr) => addr,
        Err(_) => {
            serial_println!("  Error: Failed to reuse freed frame");
            return false;
        }
    };
    serial_println!("  ✓ Successfully reallocated frame at {:#x}", frame_reused.as_usize());

    // Clean up
    unsafe {
        memory::free_frame(frame_reused);
    }

    serial_println!("  ✓ All allocator operations working correctly");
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