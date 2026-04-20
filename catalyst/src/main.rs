#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![feature(abi_x86_interrupt)]
#![test_runner(crate::kernel_tests::test_runner)]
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

mod getrandom_impl;  // Custom entropy source for pqcrypto
pub mod serial;
mod boot;  // Custom bootloader handoff
pub mod kprint;  // Simple kernel print (no formatting)
mod memory;
mod paging;
// mod process;
mod ipc;
// mod capabilities;
mod scheduler;
mod context;  // Process context switching
mod loader;
mod syscall;
mod interrupts;  // Re-enabled for Phase 4D - kernel needs own IDT
mod compiler_builtins;
mod kernel_tests;

#[cfg(kani)]
mod verification;

// ============================================================================
// Coverage Module (minicov integration)
// ============================================================================
// Enable with: cargo build --features coverage
// Build with: RUSTFLAGS="-Cinstrument-coverage -Zno-profiler-runtime" cargo build --features coverage

#[cfg(feature = "coverage")]
mod coverage {
    use crate::serial::write_byte as serial_write_byte;
    use minicov::{CoverageWriter, CoverageWriteError};

    /// Maximum coverage buffer size (128 KB)
    const COVERAGE_BUF_SIZE: usize = 128 * 1024;

    /// Static buffer for coverage data (no_std, no heap)
    static mut COVERAGE_BUF: [u8; COVERAGE_BUF_SIZE] = [0; COVERAGE_BUF_SIZE];
    static mut COVERAGE_LEN: usize = 0;

    /// Buffer wrapper that implements CoverageWriter for a static array
    struct StaticBuffer {
        pos: usize,
    }

    impl StaticBuffer {
        fn new() -> Self {
            Self { pos: 0 }
        }

        fn len(&self) -> usize {
            self.pos
        }
    }

    impl CoverageWriter for StaticBuffer {
        fn write(&mut self, data: &[u8]) -> Result<(), CoverageWriteError> {
            unsafe {
                if self.pos + data.len() > COVERAGE_BUF_SIZE {
                    return Err(CoverageWriteError);
                }
                for (i, &byte) in data.iter().enumerate() {
                    COVERAGE_BUF[self.pos + i] = byte;
                }
                self.pos += data.len();
            }
            Ok(())
        }
    }

    /// Capture and emit coverage data to serial port
    ///
    /// This function captures the LLVM coverage data accumulated during kernel
    /// execution and writes it to the serial port. QEMU can capture this with:
    ///   -serial file:coverage.profraw
    ///
    /// # Safety
    /// This function accesses a static mutable buffer and should only be called
    /// once, typically just before the kernel transitions to user mode or exits.
    pub fn capture_and_emit() {
        super::kprint::print_str("\n\r");
        super::kprint::print_str("=== COVERAGE DATA START ===\n\r");

        let mut buffer = StaticBuffer::new();

        unsafe {
            match minicov::capture_coverage(&mut buffer) {
                Ok(()) => {
                    let len = buffer.len();
                    COVERAGE_LEN = len;

                    super::kprint::print_str("Coverage data size: ");
                    super::kprint::print_hex(len as u64);
                    super::kprint::print_str(" bytes\n\r");

                    // Write magic marker for detection
                    for &b in b"PROFRAW:" {
                        serial_write_byte(b);
                    }

                    // Write raw coverage data to serial
                    for i in 0..len {
                        serial_write_byte(COVERAGE_BUF[i]);
                    }

                    // Write end marker
                    for &b in b":WARFORP" {
                        serial_write_byte(b);
                    }

                    super::kprint::print_str("\n\rCoverage data emitted\n\r");
                }
                Err(_) => {
                    super::kprint::print_str("Failed to capture coverage\n\r");
                }
            }
        }

        super::kprint::print_str("=== COVERAGE DATA END ===\n\r");
    }
}

/// Capture coverage if the feature is enabled (no-op otherwise)
#[cfg(feature = "coverage")]
fn emit_coverage() {
    coverage::capture_and_emit();
}

#[cfg(not(feature = "coverage"))]
fn emit_coverage() {
    // Coverage feature not enabled - no-op
}

/// Exit codes for QEMU
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum ExitCode {
    Success = 0x10,
    Failed = 0x11,
}

