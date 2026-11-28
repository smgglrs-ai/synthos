//! Syscall Interface for SynthOS
//!
//! Implements capability-based syscalls using x86-64 SYSCALL/SYSRET instructions.
//!
//! Design:
//! - All syscalls validate capabilities before execution
//! - Fast system calls using SYSCALL/SYSRET (~60-100 cycles)
//! - Type-safe syscall arguments via verified types
//! - Kani-verified syscall handlers
//!
//! See docs/SYSCALL_DESIGN.md for complete specification.

pub mod numbers;
pub mod handler;
pub mod tss;
pub mod ipc_syscalls;
pub mod memory_syscalls;
pub mod capability_syscalls;
pub mod io_syscalls;
pub mod irq_syscalls;
pub mod process_syscalls;
pub mod fs_syscalls;
pub mod wait_syscalls;
pub mod rt_syscalls;
pub mod integration_verification;

pub use handler::init_syscall_stack;
pub use handler::set_syscall_stack_top;

use x86_64::VirtAddr;

/// Initialize syscall infrastructure
///
/// Sets up:
/// - Task State Segment (TSS) for privilege transitions
/// - MSRs for SYSCALL/SYSRET
/// - Syscall entry point
pub fn init(kernel_stack: VirtAddr, fault_stack: VirtAddr) {
    crate::serial_println!("Syscall: Initializing syscall interface...");

    tss::init(kernel_stack, fault_stack);

    // 2. Configure MSRs
    handler::init_syscalls();

    crate::serial_println!("Syscall: Initialization complete");
}
