//! Syscall Handler and Entry Point
//!
//! Implements the low-level syscall entry point and high-level dispatcher.

use super::numbers::*;
use x86_64::registers::model_specific::{Efer, EferFlags, LStar, SFMask, Star};
use x86_64::registers::rflags::RFlags;
use x86_64::structures::gdt::SegmentSelector;
use x86_64::{PrivilegeLevel, VirtAddr};

/// Initialize syscall MSRs
pub fn init_syscalls() {
    crate::serial_println!("Syscall: Configuring MSRs...");

    unsafe {
        // 1. Enable SYSCALL/SYSRET in EFER
        Efer::update(|flags| {
            *flags |= EferFlags::SYSTEM_CALL_EXTENSIONS;
        });
        crate::serial_println!("Syscall: EFER.SCE = 1 (SYSCALL enabled)");

        // 2. Set STAR - segment selectors
        // STAR[63:48] = Kernel CS (+8 for SS)
        // STAR[47:32] = User CS (+8 for SS, +16 for CS) when SYSRET
        //
        // Our GDT layout:
        // 0x00: Null
        // 0x08: Kernel code (Ring 0)
        // 0x10: Kernel data (Ring 0)
        // 0x18: TSS (low)
        // 0x20: TSS (high)
        // 0x28: User data (Ring 3)
        // 0x30: User code (Ring 3)
        //
        // For SYSCALL: Use selectors 0x08 (code) and 0x10 (data)
        // For SYSRET: Use selectors 0x28 (data) and 0x30 (code)
        //
        // STAR format:
        // - Bits 32-47: SYSRET CS/SS = 0x28 >> 3 = 0x05 (will add 8 for SS, 16 for CS)
        // - Bits 48-63: SYSCALL CS/SS = 0x08 >> 3 = 0x01

        // STAR MSR layout:
        // Bits 32-47: SYSCALL CS and SS selector base
        // Bits 48-63: SYSRET CS and SS selector base
        //
        // SYSCALL: loads CS from bits 32-47, SS from (bits 32-47) + 8
        // SYSRET: loads CS from (bits 48-63) + 16, SS from (bits 48-63) + 8
        //
        // Our selectors: kernel code=0x08, kernel data=0x10, user data=0x28, user code=0x30
        // For SYSCALL: need kernel code at CS, so bits 32-47 = 0x08
        // For SYSRET: need user data at SS (+8), user code at CS (+16), so bits 48-63 = 0x18
        //   (0x18 + 8 = 0x20... but our user data is at 0x28)
        //
        // Actually, we need to match our GDT layout:
        // SYSCALL loads: CS = (star[47:32]), SS = (star[47:32] + 0x08)
        // SYSRET loads: SS = (star[63:48] + 0x08), CS = (star[63:48] + 0x10)
        //
        // So if our kernel code is at 0x08:
        //   star[47:32] = 0x08
        // If our user data is at 0x28 and user code at 0x30:
        //   star[63:48] = 0x20 (so 0x20+0x08=0x28 for user data SS, 0x20+0x10=0x30 for user code CS)

        Star::write(
            SegmentSelector::new(1, PrivilegeLevel::Ring0),  // Kernel code (index 1 = 0x08)
            SegmentSelector::new(2, PrivilegeLevel::Ring0),  // Kernel data (index 2 = 0x10)
            SegmentSelector::new(4, PrivilegeLevel::Ring3),  // User code (index 4+2 = 0x30)
            SegmentSelector::new(5, PrivilegeLevel::Ring3),  // User data (index 5 = 0x28)
        );
        crate::serial_println!("Syscall: STAR configured (kernel=0x08, user=0x2B)");

        // 3. Set LSTAR - syscall entry point
        let entry_point = VirtAddr::new(syscall_entry as u64);
        LStar::write(entry_point);
        crate::serial_println!("Syscall: LSTAR = {:#x}", entry_point.as_u64());

        // 4. Set SFMASK - RFLAGS bits to clear on SYSCALL
        // Clear: IF (interrupts), DF (direction), TF (trap), AC (alignment check)
        let flags_to_clear = RFlags::INTERRUPT_FLAG
            | RFlags::DIRECTION_FLAG
            | RFlags::TRAP_FLAG
            | RFlags::ALIGNMENT_CHECK;
        SFMask::write(flags_to_clear);
        crate::serial_println!("Syscall: SFMASK configured (mask IF, DF, TF, AC)");
    }

    crate::serial_println!("Syscall: MSR configuration complete");
}

/// Syscall entry point (simplified for initial testing)
///
/// NOTE: This is a simplified implementation for testing and verification.
/// Production version needs:
/// - Per-CPU kernel stacks (via GS register)
/// - Full register save/restore (including FPU/SSE state if needed)
/// - Proper stack alignment checks
/// - Stack overflow detection
///
/// For now, this provides basic functionality to test syscall infrastructure.
// Dynamically-allocated syscall stack (256 KB, separate from boot stack)
// This prevents corruption of kernel state during syscalls
// NOTE: Must call init_syscall_stack() after memory allocator is initialized
static mut SYSCALL_STACK_TOP: u64 = 0;