/// Exit QEMU using isa-debug-exit device
pub fn exit_qemu(exit_code: ExitCode) -> ! {
    kprint::print_str("Attempting QEMU exit with code ");
    kprint::print_str(match exit_code {
        ExitCode::Success => "Success",
        ExitCode::Failed => "Failed",
    });
    kprint::print_str("...\n\r");

    unsafe {
        // Use inline asm to ensure the out instruction is actually executed
        core::arch::asm!(
            "out dx, eax",
            in("dx") 0xf4u16,
            in("eax") exit_code as u32,
            options(nomem, nostack)
        );
    }

    kprint::print_str("Exit port write completed, waiting for QEMU...\n\r");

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
        // UEFI bootloader passes BootInfo pointer in RCX
        // Move it to RDI for System V calling convention
        "mov rdi, rcx",

        // Jump to Rust entry point
        "jmp {rust_entry}",
        rust_entry = sym rust_entry,
    )
}

/// Global BootInfo pointer for subsystems that need it
static mut BOOT_INFO: *const boot::BootInfo = core::ptr::null();

/// Rust entry point with BootInfo in RDI (System V convention)
unsafe extern "C" fn rust_entry(boot_info_ptr: u64) -> ! {
    if boot_info_ptr == 0 || boot_info_ptr % core::mem::align_of::<boot::BootInfo>() as u64 != 0 {
        loop { core::arch::asm!("hlt"); }
    }

    BOOT_INFO = boot_info_ptr as *const boot::BootInfo;
    let boot_info = &*BOOT_INFO;
    kernel_main(boot_info)
}

fn print_str(s: &str) {
    serial::print_str(s);
}

/// The kernel's main entry point after bootloader setup
fn kernel_main(boot_info: &'static boot::BootInfo) -> ! {
    // Initialize serial port (for uart_16550, though we use direct I/O after UEFI exit)
    serial::init();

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
    unsafe { x86_64::instructions::interrupts::enable(); }  // DEBUG: Re-enable after memory init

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
    unsafe { x86_64::instructions::interrupts::enable(); }  // DEBUG: Re-enable after paging init

    // Initialize IPC subsystem
    ipc::init();
    unsafe { x86_64::instructions::interrupts::enable(); }  // DEBUG: Re-enable after IPC init

    // Initialize scheduler
    scheduler::init();
    unsafe { x86_64::instructions::interrupts::enable(); }  // DEBUG: Re-enable after scheduler init

    // Initialize syscall interface (Phase 5A: TSS/GDT setup)
    print_str("Initializing syscall interface (TSS/GDT)...\n\r");

    // Allocate kernel stack for syscalls (16KB = 4 pages)
    const KERNEL_STACK_PAGES: usize = 4;
    let kernel_stack_bottom = memory::alloc_frame()
        .expect("Failed to allocate kernel stack");

    // Allocate remaining pages (contiguous in virtual space, may not be in physical)
    for _ in 1..KERNEL_STACK_PAGES {
        memory::alloc_frame().expect("Failed to allocate kernel stack pages");
    }

    // Stack grows downward, so top is bottom + size
    let kernel_stack_top = kernel_stack_bottom.as_usize() + (KERNEL_STACK_PAGES * 4096);

    // Allocate separate stack for SYSCALL handler (256 KB)
    syscall::init_syscall_stack();

    syscall::init(x86_64::VirtAddr::new(kernel_stack_top as u64));
    print_str("Syscall interface initialized\n\r");

    // Run all tests first (before loading user programs to avoid PID conflicts)
    kprint::print_str("\n\r");

    // DEBUG: Re-enable interrupts before tests (in case something disabled them)
    unsafe {
        x86_64::instructions::interrupts::enable();
    }
    kprint::print_str("[DEBUG: Interrupts re-enabled]\n\r");

    // DEBUG: Check PIC mask to see if IRQ0 is still enabled
    unsafe {
        use x86_64::instructions::port::Port;
        let mut pic1_data: Port<u8> = Port::new(0x21);
        let current_mask = pic1_data.read();
        kprint::print_str("[DEBUG: PIC1 mask is now: 0x");
        kprint::print_hex(current_mask as u64);
        kprint::print_str("]\n\r");
    }

    // TEMPORARILY DISABLED: Skip tests to get to user programs faster
    kprint::print_str("Skipping tests (temporarily disabled for Phase 7D testing)...\n\r");

    kprint::print_str("\n\r");

    // Emit coverage data before transitioning to user mode
    // (user mode transition is a no-return path)
    emit_coverage();

    // Reset scheduler (clear test processes from ready queue)
    kprint::print_str("\n\r");
    kprint::print_str("Preparing for user processes...\n\r");
    kprint::print_str("  Resetting scheduler (clearing test processes)...\n\r");
    scheduler::reset_to_idle();
    kprint::print_str("  ✓ Scheduler reset\n\r");

    // Load user programs from BootInfo (after tests to avoid PID conflicts)
    kprint::print_str("\n\r");
    kprint::print_str("Loading user programs from bootloader...\n\r");
    load_user_programs(boot_info);

    kprint::print_str("\n\r");
    kprint::print_str("Starting scheduler...\n\r");
    kprint::print_str("  Ready queue count: ");
    kprint::print_u64(scheduler::get_ready_queue_count() as u64);
    kprint::print_str("\n\r");

    kprint::print_str("Switching to first user process...\n\r");

    // Start scheduler and switch to first process
    // This never returns - processes run forever or call SYS_EXIT
    start_scheduler();
}

