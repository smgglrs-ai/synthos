#![allow(dead_code)]
//! Per-CPU GDT and TSS for SMP
//!
//! Each CPU needs its own GDT+TSS so that privilege transitions (syscalls,
//! interrupts) use a per-CPU kernel stack. Without this, two CPUs taking
//! interrupts simultaneously would corrupt each other's stack frames.

use x86_64::VirtAddr;
use x86_64::structures::gdt::{GlobalDescriptorTable, Descriptor, SegmentSelector};
use x86_64::structures::tss::TaskStateSegment;
use crate::acpi::MAX_CPUS;

/// Segment selectors (same layout for all CPUs, different GDT base)
pub struct Selectors {
    pub code_selector: SegmentSelector,
    pub data_selector: SegmentSelector,
    pub tss_selector: SegmentSelector,
    pub user_data_selector: SegmentSelector,
    pub user_code_selector: SegmentSelector,
}

struct PerCpuGdt {
    tss: TaskStateSegment,
    gdt: GlobalDescriptorTable,
    selectors: Option<Selectors>,
    initialized: bool,
}

impl PerCpuGdt {
    const fn new() -> Self {
        PerCpuGdt {
            tss: TaskStateSegment::new(),
            gdt: GlobalDescriptorTable::new(),
            selectors: None,
            initialized: false,
        }
    }
}

#[allow(clippy::declare_interior_mutable_const)]
static mut PER_CPU_GDT: [PerCpuGdt; MAX_CPUS] = {
    const INIT: PerCpuGdt = PerCpuGdt::new();
    [INIT; MAX_CPUS]
};

/// Initialize GDT+TSS for the BSP (CPU 0).
pub fn init(kernel_stack: VirtAddr, fault_stack: VirtAddr) {
    init_cpu_gdt(0, kernel_stack, fault_stack);
}

/// Initialize GDT+TSS for an AP.
pub fn init_ap(cpu_id: u8, kernel_stack: VirtAddr, fault_stack: VirtAddr) {
    init_cpu_gdt(cpu_id as usize, kernel_stack, fault_stack);
}

fn init_cpu_gdt(cpu: usize, kernel_stack: VirtAddr, fault_stack: VirtAddr) {
    unsafe {
        let pcg = &mut PER_CPU_GDT[cpu];

        pcg.tss.privilege_stack_table[0] = kernel_stack;
        pcg.tss.interrupt_stack_table[0] = fault_stack;

        // Build GDT with same layout for every CPU:
        //   0x00: Null
        //   0x08: Kernel code (Ring 0)
        //   0x10: Kernel data (Ring 0)
        //   0x18: TSS low  (Ring 0)
        //   0x20: TSS high
        //   0x28: User data (Ring 3)
        //   0x30: User code (Ring 3)
        pcg.gdt = GlobalDescriptorTable::new();

        let code_selector = pcg.gdt.append(Descriptor::kernel_code_segment());
        let data_selector = pcg.gdt.append(Descriptor::kernel_data_segment());

        let tss_ptr: *const TaskStateSegment = &pcg.tss;
        let tss_ref: &'static TaskStateSegment = &*tss_ptr;
        let tss_selector = pcg.gdt.append(Descriptor::tss_segment(tss_ref));

        let user_data_selector = pcg.gdt.append(Descriptor::user_data_segment());
        let user_code_selector = pcg.gdt.append(Descriptor::user_code_segment());

        pcg.selectors = Some(Selectors {
            code_selector,
            data_selector,
            tss_selector,
            user_data_selector,
            user_code_selector,
        });

        pcg.gdt.load();
        x86_64::instructions::tables::load_tss(tss_selector);

        {
            use x86_64::instructions::segmentation::{Segment, CS, DS, ES, SS};
            CS::set_reg(code_selector);
            DS::set_reg(data_selector);
            ES::set_reg(data_selector);
            SS::set_reg(data_selector);
        }

        pcg.initialized = true;
    }

    log_debug!("TSS: CPU ");
    #[cfg(feature = "debug-log")]
    {
        crate::kprint::print_u64(cpu as u64);
        crate::kprint::print_str(" GDT+TSS initialized, RSP0=");
        crate::kprint::print_hex(kernel_stack.as_u64());
        crate::kprint::print_str("\n\r");
    }
}

/// Get current selectors (same for all CPUs).
pub fn get_selectors() -> Option<Selectors> {
    unsafe {
        PER_CPU_GDT[0].selectors.as_ref().map(|s| Selectors {
            code_selector: s.code_selector,
            data_selector: s.data_selector,
            tss_selector: s.tss_selector,
            user_data_selector: s.user_data_selector,
            user_code_selector: s.user_code_selector,
        })
    }
}

/// Update kernel stack pointer for the current CPU's TSS.
pub fn set_kernel_stack(stack: VirtAddr) {
    let cpu = crate::per_cpu::current_cpu_id() as usize;
    unsafe {
        if cpu < MAX_CPUS && PER_CPU_GDT[cpu].initialized {
            PER_CPU_GDT[cpu].tss.privilege_stack_table[0] = stack;
        }
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_tss_privilege_stack_table_size() {
        let tss = TaskStateSegment::new();
        let rsp0 = tss.privilege_stack_table[0];
        let rsp1 = tss.privilege_stack_table[1];
        let rsp2 = tss.privilege_stack_table[2];
        assert_eq!(rsp0.as_u64(), 0);
        assert_eq!(rsp1.as_u64(), 0);
        assert_eq!(rsp2.as_u64(), 0);
    }

    #[kani::proof]
    fn verify_tss_interrupt_stack_table_size() {
        let tss = TaskStateSegment::new();
        for i in 0..7 {
            let ist_entry = tss.interrupt_stack_table[i];
            assert_eq!(ist_entry.as_u64(), 0);
        }
    }

    #[kani::proof]
    fn verify_gdt_selector_layout() {
        use x86_64::PrivilegeLevel;
        let kernel_code = SegmentSelector::new(1, PrivilegeLevel::Ring0);
        assert_eq!(kernel_code.0, 0x08);
        let kernel_data = SegmentSelector::new(2, PrivilegeLevel::Ring0);
        assert_eq!(kernel_data.0, 0x10);
        let tss_sel = SegmentSelector::new(3, PrivilegeLevel::Ring0);
        assert_eq!(tss_sel.0, 0x18);
        let user_data = SegmentSelector::new(5, PrivilegeLevel::Ring3);
        assert_eq!(user_data.0, 0x2B);
        let user_code = SegmentSelector::new(6, PrivilegeLevel::Ring3);
        assert_eq!(user_code.0, 0x33);
    }

    #[kani::proof]
    fn verify_privilege_level_encoding() {
        use x86_64::PrivilegeLevel;
        let ring0 = SegmentSelector::new(1, PrivilegeLevel::Ring0);
        assert_eq!(ring0.0 & 0x3, 0);
        let ring3 = SegmentSelector::new(1, PrivilegeLevel::Ring3);
        assert_eq!(ring3.0 & 0x3, 3);
        assert_ne!(ring0.0, ring3.0);
    }

    #[kani::proof]
    fn verify_per_cpu_gdt_initial_state() {
        let pcg = PerCpuGdt::new();
        assert!(!pcg.initialized);
        assert!(pcg.selectors.is_none());
    }
}
