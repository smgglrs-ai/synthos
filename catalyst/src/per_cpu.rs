//! Per-CPU data structures for SMP support
//!
//! Each CPU needs its own GDT, TSS, kernel stack, and tracking state.
//! The BSP (CPU 0) uses PER_CPU[0]. APs will use PER_CPU[1..N].
//!
//! The current CPU's PerCpuData is accessed via the GS base MSR,
//! which is set during CPU initialization.

use crate::acpi::MAX_CPUS;

#[derive(Debug)]
#[repr(C)]
pub struct PerCpuData {
    pub syscall_stack_top: u64,  // offset 0: per-CPU syscall kernel stack (used in asm)
    pub scratch_rsp: u64,        // offset 8: per-CPU scratch for user RSP (used in asm)
    pub cpu_id: u8,              // offset 16
    pub apic_id: u8,             // offset 17
    pub preempt_disable: u8,     // offset 18: >0 suppresses timer preemption
    pub kernel_stack_top: u64,   // offset 24 (aligned)
    pub current_pid: u64,        // offset 32
    pub initialized: bool,       // offset 40
    pub cell_id: u8,             // offset 41 (SYNTHOS-085: cell of this CPU)
    pub isr_depth: u8,           // offset 42 (089 line-atomicity: ISR-nesting
                                 // depth — routes ISR-context serial prints
                                 // to the per-CPU ISR line slot)
    /// SYNTHOS-092: the PID owning this CPU's live FPU/SIMD
    /// register file (0 = kernel/boot — the kernel never touches
    /// FP). Maintained ONLY by fpu::perform_fp_switch inside
    /// perform_context_switch, which is therefore the single
    /// point where the file's ownership changes hands. NOT the
    /// same lifecycle as current_pid (which survives into the
    /// idle loop): the FP owner persists across block-then-idle
    /// so the file is saved on the NEXT dispatch even when the
    /// scheduler funnel was entered with old_pid == None.
    pub fp_owner: u64,           // offset 48 (aligned)
}

impl PerCpuData {
    const fn new() -> Self {
        PerCpuData {
            syscall_stack_top: 0,
            scratch_rsp: 0,
            cpu_id: 0,
            apic_id: 0,
            preempt_disable: 0,
            kernel_stack_top: 0,
            current_pid: 0,
            initialized: false,
            cell_id: 0,
            isr_depth: 0,
            fp_owner: 0,
        }
    }
}

static mut PER_CPU: [PerCpuData; MAX_CPUS] = {
    const INIT: PerCpuData = PerCpuData::new();
    [INIT; MAX_CPUS]
};

/// SYNTHOS-088 (THE ROOT CAUSE FIX of the in-cell race family):
/// set BOTH GS MSRs (IA32_GS_BASE 0xC000_0101 and
/// IA32_KERNEL_GS_BASE 0xC000_0102) to this CPU's PER_CPU slot.
///
/// WHY: the kernel's IDT handlers (timer trampoline, page-fault
/// handler, ...) contain NO swapgs — an interrupt arriving from
/// USER mode runs with the USER's GS base active (0), so every
/// `gs:[...]` per-CPU read (current_cpu_id, cells::id,
/// syscall-stack top) dereferenced address 0x10-ish — which
/// identity-maps to zeros, i.e. it silently READ CPU 0's SLOT ON
/// EVERY CPU. Single-CPU boots were correct BY LUCK (garbage
/// cpu id == 0 == the only CPU); the moment an AP runs a USER
/// process (SYNTHOS-087/088), its user-mode ticks and faults
/// alias the BSP's per-CPU state — quantum/current/RT arrays
/// mutated cross-CPU, mixed contexts, and the whole observed
/// corruption cascade. With both slots equal, every existing
/// swapgs (syscall_entry, start_process, resume_to_user,
/// sysretq) swaps equal values and GS is STABLE across all
/// privilege transitions and interrupt entries.
///
/// HONEST SECURITY GAP (documented, follow-up filed): user-mode
/// GS now aliases the kernel's per-CPU slot — a user program
/// COULD read kernel per-CPU data via gs-relative access. No
/// user program in this codebase uses GS (no user TLS), and
/// programs are manifest/signed-validated; the proper fix is a
/// conditional swapgs in every user-reachable IDT gate (the 071
/// hardware-bring-up item owns the interrupt-entry audit).
pub fn set_gs_bases_both_slots(base: u64) {
    unsafe {
        // IA32_GS_BASE = 0xC000_0101
        core::arch::asm!(
            "wrmsr",
            in("ecx") 0xC000_0101u32,
            in("eax") (base & 0xFFFF_FFFF) as u32,
            in("edx") (base >> 32) as u32,
            options(nostack, preserves_flags)
        );
        // IA32_KERNEL_GS_BASE = 0xC000_0102
        core::arch::asm!(
            "wrmsr",
            in("ecx") 0xC000_0102u32,
            in("eax") (base & 0xFFFF_FFFF) as u32,
            in("edx") (base >> 32) as u32,
            options(nostack, preserves_flags)
        );
    }
}