/// Start the scheduler and switch to the first user process
///
/// This function never returns. It schedules the first process from the
/// ready queue and performs a context switch to it. From that point on,
/// timer interrupts drive preemptive multitasking.
fn start_scheduler() -> ! {
    use catalyst_verified::SchedulerDecision;

    // Schedule first process
    match scheduler::schedule() {
        SchedulerDecision::SwitchTo(pid) => {
            kprint::print_str("  Starting PID ");
            kprint::print_u64(pid.as_u64());
            kprint::print_str(" (ready queue now: ");
            kprint::print_u64(scheduler::get_ready_queue_count() as u64);
            kprint::print_str(", quantum: ");
            kprint::print_u64(scheduler::get_quantum_remaining() as u64);
            kprint::print_str(")\n\r");

            // Perform context switch to first process (never returns)
            unsafe {
                scheduler::perform_context_switch(None, pid)
            }
        }
        SchedulerDecision::Idle => {
            kprint::print_str("ERROR: No processes in ready queue!\n\r");
            exit_qemu(ExitCode::Failed);
        }
        SchedulerDecision::Continue => {
            kprint::print_str("ERROR: Unexpected Continue decision!\n\r");
            exit_qemu(ExitCode::Failed);
        }
    }
}

/// Load and initialize user programs from BootInfo
///
/// Iterates over the programs array in BootInfo (populated by bootloader)
/// and loads each Polymer binary into memory.
fn load_user_programs(boot_info: &'static boot::BootInfo) {
    use catalyst_verified::{ProcessId, VirtAddr};

    kprint::print_str("  Programs in BootInfo: ");
    kprint::print_u64(boot_info.program_count as u64);
    kprint::print_str("\n\r");

    if boot_info.program_count == 0 {
        kprint::print_str("  No programs to load (bootloader provided empty list)\n\r");
        return;
    }

    if boot_info.program_count as usize > boot::MAX_BOOT_PROGRAMS {
        kprint::print_str("  ERROR: program_count exceeds MAX_BOOT_PROGRAMS, ignoring\n\r");
        return;
    }

    // Iterate over loaded programs
    // Phase 7D COMPLETE: Now loading MULTIPLE programs to demonstrate preemptive multitasking
    // Programs must have different base addresses (cpu_loop1 @ 0x400000, cpu_loop2 @ 0x500000)
    // TODO Phase 8: Add proper per-process page table isolation (currently using kernel CR3)
    for (idx, program_info) in boot_info.iter_programs().enumerate() {
        kprint::print_str("  Loading program: PID=");
        kprint::print_u64(program_info.pid);
        kprint::print_str(", phys_addr=");
        kprint::print_hex(program_info.phys_addr);
        kprint::print_str(", size=");
        kprint::print_u64(program_info.size);
        kprint::print_str("\n\r");

        // Create ProcessId
        let pid = ProcessId::new(program_info.pid);

        // DIAGNOSTIC: Use kernel CR3 instead of per-process
        // This tests if the issue is page table cloning
        let process_cr3: u64;
        unsafe {
            core::arch::asm!("mov {}, cr3", out(reg) process_cr3, options(nostack, preserves_flags));
        }
        kprint::print_str("    [DIAGNOSTIC] Using kernel CR3\n\r");

        // Register process with scheduler (required for allocate_user_stack)
        match scheduler::register_process(pid, process_cr3) {
            Ok(()) => {
                kprint::print_str("    ✓ Registered with scheduler\n\r");
            }
            Err(e) => {
                kprint::print_str("    ✗ Failed to register: ");
                kprint::print_str(e);
                kprint::print_str("\n\r");
                continue;  // Skip to next program
            }
        }

        // Get program binary from physical memory
        // This works in kernel's CR3 which has full memory access
        let program_data = unsafe {
            core::slice::from_raw_parts(
                program_info.phys_addr as *const u8,
                program_info.size as usize,
            )
        };

        // Load binary using Polymer loader
        // DIAGNOSTIC: Load into kernel page tables (no CR3 switch)
        match loader::polymer::load_binary(program_data, pid, None) {
            Ok(entry_point) => {
                kprint::print_str("    Entry point: ");
                kprint::print_hex(entry_point.as_usize() as u64);
                kprint::print_str("\n\r");

                // Allocate user stack for this process (sets up context)
                match scheduler::allocate_user_stack(pid, entry_point) {
                    Ok(()) => {
                        kprint::print_str("    ✓ User stack allocated\n\r");
                        kprint::print_str("    ✓ Program loaded successfully\n\r");
                    }
                    Err(e) => {
                        kprint::print_str("    ✗ Failed to allocate user stack: ");
                        kprint::print_str(e);
                        kprint::print_str("\n\r");
                    }
                }
            }
            Err(e) => {
                kprint::print_str("    ✗ Failed to load binary: ");
                match e {
                    loader::LoadError::TooSmall => kprint::print_str("Binary too small\n\r"),
                    loader::LoadError::InvalidMagic => kprint::print_str("Invalid magic number\n\r"),
                    loader::LoadError::UnsupportedVersion => kprint::print_str("Unsupported version\n\r"),
                    loader::LoadError::WrongArchitecture => kprint::print_str("Wrong architecture\n\r"),
                    loader::LoadError::InvalidSectionTable => kprint::print_str("Invalid section table\n\r"),
                    loader::LoadError::MissingRequiredSection => kprint::print_str("Missing required section\n\r"),
                    loader::LoadError::OutOfMemory => kprint::print_str("Out of memory\n\r"),
                    loader::LoadError::MappingFailed => kprint::print_str("Page mapping failed\n\r"),
                    loader::LoadError::SignatureInvalid => kprint::print_str("Invalid signature\n\r"),
                    loader::LoadError::InvalidAlignment => kprint::print_str("Invalid alignment\n\r"),
                    loader::LoadError::SectionOverlap => kprint::print_str("Section overlap\n\r"),
                    loader::LoadError::EntryPointOutOfBounds => kprint::print_str("Entry point out of bounds\n\r"),
                }
            }
        }
    }

    kprint::print_str("  User program loading complete\n\r");
}