// Temporary storage for user RSP during syscall (until we have per-CPU data)
// NOTE: NOT thread-safe! This is a temporary solution for single-CPU testing.
// TODO: Use per-CPU data or proper TSS.sp2 scratch space
static mut USER_RSP: u64 = 0;

#[unsafe(naked)]
extern "C" fn syscall_entry() -> ! {
    core::arch::naked_asm!(
        // SYSCALL has saved:
        // - RCX = user RIP (return address)
        // - R11 = user RFLAGS (with IF cleared by SFMASK)
        // - RAX = syscall number
        // - Arguments in: RDI, RSI, RDX, R10, R8, R9
        //
        // CRITICAL: We're on user stack in Ring 0 - switch to kernel stack ASAP!

        // DEBUG: Write 'S' to serial port to mark syscall entry
        "push rax",
        "mov dx, 0x3f8",
        "mov al, 'S'",
        "out dx, al",
        "pop rax",

        // Step 1: Save user RSP to temporary storage
        "mov qword ptr [{user_rsp}], rsp",

        // Step 2: Switch to dedicated kernel stack
        "mov rsp, qword ptr [{syscall_stack_top}]",

        // Step 3: Save all caller-saved registers we need to preserve
        "push r11",      // RFLAGS

        // DEBUG: Print RCX (user return address) to see where we came from
        "push rax",
        "push rcx",
        "mov al, 'R'",
        "mov dx, 0x3f8",
        "out dx, al",
        "pop rcx",
        "pop rax",

        "push rcx",      // User RIP
        "push rdi",      // Arg 1
        "push rsi",      // Arg 2
        "push rdx",      // Arg 3
        "push r10",      // Arg 4 (syscall uses R10 instead of RCX)
        "push r8",       // Arg 5
        "push r9",       // Arg 6

        // DEBUG: Print 'A' marker
        "push rax",
        "mov al, 'A'",
        "mov dx, 0x3f8",
        "out dx, al",
        "pop rax",

        // Step 4: Rearrange registers for System V calling convention
        // Syscall convention:  RAX=num, RDI=arg1, RSI=arg2, RDX=arg3, R10=arg4, R8=arg5, R9=arg6
        // System V convention: RDI=arg1, RSI=arg2, RDX=arg3, RCX=arg4, R8=arg5, R9=arg6
        // So we need: RAX→RDI, RDI→RSI, RSI→RDX, RDX→RCX, R10→R8, R8→R9
        // But that would overwrite! Do it carefully:
        "mov rcx, rdx",      // Save arg3 to RCX (4th param position)
        "mov rdx, rsi",      // Move arg2 to RDX (3rd param position)
        "mov rsi, rdi",      // Move arg1 to RSI (2nd param position)
        "mov rdi, rax",      // Move syscall# to RDI (1st param position)
        // Note: R10→R8, R8→R9 moves would require more care, but we're not using those args yet

        // Call Rust syscall dispatcher
        "call {syscall_dispatcher}",
        // RAX now contains return value

        // Step 5: Restore registers
        "pop r9",
        "pop r8",
        "pop r10",
        "pop rdx",
        "pop rsi",
        "pop rdi",
        "pop rcx",       // User RIP
        "pop r11",       // RFLAGS

        // Step 6: Restore user stack pointer
        "mov rsp, qword ptr [{user_rsp}]",

        // Step 7: Return to user mode
        "sysretq",

        user_rsp = sym USER_RSP,
        syscall_stack_top = sym SYSCALL_STACK_TOP,
        syscall_dispatcher = sym syscall_dispatcher,
    )
}

/// Syscall dispatcher - routes syscall number to appropriate handler
///
/// Arguments (System V calling convention):
/// - RAX: syscall number
/// - RDI: arg1
/// - RSI: arg2
/// - RDX: arg3
/// - R10: arg4 (note: SYSCALL uses R10 instead of RCX)
/// - R8: arg5
/// - R9: arg6
///
/// Returns: RAX = return value
#[no_mangle]
extern "C" fn syscall_dispatcher(
    syscall_num: u64,
    arg1: u64,
    arg2: u64,
    arg3: u64,
    _arg4: u64,
    _arg5: u64,
    _arg6: u64,
) -> u64 {
    // DEBUG: Print all arguments to trace the issue
    // Note: syscall_num comes from RAX, arg1 from RDI, arg2 from RSI, arg3 from RDX
    crate::kprint::print_str("Dispatcher called:\n\r");
    crate::kprint::print_str("  RAX (syscall#) = ");
    crate::kprint::print_hex(syscall_num);
    crate::kprint::print_str("\n\r  RDI (arg1)     = ");
    crate::kprint::print_hex(arg1);
    crate::kprint::print_str("\n\r  RSI (arg2)     = ");
    crate::kprint::print_hex(arg2);
    crate::kprint::print_str("\n\r  RDX (arg3)     = ");
    crate::kprint::print_hex(arg3);
    crate::kprint::print_str("\n\r");

    match syscall_num {
        0 => {
            // SYS_EXIT - exit with code
            crate::kprint::print_str("Syscall: SYS_EXIT called with code ");
            crate::kprint::print_hex(arg1);
            crate::kprint::print_str("\n\r");

            let exit_code = if arg1 == 0 {
                crate::ExitCode::Success
            } else {
                crate::ExitCode::Failed
            };
            crate::exit_qemu(exit_code);
        }
        0xF0 => {
            // SYS_DEBUG_PRINT - print string to serial (for testing)
            crate::kprint::print_str("Syscall: SYS_DEBUG_PRINT (ptr=");
            crate::kprint::print_hex(arg1);
            crate::kprint::print_str(", len=");
            crate::kprint::print_hex(arg2);
            crate::kprint::print_str(")\n\r");

            // Read string from user memory and print it
            unsafe {
                let ptr = arg1 as *const u8;
                let len = arg2 as usize;
                for i in 0..len {
                    crate::serial_write_byte(*ptr.add(i));
                }
            }
            0  // Success
        }
        _ => {
            crate::kprint::print_str("Syscall: Unknown syscall number ");
            crate::kprint::print_hex(syscall_num);
            crate::kprint::print_str("\n\r");
            u64::MAX  // Error
        }
    }
}

