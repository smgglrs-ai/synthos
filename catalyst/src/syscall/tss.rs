//! Task State Segment (TSS) for Privilege Transitions
//!
//! The TSS is required for switching between user mode (Ring 3) and kernel mode (Ring 0).
//! On x86-64, most TSS fields are unused, but we need:
//! - RSP0: Kernel stack pointer for syscalls
//! - IST1-7: Interrupt Stack Table entries for exceptions

use x86_64::VirtAddr;
use x86_64::structures::gdt::{GlobalDescriptorTable, Descriptor, SegmentSelector};
use x86_64::structures::tss::TaskStateSegment;
use spin::Mutex;

/// Global TSS
static TSS: Mutex<Option<TaskStateSegment>> = Mutex::new(None);

/// Global GDT (stored as static mut with manual initialization)
static mut GDT_STORAGE: Option<GlobalDescriptorTable> = None;
static GDT_INITIALIZED: Mutex<bool> = Mutex::new(false);

/// Segment selectors
pub struct Selectors {
    pub code_selector: SegmentSelector,
    pub data_selector: SegmentSelector,
    pub tss_selector: SegmentSelector,
    pub user_data_selector: SegmentSelector,
    pub user_code_selector: SegmentSelector,
}

static SELECTORS: Mutex<Option<Selectors>> = Mutex::new(None);

/// Initialize TSS with kernel stack
pub fn init(kernel_stack: VirtAddr) {
    crate::serial_println!("TSS: Creating Task State Segment...");

    // Create TSS
    let mut tss = TaskStateSegment::new();

    // Set kernel stack pointer (RSP0) for syscalls
    tss.privilege_stack_table[0] = kernel_stack;

    // Set IST1 for double-fault handler
    // For now, use the same stack (in production, should be separate)
    tss.interrupt_stack_table[0] = kernel_stack;

    crate::serial_println!("TSS: RSP0 = {:#x}", kernel_stack.as_u64());

    // Initialize GDT if not already done
    let mut initialized = GDT_INITIALIZED.lock();
    if !*initialized {
        unsafe {
            GDT_STORAGE = Some(GlobalDescriptorTable::new());
        }
        *initialized = true;
    }
    drop(initialized);

    // Get mutable reference to GDT
    let gdt = unsafe {
        GDT_STORAGE.as_mut().expect("GDT not initialized")
    };

    // Add kernel code segment (Ring 0)
    let code_selector = gdt.append(Descriptor::kernel_code_segment());

    // Add kernel data segment (Ring 0)
    let data_selector = gdt.append(Descriptor::kernel_data_segment());

    // Add TSS segment
    let tss_selector = gdt.append(Descriptor::tss_segment(&tss));

    // Add user data segment (Ring 3)
    let user_data_selector = gdt.append(Descriptor::user_data_segment());

    // Add user code segment (Ring 3)
    let user_code_selector = gdt.append(Descriptor::user_code_segment());

    // Store TSS
    *TSS.lock() = Some(tss);

    // Store selectors
    *SELECTORS.lock() = Some(Selectors {
        code_selector,
        data_selector,
        tss_selector,
        user_data_selector,
        user_code_selector,
    });

    // Load GDT
    gdt.load();

    // Load TSS
    unsafe {
        x86_64::instructions::tables::load_tss(tss_selector);
    }

    // Update segment registers
    unsafe {
        use x86_64::instructions::segmentation::{Segment, CS, DS, ES, SS};

        // Set code segment
        CS::set_reg(code_selector);

        // Set data segments
        DS::set_reg(data_selector);
        ES::set_reg(data_selector);
        SS::set_reg(data_selector);
    }

    crate::serial_println!("TSS: Initialization complete");
    crate::serial_println!("TSS: Code selector: {:#x}", code_selector.0);
    crate::serial_println!("TSS: Data selector: {:#x}", data_selector.0);
    crate::serial_println!("TSS: TSS selector: {:#x}", tss_selector.0);
    crate::serial_println!("TSS: User code selector: {:#x}", user_code_selector.0);
    crate::serial_println!("TSS: User data selector: {:#x}", user_data_selector.0);
}

/// Get current selectors
pub fn get_selectors() -> Option<Selectors> {
    SELECTORS.lock().as_ref().map(|s| Selectors {
        code_selector: s.code_selector,
        data_selector: s.data_selector,
        tss_selector: s.tss_selector,
        user_data_selector: s.user_data_selector,
        user_code_selector: s.user_code_selector,
    })
}

/// Update kernel stack pointer (for context switches)
pub fn set_kernel_stack(stack: VirtAddr) {
    if let Some(ref mut tss) = *TSS.lock() {
        tss.privilege_stack_table[0] = stack;
    }
}