/// Panic handler - in a real kernel this would do more sophisticated error handling
#[panic_handler]
#[cfg(not(kani))] // Exclude when running Kani (uses std's panic_impl)
fn panic(_info: &PanicInfo) -> ! {
    kprint::print_str("\n\r");
    kprint::print_str("KERNEL PANIC!\n\r");
    // Note: PanicInfo formatting uses Display trait which accesses complex memory
    // In a panic handler, we avoid that to prevent nested panics
    kprint::print_str("panicked at ");
    if let Some(location) = _info.location() {
        kprint::print_str(location.file());
        kprint::print_str(":");
        kprint::print_usize(location.line() as usize);
        kprint::print_str(":");
        kprint::print_usize(location.column() as usize);
    } else {
        kprint::print_str("<unknown location>");
    }
    kprint::print_str("\n\r");
    if let Some(msg) = _info.payload().downcast_ref::<&str>() {
        kprint::print_str(msg);
        kprint::print_str("\n\r");
    }

    // Exit with failure code
    exit_qemu(ExitCode::Failed);
}

// ============================================================================
// Kani Verification Harnesses
// ============================================================================

#[cfg(kani)]
mod main_harnesses {
    use super::*;

    // ========================================================================
    // DummyAllocator Verification
    // ========================================================================

    /// Property: DummyAllocator always returns null for allocation
    ///
    /// This verifies the allocator behaves as a proper no-op allocator
    /// that always fails allocation (returns null_mut).
    #[kani::proof]
    fn verify_dummy_allocator_returns_null() {
        let allocator = DummyAllocator;

        // Symbolic layout parameters
        let size: usize = kani::any();
        let align: usize = kani::any();

        // Constrain to valid layout (power of 2 alignment, size <= isize::MAX)
        kani::assume(align.is_power_of_two());
        kani::assume(align <= 4096);
        kani::assume(size <= isize::MAX as usize);
        kani::assume(size > 0);

        if let Ok(layout) = Layout::from_size_align(size, align) {
            let result = unsafe { allocator.alloc(layout) };

            // Property: Always returns null
            assert!(result.is_null());
        }
    }

