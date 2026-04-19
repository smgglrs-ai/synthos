//! Process Context Switching
//!
//! Handles saving and restoring CPU state when switching between processes.

use crate::scheduler::ProcessContext;

/// Switch from current process to next process
///
/// # Safety
/// Caller must ensure pointers are valid and contexts point to proper memory.
#[unsafe(naked)]
pub unsafe extern "C" fn switch_context(
    _old_context: *mut Option<ProcessContext>,
    _new_context: &ProcessContext,
) -> ! {
    core::arch::naked_asm!(
        // Save old context if not null (RDI = old_context)
        "test rdi, rdi",
        "jz 2f",
        
        // Set Some discriminant
        "mov byte ptr [rdi], 1",
        "lea rax, [rdi + 8]",
        
        // Save RIP (return address)
        "mov r10, [rsp]",
        "mov [rax], r10",
        
        // Save RSP
        "lea r10, [rsp + 8]",
        "mov [rax + 8], r10",
        
        // Save RFLAGS
        "pushfq",
        "pop r10",
        "mov [rax + 16], r10",
        
        "2:",
        // Load new context (RSI = new_context)
        "mov rax, [rsi]",      // Load RIP
        "mov rsp, [rsi + 8]",  // Load RSP
        "push qword ptr [rsi + 16]",  // Push RFLAGS
        "popfq",               // Restore RFLAGS
        "jmp rax",             // Jump to RIP
    )
}

/// Start a new process for the first time
///
/// Transitions from Ring 0 (kernel mode) to Ring 3 (user mode) via IRETQ.
///
/// # Safety
/// Context must point to valid memory with proper stack and entry point.
/// User segments (0x2B data, 0x33 code) must be present in GDT.
#[unsafe(naked)]
pub unsafe extern "C" fn start_process(_context: &ProcessContext) -> ! {
    core::arch::naked_asm!(
        // RDI = context pointer
        // Load context values
        "mov rax, [rdi]",      // RIP (entry point)
        "mov rcx, [rdi + 8]",  // RSP (stack pointer)
        "mov rdx, [rdi + 16]", // RFLAGS

        // CRITICAL: Initialize user segment registers BEFORE IRET
        // (Linux, xv6, SBUnix all do this explicitly)
        "mov r8, 0x2b",        // User data segment selector
        "mov ds, r8w",         // Data segment
        "mov es, r8w",         // Extra segment
        "mov fs, r8w",         // FS segment
        "mov gs, r8w",         // GS segment

        // Build IRET frame on kernel stack to transition to Ring 3
        // Stack layout (bottom to top):
        //   SS (user data segment: 0x2B)
        //   RSP (user stack pointer)
        //   RFLAGS
        //   CS (user code segment: 0x33)
        //   RIP (entry point)

        // Push SS (user data segment)
        "push 0x2b",

        // Push RSP (user stack)
        "push rcx",

        // Push RFLAGS
        "push rdx",

        // Push CS (user code segment)
        "push 0x33",

        // Push RIP (entry point)
        "push rax",

        // Clear all registers for clean start
        "xor rbx, rbx",
        "xor rcx, rcx",
        "xor rdx, rdx",
        "xor rsi, rsi",
        "xor rdi, rdi",
        "xor rbp, rbp",
        "xor r8, r8",
        "xor r9, r9",
        "xor r10, r10",
        "xor r11, r11",
        "xor r12, r12",
        "xor r13, r13",
        "xor r14, r14",
        "xor r15, r15",
        "xor rax, rax",  // Clear RAX too

        // Transition to Ring 3 via IRETQ
        "iretq",
    )
}

#[cfg(kani)]
mod verification {
    use super::*;
    use catalyst_verified::{VirtAddr, PAGE_SIZE};

    #[kani::proof]
    fn verify_context_offsets_for_assembly() {
        use core::mem::offset_of;
        assert_eq!(offset_of!(ProcessContext, rip), 0);
        assert_eq!(offset_of!(ProcessContext, rsp), 8);
        assert_eq!(offset_of!(ProcessContext, rflags), 16);
    }

    #[kani::proof]
    fn verify_context_size_for_assembly() {
        assert_eq!(core::mem::size_of::<ProcessContext>(), 24);
    }

    #[kani::proof]
    fn verify_option_context_layout() {
        let size = core::mem::size_of::<Option<ProcessContext>>();
        let align = core::mem::align_of::<Option<ProcessContext>>();
        assert_eq!(size, 32);
        assert_eq!(align, 8);
    }

    #[kani::proof]
    fn verify_context_rip_validity() {
        let entry = VirtAddr::new(0x400000);
        let stack = VirtAddr::new(0x7000_0000);
        let ctx = ProcessContext::new(entry, stack);
        
        assert!(ctx.rip > 0);
        assert_eq!(ctx.rip % 4, 0);
    }

    #[kani::proof]
    fn verify_context_rsp_validity() {
        let entry = VirtAddr::new(0x400000);
        let stack_base = 0x7000_0000u64;
        let stack_top = stack_base + PAGE_SIZE as u64;
        let stack = VirtAddr::new(stack_top as usize);
        let ctx = ProcessContext::new(entry, stack);
        
        assert_eq!(ctx.rsp, stack_top);
        assert!(ctx.rsp >= stack_base);
    }

    #[kani::proof]
    fn verify_context_rflags_if_bit() {
        let entry = VirtAddr::new(0x400000);
        let stack = VirtAddr::new(0x7000_0000);
        let ctx = ProcessContext::new(entry, stack);
        
        const IF_BIT: u64 = 1 << 9;
        assert_eq!(ctx.rflags & IF_BIT, IF_BIT);
    }

    #[kani::proof]
    fn verify_context_rflags_reserved_bit() {
        let entry = VirtAddr::new(0x400000);
        let stack = VirtAddr::new(0x7000_0000);
        let ctx = ProcessContext::new(entry, stack);
        
        const RESERVED_BIT: u64 = 1 << 1;
        assert_eq!(ctx.rflags & RESERVED_BIT, RESERVED_BIT);
    }
}