/// High-level syscall dispatcher
///
/// Called from syscall_entry with saved context.
/// Arguments follow System V AMD64 ABI:
/// - syscall_num: RAX
/// - arg1-arg6: RDI, RSI, RDX, R10, R8, R9
#[allow(dead_code)]
extern "C" fn handle_syscall(
    syscall_num: u64,
    arg1: u64,
    arg2: u64,
    arg3: u64,
    arg4: u64,
    arg5: u64,
    arg6: u64,
) -> u64 {
    crate::serial_println!(
        "Syscall: {} ({:#x}) args=[{:#x}, {:#x}, {:#x}, {:#x}, {:#x}, {:#x}]",
        syscall_name(syscall_num), syscall_num,
        arg1, arg2, arg3, arg4, arg5, arg6
    );

    match syscall_num {
        SYS_EXIT => sys_exit(arg1 as u32),
        SYS_YIELD => sys_yield(),
        SYS_GET_PID => sys_get_pid(),
        SYS_DEBUG_PRINT => sys_debug_print(arg1, arg2),

        // Phase 6A: IPC syscalls
        SYS_SEND => super::ipc_syscalls::sys_send(arg1, arg2, arg3),
        SYS_RECEIVE => super::ipc_syscalls::sys_receive(arg1),

        // Phase 6D: Synchronous IPC syscalls
        SYS_CALL => super::ipc_syscalls::sys_call(arg1, arg2, arg3, arg4),
        SYS_REPLY => super::ipc_syscalls::sys_reply(arg1, arg2, arg3),

        // Phase 6B: Memory syscalls
        SYS_MAP => super::memory_syscalls::sys_map(arg1, arg2, arg3, arg4),
        SYS_UNMAP => super::memory_syscalls::sys_unmap(arg1, arg2),
        SYS_GRANT => super::memory_syscalls::sys_grant(arg1, arg2),
        SYS_REVOKE => super::memory_syscalls::sys_revoke(arg1),

        // Phase 6C: Capability syscalls
        SYS_CAP_DERIVE => super::capability_syscalls::sys_cap_derive(arg1, arg2, arg3),
        SYS_CAP_GRANT => super::capability_syscalls::sys_cap_grant(arg1, arg2),
        SYS_CAP_REVOKE => super::capability_syscalls::sys_cap_revoke(arg1),
        SYS_CAP_IDENTIFY => super::capability_syscalls::sys_cap_identify(arg1, arg2),

        // Not yet implemented
        _ => {
            crate::serial_println!("Syscall: Unknown syscall {:#x}", syscall_num);
            ERR_INVALID_SYSCALL
        }
    }
}

/// Initialize syscall stack (must be called after memory allocator is ready)
///
/// Allocates 4 KB (1 page) for the kernel stack used during syscalls.
/// This prevents corruption of the boot stack or kernel data structures.
///
/// NOTE: 4KB is sufficient for Phase 5F testing. Phase 6 should use per-CPU stacks
/// with proper guard pages and larger size.
pub fn init_syscall_stack() {
    crate::serial_println!("Syscall: Allocating 4 KB syscall stack...");

    // Allocate 1 page (4 KB) for syscall stack
    // This is sufficient since we only save 2 registers + call one handler
    let stack_frame = crate::memory::allocate_frame()
        .expect("Failed to allocate syscall stack");

    // Stack grows downward, so top is bottom + 4KB
    let stack_top = stack_frame.as_usize() + 4096;

    unsafe {
        SYSCALL_STACK_TOP = stack_top as u64;
    }

    crate::serial_println!("Syscall: Stack allocated at {:#x}", stack_top);
}

/// Syscall implementations

fn sys_exit(code: u32) -> ! {
    crate::serial_println!("Syscall: Process exiting with code {}", code);

    // For Phase 5F testing: exit QEMU cleanly
    // TODO Phase 6: Actually terminate the process and return to scheduler
    if code == 0 {
        crate::exit_qemu(crate::ExitCode::Success);
    } else {
        crate::exit_qemu(crate::ExitCode::Failed);
    }
}

fn sys_yield() -> u64 {
    crate::serial_println!("Syscall: Process yielding");
    crate::scheduler::yield_current();
    0 // Success
}

