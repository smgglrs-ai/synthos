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
use uart_16550::SerialPort;
use core::cell::UnsafeCell;

// Sync wrapper for UnsafeCell (safe in single-threaded early boot)
struct SyncUnsafeCell<T>(UnsafeCell<T>);
unsafe impl<T> Sync for SyncUnsafeCell<T> {}

impl<T> SyncUnsafeCell<T> {
    const fn new(value: T) -> Self {
        SyncUnsafeCell(UnsafeCell::new(value))
    }

    fn get(&self) -> *mut T {
        self.0.get()
    }
}

// Serial port for debugging output
// FIXME: Using UnsafeCell instead of Mutex because spinlock hangs after UEFI exit
// This is safe in early boot (single-threaded, no interrupts) but needs proper locking later
static SERIAL: SyncUnsafeCell<Option<SerialPort>> = SyncUnsafeCell::new(None);

/// Initialize serial port
/// Note: uart_16550 crate doesn't work after UEFI exit_boot_services
/// We use direct port I/O via serial_write_byte() instead, so this is a no-op.
fn init_serial() {
    // NO-OP: Serial port is already initialized by UEFI
    // We use serial_write_byte() for direct I/O, not the uart_16550 crate
}

/// Direct serial port output using port I/O
/// (uart_16550 crate doesn't work after UEFI exit_boot_services)
#[inline(never)]
fn serial_write_byte(b: u8) {
    unsafe {
        // Simple version: just write directly without waiting
        // (Serial port should be fast enough from UEFI initialization)
        core::arch::asm!(
            "out dx, al",
            in("dx") 0x3F8u16,  // Data port
            in("al") b,
            options(nomem, nostack)
        );
    }
}

/// Stack-based serial writer that uses direct port I/O
pub struct SerialWriter;

impl core::fmt::Write for SerialWriter {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for b in s.bytes() {
            serial_write_byte(b);
            // Convert \n to \r\n for proper terminal display
            if b == b'\n' {
                serial_write_byte(b'\r');
            }
        }
        Ok(())
    }
}

/// Print to serial port (works after UEFI exit)
#[macro_export]
macro_rules! serial_print {
    ($($arg:tt)*) => {{
        use core::fmt::Write;
        let mut writer = $crate::SerialWriter;
        let _ = write!(writer, $($arg)*);
    }};
}

/// Print to serial port with newline (works after UEFI exit)
#[macro_export]
macro_rules! serial_println {
    () => ($crate::serial_print!("\n"));
    ($($arg:tt)*) => ($crate::serial_print!("{}\n", format_args!($($arg)*)));
}

mod boot;  // Custom bootloader handoff
pub mod kprint;  // Simple kernel print (no formatting)
mod memory;
mod paging;
// mod process;
mod ipc;
// mod capabilities;
mod scheduler;
mod loader;
// mod syscall;  // Temporarily disabled - fixing compilation errors
mod interrupts;  // Re-enabled for Phase 4D - kernel needs own IDT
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

/// Kernel entry point called by UEFI bootloader
///
/// UEFI uses Microsoft x64 calling convention (first arg in RCX),
/// but we need to convert to System V (first arg in RDI) for Rust code.
#[unsafe(naked)]
#[no_mangle]
pub extern "C" fn _start() -> ! {
    core::arch::naked_asm!(
        // DEBUG: Write markers to serial port to trace execution
        "mov dx, 0x3F8",
        "mov al, 0x42",     // 'B' - Reached _start
        "out dx, al",

        "mov al, 0x4F",     // 'O' - About to move RCX to RDI
        "out dx, al",

        // UEFI bootloader passes BootInfo pointer in RCX
        // Move it to RDI for System V calling convention
        "mov rdi, rcx",

        "mov al, 0x4F",     // 'O' - Moved RCX to RDI
        "out dx, al",

        "mov al, 0x54",     // 'T' - About to jump to rust_entry
        "out dx, al",

        // Jump to Rust entry point
        "jmp {rust_entry}",
        rust_entry = sym rust_entry,
    )
}

/// Global BootInfo pointer for subsystems that need it
static mut BOOT_INFO: *const boot::BootInfo = core::ptr::null();

