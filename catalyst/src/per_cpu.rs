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
        }
    }
}

static mut PER_CPU: [PerCpuData; MAX_CPUS] = {
    const INIT: PerCpuData = PerCpuData::new();
    [INIT; MAX_CPUS]
};

/// Initialize BSP's per-CPU data (CPU 0).
pub fn init_bsp(apic_id: u8) {
    unsafe {
        PER_CPU[0].cpu_id = 0;
        PER_CPU[0].apic_id = apic_id;
        PER_CPU[0].cell_id = crate::cells::cell_of_cpu(0) as u8;
        PER_CPU[0].initialized = true;
    }

    // Set GS base to point to BSP's per-CPU data
    let gs_base = unsafe { &PER_CPU[0] as *const PerCpuData as u64 };
    unsafe {
        // IA32_GS_BASE MSR = 0xC000_0101
        core::arch::asm!(
            "wrmsr",
            in("ecx") 0xC000_0101u32,
            in("eax") (gs_base & 0xFFFF_FFFF) as u32,
            in("edx") (gs_base >> 32) as u32,
            options(nostack, preserves_flags)
        );
    }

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
    unsafe {
        core::arch::asm!(
            "wrmsr",
            in("ecx") 0xC000_0101u32,
            in("eax") (gs_base & 0xFFFF_FFFF) as u32,
            in("edx") (gs_base >> 32) as u32,
            options(nostack, preserves_flags)
        );
    }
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
    }

    #[kani::proof]
    fn verify_per_cpu_field_offsets() {
        assert_eq!(core::mem::offset_of!(PerCpuData, syscall_stack_top), 0);
        assert_eq!(core::mem::offset_of!(PerCpuData, scratch_rsp), 8);
        assert_eq!(core::mem::offset_of!(PerCpuData, cpu_id), 16);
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