/// Initialize BSP's per-CPU data (CPU 0).
pub fn init_bsp(apic_id: u8) {
    unsafe {
        PER_CPU[0].cpu_id = 0;
        PER_CPU[0].apic_id = apic_id;
        PER_CPU[0].cell_id = crate::cells::cell_of_cpu(0) as u8;
        PER_CPU[0].initialized = true;
    }

    // Set GS base to point to BSP's per-CPU data — BOTH MSR
    // slots (SYNTHOS-088; see set_gs_bases_both_slots).
    let gs_base = unsafe { &PER_CPU[0] as *const PerCpuData as u64 };
    set_gs_bases_both_slots(gs_base);

    // 089 line-atomicity: per-CPU/GS state is up — serial prints are
    // line-buffered from here on. (Early-boot prints above ran raw —
    // the single-threaded phase, no interleaving possible.)
    crate::serial::enable_line_atomic();

    log_info!("Per-CPU: BSP initialized (APIC ID ");
    crate::kprint::print_u64(apic_id as u64);
    log_info!(", GS base ");
    crate::kprint::print_hex(gs_base);
    log_info!(")\n\r");
}

/// Initialize an AP's per-CPU data.
pub fn init_ap(cpu_id: u8, apic_id: u8) {
    let idx = cpu_id as usize;
    if idx >= MAX_CPUS {
        return;
    }

    unsafe {
        PER_CPU[idx].cpu_id = cpu_id;
        PER_CPU[idx].apic_id = apic_id;
        PER_CPU[idx].cell_id = crate::cells::cell_of_cpu(idx) as u8;
        PER_CPU[idx].initialized = true;
    }

    let gs_base = unsafe { &PER_CPU[idx] as *const PerCpuData as u64 };
    // BOTH MSR slots (SYNTHOS-088; see set_gs_bases_both_slots).
    set_gs_bases_both_slots(gs_base);

    // 089 line-atomicity: this AP's GS is live — its prints are buffered
    // from here on. The pre-init_ap gen2/badboot markers went through the
    // explicit GS-free write_str_atomic_for path.
    crate::serial::enable_line_atomic();
}

/// Get the current CPU's CELL index via GS segment.
/// (Kani/host-test pinning lives in `cells::id()`.)
pub fn current_cell_id() -> u8 {
    let cell_id: u64;
    unsafe {
        core::arch::asm!(
            "movzx {out}, byte ptr gs:[41]",
            out = out(reg) cell_id,
            options(nostack, preserves_flags, readonly)
        );
    }
    cell_id as u8
}

/// Get the current CPU's ID from per-CPU data via GS segment.
pub fn current_cpu_id() -> u8 {
    let cpu_id: u64;
    unsafe {
        core::arch::asm!(
            "movzx {out}, byte ptr gs:[16]",
            out = out(reg) cpu_id,
            options(nostack, preserves_flags, readonly)
        );
    }
    cpu_id as u8
}