/// Rust entry point with BootInfo in RDI (System V convention)
unsafe extern "C" fn rust_entry(boot_info_ptr: u64) -> ! {
    // DEBUG: Immediate serial output to prove we reached Rust code
    serial_write_byte(b'R');  // 'R' for Rust entry

    serial_write_byte(b'1');  // About to write BOOT_INFO

    // Convert pointer to reference and store globally
    BOOT_INFO = boot_info_ptr as *const boot::BootInfo;

    serial_write_byte(b'2');  // BOOT_INFO written, about to deref

    let boot_info = &*BOOT_INFO;

    serial_write_byte(b'3');  // About to call kernel_main

    kernel_main(boot_info)
}

/// Simple helper to output a string literal byte-by-byte
fn print_str(s: &str) {
    for b in s.bytes() {
        serial_write_byte(b);
    }
}

/// The kernel's main entry point after bootloader setup
fn kernel_main(boot_info: &'static boot::BootInfo) -> ! {
    // DEBUG: First instruction in kernel_main
    serial_write_byte(b'M');  // 'M' for Main

    // Initialize serial port (for uart_16550, though we use direct I/O after UEFI exit)
    init_serial();

    serial_write_byte(b'S');  // 'S' for Serial initialized

    // Initialize interrupt handling (replaces UEFI's IDT with kernel's)
    // CRITICAL: Must happen early, before any code that might fault
    print_str("Initializing interrupt handlers...\n\r");
    interrupts::init();
    print_str("Interrupt handlers initialized\n\r");

    // Print boot banner using direct byte output (avoiding Write trait for early boot)
    print_str("SynthOS Catalyst Microkernel v0.1.0\n\r");
    print_str("========================================\n\r");
    print_str("\n\r");
    print_str("Boot complete. Entry point reached.\n\r");
    print_str("\n\r");

    // Initialize memory management
    memory::init(boot_info);

    // Initialize paging (Phase 3C)
    let phys_mem_offset = match boot_info.physical_memory_offset {
        Some(offset) => offset,
        None => {
            print_str("ERROR: No physical memory offset from bootloader\n\r");
            loop {}
        }
    };

    print_str("Initializing paging...\n\r");
    unsafe {
        paging::init(x86_64::VirtAddr::new(phys_mem_offset));
    }
    print_str("Paging initialized\n\r");

    // Initialize IPC subsystem
    ipc::init();

    // Initialize scheduler
    scheduler::init();

    // TODO: Initialize syscall interface (Phase 5) - temporarily disabled for testing
    // syscall::init(kernel_stack);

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
    serial_println!("Running capability-based paging test...");
    if run_capability_paging_test() {
        serial_println!("✓ Capability paging test PASSED");
    } else {
        serial_println!("✗ Capability paging test FAILED");
        exit_qemu(ExitCode::Failed);
    }

    serial_println!();
    serial_println!("Running shared memory IPC test...");
    if run_shared_memory_test() {
        serial_println!("✓ Shared memory IPC test PASSED");
    } else {
        serial_println!("✗ Shared memory IPC test FAILED");
        exit_qemu(ExitCode::Failed);
    }

    serial_println!();
    serial_println!("Running Polymer binary loader test...");
    if run_polymer_loader_test() {
        serial_println!("✓ Polymer loader test PASSED");
    } else {
        serial_println!("✗ Polymer loader test FAILED");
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

/// Capability-based paging test
/// Tests: map/unmap with capability checks, permission enforcement, security violations
fn run_capability_paging_test() -> bool {
    use catalyst_verified::{ProcessId, MemoryCapability, MemoryRegion, Permissions, PhysAddr, VirtAddr, PAGE_SIZE};
    use x86_64::structures::paging::{Page, PhysFrame, PageTableFlags, Size4KiB};
    use x86_64::{PhysAddr as X86PhysAddr, VirtAddr as X86VirtAddr};

    // Test 1: Map page with valid capability
    serial_println!("  Test 1: Mapping page with valid capability");

    // Allocate a physical frame
    let frame_addr = match memory::allocate_frame() {
        Ok(addr) => addr,
        Err(_) => {
            serial_println!("  Error: Failed to allocate frame");
            return false;
        }
    };

    // Create a capability covering this frame
    let region = MemoryRegion::new(
        frame_addr,
        PAGE_SIZE,
        Permissions::READ_WRITE,
    );
    let process = ProcessId::new(1);
    let capability = MemoryCapability::new(
        region,
        process,
        Permissions::READ_WRITE,
        1234, // capability ID
    );

    // Choose a virtual address to map to (must be in unmapped 4KB page range)
    // Kernel uses ~0x200000-0x220000, so use 0x230000 (2MB + 192KB)
    let virt_addr = VirtAddr::new(0x230000);
    let page = Page::<Size4KiB>::containing_address(X86VirtAddr::new(virt_addr.as_usize() as u64));
    let frame = PhysFrame::<Size4KiB>::containing_address(X86PhysAddr::new(frame_addr.as_usize() as u64));

    // Map with capability - should succeed
    // NOTE: Must include NO_EXECUTE since capability doesn't grant EXECUTE permission
    let mut allocator = paging::CatalystFrameAllocator;
    let map_result = unsafe {
        paging::map_page_with_capability(
            page,
            frame,
            PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE,
            &mut allocator,
            &capability,
            process,
        )
    };

    match map_result {
        Ok(_) => {
            serial_println!("  ✓ Mapped page with capability successfully");
        }
        Err(err) => {
            serial_println!("  Error: Failed to map with capability: {:?}", err);
            return false;
        }
    }

    // Verify translation works
    match paging::translate_addr(virt_addr) {
        Ok(phys) => {
            if phys.as_usize() != frame_addr.as_usize() {
                serial_println!("  Error: Translation mismatch. Expected {:#x}, got {:#x}",
                              frame_addr.as_usize(), phys.as_usize());
                return false;
            }
            serial_println!("  ✓ Translation verified: {:#x} -> {:#x}",
                          virt_addr.as_usize(), phys.as_usize());
        }
        Err(err) => {
            serial_println!("  Error: Translation failed: {:?}", err);
            return false;
        }
    }

    // Test 2: Attempt to map with insufficient permissions
    {
    serial_println!("  Test 2: Rejecting map with insufficient permissions");
    serial_write_byte(b'A');  // Debug: before allocate_frame

    let frame_addr2 = match memory::allocate_frame() {
        Ok(addr) => {
            serial_write_byte(b'B');  // Debug: after allocate_frame
            addr
        },
        Err(_) => {
            serial_println!("  Error: Failed to allocate second frame");
            return false;
        }
    };

    serial_write_byte(b'C');  // Debug: before MemoryRegion::new
    // Create capability with only READ permission
    let region2 = MemoryRegion::new(frame_addr2, PAGE_SIZE, Permissions::READ);
    serial_write_byte(b'D');  // Debug: after MemoryRegion::new
    let read_only_cap = MemoryCapability::new(region2, process, Permissions::READ, 5678);
    serial_write_byte(b'E');  // Debug: after MemoryCapability::new

    let virt_addr2 = VirtAddr::new(0x231000);
    serial_write_byte(b'F');  // Debug: after VirtAddr::new
    let page2 = Page::<Size4KiB>::containing_address(X86VirtAddr::new(virt_addr2.as_usize() as u64));
    serial_write_byte(b'G');  // Debug: after Page::containing_address
    let frame2 = PhysFrame::<Size4KiB>::containing_address(X86PhysAddr::new(frame_addr2.as_usize() as u64));
    serial_write_byte(b'H');  // Debug: after PhysFrame::containing_address

    // Try to map with WRITABLE flag but only have READ permission - should fail
    let bad_map_result = unsafe {
        paging::map_page_with_capability(
            page2,
            frame2,
            PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE,
            &mut allocator,
            &read_only_cap,
            process,
        )
    };

    match bad_map_result {
        Err(paging::PagingError::InsufficientPermissions) => {
            serial_println!("  ✓ Correctly rejected mapping with insufficient permissions");
        }
        Ok(_) => {
            serial_println!("  Error: Should have rejected map with insufficient permissions!");
            return false;
        }
        Err(err) => {
            serial_println!("  Error: Wrong error type: {:?}", err);
            return false;
        }
    }

    // Test 3: Attempt to map with wrong process
    serial_println!("  Test 3: Rejecting map from non-owner process");

    let wrong_process = ProcessId::new(999);
    let wrong_owner_result = unsafe {
        paging::map_page_with_capability(
            page2,
            frame2,
            PageTableFlags::PRESENT,
            &mut allocator,
            &read_only_cap,  // Owned by process 1, not 999
            wrong_process,
        )
    };

    match wrong_owner_result {
        Err(paging::PagingError::InsufficientPermissions) => {
            serial_println!("  ✓ Correctly rejected mapping from non-owner process");
        }
        Ok(_) => {
            serial_println!("  Error: Should have rejected map from non-owner!");
            return false;
        }
        Err(err) => {
            serial_println!("  Error: Wrong error type: {:?}", err);
            return false;
        }
    }

    // Test 4: Attempt to map frame not covered by capability
    serial_println!("  Test 4: Rejecting map to frame not covered by capability");

    let frame_addr3 = match memory::allocate_frame() {
        Ok(addr) => addr,
        Err(_) => {
            serial_println!("  Error: Failed to allocate third frame");
            return false;
        }
    };

    // Try to use read_only_cap (covers frame_addr2) with frame_addr3 - should fail
    let frame3 = PhysFrame::<Size4KiB>::containing_address(X86PhysAddr::new(frame_addr3.as_usize() as u64));
    let virt_addr3 = VirtAddr::new(0x5000_0000_2000);
    let page3 = Page::<Size4KiB>::containing_address(X86VirtAddr::new(virt_addr3.as_usize() as u64));

    let no_coverage_result = unsafe {
        paging::map_page_with_capability(
            page3,
            frame3,
            PageTableFlags::PRESENT,
            &mut allocator,
            &read_only_cap,  // Covers frame_addr2, not frame_addr3
            process,
        )
    };

    match no_coverage_result {
        Err(paging::PagingError::NoCapability) => {
            serial_println!("  ✓ Correctly rejected mapping to uncovered frame");
        }
        Ok(_) => {
            serial_println!("  Error: Should have rejected map to uncovered frame!");
            return false;
        }
        Err(err) => {
            serial_println!("  Error: Wrong error type: {:?}", err);
            return false;
        }
    }

    // Test 5: Unmap with capability
    serial_println!("  Test 5: Unmapping page with capability");

    let unmap_result = unsafe {
        paging::unmap_page_with_capability(page, &capability, process)
    };

    match unmap_result {
        Ok(_) => {
            serial_println!("  ✓ Unmapped page with capability successfully");
        }
        Err(err) => {
            serial_println!("  Error: Failed to unmap with capability: {:?}", err);
            return false;
        }
    }

    // Verify page is now unmapped
    match paging::translate_addr(virt_addr) {
        Err(paging::PagingError::TranslateFailed) => {
            serial_println!("  ✓ Verified page is unmapped (translation fails)");
        }
        Ok(phys) => {
            serial_println!("  Error: Page should be unmapped but still translates to {:#x}", phys.as_usize());
            return false;
        }
        Err(err) => {
            serial_println!("  Error: Wrong error type: {:?}", err);
            return false;
        }
    }

    // Test 6: Attempt to unmap without WRITE permission
    serial_println!("  Test 6: Rejecting unmap without WRITE permission");

    // First, map with read-only capability (we can map READ, just not WRITE)
    let frame4_addr = match memory::allocate_frame() {
        Ok(addr) => addr,
        Err(_) => {
            serial_println!("  Error: Failed to allocate fourth frame");
            return false;
        }
    };

    let region4 = MemoryRegion::new(frame4_addr, PAGE_SIZE, Permissions::READ);
    let read_cap = MemoryCapability::new(region4, process, Permissions::READ, 9999);

    let virt_addr4 = VirtAddr::new(0x5000_0000_3000);
    let page4 = Page::<Size4KiB>::containing_address(X86VirtAddr::new(virt_addr4.as_usize() as u64));
    let frame4 = PhysFrame::<Size4KiB>::containing_address(X86PhysAddr::new(frame4_addr.as_usize() as u64));

    // Map with READ permission only (no WRITABLE flag)
    unsafe {
        paging::map_page_with_capability(
            page4,
            frame4,
            PageTableFlags::PRESENT | PageTableFlags::NO_EXECUTE,
            &mut allocator,
            &read_cap,
            process,
        ).expect("Should be able to map with READ permission");
    }

    // Now try to unmap with read-only capability - should fail (need WRITE for destructive ops)
    let bad_unmap_result = unsafe {
        paging::unmap_page_with_capability(page4, &read_cap, process)
    };

    match bad_unmap_result {
        Err(paging::PagingError::InsufficientPermissions) => {
            serial_println!("  ✓ Correctly rejected unmap without WRITE permission");
        }
        Ok(_) => {
            serial_println!("  Error: Should have rejected unmap without WRITE permission!");
            return false;
        }
        Err(err) => {
            serial_println!("  Error: Wrong error type: {:?}", err);
            return false;
        }
    }

    // Clean up: unmap page4 with proper capability (need WRITE)
    let write_cap = MemoryCapability::new(region4, process, Permissions::READ_WRITE, 9999);
    unsafe {
        paging::unmap_page_with_capability(page4, &write_cap, process)
            .expect("Should be able to unmap with WRITE permission");
    }

    // Free allocated frames
    unsafe {
        memory::free_frame(frame_addr);
        memory::free_frame(frame_addr2);
        memory::free_frame(frame_addr3);
        memory::free_frame(frame4_addr);
    }

    serial_println!("  ✓ All capability-based paging security checks passed");
    true
    } // End of #[allow(unreachable_code)] block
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

/// Shared memory IPC test
/// Tests: memory sharing via capabilities, zero-copy data transfer, permission enforcement
fn run_shared_memory_test() -> bool {
    use catalyst_verified::{ProcessId, VirtAddr, Permissions};
    use x86_64::structures::paging::{Page, PhysFrame, PageTableFlags, Size4KiB};
    use x86_64::{PhysAddr as X86PhysAddr, VirtAddr as X86VirtAddr};

    // Test 1: Share memory from P1 to P2
    serial_println!("  Test 1: Sharing memory from P1 to P2");

    let p1 = ProcessId::new(10);
    let p2 = ProcessId::new(11);

    // Register processes
    if ipc::register_process(p1).is_err() {
        serial_println!("  Error: Failed to register P1");
        return false;
    }
    if ipc::register_process(p2).is_err() {
        serial_println!("  Error: Failed to register P2");
        return false;
    }

    // Share memory: P1 gets READ_WRITE, P2 gets READ-only
    let (p1_cap_idx, p2_cap_idx, shared_frame_addr) = match ipc::share_memory(p1, p2) {
        Ok(result) => result,
        Err(err) => {
            serial_println!("  Error: Failed to share memory: {:?}", err);
            return false;
        }
    };

    serial_println!("  ✓ Shared memory allocated at {:#x}", shared_frame_addr.as_usize());
    serial_println!("  ✓ P1 capability index: {}, P2 capability index: {}", p1_cap_idx, p2_cap_idx);

    // Test 2: P1 retrieves capability and maps shared memory
    serial_println!("  Test 2: P1 mapping shared memory with WRITE access");

    let p1_cap = match ipc::get_capability(p1, p1_cap_idx) {
        Ok(cap) => cap,
        Err(err) => {
            serial_println!("  Error: P1 failed to get capability: {:?}", err);
            return false;
        }
    };

    // Verify P1 has READ_WRITE permissions
    if !p1_cap.allows_operation(p1, Permissions::READ_WRITE) {
        serial_println!("  Error: P1 capability doesn't have READ_WRITE permissions");
        return false;
    }
    serial_println!("  ✓ P1 capability has READ_WRITE permissions");

    // Map shared memory for P1 (virtual address 16MB - within PML4[0] range)
    let p1_virt_addr = VirtAddr::new(0x1000_0000);
    let p1_page = Page::<Size4KiB>::containing_address(X86VirtAddr::new(p1_virt_addr.as_usize() as u64));
    let shared_frame = PhysFrame::<Size4KiB>::containing_address(X86PhysAddr::new(shared_frame_addr.as_usize() as u64));

    let mut allocator = paging::CatalystFrameAllocator;
    unsafe {
        if let Err(err) = paging::map_page_with_capability(
            p1_page,
            shared_frame,
            PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE,
            &mut allocator,
            &p1_cap,
            p1,
        ) {
            serial_println!("  Error: P1 failed to map shared memory: {:?}", err);
            return false;
        }
    }
    serial_println!("  ✓ P1 mapped shared memory at virtual {:#x}", p1_virt_addr.as_usize());

    // Test 3: P1 writes data to shared memory
    serial_println!("  Test 3: P1 writing test data to shared memory");

    const TEST_DATA: u64 = 0xDEADBEEF_CAFEBABE;
    unsafe {
        let ptr = p1_virt_addr.as_usize() as *mut u64;
        core::ptr::write_volatile(ptr, TEST_DATA);
    }
    serial_println!("  ✓ P1 wrote data: {:#x}", TEST_DATA);

    // Test 4: P2 retrieves capability and maps shared memory (read-only)
    serial_println!("  Test 4: P2 mapping shared memory with READ-only access");

    let p2_cap = match ipc::get_capability(p2, p2_cap_idx) {
        Ok(cap) => cap,
        Err(err) => {
            serial_println!("  Error: P2 failed to get capability: {:?}", err);
            return false;
        }
    };

    // Verify P2 has READ permission but NOT WRITE
    if !p2_cap.allows_operation(p2, Permissions::READ) {
        serial_println!("  Error: P2 capability doesn't have READ permission");
        return false;
    }
    if p2_cap.allows_operation(p2, Permissions::WRITE) {
        serial_println!("  Error: P2 capability should NOT have WRITE permission");
        return false;
    }
    serial_println!("  ✓ P2 capability has READ-only permissions");

    // Map shared memory for P2 (virtual address 32MB - within PML4[0] range, read-only)
    let p2_virt_addr = VirtAddr::new(0x2000_0000);
    let p2_page = Page::<Size4KiB>::containing_address(X86VirtAddr::new(p2_virt_addr.as_usize() as u64));

    unsafe {
        if let Err(err) = paging::map_page_with_capability(
            p2_page,
            shared_frame,
            PageTableFlags::PRESENT | PageTableFlags::NO_EXECUTE, // No WRITABLE flag
            &mut allocator,
            &p2_cap,
            p2,
        ) {
            serial_println!("  Error: P2 failed to map shared memory: {:?}", err);
            return false;
        }
    }
    serial_println!("  ✓ P2 mapped shared memory at virtual {:#x} (read-only)", p2_virt_addr.as_usize());

    // Test 5: P2 reads data from shared memory
    serial_println!("  Test 5: P2 reading shared data");

    let read_data = unsafe {
        let ptr = p2_virt_addr.as_usize() as *const u64;
        core::ptr::read_volatile(ptr)
    };

    if read_data != TEST_DATA {
        serial_println!("  Error: P2 read incorrect data: {:#x}, expected {:#x}", read_data, TEST_DATA);
        return false;
    }
    serial_println!("  ✓ P2 successfully read data: {:#x}", read_data);

    // Test 6: Verify P2 cannot write (page table should enforce read-only)
    serial_println!("  Test 6: Verifying P2 cannot write to shared memory");
    // Note: We can't actually test this without taking a page fault,
    // but we've verified the capability check prevents mapping with WRITE flag
    serial_println!("  ✓ P2 mapping enforced read-only (no WRITABLE page flag)");

    // Cleanup
    // Note: Only P1 can unmap both pages since it has WRITE permission.
    // P2 has read-only capability and cannot modify page tables.
    unsafe {
        paging::unmap_page_with_capability(p1_page, &p1_cap, p1)
            .expect("Failed to unmap P1 page");
        // P1 unmaps P2's page using P1's capability (owner with WRITE permission)
        paging::unmap_page_with_capability(p2_page, &p1_cap, p1)
            .expect("Failed to unmap P2 page");
        memory::free_frame(shared_frame_addr);
    }

    serial_println!("  ✓ All shared memory operations successful");
    serial_println!("  ✓ Zero-copy data transfer verified");
    serial_println!("  ✓ Capability-based permission enforcement verified");
    true
}

/// Test Polymer binary loader
fn run_polymer_loader_test() -> bool {
    use catalyst_verified::ProcessId;

    serial_println!("Running Polymer loader test...");

    // Embed the hello.poly binary
    const HELLO_POLY: &[u8] = include_bytes!("../../examples/hello.poly");

    serial_println!("  Test 1: Parsing Polymer binary");
    serial_println!("  Binary size: {} bytes", HELLO_POLY.len());

    // Parse the binary
    let parsed = match loader::ParsedBinary::parse(HELLO_POLY) {
        Ok(binary) => {
            serial_println!("  ✓ Binary parsed successfully");
            serial_println!("    Sections: {}", binary.section_count());
            let (entry_section, entry_offset) = binary.entry_point();
            serial_println!("    Entry: section {}, offset {:#x}", entry_section, entry_offset);
            binary
        }
        Err(e) => {
            serial_println!("  ✗ Parse failed: {:?}", e);
            return false;
        }
    };

    serial_println!("  Test 2: Loading binary into memory");

    let test_pid = ProcessId::new(100);
    match loader::load_binary(HELLO_POLY, test_pid) {
        Ok(entry_addr) => {
            serial_println!("  ✓ Binary loaded successfully");
            serial_println!("    Entry point: {:#x}", entry_addr.as_usize());
        }
        Err(e) => {
            serial_println!("  ✗ Load failed: {:?}", e);
            return false;
        }
    }

    serial_println!("  ✓ Polymer loader test passed");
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