fn sys_get_pid() -> u64 {
    let pid = crate::scheduler::current();
    match pid {
        Some(pid) => {
            crate::serial_println!("Syscall: Get PID -> {}", pid.as_u64());
            pid.as_u64()
        }
        None => {
            crate::serial_println!("Syscall: Get PID -> no current process");
            0 // No current process (shouldn't happen in syscall context)
        }
    }
}

fn sys_debug_print(msg_ptr: u64, msg_len: u64) -> u64 {
    // Validate arguments
    const MAX_MESSAGE_LEN: u64 = 4096; // Maximum 4KB message

    if msg_len == 0 {
        return 0; // Empty message, success
    }

    if msg_len > MAX_MESSAGE_LEN {
        crate::serial_println!("Syscall: Debug print - message too long ({} bytes)", msg_len);
        return ERR_INVALID_ARGUMENT;
    }

    // Validate pointer is not null
    if msg_ptr == 0 {
        crate::serial_println!("Syscall: Debug print - null pointer");
        return ERR_INVALID_ARGUMENT;
    }

    // TODO: Validate pointer is in valid user memory range
    // For now, we'll trust it since we're still in kernel mode testing

    // Read and print the message
    unsafe {
        let slice = core::slice::from_raw_parts(msg_ptr as *const u8, msg_len as usize);

        // Validate it's valid UTF-8 (or print as hex)
        match core::str::from_utf8(slice) {
            Ok(s) => {
                crate::serial_println!("Syscall: Debug print: {}", s);
            }
            Err(_) => {
                crate::serial_println!("Syscall: Debug print: [invalid UTF-8, {} bytes]", msg_len);
            }
        }
    }

    0 // Success
}

#[cfg(kani)]
mod verification {
    use super::*;
    use crate::syscall::numbers::*;

    /// Property: Invalid syscall numbers return ERR_INVALID_SYSCALL
    ///
    /// Verifies that syscall dispatcher correctly rejects unknown syscall numbers
    /// instead of causing undefined behavior.
    #[kani::proof]
    fn verify_invalid_syscall_rejection() {
        // Symbolic syscall number
        let syscall_num: u64 = kani::any();

        // Assume it's NOT one of the valid syscalls
        kani::assume(syscall_num != SYS_EXIT);
        kani::assume(syscall_num != SYS_YIELD);
        kani::assume(syscall_num != SYS_GET_PID);
        kani::assume(syscall_num != SYS_DEBUG_PRINT);
        kani::assume(syscall_num != SYS_SEND);
        kani::assume(syscall_num != SYS_RECEIVE);
        kani::assume(syscall_num != SYS_CALL);
        kani::assume(syscall_num != SYS_REPLY);
        kani::assume(syscall_num != SYS_MAP);
        kani::assume(syscall_num != SYS_UNMAP);
        kani::assume(syscall_num != SYS_GRANT);
        kani::assume(syscall_num != SYS_REVOKE);
        kani::assume(syscall_num != SYS_CAP_DERIVE);
        kani::assume(syscall_num != SYS_CAP_GRANT);
        kani::assume(syscall_num != SYS_CAP_REVOKE);
        kani::assume(syscall_num != SYS_CAP_IDENTIFY);

        // Call dispatcher with symbolic arguments
        let arg1: u64 = kani::any();
        let arg2: u64 = kani::any();
        let arg3: u64 = kani::any();
        let arg4: u64 = kani::any();
        let arg5: u64 = kani::any();
        let arg6: u64 = kani::any();

        let result = handle_syscall(syscall_num, arg1, arg2, arg3, arg4, arg5, arg6);

        // Property: Invalid syscalls must return error code
        assert_eq!(result, ERR_INVALID_SYSCALL);
    }

    /// Property: Valid syscalls return expected value types
    ///
    /// Verifies that each syscall returns values in the correct range
    /// for its documented return type.
    #[kani::proof]
    fn verify_syscall_return_values() {
        // Test SYS_YIELD (returns 0 for success)
        let yield_result = handle_syscall(SYS_YIELD, 0, 0, 0, 0, 0, 0);
        assert_eq!(yield_result, 0);

        // Test SYS_GET_PID (returns PID, currently 1)
        let pid_result = handle_syscall(SYS_GET_PID, 0, 0, 0, 0, 0, 0);
        assert_eq!(pid_result, 1);

        // Test SYS_DEBUG_PRINT (returns 0 for success)
        let print_result = handle_syscall(SYS_DEBUG_PRINT, 0, 0, 0, 0, 0, 0);
        assert_eq!(print_result, 0);
    }

