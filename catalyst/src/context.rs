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
        // Mark as kernel-mode context
        "mov byte ptr [rax + 80], 0",

        "2:",
        // Load new context (RSI = new_context)
        "mov rax, [rsi]",      // Load RIP
        "mov rsp, [rsi + 8]",  // Load RSP
        "push qword ptr [rsi + 16]",  // Push RFLAGS
        "popfq",               // Restore RFLAGS
        "jmp rax",             // Jump to RIP
    )
}

/// Save old kernel context, then resume a user-mode process via IRETQ.
/// Used when resuming a process that was voluntarily yielded or blocked.
#[unsafe(naked)]
pub unsafe extern "C" fn resume_to_user(
    _old_context: *mut Option<ProcessContext>,
    _new_context: &ProcessContext,
) -> ! {
    core::arch::naked_asm!(
        // Save old kernel context (same as switch_context)
        "test rdi, rdi",
        "jz 2f",
        "mov byte ptr [rdi], 1",
        "lea rax, [rdi + 8]",
        "mov r10, [rsp]",
        "mov [rax], r10",
        "lea r10, [rsp + 8]",
        "mov [rax + 8], r10",
        "pushfq",
        "pop r10",
        "mov [rax + 16], r10",
        // Mark as kernel-mode context for correct resume path
        "mov byte ptr [rax + 80], 0",
        "2:",

        // Load new user-mode context via IRETQ
        // RSI = new_context: rip(0), rsp(8), rflags(16), rax(24),
        //   rbx(32), rbp(40), r12(48), r13(56), r14(64), r15(72)

        // Restore callee-saved registers first (before we clobber RSI)
        "mov rbx, [rsi + 32]",
        "mov rbp, [rsi + 40]",
        "mov r12, [rsi + 48]",
        "mov r13, [rsi + 56]",
        "mov r14, [rsi + 64]",
        "mov r15, [rsi + 72]",

        // Save rsi (context pointer) to r10 before loading temp values
        "mov r10, rsi",

        // Load IRETQ-needed values into temp registers
        "mov rax, [r10 + 24]",    // RAX = syscall number or return value
        "mov rcx, [r10]",         // RCX = user RIP (temp)
        "mov rdx, [r10 + 8]",    // RDX = user RSP (temp)
        "mov r8, [r10 + 16]",    // R8 = user RFLAGS (temp)

        // Set user segment registers
        "mov r9, 0x2b",
        "mov ds, r9w",
        "mov es, r9w",
        "mov fs, r9w",
        "swapgs",

        // Build IRETQ frame: SS, RSP, RFLAGS, CS, RIP
        "push 0x2b",
        "push rdx",
        "push r8",
        "push 0x33",
        "push rcx",

        // Restore rdi/rsi from saved context for syscall re-execution
        "mov rdi, [r10 + 88]",
        "mov rsi, [r10 + 96]",

        // Restore RCX/R11 from the saved context (SYNTHOS-078: they hold
        // live user values across timer preemption; zeroing them corrupted
        // user loop state). The IRETQ frame was already pushed above, so
        // RCX is free to reload here.
        "mov rcx, [r10 + 136]",
        "mov r11, [r10 + 144]",

        // Restore RDX/R8/R9/R10 from the saved context (SYNTHOS-086
        // slice (a) finding — the 078 bug class extended to the
        // remaining caller-saved registers). The zeroing below
        // destroyed any user value the compiler kept live across a
        // BLOCKING syscall: libsynthos's invoke declares these
        // registers input-only (preserved), so user code legitimately
        // holds live variables in them across sleep/call. Observed as
        // a live ProcessId becoming 0 after process::sleep. The
        // IRETQ frame is already pushed; R10 still holds the context
        // pointer, so it is restored LAST.
        "mov rdx, [r10 + 104]",
        "mov r8, [r10 + 120]",
        "mov r9, [r10 + 128]",
        "mov r10, [r10 + 112]",

        "iretq",
    )
}

