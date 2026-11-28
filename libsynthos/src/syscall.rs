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
pub const SYS_SPAWN: u64 = 0x04;
pub const SYS_SPAWN_DATA: u64 = 0x05;

/// Real-time scheduling (SYNTHOS-082)
pub const SYS_RT_ADMIT: u64 = 0x06;
pub const SYS_RT_RELEASE: u64 = 0x07;
pub const SYS_RT_UTILIZATION: u64 = 0x08;

/// IPC (0x10-0x2F)
pub const SYS_SEND: u64 = 0x10;
pub const SYS_RECEIVE: u64 = 0x11;
pub const SYS_CALL: u64 = 0x12;
pub const SYS_REPLY: u64 = 0x13;

/// Memory Management (0x30-0x3F)
pub const SYS_MAP: u64 = 0x30;
pub const SYS_UNMAP: u64 = 0x31;
pub const SYS_GRANT: u64 = 0x32;
pub const SYS_REVOKE: u64 = 0x33;
pub const SYS_SHM_CREATE: u64 = 0x34;

/// Capability Management (0x50-0x5F)
pub const SYS_CAP_DERIVE: u64 = 0x50;
pub const SYS_CAP_GRANT: u64 = 0x51;
pub const SYS_CAP_REVOKE: u64 = 0x52;
pub const SYS_CAP_IDENTIFY: u64 = 0x53;

/// Filesystem (0x80-0x8F)
pub const SYS_OPEN: u64 = 0x80;
pub const SYS_READ: u64 = 0x81;
pub const SYS_WRITE: u64 = 0x82;
pub const SYS_CLOSE: u64 = 0x83;
pub const SYS_STAT: u64 = 0x84;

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