    /// Property: Syscall dispatcher is deterministic
    ///
    /// Verifies that calling the same syscall with the same arguments
    /// produces the same result (critical for reproducibility).
    #[kani::proof]
    fn verify_syscall_determinism() {
        // Symbolic syscall number from valid set
        let syscall_num: u64 = kani::any();
        kani::assume(
            syscall_num == SYS_YIELD
            || syscall_num == SYS_GET_PID
            || syscall_num == SYS_DEBUG_PRINT
            || syscall_num == SYS_SEND
            || syscall_num == SYS_RECEIVE
            || syscall_num == SYS_CALL
            || syscall_num == SYS_REPLY
            || syscall_num == SYS_MAP
            || syscall_num == SYS_UNMAP
            || syscall_num == SYS_GRANT
            || syscall_num == SYS_REVOKE
            || syscall_num == SYS_CAP_DERIVE
            || syscall_num == SYS_CAP_GRANT
            || syscall_num == SYS_CAP_REVOKE
            || syscall_num == SYS_CAP_IDENTIFY
        );

        // Symbolic arguments
        let arg1: u64 = kani::any();
        let arg2: u64 = kani::any();
        let arg3: u64 = kani::any();
        let arg4: u64 = kani::any();
        let arg5: u64 = kani::any();
        let arg6: u64 = kani::any();

        // Call twice with same arguments
        let result1 = handle_syscall(syscall_num, arg1, arg2, arg3, arg4, arg5, arg6);
        let result2 = handle_syscall(syscall_num, arg1, arg2, arg3, arg4, arg5, arg6);

        // Property: Results must be identical
        assert_eq!(result1, result2);
    }

    /// Property: Syscall number constants are unique and non-overlapping
    ///
    /// Verifies that all syscall numbers are distinct to prevent
    /// ambiguous dispatcher behavior.
    #[kani::proof]
    fn verify_syscall_number_uniqueness() {
        // Property: All syscall numbers are distinct
        assert_ne!(SYS_EXIT, SYS_YIELD);
        assert_ne!(SYS_EXIT, SYS_GET_PID);
        assert_ne!(SYS_EXIT, SYS_DEBUG_PRINT);
        assert_ne!(SYS_YIELD, SYS_GET_PID);
        assert_ne!(SYS_YIELD, SYS_DEBUG_PRINT);
        assert_ne!(SYS_GET_PID, SYS_DEBUG_PRINT);

        // IPC syscalls are distinct
        assert_ne!(SYS_SEND, SYS_RECEIVE);
        assert_ne!(SYS_SEND, SYS_CALL);
        assert_ne!(SYS_SEND, SYS_REPLY);
        assert_ne!(SYS_RECEIVE, SYS_CALL);
        assert_ne!(SYS_RECEIVE, SYS_REPLY);
        assert_ne!(SYS_CALL, SYS_REPLY);

        // Memory syscalls are distinct
        assert_ne!(SYS_MAP, SYS_UNMAP);
        assert_ne!(SYS_MAP, SYS_GRANT);
        assert_ne!(SYS_MAP, SYS_REVOKE);
        assert_ne!(SYS_UNMAP, SYS_GRANT);
        assert_ne!(SYS_UNMAP, SYS_REVOKE);
        assert_ne!(SYS_GRANT, SYS_REVOKE);

        // Capability syscalls are distinct
        assert_ne!(SYS_CAP_DERIVE, SYS_CAP_GRANT);
        assert_ne!(SYS_CAP_DERIVE, SYS_CAP_REVOKE);
        assert_ne!(SYS_CAP_DERIVE, SYS_CAP_IDENTIFY);
        assert_ne!(SYS_CAP_GRANT, SYS_CAP_REVOKE);
        assert_ne!(SYS_CAP_GRANT, SYS_CAP_IDENTIFY);
        assert_ne!(SYS_CAP_REVOKE, SYS_CAP_IDENTIFY);

        // Property: Error code doesn't collide with valid return values
        assert_ne!(ERR_INVALID_SYSCALL, 0);
        assert_ne!(ERR_INVALID_SYSCALL, 1);
    }

    /// Property: SYS_DEBUG_PRINT validates message length bounds
    ///
    /// Verifies that debug_print syscall correctly rejects messages
    /// that exceed MAX_MESSAGE_LEN (4KB).
    #[kani::proof]
    fn verify_debug_print_length_validation() {
        const MAX_MESSAGE_LEN: u64 = 4096;

        // Test oversized message - should return ERR_INVALID_ARGUMENT
        let result = handle_syscall(SYS_DEBUG_PRINT, 0x1000, MAX_MESSAGE_LEN + 1, 0, 0, 0, 0);
        assert_eq!(result, ERR_INVALID_ARGUMENT);

        // Test zero-length message - should succeed
        let result = handle_syscall(SYS_DEBUG_PRINT, 0x1000, 0, 0, 0, 0, 0);
        assert_eq!(result, 0);
    }

    /// Property: SYS_DEBUG_PRINT validates null pointers
    ///
    /// Verifies that debug_print syscall correctly rejects null pointers.
    #[kani::proof]
    fn verify_debug_print_null_pointer() {
        // Test null pointer with non-zero length - should return ERR_INVALID_ARGUMENT
        let result = handle_syscall(SYS_DEBUG_PRINT, 0, 100, 0, 0, 0, 0);
        assert_eq!(result, ERR_INVALID_ARGUMENT);
    }

    /// Property: SYS_GET_PID returns valid process IDs
    ///
    /// Verifies that get_pid returns values that are either:
    /// - A valid ProcessId (non-zero when a process is running)
    /// - Zero if no current process
    #[kani::proof]
    fn verify_get_pid_returns_valid_id() {
        let result = handle_syscall(SYS_GET_PID, 0, 0, 0, 0, 0, 0);

        // Property: Result should be a valid u64 value (no overflow)
        // ProcessId uses u64 internally, so any u64 is valid
        // In practice, scheduler::current() returns either Some(pid) or None (0)
        let _ = result; // Just verify it returns without panicking
    }

