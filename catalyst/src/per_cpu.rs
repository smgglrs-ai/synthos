//! Per-CPU data structures for SMP support
//!
//! Each CPU needs its own GDT, TSS, kernel stack, and tracking state.
//! The BSP (CPU 0) uses PER_CPU[0]. APs will use PER_CPU[1..N].
//!
//! The current CPU's PerCpuData is accessed via the GS base MSR,
//! which is set during CPU initialization.

use crate::acpi::MAX_CPUS;

#[derive(Debug)]
pub struct PerCpuData {
    pub cpu_id: u8,
    pub apic_id: u8,
    pub kernel_stack_top: u64,
    pub current_pid: u64,
    pub initialized: bool,
}

impl PerCpuData {
    const fn new() -> Self {
        PerCpuData {
            cpu_id: 0,
            apic_id: 0,
            kernel_stack_top: 0,
            current_pid: 0,
            initialized: false,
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

/// Get the current CPU's ID by reading GS base.
pub fn current_cpu_id() -> u8 {
    let gs_base: u64;
    unsafe {
        core::arch::asm!(
            "rdmsr",
            in("ecx") 0xC000_0101u32,
            out("eax") _,
            out("edx") _,
            options(nostack, preserves_flags)
        );
        // Read cpu_id from the PerCpuData struct at GS base
        // For now, just return 0 for BSP since we read GS base directly
    }
    // Simple approach: read from the static array using the stored value
    unsafe {
        for i in 0..MAX_CPUS {
            if PER_CPU[i].initialized {
                // In a proper SMP setup, we'd use GS-relative access
                // For now, BSP is always CPU 0
                return PER_CPU[i].cpu_id;
            }
        }
    }
    0
}

pub fn cpu_count() -> usize {
    unsafe {
        let mut count = 0;
        for i in 0..MAX_CPUS {
            if PER_CPU[i].initialized { count += 1; }
        }
        count
    }
}