/// Start or resume a user process via IRETQ.
/// Restores RAX + callee-saved registers from context.
#[unsafe(naked)]
pub unsafe extern "C" fn start_process(_context: &ProcessContext) -> ! {
    core::arch::naked_asm!(
        // RDI = context: rip(0), rsp(8), rflags(16), rax(24),
        //   rbx(32), rbp(40), r12(48), r13(56), r14(64), r15(72)

        // Restore callee-saved registers (0 for first start, saved values for resume)
        "mov rbx, [rdi + 32]",
        "mov rbp, [rdi + 40]",
        "mov r12, [rdi + 48]",
        "mov r13, [rdi + 56]",
        "mov r14, [rdi + 64]",
        "mov r15, [rdi + 72]",

        // Save rdi (context pointer) to r10 before we start using temp regs
        "mov r10, rdi",

        "mov rax, [r10 + 24]",  // RAX = syscall number or return value
        "mov rcx, [r10]",       // RCX = RIP (temp)
        "mov rdx, [r10 + 8]",   // RDX = RSP (temp)
        "mov r8, [r10 + 16]",   // R8 = RFLAGS (temp)

        "mov r9, 0x2b",
        "mov ds, r9w",
        "mov es, r9w",
        "mov fs, r9w",
        "swapgs",

        "push 0x2b",
        "push rdx",
        "push r8",
        "push 0x33",
        "push rcx",

        // Restore rdi from saved context (offset 88) for syscall re-execution
        "mov rdi, [r10 + 88]",
        "mov rsi, [r10 + 96]",

        // Restore RCX/R11 from the saved context (SYNTHOS-078)
        "mov rcx, [r10 + 136]",
        "mov r11, [r10 + 144]",

        // Restore RDX/R8/R9/R10 from the saved context (SYNTHOS-086
        // slice (a) — same fix as resume_to_user; see the comment
        // there. R10 holds the context pointer until last.)
        "mov rdx, [r10 + 104]",
        "mov r8, [r10 + 120]",
        "mov r9, [r10 + 128]",
        "mov r10, [r10 + 112]",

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
        assert_eq!(offset_of!(ProcessContext, rax), 24);
        assert_eq!(offset_of!(ProcessContext, rbx), 32);
        assert_eq!(offset_of!(ProcessContext, rbp), 40);
        assert_eq!(offset_of!(ProcessContext, r12), 48);
        assert_eq!(offset_of!(ProcessContext, r13), 56);
        assert_eq!(offset_of!(ProcessContext, r14), 64);
        assert_eq!(offset_of!(ProcessContext, r15), 72);
        assert_eq!(offset_of!(ProcessContext, user_mode), 80);
        assert_eq!(offset_of!(ProcessContext, rdi), 88);
        assert_eq!(offset_of!(ProcessContext, rsi), 96);
        assert_eq!(offset_of!(ProcessContext, rcx), 136);
        assert_eq!(offset_of!(ProcessContext, r11), 144);
    }

    #[kani::proof]
    fn verify_context_size_for_assembly() {
        assert_eq!(core::mem::size_of::<ProcessContext>(), 152);
    }

    #[kani::proof]
    fn verify_option_context_layout() {
        let size = core::mem::size_of::<Option<ProcessContext>>();
        let align = core::mem::align_of::<Option<ProcessContext>>();
        // 18 u64 fields (144B) + user_mode bool (niche for the Option)
        // = 152B. SYNTHOS-078 added rcx/r11 (this assertion said 160
        // before them and went stale — the catalyst kani suite has not
        // been runnable since the slice (b) runtime-tables change, so
        // the drift was invisible).
        assert_eq!(size, 152);
        assert_eq!(align, 8);
    }

    #[kani::proof]
    fn verify_context_rip_validity() {
        let entry = VirtAddr::new(0x1000000);
        let stack = VirtAddr::new(0x7000_0000);
        let ctx = ProcessContext::new(entry, stack);
        
        assert!(ctx.rip > 0);
        assert_eq!(ctx.rip % 4, 0);
    }

    #[kani::proof]
    fn verify_context_rsp_validity() {
        let entry = VirtAddr::new(0x1000000);
        let stack_base = 0x7000_0000u64;
        let stack_top = stack_base + PAGE_SIZE as u64;
        let stack = VirtAddr::new(stack_top as usize);
        let ctx = ProcessContext::new(entry, stack);
        
        assert_eq!(ctx.rsp, stack_top);
        assert!(ctx.rsp >= stack_base);
    }

    #[kani::proof]
    fn verify_context_rflags_if_bit() {
        let entry = VirtAddr::new(0x1000000);
        let stack = VirtAddr::new(0x7000_0000);
        let ctx = ProcessContext::new(entry, stack);
        
        const IF_BIT: u64 = 1 << 9;
        assert_eq!(ctx.rflags & IF_BIT, IF_BIT);
    }

    #[kani::proof]
    fn verify_context_rflags_reserved_bit() {
        let entry = VirtAddr::new(0x1000000);
        let stack = VirtAddr::new(0x7000_0000);
        let ctx = ProcessContext::new(entry, stack);
        
        const RESERVED_BIT: u64 = 1 << 1;
        assert_eq!(ctx.rflags & RESERVED_BIT, RESERVED_BIT);
    }
}