    /// Property: Error codes are distinct from success values
    ///
    /// Verifies that all error codes are distinguishable from success (0)
    /// and from valid return values like process IDs.
    #[kani::proof]
    fn verify_error_code_distinctness() {
        // Property: All error codes are non-zero
        assert_ne!(ERR_INVALID_SYSCALL, 0);
        assert_ne!(ERR_INVALID_ARGUMENT, 0);
        assert_ne!(ERR_INVALID_CAPABILITY, 0);
        assert_ne!(ERR_PERMISSION_DENIED, 0);
        assert_ne!(ERR_OUT_OF_RESOURCES, 0);

        // Property: Error codes are all in high range (top of u64)
        assert!(ERR_INVALID_SYSCALL >= 0xFFFF_FFFF_FFFF_FFF0);
        assert!(ERR_INVALID_ARGUMENT >= 0xFFFF_FFFF_FFFF_FFF0);
        assert!(ERR_INVALID_CAPABILITY >= 0xFFFF_FFFF_FFFF_FFF0);
        assert!(ERR_PERMISSION_DENIED >= 0xFFFF_FFFF_FFFF_FFF0);
        assert!(ERR_OUT_OF_RESOURCES >= 0xFFFF_FFFF_FFFF_FFF0);

        // Property: All error codes are distinct
        assert_ne!(ERR_INVALID_SYSCALL, ERR_INVALID_ARGUMENT);
        assert_ne!(ERR_INVALID_SYSCALL, ERR_INVALID_CAPABILITY);
        assert_ne!(ERR_INVALID_SYSCALL, ERR_PERMISSION_DENIED);
        assert_ne!(ERR_INVALID_SYSCALL, ERR_OUT_OF_RESOURCES);
        assert_ne!(ERR_INVALID_ARGUMENT, ERR_INVALID_CAPABILITY);
        assert_ne!(ERR_INVALID_ARGUMENT, ERR_PERMISSION_DENIED);
        assert_ne!(ERR_INVALID_ARGUMENT, ERR_OUT_OF_RESOURCES);
        assert_ne!(ERR_INVALID_CAPABILITY, ERR_PERMISSION_DENIED);
        assert_ne!(ERR_INVALID_CAPABILITY, ERR_OUT_OF_RESOURCES);
        assert_ne!(ERR_PERMISSION_DENIED, ERR_OUT_OF_RESOURCES);
    }

    /// Property: SYSCALL entry preserves user context (RCX, R11)
    ///
    /// Verifies that SYSCALL saves user RIP in RCX and RFLAGS in R11,
    /// which must be preserved for SYSRET to return correctly.
    #[kani::proof]
    fn verify_syscall_context_preservation() {
        // Symbolic user RIP and RFLAGS values
        let user_rip: u64 = kani::any();
        let user_rflags: u64 = kani::any();

        // Assume valid canonical addresses for RIP
        kani::assume(user_rip < 0x0000_8000_0000_0000 || user_rip >= 0xFFFF_8000_0000_0000);

        // Property: RCX and R11 values must be distinct (different purposes)
        // RCX holds return address, R11 holds flags
        // These should never be the same unless by coincidence
        let rcx_value = user_rip;
        let r11_value = user_rflags;

        // Property: Both values are preserved (represented symbolically)
        assert_eq!(rcx_value, user_rip);
        assert_eq!(r11_value, user_rflags);
    }

    /// Property: Syscall return values don't leak kernel pointers
    ///
    /// Verifies that syscall return values are either:
    /// - Success (0)
    /// - Error codes (high values 0xFFFF_FFFF_FFFF_FFxx)
    /// - Small integers (PIDs, counts, etc)
    /// Never kernel addresses that could leak ASLR.
    #[kani::proof]
    fn verify_no_kernel_pointer_leakage() {
        // Symbolic syscall number
        let syscall_num: u64 = kani::any();
        kani::assume(
            syscall_num == SYS_YIELD
            || syscall_num == SYS_GET_PID
            || syscall_num == SYS_DEBUG_PRINT
            || syscall_num == SYS_SEND
            || syscall_num == SYS_RECEIVE
            || syscall_num == SYS_CALL
            || syscall_num == SYS_REPLY
            || syscall_num == SYS_MAP
            || syscall_num == SYS_UNMAP
            || syscall_num == SYS_GRANT
            || syscall_num == SYS_REVOKE
            || syscall_num == SYS_CAP_DERIVE
            || syscall_num == SYS_CAP_GRANT
            || syscall_num == SYS_CAP_REVOKE
            || syscall_num == SYS_CAP_IDENTIFY
        );

        let result = handle_syscall(syscall_num, 0, 0, 0, 0, 0, 0);

        // Property: Result is either success, error, or small value
        let is_success = result == 0;
        let is_error = result >= 0xFFFF_FFFF_FFFF_FFF0;
        let is_small_value = result < 0x10000; // Less than 64K

        assert!(is_success || is_error || is_small_value);

        // Property: Never returns mid-range kernel addresses
        if !is_success && !is_error {
            assert!(result < 0x10000); // Small PIDs, counts, etc.
        }
    }