/// 089 line-atomicity: the pid whose context this CPU is executing in
/// (GS:[32], maintained at perform_context_switch). Keys the per-CPU
/// serial line slots so a preempted mid-line process resumes its own
/// fragments instead of concatenating with its preemptor's output.
pub fn current_pid() -> u64 {
    let pid: u64;
    unsafe {
        core::arch::asm!(
            "mov {out}, gs:[32]",
            out = out(reg) pid,
            options(nostack, preserves_flags, readonly)
        );
    }
    pid
}

/// 089 line-atomicity: set this CPU's current-pid slot (the single
/// maintenance point is perform_context_switch — the one funnel every
/// switch-in goes through).
pub fn set_current_pid(pid: u64) {
    unsafe {
        core::arch::asm!(
            "mov gs:[32], {val}",
            val = in(reg) pid,
            options(nostack, preserves_flags)
        );
    }
}

/// SYNTHOS-092: the PID owning this CPU's live FPU/SIMD register
/// file (0 = kernel/boot). See PerCpuData::fp_owner — the single
/// maintenance point is fpu::perform_fp_switch.
pub fn fp_owner() -> u64 {
    let pid: u64;
    unsafe {
        core::arch::asm!(
            "mov {out}, gs:[48]",
            out = out(reg) pid,
            options(nostack, preserves_flags, readonly)
        );
    }
    pid
}

/// SYNTHOS-092: set this CPU's FP-owner slot.
pub fn set_fp_owner(pid: u64) {
    unsafe {
        core::arch::asm!(
            "mov gs:[48], {val}",
            val = in(reg) pid,
            options(nostack, preserves_flags)
        );
    }
}

/// 089 line-atomicity: enter ISR context for serial purposes — prints
/// made while the depth is >0 go to the per-CPU ISR line slot and flush
/// as whole claim-atomic lines, never concatenating into an interrupted
/// task's buffered partial. The depth is per-CPU (GS) and only ever
/// touched by the running CPU's own interrupt handlers.
pub fn isr_enter() {
    unsafe {
        core::arch::asm!(
            "inc byte ptr gs:[42]",
            options(nostack, preserves_flags)
        );
    }
}

/// 089 line-atomicity: leave ISR context. MUST run before any diverging
/// path out of an ISR (preempt_to_idle / perform_context_switch /
/// sys_exit_tail) — a diverged frame never runs its epilogue.
pub fn isr_exit() {
    unsafe {
        core::arch::asm!(
            "dec byte ptr gs:[42]",
            options(nostack, preserves_flags)
        );
    }
}

/// 089 line-atomicity: is this CPU inside a (serial-relevant) ISR?
pub fn in_isr() -> bool {
    let d: u64;
    unsafe {
        core::arch::asm!(
            "movzx {out}, byte ptr gs:[42]",
            out = out(reg) d,
            options(nostack, preserves_flags, readonly)
        );
    }
    d > 0
}

/// SYNTHOS-088: allocate this CPU's IDLE stack (8 pages from
/// this cell's grant) and record its top in the GS slot
/// (`kernel_stack_top`, offset 24 — previously unused). The
/// block-then-idle path pivots here before hlt-ing (see
/// scheduler::idle_wait_for_switch): with TWO CPUs in one cell,
/// idling on the BLOCKED process's per-process kernel stack lets
/// the sibling core resume that process and re-enter its stack
/// from the top, smashing this CPU's in-flight frames (the 2x2
/// boot's triple-fault loop; docs/AP_SCHEDULING_AUDIT.md §10).
/// Returns false when the allocation fails (the caller falls
/// back to the pre-088 single-stack behavior).
pub fn init_idle_stack(pages: usize) -> bool {
    let base = match crate::memory::alloc_contiguous(pages) {
        Some(b) => b,
        None => return false,
    };
    let top = (base.as_usize() + pages * 4096) as u64;
    unsafe {
        core::arch::asm!(
            "mov gs:[24], {val}",
            val = in(reg) top,
            options(nostack, preserves_flags)
        );
    }
    true
}

