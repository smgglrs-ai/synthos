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

/// Syscall entry point (naked function)
///
/// This function is called directly by the SYSCALL instruction.
/// We must:
/// 1. Save user context
/// 2. Switch to kernel stack
/// 3. Call high-level handler
/// 4. Restore user context
/// 5. Return with SYSRETQ
#[unsafe(naked)]
extern "C" fn syscall_entry() -> ! {
    core::arch::naked_asm!(
        // At this point:
        // - RCX = user RIP (return address)
        // - R11 = user RFLAGS
        // - RAX = syscall number
        // - RDI, RSI, RDX, R10, R8, R9 = arguments
        // - RSP = user stack (not switched yet!)
        //
        // We need to:
        // 1. Switch to kernel stack
        // 2. Save user context
        // 3. Call handler
        // 4. Restore and return

        // TODO: For now, this is a placeholder
        // Real implementation needs:
        // - SWAPGS to access per-CPU kernel data
        // - Load kernel stack from TSS or GS-relative memory
        // - Save all user registers
        // - Call handle_syscall
        // - Restore all registers
        // - SWAPGS back
        // - SYSRETQ

        // Temporary implementation: just return error
        "mov rax, {err}",
        "sysretq",

        err = const ERR_INVALID_SYSCALL
    )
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

        // Not yet implemented
        _ => {
            crate::serial_println!("Syscall: Unknown syscall {:#x}", syscall_num);
            ERR_INVALID_SYSCALL
        }
    }
}

/// Syscall implementations

fn sys_exit(code: u32) -> ! {
    crate::serial_println!("Syscall: Process exiting with code {}", code);
    // TODO: Actually terminate the process
    loop {
        x86_64::instructions::hlt();
    }
}

fn sys_yield() -> u64 {
    crate::serial_println!("Syscall: Process yielding");
    // TODO: Yield to scheduler
    0
}

fn sys_get_pid() -> u64 {
    crate::serial_println!("Syscall: Get PID");
    // TODO: Return actual PID
    1
}

fn sys_debug_print(msg_ptr: u64, msg_len: u64) -> u64 {
    crate::serial_println!("Syscall: Debug print ptr={:#x} len={}", msg_ptr, msg_len);
    // TODO: Validate and print message
    0
}