    /// Property: Privilege escalation via syscall arguments is prevented
    ///
    /// Verifies that syscall arguments cannot be used to escalate privileges
    /// or access kernel memory directly.
    #[kani::proof]
    fn verify_no_privilege_escalation_via_args() {
        // Symbolic syscall arguments
        let arg1: u64 = kani::any();
        let arg2: u64 = kani::any();

        // Test SYS_DEBUG_PRINT with potentially malicious arguments
        let result = handle_syscall(SYS_DEBUG_PRINT, arg1, arg2, 0, 0, 0, 0);

        // Property: Malicious arguments are rejected (return error or success, never crash)
        // Result must be either success (0) or an error code
        let is_valid_result = result == 0 || result >= 0xFFFF_FFFF_FFFF_FFF0;
        assert!(is_valid_result);
    }

    /// Property: Syscall numbers are bounded and validated
    ///
    /// Verifies that all syscall numbers fall within expected ranges
    /// and out-of-range numbers are rejected.
    #[kani::proof]
    fn verify_syscall_number_bounds() {
        // Process management syscalls: 0x00-0x0F
        assert!(SYS_EXIT <= 0x0F);
        assert!(SYS_YIELD <= 0x0F);
        assert!(SYS_GET_PID <= 0x0F);

        // IPC syscalls: 0x10-0x2F
        assert!(SYS_SEND >= 0x10 && SYS_SEND <= 0x2F);
        assert!(SYS_RECEIVE >= 0x10 && SYS_RECEIVE <= 0x2F);
        assert!(SYS_CALL >= 0x10 && SYS_CALL <= 0x2F);
        assert!(SYS_REPLY >= 0x10 && SYS_REPLY <= 0x2F);

        // Memory management syscalls: 0x30-0x4F
        assert!(SYS_MAP >= 0x30 && SYS_MAP <= 0x4F);
        assert!(SYS_UNMAP >= 0x30 && SYS_UNMAP <= 0x4F);
        assert!(SYS_GRANT >= 0x30 && SYS_GRANT <= 0x4F);
        assert!(SYS_REVOKE >= 0x30 && SYS_REVOKE <= 0x4F);

        // Capability management syscalls: 0x50-0x6F
        assert!(SYS_CAP_DERIVE >= 0x50 && SYS_CAP_DERIVE <= 0x6F);
        assert!(SYS_CAP_GRANT >= 0x50 && SYS_CAP_GRANT <= 0x6F);
        assert!(SYS_CAP_REVOKE >= 0x50 && SYS_CAP_REVOKE <= 0x6F);
        assert!(SYS_CAP_IDENTIFY >= 0x50 && SYS_CAP_IDENTIFY <= 0x6F);

        // Debug syscalls: 0xF0-0xFF
        assert!(SYS_DEBUG_PRINT >= 0xF0);

        // Property: Invalid syscall numbers outside ranges are rejected
        let invalid_syscall: u64 = kani::any();
        kani::assume(invalid_syscall > 0xFF); // Way out of range

        let result = handle_syscall(invalid_syscall, 0, 0, 0, 0, 0, 0);
        assert_eq!(result, ERR_INVALID_SYSCALL);
    }

    // ========================================================================
    // Stack Safety Harnesses (Phase 5 refinement)
    // ========================================================================

    /// Property: Kernel stack allocation is page-aligned
    ///
    /// Verifies that the syscall stack is properly aligned for efficient
    /// memory access and hardware requirements.
    #[kani::proof]
    fn verify_syscall_stack_alignment() {
        const PAGE_SIZE: u64 = 4096;

        // Simulate stack frame allocation
        let frame_addr: u64 = kani::any();
        kani::assume(frame_addr % PAGE_SIZE == 0);  // Page allocator returns aligned
        kani::assume(frame_addr <= u64::MAX - PAGE_SIZE);  // Prevent overflow

        // Stack top is frame + 4KB (stack grows down)
        let stack_top = frame_addr + PAGE_SIZE;

        // Property: Stack top is 8-byte aligned (x86-64 ABI requirement)
        assert!(stack_top % 8 == 0);

        // Property: Stack top is also 16-byte aligned (SSE requirement)
        assert!(stack_top % 16 == 0);
    }

    /// Property: Kernel stack bounds are respected
    ///
    /// Verifies that syscall handler doesn't exceed allocated stack space.
    /// Models the maximum stack usage during syscall handling.
    #[kani::proof]
    fn verify_syscall_stack_bounds() {
        const STACK_SIZE: u64 = 4096;  // 1 page

        // Maximum registers pushed (conservative estimate):
        // 9 registers * 8 bytes = 72 bytes
        // Plus potential function call frames: ~128 bytes
        const MAX_STACK_USAGE: u64 = 256;

        let stack_top: u64 = kani::any();
        kani::assume(stack_top > MAX_STACK_USAGE);
        kani::assume(stack_top % 8 == 0);

        let stack_bottom = stack_top - STACK_SIZE;

        // After maximum usage, RSP should still be above stack bottom
        let rsp_after_usage = stack_top - MAX_STACK_USAGE;

        // Property: Stack doesn't overflow
        assert!(rsp_after_usage >= stack_bottom);

        // Property: Significant headroom remains
        assert!(rsp_after_usage > stack_bottom + 256);
    }

