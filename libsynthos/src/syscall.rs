//! Raw syscall invocation via x86-64 `syscall` instruction
//!
//! This module provides the low-level interface to kernel syscalls.
//! All functions here are unsafe - use the safe wrappers in other modules instead.

/// Syscall numbers (must match catalyst/src/syscall/numbers.rs)
/// Process Management (0x00-0x0F)
pub const SYS_EXIT: u64 = 0x00;
pub const SYS_YIELD: u64 = 0x01;
pub const SYS_SLEEP: u64 = 0x02;
pub const SYS_GETPID: u64 = 0x03;

/// IPC (0x10-0x2F)
pub const SYS_SEND: u64 = 0x10;
pub const SYS_RECEIVE: u64 = 0x11;
pub const SYS_CALL: u64 = 0x12;
pub const SYS_REPLY: u64 = 0x13;

/// Debug/Info (0xF0-0xFF)
pub const SYS_DEBUG_PRINT: u64 = 0xF0;

/// Invoke a syscall with up to 6 arguments
///
/// # Safety
/// Caller must ensure:
/// - Syscall number is valid
/// - Arguments match the syscall's expected types
/// - Pointers (if any) are valid and properly aligned
#[inline(always)]
pub(crate) unsafe fn invoke(
    num: u64,
    arg1: u64,
    arg2: u64,
    arg3: u64,
    arg4: u64,
    arg5: u64,
    arg6: u64,
) -> u64 {
    let ret: u64;
    core::arch::asm!(
        "syscall",
        inlateout("rax") num => ret,
        in("rdi") arg1,
        in("rsi") arg2,
        in("rdx") arg3,
        in("r10") arg4,  // SYSCALL uses R10, not RCX
        in("r8") arg5,
        in("r9") arg6,
        lateout("rcx") _,  // Clobbered (saved RIP)
        lateout("r11") _,  // Clobbered (saved RFLAGS)
        options(nostack, preserves_flags)
    );
    ret
}