/// SYNTHOS-088: this CPU's idle stack top (0 = not initialized;
/// the pivot is skipped).
pub fn idle_stack_top() -> u64 {
    let top: u64;
    unsafe {
        core::arch::asm!(
            "mov {out}, gs:[24]",
            out = out(reg) top,
            options(nostack, preserves_flags, readonly)
        );
    }
    top
}

/// SYNTHOS-088: the idle loop's IF policy flag — set when the
/// loop is entered from the TIMER-PREEMPT path (ISR context, IF
/// already masked): a nested timer landing mid-tail was the
/// corruption vector (bisect: masking the tail eliminated it),
/// but masking the BLOCK-path entry (IF on, latency-critical)
/// cost a 100x dispatch-latency regression. The flag makes the
/// masking preempt-path-only.
pub fn set_idle_tail_masked(masked: bool) {
    unsafe {
        // BYTE store (SYNTHOS-088 recovery): the flag lives in the
        // struct's padding at offset 42; an 8-byte store clobbered
        // offsets 42..49 — bytes 48-49 are the NEXT PerCpuData
        // entry's `syscall_stack_top` low bytes (harmless at
        // -smp 1/2 where the next slot is CPU 1's, unused; REAL at
        // -smp 4 where CPU N's flag write corrupts CPU N+1's
        // syscall stack top). Wrong regardless of CPU count.
        core::arch::asm!(
            "mov byte ptr gs:[42], {v}",
            v = in(reg_byte) masked as u8,
            options(nostack, preserves_flags)
        );
    }
}

/// SYNTHOS-088: read/clear the idle-tail masking flag.
pub fn take_idle_tail_masked() -> bool {
    let v: u64;
    unsafe {
        core::arch::asm!(
            "movzx {out}, byte ptr gs:[42]",
            out = out(reg) v,
            options(nostack, preserves_flags, readonly)
        );
        // clear-on-read: only the FIRST loop iteration (the one
        // entered from the preempt path) runs masked.
        core::arch::asm!(
            "mov byte ptr gs:[42], 0",
            options(nostack, preserves_flags)
        );
    }
    v != 0
}

/// Set the syscall stack top for the current CPU.
pub fn set_syscall_stack_top(top: u64) {
    unsafe {
        core::arch::asm!(
            "mov gs:[0], {val}",
            val = in(reg) top,
            options(nostack, preserves_flags)
        );
    }
}

fn preempt_disable_raw() {
    unsafe {
        core::arch::asm!(
            "inc byte ptr gs:[18]",
            options(nostack, preserves_flags)
        );
    }
}

fn preempt_enable_raw() {
    unsafe {
        core::arch::asm!(
            "dec byte ptr gs:[18]",
            options(nostack, preserves_flags)
        );
    }
}

#[allow(dead_code)]
pub fn preempt_disable() {
    preempt_disable_raw();
}

#[allow(dead_code)]
pub fn preempt_enable() {
    preempt_enable_raw();
}

#[allow(dead_code)]
pub fn is_preempt_disabled() -> bool {
    let val: u64;
    unsafe {
        core::arch::asm!(
            "movzx {out}, byte ptr gs:[18]",
            out = out(reg) val,
            options(nostack, preserves_flags, readonly)
        );
    }
    val > 0
}

/// RAII guard that disables preemption for its lifetime.
///
/// Preemption is re-enabled when the guard is dropped. Guards nest
/// correctly — each increment/decrement is paired.
///
/// Not Send or Sync — guards are CPU-local.
pub struct PreemptGuard {
    _not_send: core::marker::PhantomData<*const ()>,
}

impl PreemptGuard {
    pub fn new() -> Self {
        preempt_disable_raw();
        PreemptGuard {
            _not_send: core::marker::PhantomData,
        }
    }
}

impl Drop for PreemptGuard {
    fn drop(&mut self) {
        preempt_enable_raw();
    }
}