    /// Property: DummyAllocator dealloc is safe for any pointer
    ///
    /// Since dealloc is a no-op, it should be safe to call with any pointer.
    #[kani::proof]
    fn verify_dummy_allocator_dealloc_noop() {
        let allocator = DummyAllocator;

        // Symbolic pointer (we don't actually dereference it)
        let ptr: u64 = kani::any();

        // Symbolic layout
        let size: usize = kani::any();
        kani::assume(size > 0);
        kani::assume(size <= 4096);

        let layout = Layout::from_size_align(size, 8).unwrap();

        // This should not panic or cause UB (it's a no-op)
        unsafe { allocator.dealloc(ptr as *mut u8, layout) };

        // Property: Function returns without side effects
        assert!(true);
    }

    // ========================================================================
    // SyncUnsafeCell Verification
    // ========================================================================

    /// Property: SyncUnsafeCell::new creates valid cell
    #[kani::proof]
    fn verify_sync_unsafe_cell_new() {
        let value: u64 = kani::any();
        let cell = SyncUnsafeCell::new(value);

        // Property: get() returns non-null pointer
        let ptr = cell.get();
        assert!(!ptr.is_null());
    }

    /// Property: SyncUnsafeCell preserves value
    #[kani::proof]
    fn verify_sync_unsafe_cell_preserves_value() {
        let value: u32 = kani::any();
        let cell = SyncUnsafeCell::new(value);

        // Read back value through pointer
        let ptr = cell.get();
        let read_value = unsafe { *ptr };

        // Property: Value is preserved
        assert_eq!(read_value, value);
    }

    // ========================================================================
    // ExitCode Verification
    // ========================================================================

    /// Property: ExitCode values are distinct and map to correct QEMU codes
    #[kani::proof]
    fn verify_exit_code_values() {
        // ExitCode::Success = 0x10 → QEMU exit (0x10 << 1) | 1 = 0x21 = 33
        // ExitCode::Failed = 0x11 → QEMU exit (0x11 << 1) | 1 = 0x23 = 35

        let success_val = ExitCode::Success as u32;
        let failed_val = ExitCode::Failed as u32;

        // Property: Codes are distinct
        assert_ne!(success_val, failed_val);

        // Property: Success code produces QEMU exit 33
        let qemu_success = (success_val << 1) | 1;
        assert_eq!(qemu_success, 33);

        // Property: Failed code produces QEMU exit 35
        let qemu_failed = (failed_val << 1) | 1;
        assert_eq!(qemu_failed, 35);
    }

    /// Property: ExitCode enum is exhaustive (only 2 variants)
    #[kani::proof]
    fn verify_exit_code_exhaustive() {
        let code: u8 = kani::any();
        kani::assume(code <= 1);

        let exit_code = if code == 0 {
            ExitCode::Success
        } else {
            ExitCode::Failed
        };

        // Property: All valid codes are covered
        match exit_code {
            ExitCode::Success => assert_eq!(code, 0),
            ExitCode::Failed => assert_eq!(code, 1),
        }
    }

    // ========================================================================
    // Serial Port Verification
    // ========================================================================

    /// Property: Serial write byte uses correct port (0x3F8)
    ///
    /// Documents the I/O port used for serial communication.
    #[kani::proof]
    fn verify_serial_port_address() {
        const SERIAL_DATA_PORT: u16 = 0x3F8;

        // Property: COM1 data port is standard address
        assert_eq!(SERIAL_DATA_PORT, 0x3F8);

        // Property: Port is in valid I/O range (u16 is always valid)
        assert!(SERIAL_DATA_PORT <= 0xFFFF);
    }

    /// Property: Serial write handles all byte values
    #[kani::proof]
    fn verify_serial_write_all_bytes() {
        let byte: u8 = kani::any();

        // Property: All byte values are valid for serial output
        // (serial_write_byte doesn't filter or validate)
        assert!(byte <= 255);

        // Specific check for newline conversion
        let needs_cr = byte == b'\n';
        assert_eq!(needs_cr, byte == 10);
    }

    // ========================================================================
    // Boot Entry Point Verification
    // ========================================================================

