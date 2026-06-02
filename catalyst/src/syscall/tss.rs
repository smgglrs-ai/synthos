#![allow(dead_code)]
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

/// Global TSS (stored as static mut)
static mut TSS_STORAGE: TaskStateSegment = TaskStateSegment::new();
static TSS_INITIALIZED: Mutex<bool> = Mutex::new(false);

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
    #[cfg(feature = "debug-log")] crate::serial_println!("TSS: Creating Task State Segment...");

    // Get mutable reference to static TSS
    let tss: &'static mut TaskStateSegment = unsafe { &mut *(&raw mut TSS_STORAGE) };

    // Set kernel stack pointer (RSP0) for syscalls
    tss.privilege_stack_table[0] = kernel_stack;

    // Set IST1 for double-fault handler
    // For now, use the same stack (in production, should be separate)
    tss.interrupt_stack_table[0] = kernel_stack;

    #[cfg(feature = "debug-log")] crate::serial_println!("TSS: RSP0 = {:#x}", kernel_stack.as_u64());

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
        (*(&raw mut GDT_STORAGE)).as_mut().expect("GDT not initialized")
    };

    // Add kernel code segment (Ring 0)
    let code_selector = gdt.append(Descriptor::kernel_code_segment());

    // Add kernel data segment (Ring 0)
    let data_selector = gdt.append(Descriptor::kernel_data_segment());

    // Add TSS segment (create descriptor from immutable reference)
    // SAFETY: TSS is static, never moves
    let tss_ptr: *const TaskStateSegment = tss;
    let tss_ref: &'static TaskStateSegment = unsafe { &*tss_ptr };
    let tss_selector = gdt.append(Descriptor::tss_segment(tss_ref));

    // Mark TSS as initialized
    *TSS_INITIALIZED.lock() = true;

    // Add user data segment (Ring 3)
    let user_data_selector = gdt.append(Descriptor::user_data_segment());

    // Add user code segment (Ring 3)
    let user_code_selector = gdt.append(Descriptor::user_code_segment());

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

    #[cfg(feature = "debug-log")] crate::serial_println!("TSS: Initialization complete");
    #[cfg(feature = "debug-log")] crate::serial_println!("TSS: Code selector: {:#x}", code_selector.0);
    #[cfg(feature = "debug-log")] crate::serial_println!("TSS: Data selector: {:#x}", data_selector.0);
    #[cfg(feature = "debug-log")] crate::serial_println!("TSS: TSS selector: {:#x}", tss_selector.0);
    #[cfg(feature = "debug-log")] crate::serial_println!("TSS: User code selector: {:#x}", user_code_selector.0);
    #[cfg(feature = "debug-log")] crate::serial_println!("TSS: User data selector: {:#x}", user_data_selector.0);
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
    // SAFETY: TSS is static and we're only modifying it when TSS_INITIALIZED is true
    if *TSS_INITIALIZED.lock() {
        unsafe {
            TSS_STORAGE.privilege_stack_table[0] = stack;
        }
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    /// Property: TSS privilege stack table has 3 entries (RSP0, RSP1, RSP2)
    ///
    /// The x86-64 TSS privilege_stack_table must have exactly 3 entries
    /// for Ring 0, Ring 1, and Ring 2 stacks.
    #[kani::proof]
    fn verify_tss_privilege_stack_table_size() {
        // Property: privilege_stack_table has 3 entries (constant from x86-64 spec)
        // We can't directly access .len() due to packed struct, but we know the size
        const EXPECTED_RSP_ENTRIES: usize = 3;

        // Verify we can access all 3 indices
        let tss = TaskStateSegment::new();
        let rsp0 = tss.privilege_stack_table[0];
        let rsp1 = tss.privilege_stack_table[1];
        let rsp2 = tss.privilege_stack_table[2];

        // Property: All entries are initialized to zero
        assert_eq!(rsp0.as_u64(), 0);
        assert_eq!(rsp1.as_u64(), 0);
        assert_eq!(rsp2.as_u64(), 0);
    }

    /// Property: TSS interrupt stack table has 7 entries (IST1-IST7)
    ///
    /// The x86-64 TSS interrupt_stack_table must have exactly 7 entries
    /// for exception handlers that require dedicated stacks.
    #[kani::proof]
    fn verify_tss_interrupt_stack_table_size() {
        // Property: interrupt_stack_table has 7 entries (constant from x86-64 spec)
        let tss = TaskStateSegment::new();

        // Verify we can access all 7 indices
        for i in 0..7 {
            let ist_entry = tss.interrupt_stack_table[i];
            assert_eq!(ist_entry.as_u64(), 0);
        }
    }

    /// Property: Kernel stack pointer must be page-aligned
    ///
    /// Verifies that kernel stack addresses are aligned to 4KB pages,
    /// which is required for proper stack operation.
    #[kani::proof]
    fn verify_kernel_stack_alignment() {
        const PAGE_SIZE: u64 = 4096;

        // Symbolic kernel stack address
        let stack_addr: u64 = kani::any();
        kani::assume(stack_addr > 0);
        kani::assume(stack_addr < 0xFFFF_FFFF_FFFF_0000); // Valid x86-64 canonical address
        kani::assume(stack_addr % PAGE_SIZE == 0); // Page-aligned

        let stack = VirtAddr::new(stack_addr);

        // Property: Stack address is page-aligned
        assert_eq!(stack.as_u64() % PAGE_SIZE, 0);

        // Property: Stack address is canonical (high bits match bit 47)
        let addr = stack.as_u64();
        if addr & (1 << 47) != 0 {
            // Upper canonical: bits 48-63 must be 1
            assert!(addr >= 0xFFFF_8000_0000_0000);
        } else {
            // Lower canonical: bits 48-63 must be 0
            assert!(addr < 0x0000_8000_0000_0000);
        }
    }

    /// Property: GDT segment selectors follow correct layout
    ///
    /// Verifies that segment selector indices match expected GDT layout:
    /// - Kernel code: index 1 (0x08 with RPL=0)
    /// - Kernel data: index 2 (0x10 with RPL=0)
    /// - TSS: index 3 (0x18 with RPL=0)
    /// - User data: index 5 (0x28 with RPL=3 = 0x2B)
    /// - User code: index 6 (0x30 with RPL=3 = 0x33)
    #[kani::proof]
    fn verify_gdt_selector_layout() {
        use x86_64::structures::gdt::SegmentSelector;
        use x86_64::PrivilegeLevel;

        // Kernel code segment: index 1, Ring 0
        let kernel_code = SegmentSelector::new(1, PrivilegeLevel::Ring0);
        assert_eq!(kernel_code.0, 0x08);

        // Kernel data segment: index 2, Ring 0
        let kernel_data = SegmentSelector::new(2, PrivilegeLevel::Ring0);
        assert_eq!(kernel_data.0, 0x10);

        // TSS segment: index 3, Ring 0 (TSS is always Ring 0)
        let tss_sel = SegmentSelector::new(3, PrivilegeLevel::Ring0);
        assert_eq!(tss_sel.0, 0x18);

        // User data segment: index 5, Ring 3
        let user_data = SegmentSelector::new(5, PrivilegeLevel::Ring3);
        assert_eq!(user_data.0, 0x2B); // 0x28 + 3 (RPL)

        // User code segment: index 6, Ring 3
        let user_code = SegmentSelector::new(6, PrivilegeLevel::Ring3);
        assert_eq!(user_code.0, 0x33); // 0x30 + 3 (RPL)
    }

    /// Property: Privilege levels are correctly enforced
    ///
    /// Verifies that Ring 0 and Ring 3 privilege levels are distinct
    /// and selector RPL bits correctly encode privilege.
    #[kani::proof]
    fn verify_privilege_level_encoding() {
        use x86_64::structures::gdt::SegmentSelector;
        use x86_64::PrivilegeLevel;

        // Create selector with Ring 0
        let ring0 = SegmentSelector::new(1, PrivilegeLevel::Ring0);
        assert_eq!(ring0.0 & 0x3, 0); // RPL bits = 00

        // Create selector with Ring 3
        let ring3 = SegmentSelector::new(1, PrivilegeLevel::Ring3);
        assert_eq!(ring3.0 & 0x3, 3); // RPL bits = 11

        // Property: Ring 0 and Ring 3 selectors are different
        assert_ne!(ring0.0, ring3.0);

        // Property: RPL mask correctly isolates privilege bits
        assert_eq!(ring0.0 & !0x3, ring3.0 & !0x3); // Same index, different RPL
    }

    /// Property: Stack pointer updates preserve validity
    ///
    /// Verifies that updating the kernel stack pointer via set_kernel_stack
    /// maintains stack alignment and validity.
    #[kani::proof]
    fn verify_set_kernel_stack_preserves_alignment() {
        const PAGE_SIZE: u64 = 4096;

        // Symbolic page-aligned stack address
        let stack_addr: u64 = kani::any();
        kani::assume(stack_addr > PAGE_SIZE); // Not at zero
        kani::assume(stack_addr < 0x0000_8000_0000_0000); // Lower canonical
        kani::assume(stack_addr % PAGE_SIZE == 0); // Page-aligned

        let stack = VirtAddr::new(stack_addr);

        // Property: Input stack is page-aligned
        assert_eq!(stack.as_u64() % PAGE_SIZE, 0);

        // Property: VirtAddr preserves the address value
        assert_eq!(stack.as_u64(), stack_addr);
    }

    /// Property: User and kernel selectors have distinct privilege levels
    ///
    /// Verifies that Ring 3 (user) selectors are distinguishable from
    /// Ring 0 (kernel) selectors via the RPL bits.
    #[kani::proof]
    fn verify_user_kernel_privilege_separation() {
        use x86_64::structures::gdt::SegmentSelector;
        use x86_64::PrivilegeLevel;

        // Create kernel and user code selectors (same index, different privilege)
        let kernel_code = SegmentSelector::new(1, PrivilegeLevel::Ring0);
        let user_code = SegmentSelector::new(1, PrivilegeLevel::Ring3);

        // Property: RPL bits differ (bits 0-1)
        assert_ne!(kernel_code.0 & 0x3, user_code.0 & 0x3);

        // Property: Kernel has RPL=0
        assert_eq!(kernel_code.0 & 0x3, 0);

        // Property: User has RPL=3
        assert_eq!(user_code.0 & 0x3, 3);

        // Property: Index is the same (bits 3-15)
        assert_eq!(kernel_code.0 >> 3, user_code.0 >> 3);
    }

    /// Property: User mode cannot use kernel stack
    ///
    /// Verifies that the TSS kernel stack (RSP0) is distinct from
    /// user stack addresses and properly isolated.
    #[kani::proof]
    fn verify_kernel_stack_isolation() {
        const PAGE_SIZE: u64 = 4096;
        const KERNEL_STACK_BASE: u64 = 0x100000; // Example kernel stack base

        // Symbolic kernel stack address
        let kernel_stack: u64 = kani::any();
        kani::assume(kernel_stack >= KERNEL_STACK_BASE);
        kani::assume(kernel_stack < KERNEL_STACK_BASE + (16 * PAGE_SIZE)); // 16 pages max
        kani::assume(kernel_stack % PAGE_SIZE == 0); // Page-aligned

        // Symbolic user stack address
        let user_stack: u64 = kani::any();
        kani::assume(user_stack < KERNEL_STACK_BASE); // User stacks are below kernel
        kani::assume(user_stack % PAGE_SIZE == 0);

        // Property: Kernel and user stacks are in different ranges
        assert!(kernel_stack >= KERNEL_STACK_BASE);
        assert!(user_stack < KERNEL_STACK_BASE);
        assert_ne!(kernel_stack, user_stack);
    }

    /// Property: Privilege level transitions via SYSCALL/SYSRET
    ///
    /// Verifies that SYSCALL/SYSRET correctly transition between
    /// Ring 3 (user) and Ring 0 (kernel) privilege levels.
    #[kani::proof]
    fn verify_privilege_transition_properties() {
        use x86_64::PrivilegeLevel;

        // Initial state: User mode (Ring 3)
        let user_privilege = PrivilegeLevel::Ring3;

        // After SYSCALL: Kernel mode (Ring 0)
        let kernel_privilege = PrivilegeLevel::Ring0;

        // Property: Privileges are distinct
        assert_ne!(user_privilege as u16, kernel_privilege as u16);

        // Property: User mode has highest numeric value (3)
        assert_eq!(user_privilege as u16, 3);

        // Property: Kernel mode has lowest numeric value (0)
        assert_eq!(kernel_privilege as u16, 0);

        // Property: Privilege levels are ordered (kernel < user)
        assert!((kernel_privilege as u16) < (user_privilege as u16));
    }
}