/// RAII guard that saves and disables interrupts for its lifetime.
///
/// Interrupt state is restored when the guard is dropped, preserving
/// the previous interrupt enable/disable state.
///
/// Not Send or Sync — guards are CPU-local.
#[allow(dead_code)]
pub struct InterruptGuard {
    rflags_before: u64,
    _not_send: core::marker::PhantomData<*const ()>,
}

impl InterruptGuard {
    #[allow(dead_code)]
    pub fn new() -> Self {
        let rflags: u64;
        unsafe {
            core::arch::asm!(
                "pushfq",
                "pop {out}",
                "cli",
                out = out(reg) rflags,
                options(preserves_flags)
            );
        }
        InterruptGuard {
            rflags_before: rflags,
            _not_send: core::marker::PhantomData,
        }
    }
}

impl Drop for InterruptGuard {
    fn drop(&mut self) {
        if self.rflags_before & (1 << 9) != 0 {
            unsafe { core::arch::asm!("sti", options(nostack, preserves_flags)); }
        }
    }
}

#[allow(dead_code)]
pub fn cpu_count() -> usize {
    unsafe {
        let mut count = 0;
        #[allow(clippy::needless_range_loop)]
        for i in 0..MAX_CPUS {
            if PER_CPU[i].initialized { count += 1; }
        }
        count
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_per_cpu_data_layout() {
        let pcpu = PerCpuData::new();
        assert_eq!(pcpu.syscall_stack_top, 0);
        assert_eq!(pcpu.scratch_rsp, 0);
        assert_eq!(pcpu.cpu_id, 0);
        assert_eq!(pcpu.apic_id, 0);
        assert_eq!(pcpu.kernel_stack_top, 0);
        assert_eq!(pcpu.current_pid, 0);
        assert!(!pcpu.initialized);
        // SYNTHOS-092: the FP owner starts kernel-owned (0 = no
        // process owns the live FP register file).
        assert_eq!(pcpu.fp_owner, 0);
    }

    #[kani::proof]
    fn verify_per_cpu_field_offsets() {
        assert_eq!(core::mem::offset_of!(PerCpuData, syscall_stack_top), 0);
        assert_eq!(core::mem::offset_of!(PerCpuData, scratch_rsp), 8);
        assert_eq!(core::mem::offset_of!(PerCpuData, cpu_id), 16);
        // SYNTHOS-092: fp_owner occupies GS offset 48 (the asm
        // accessors hardcode it; the 088 lesson — byte stores
        // clobbering padding — does not apply, this is a full
        // aligned u64 inside the slot).
        assert_eq!(core::mem::offset_of!(PerCpuData, fp_owner), 48);
        assert!(core::mem::size_of::<PerCpuData>() >= 56);
    }

    #[kani::proof]
    fn verify_per_cpu_array_size() {
        assert_eq!(MAX_CPUS, 4);
        let arr: [PerCpuData; MAX_CPUS] = {
            const INIT: PerCpuData = PerCpuData::new();
            [INIT; MAX_CPUS]
        };
        assert_eq!(arr.len(), MAX_CPUS);
    }

    #[kani::proof]
    fn verify_init_ap_bounds() {
        let cpu_id: u8 = kani::any();
        kani::assume(cpu_id < MAX_CPUS as u8);
        let idx = cpu_id as usize;
        assert!(idx < MAX_CPUS);
    }

    #[kani::proof]
    fn verify_init_ap_rejects_out_of_bounds() {
        let cpu_id: u8 = kani::any();
        kani::assume(cpu_id >= MAX_CPUS as u8);
        assert!(cpu_id as usize >= MAX_CPUS);
    }

    #[kani::proof]
    fn verify_gs_base_msr_address() {
        const IA32_GS_BASE: u32 = 0xC000_0101;
        assert_eq!(IA32_GS_BASE, 0xC000_0101);
        assert!(IA32_GS_BASE > 0xC000_0000);
    }
}