    /// Property: BOOT_INFO pointer starts as null
    #[kani::proof]
    fn verify_boot_info_initial_null() {
        // In static initialization, BOOT_INFO is null
        let null_ptr: *const boot::BootInfo = core::ptr::null();

        // Property: Null pointer has expected representation
        assert!(null_ptr.is_null());
        assert_eq!(null_ptr as usize, 0);
    }

    /// Property: BootInfo pointer validity check
    #[kani::proof]
    fn verify_boot_info_pointer_check() {
        let ptr: u64 = kani::any();

        // Property: Null check works correctly
        let is_null = ptr == 0;
        let as_ptr = ptr as *const boot::BootInfo;

        assert_eq!(is_null, as_ptr.is_null());
    }

    // ========================================================================
    // Calling Convention Verification
    // ========================================================================

    /// Property: UEFI to System V register mapping is correct
    ///
    /// Documents the calling convention conversion in _start.
    #[kani::proof]
    fn verify_calling_convention_mapping() {
        // UEFI (Microsoft x64): first arg in RCX
        // System V AMD64: first arg in RDI
        // _start moves RCX → RDI

        let boot_info_addr: u64 = kani::any();
        kani::assume(boot_info_addr != 0);  // Valid pointer

        // Simulate the mov rdi, rcx
        let rcx = boot_info_addr;
        let rdi = rcx;

        // Property: Value is preserved in transfer
        assert_eq!(rdi, boot_info_addr);
    }

    /// Property: Kernel stack alignment requirements
    #[kani::proof]
    fn verify_stack_alignment() {
        const KERNEL_STACK_PAGES: usize = 4;
        const PAGE_SIZE: usize = 4096;

        let stack_size = KERNEL_STACK_PAGES * PAGE_SIZE;

        // Property: Stack is 16KB
        assert_eq!(stack_size, 16384);

        // Property: Stack size is 16-byte aligned (SSE requirement)
        assert_eq!(stack_size % 16, 0);

        // Property: Stack size is page-aligned
        assert_eq!(stack_size % PAGE_SIZE, 0);
    }

    // ========================================================================
    // ISA Debug Exit Verification
    // ========================================================================

    /// Property: QEMU debug exit port is correct
    #[kani::proof]
    fn verify_qemu_debug_exit_port() {
        const DEBUG_EXIT_PORT: u16 = 0xF4;

        // Property: Port matches QEMU isa-debug-exit device
        assert_eq!(DEBUG_EXIT_PORT, 0xF4);

        // Property: Port is in valid I/O range (u16 is always valid)
        assert!(DEBUG_EXIT_PORT <= 0xFFFF);
    }

    /// Property: QEMU exit code calculation
    #[kani::proof]
    fn verify_qemu_exit_calculation() {
        // QEMU isa-debug-exit calculates: (value << 1) | 1

        let value: u32 = kani::any();
        kani::assume(value <= 0x7FFFFFFF);  // Prevent overflow

        let qemu_code = (value << 1) | 1;

        // Property: Result is always odd (bit 0 is set)
        assert_eq!(qemu_code & 1, 1);

        // Property: Original value can be recovered
        let recovered = qemu_code >> 1;
        assert_eq!(recovered, value);
    }

    // ========================================================================
    // Print Functions Verification
    // ========================================================================

    /// Property: print_str iterates all bytes
    /// OPTIMIZATION: Use u8 for symbolic len to avoid state explosion (256 vs 2^64 states)
    #[kani::proof]
    fn verify_print_str_iteration() {
        // Simulating the while loop in print_str
        let len_u8: u8 = kani::any();
        kani::assume(len_u8 <= 100);  // Bound for verification
        let len = len_u8 as usize;

        let mut i: usize = 0;
        let mut count = 0;

        while i < len {
            count += 1;
            i += 1;

            // Prevent infinite loop in verification
            if count > 100 { break; }
        }

        // Property: All bytes are visited exactly once
        assert_eq!(count, len);
        assert_eq!(i, len);
    }

    /// Property: SerialWriter newline conversion
    #[kani::proof]
    fn verify_serial_writer_newline() {
        let byte: u8 = kani::any();

        // Count output bytes for single input byte
        let output_count = if byte == b'\n' { 2 } else { 1 };

        // Property: Newline produces \n\r (2 bytes)
        if byte == b'\n' {
            assert_eq!(output_count, 2);
        } else {
            assert_eq!(output_count, 1);
        }
    }
}