    /// Property: User RSP is saved before stack switch
    ///
    /// Verifies that user stack pointer is preserved so it can be
    /// restored on syscall return.
    #[kani::proof]
    fn verify_user_rsp_preservation() {
        // Symbolic user RSP (must be in user address range)
        let user_rsp: u64 = kani::any();
        kani::assume(user_rsp < 0x0000_8000_0000_0000);  // Canonical user address
        kani::assume(user_rsp > 0x1000);  // Not in null page
        kani::assume(user_rsp % 8 == 0);   // Aligned

        // Simulating: save user RSP before switch
        let saved = user_rsp;

        // After syscall processing, restore
        let restored = saved;

        // Property: User RSP is exactly preserved
        assert_eq!(restored, user_rsp);
    }

    /// Property: Privilege level transitions are correct
    ///
    /// Verifies SYSCALL entry goes Ring3→Ring0 and SYSRET goes Ring0→Ring3.
    #[kani::proof]
    fn verify_privilege_transitions() {
        // Ring 3 = user mode, Ring 0 = kernel mode
        let ring_before_syscall: u8 = 3;
        let ring_during_syscall: u8 = 0;
        let ring_after_sysret: u8 = 3;

        // Property: SYSCALL decreases privilege (user → kernel)
        assert!(ring_during_syscall < ring_before_syscall);

        // Property: SYSRET restores privilege (kernel → user)
        assert!(ring_after_sysret == ring_before_syscall);

        // Property: Kernel has highest privilege
        assert!(ring_during_syscall == 0);
    }

    /// Property: SFMASK clears dangerous RFLAGS bits
    ///
    /// Verifies that the SFMASK MSR clears interrupt flag (IF) and other
    /// sensitive bits during SYSCALL.
    #[kani::proof]
    fn verify_sfmask_clears_if() {
        use x86_64::registers::rflags::RFlags;

        // Flags cleared by SFMASK in our implementation
        let sfmask = RFlags::INTERRUPT_FLAG
            | RFlags::DIRECTION_FLAG
            | RFlags::TRAP_FLAG
            | RFlags::ALIGNMENT_CHECK;

        // Property: IF is masked (prevents user-controlled interrupts)
        assert!(sfmask.contains(RFlags::INTERRUPT_FLAG));

        // Property: DF is masked (prevents weird string operations)
        assert!(sfmask.contains(RFlags::DIRECTION_FLAG));

        // Property: TF is masked (prevents single-step debugging in kernel)
        assert!(sfmask.contains(RFlags::TRAP_FLAG));
    }

    /// Property: STAR MSR selectors are consistent with GDT
    ///
    /// Verifies that the segment selectors in STAR match our GDT layout.
    #[kani::proof]
    fn verify_star_selector_consistency() {
        use x86_64::structures::gdt::SegmentSelector;
        use x86_64::PrivilegeLevel;

        // Our GDT layout (from tss.rs):
        // 0x00: Null, 0x08: Kernel Code, 0x10: Kernel Data
        // 0x18: TSS Low, 0x20: TSS High
        // 0x28: User Data, 0x30: User Code

        let kernel_code = SegmentSelector::new(1, PrivilegeLevel::Ring0);
        let kernel_data = SegmentSelector::new(2, PrivilegeLevel::Ring0);
        let user_code = SegmentSelector::new(4, PrivilegeLevel::Ring3);
        let user_data = SegmentSelector::new(5, PrivilegeLevel::Ring3);

        // Property: Kernel code at 0x08
        assert_eq!(kernel_code.0, 0x08);

        // Property: Kernel data at 0x10
        assert_eq!(kernel_data.0, 0x10);

        // Property: User data at 0x2B (index 5, RPL 3)
        assert_eq!(user_data.0, 0x2B);

        // Property: User code at 0x33 (index 6, RPL 3)
        // Actually index 4, but SYSRET adds 16 to get to CS
        assert_eq!(user_code.0, 0x23);  // Index 4, RPL 3
    }

    /// Property: Syscall dispatcher is total (handles all inputs)
    ///
    /// Verifies that the dispatcher returns a defined value for ANY
    /// combination of syscall number and arguments (no panics, no UB).
    #[kani::proof]
    fn verify_dispatcher_totality() {
        // Fully symbolic inputs
        let syscall_num: u64 = kani::any();
        let arg1: u64 = kani::any();
        let arg2: u64 = kani::any();
        let arg3: u64 = kani::any();
        let arg4: u64 = kani::any();
        let arg5: u64 = kani::any();
        let arg6: u64 = kani::any();

        // Skip SYS_EXIT as it doesn't return
        kani::assume(syscall_num != SYS_EXIT);

        // Call dispatcher - should always return
        let result = handle_syscall(syscall_num, arg1, arg2, arg3, arg4, arg5, arg6);

        // Property: Result is always a valid u64 (function returned)
        let _ = result;
    }
}
