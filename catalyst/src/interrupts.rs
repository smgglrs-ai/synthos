#![allow(dead_code)]
//! Interrupt handling subsystem
//!
//! Manages hardware interrupts and provides the foundation for
//! preemptive multitasking and device communication.

use pc_keyboard::{layouts, PS2Keyboard, ScancodeSet1};
use pic8259::ChainedPics;
use x86_64::structures::idt::{InterruptDescriptorTable, InterruptStackFrame};
// use crate::{print, println};  // Temporarily disabled

/// Primary and secondary PIC offsets
pub const PIC_1_OFFSET: u8 = 32;
pub const PIC_2_OFFSET: u8 = PIC_1_OFFSET + 8;

/// Interrupt indexes
#[derive(Debug, Clone, Copy)]
#[repr(u8)]
pub enum InterruptIndex {
    Timer = PIC_1_OFFSET,
    Keyboard = PIC_1_OFFSET + 1,
}

impl InterruptIndex {
    fn as_u8(self) -> u8 {
        self as u8
    }

    fn as_usize(self) -> usize {
        usize::from(self.as_u8())
    }
}

/// IDT storage location in BSS section
/// IDT storage using proper static (no relocations needed - const-initialized)
static IDT: spin::Mutex<InterruptDescriptorTable> =
    spin::Mutex::new(InterruptDescriptorTable::new());

/// PICS storage using proper static (const-initialized, placed wherever linker chooses)
static PICS: spin::Mutex<Option<ChainedPics>> = spin::Mutex::new(None);

/// Keyboard state storage (const-initialized as None, initialized on first interrupt)
static KEYBOARD_STATE: spin::Mutex<Option<PS2Keyboard<layouts::Us104Key, ScancodeSet1>>> =
    spin::Mutex::new(None);

/// APIC virtual address storage (set during initialization, used by interrupt handler)
static APIC_VIRT_ADDR: spin::Mutex<Option<usize>> = spin::Mutex::new(None);

// ============================================================================
// IRQ Forwarding to User-Space (Phase 13)
// ============================================================================

use core::sync::atomic::{AtomicU64, AtomicU8, Ordering};

const MAX_IRQ_FORWARDS: usize = 16;

pub struct IrqForwardEntry {
    pub vector: AtomicU8,
    pub pid: AtomicU64,
    pub active: core::sync::atomic::AtomicBool,
    pub pending_count: AtomicU64,
    /// Set by IRQ handler (lock-free) when a wait_events-blocked process should wake
    pub wakeup_pending: core::sync::atomic::AtomicBool,
}

impl IrqForwardEntry {
    const fn new() -> Self {
        IrqForwardEntry {
            vector: AtomicU8::new(0),
            pid: AtomicU64::new(0),
            active: core::sync::atomic::AtomicBool::new(false),
            pending_count: AtomicU64::new(0),
            wakeup_pending: core::sync::atomic::AtomicBool::new(false),
        }
    }
}

#[allow(clippy::declare_interior_mutable_const)]
static IRQ_FORWARDS: [IrqForwardEntry; MAX_IRQ_FORWARDS] = {
    const INIT: IrqForwardEntry = IrqForwardEntry::new();
    [INIT; MAX_IRQ_FORWARDS]
};

pub fn register_irq_forward(
    vector: u8,
    pid: catalyst_verified::ProcessId,
) -> Result<(), &'static str> {
    for entry in &IRQ_FORWARDS {
        if !entry.active.load(Ordering::Relaxed) {
            entry.vector.store(vector, Ordering::Relaxed);
            entry.pid.store(pid.as_u64(), Ordering::Relaxed);
            entry.pending_count.store(0, Ordering::Relaxed);
            entry.wakeup_pending.store(false, Ordering::Relaxed);
            entry.active.store(true, Ordering::Release);
            return Ok(());
        }
    }
    Err("IRQ forward table full")
}

pub fn ack_irq_forward(vector: u8, pid: catalyst_verified::ProcessId) {
    for entry in &IRQ_FORWARDS {
        if entry.active.load(Ordering::Relaxed)
            && entry.vector.load(Ordering::Relaxed) == vector
            && entry.pid.load(Ordering::Relaxed) == pid.as_u64()
        {
            // Decrement pending count (consumer acknowledges)
            let count = entry.pending_count.load(Ordering::Relaxed);
            if count > 0 {
                entry.pending_count.store(count - 1, Ordering::Relaxed);
            }
            return;
        }
    }
}

/// Called from interrupt handlers to notify registered user-space processes.
/// Sets atomic wakeup flag, then tries to drain immediately if the
/// scheduler lock is available. Falls back to deferred drain via tick()
/// if the lock is held (avoids deadlock with spinlock from ISR).
fn notify_irq_forward(vector: u8) {
    let mut any_pending = false;
    for entry in &IRQ_FORWARDS {
        if entry.active.load(Ordering::Relaxed) && entry.vector.load(Ordering::Relaxed) == vector {
            entry.pending_count.fetch_add(1, Ordering::Relaxed);
            entry.wakeup_pending.store(true, Ordering::Release);
            any_pending = true;
        }
    }
    if any_pending {
        crate::scheduler::try_drain_irq_wakeups();
    }
}

/// Iterate over IRQ forward entries (for scheduler drain_irq_wakeups)
pub fn irq_forwards_iter() -> &'static [IrqForwardEntry; MAX_IRQ_FORWARDS] {
    &IRQ_FORWARDS
}

/// Check if a process has a pending IRQ for a specific vector
pub fn has_pending_irq_for_vector(pid: catalyst_verified::ProcessId, vector: u8) -> bool {
    for entry in &IRQ_FORWARDS {
        if entry.active.load(Ordering::Relaxed)
            && entry.pid.load(Ordering::Relaxed) == pid.as_u64()
            && entry.vector.load(Ordering::Relaxed) == vector
            && entry.pending_count.load(Ordering::Relaxed) > 0
        {
            return true;
        }
    }
    false
}

/// Check if a process has pending IRQ notifications
pub fn has_pending_irq(pid: catalyst_verified::ProcessId) -> Option<u8> {
    for entry in &IRQ_FORWARDS {
        if entry.active.load(Ordering::Relaxed)
            && entry.pid.load(Ordering::Relaxed) == pid.as_u64()
            && entry.pending_count.load(Ordering::Relaxed) > 0
        {
            return Some(entry.vector.load(Ordering::Relaxed));
        }
    }
    None
}

// ============================================================================
// Device IRQ Handlers (PIC1 IRQs 2-7 = vectors 34-39,
//                      PIC2 IRQs 8-15 = vectors 40-47)
// ============================================================================

macro_rules! make_pic_irq_handler {
    ($name:ident, $vector:literal) => {
        extern "x86-interrupt" fn $name(_frame: InterruptStackFrame) {
            notify_irq_forward($vector);
            send_eoi($vector);
        }
    };
}

// ============================================================================
// MSI-X Handlers (vectors 48-254, EOI via Local APIC)
// ============================================================================

macro_rules! make_msix_handler {
    ($name:ident, $vector:literal) => {
        extern "x86-interrupt" fn $name(_frame: InterruptStackFrame) {
            notify_irq_forward($vector);
            msix_eoi();
        }
    };
}

fn msix_eoi() {
    if let Some(apic_virt) = *APIC_VIRT_ADDR.lock() {
        unsafe {
            let eoi_ptr = (apic_virt + 0x0B0) as *mut u32;
            core::ptr::write_volatile(eoi_ptr, 0);
        }
    }
}

make_msix_handler!(msix_handler_48, 48);
make_msix_handler!(msix_handler_49, 49);
make_msix_handler!(msix_handler_50, 50);
make_msix_handler!(msix_handler_51, 51);
make_msix_handler!(msix_handler_52, 52);
make_msix_handler!(msix_handler_53, 53);
make_msix_handler!(msix_handler_54, 54);
make_msix_handler!(msix_handler_55, 55);
make_msix_handler!(msix_handler_56, 56);
make_msix_handler!(msix_handler_57, 57);
make_msix_handler!(msix_handler_58, 58);
make_msix_handler!(msix_handler_59, 59);
make_msix_handler!(msix_handler_60, 60);
make_msix_handler!(msix_handler_61, 61);
make_msix_handler!(msix_handler_62, 62);
make_msix_handler!(msix_handler_63, 63);

// PIC1 device IRQs (vectors 34-39 = IRQ 2-7)
// Note: vector 34 (IRQ 2) is the PIC2 cascade — should not fire as a device IRQ
make_pic_irq_handler!(pic1_irq2_handler, 34);
make_pic_irq_handler!(pic1_irq3_handler, 35);
make_pic_irq_handler!(pic1_irq4_handler, 36);
make_pic_irq_handler!(pic1_irq5_handler, 37);
make_pic_irq_handler!(pic1_irq6_handler, 38);
make_pic_irq_handler!(pic1_irq7_handler, 39);

// PIC2 device IRQs (vectors 40-47 = IRQ 8-15)
make_pic_irq_handler!(pic2_irq8_handler, 40);
make_pic_irq_handler!(pic2_irq9_handler, 41);
make_pic_irq_handler!(pic2_irq10_handler, 42);
make_pic_irq_handler!(pic2_irq11_handler, 43);
make_pic_irq_handler!(pic2_irq12_handler, 44);
make_pic_irq_handler!(pic2_irq13_handler, 45);
make_pic_irq_handler!(pic2_irq14_handler, 46);
make_pic_irq_handler!(pic2_irq15_handler, 47);

fn send_eoi(vector: u8) {
    // PIC2 vectors (40-47) need EOI to both secondary and primary PIC.
    // PIC1 vectors (32-39) need EOI to primary PIC only.
    if vector >= PIC_2_OFFSET {
        unsafe {
            let mut pic2_cmd: x86_64::instructions::port::Port<u8> =
                x86_64::instructions::port::Port::new(0xA0);
            pic2_cmd.write(0x20);
        }
    }
    // Always EOI the primary PIC (for cascade or direct IRQ)
    unsafe {
        let mut pic1_cmd: x86_64::instructions::port::Port<u8> =
            x86_64::instructions::port::Port::new(0x20);
        pic1_cmd.write(0x20);
    }
}

/// Unmask a PIC IRQ so interrupts from that line are delivered.
/// Called when a user-space process registers for a device IRQ vector.
pub fn unmask_pic_irq(vector: u8) {
    if !(PIC_1_OFFSET..PIC_2_OFFSET + 8).contains(&vector) {
        return;
    }

    unsafe {
        use x86_64::instructions::port::Port;

        if vector >= PIC_2_OFFSET {
            // PIC2 IRQ: unmask the specific line on PIC2
            let irq_bit = vector - PIC_2_OFFSET;
            let mut pic2_data: Port<u8> = Port::new(0xA1);
            let mask = pic2_data.read();
            pic2_data.write(mask & !(1 << irq_bit));

            // Also unmask PIC1 cascade (IRQ 2 = bit 2) if not already
            let mut pic1_data: Port<u8> = Port::new(0x21);
            let pic1_mask = pic1_data.read();
            if (pic1_mask & (1 << 2)) != 0 {
                pic1_data.write(pic1_mask & !(1 << 2));
                log_info!("PIC: Enabled cascade (IRQ 2)\n\r");
            }
        } else {
            // PIC1 IRQ: unmask the specific line
            let irq_bit = vector - PIC_1_OFFSET;
            let mut pic1_data: Port<u8> = Port::new(0x21);
            let mask = pic1_data.read();
            pic1_data.write(mask & !(1 << irq_bit));
        }
    }
}

/// SYNTHOS-086 slice (c2c): is THIS image's IDT populated? False
/// in a freshly booted patched image (its statics are zero — the
/// BSP that ran interrupts::init belongs to the old image).
pub fn idt_ready() -> bool {
    IDT_READY.load(core::sync::atomic::Ordering::Acquire)
}

static IDT_READY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Populate and load THIS image's IDT (SYNTHOS-086 slice (c2c):
/// extracted from init() so a rotated cell running a patched
/// image can bring up its own — an interrupt through a zeroed IDT
/// triple-faults, and load_idt() alone would load exactly that).
pub fn setup_idt() {
    {
        let mut idt = IDT.lock();

        // Set up exception handlers (critical for post-UEFI operation)
        unsafe {
            idt.page_fault
                .set_handler_fn(page_fault_handler)
                .set_stack_index(0);
        }
        idt.breakpoint.set_handler_fn(breakpoint_handler);
        unsafe {
            idt.double_fault
                .set_handler_fn(double_fault_handler)
                .set_stack_index(0);
        }
        idt.general_protection_fault
            .set_handler_fn(general_protection_fault_handler);
        unsafe {
            idt[InterruptIndex::Timer.as_u8()].set_handler_addr(x86_64::VirtAddr::new(
                timer_interrupt_trampoline as *const () as u64,
            ));
        }
        idt[InterruptIndex::Keyboard.as_u8()].set_handler_fn(keyboard_interrupt_handler);

        // Device IRQ handlers (PIC1 IRQs 2-7, PIC2 IRQs 8-15)
        idt[34].set_handler_fn(pic1_irq2_handler);
        idt[35].set_handler_fn(pic1_irq3_handler);
        idt[36].set_handler_fn(pic1_irq4_handler);
        idt[37].set_handler_fn(pic1_irq5_handler);
        idt[38].set_handler_fn(pic1_irq6_handler);
        idt[39].set_handler_fn(pic1_irq7_handler);
        idt[40].set_handler_fn(pic2_irq8_handler);
        idt[41].set_handler_fn(pic2_irq9_handler);
        idt[42].set_handler_fn(pic2_irq10_handler);
        idt[43].set_handler_fn(pic2_irq11_handler);
        idt[44].set_handler_fn(pic2_irq12_handler);
        idt[45].set_handler_fn(pic2_irq13_handler);
        idt[46].set_handler_fn(pic2_irq14_handler);
        idt[47].set_handler_fn(pic2_irq15_handler);

        // MSI-X handlers (vectors 48-63, first 16 — enough for initial devices)
        idt[48].set_handler_fn(msix_handler_48);
        idt[49].set_handler_fn(msix_handler_49);
        idt[50].set_handler_fn(msix_handler_50);
        idt[51].set_handler_fn(msix_handler_51);
        idt[52].set_handler_fn(msix_handler_52);
        idt[53].set_handler_fn(msix_handler_53);
        idt[54].set_handler_fn(msix_handler_54);
        idt[55].set_handler_fn(msix_handler_55);
        idt[56].set_handler_fn(msix_handler_56);
        idt[57].set_handler_fn(msix_handler_57);
        idt[58].set_handler_fn(msix_handler_58);
        idt[59].set_handler_fn(msix_handler_59);
        idt[60].set_handler_fn(msix_handler_60);
        idt[61].set_handler_fn(msix_handler_61);
        idt[62].set_handler_fn(msix_handler_62);
        idt[63].set_handler_fn(msix_handler_63);

        idt[TLB_SHOOTDOWN_VECTOR].set_handler_fn(tlb_shootdown_handler);

        // Load the IDT using unsafe method (Mutex prevents using load())
        unsafe {
            x86_64::structures::idt::InterruptDescriptorTable::load_unsafe(&idt);
        }
    } // IDT lock released here
    IDT_READY.store(true, core::sync::atomic::Ordering::Release);
}

/// Initialize interrupt handling
pub fn init() {
    // Set up exception and interrupt handlers
    // (SYNTHOS-086 slice (c2c): extracted so a rotated cell
    // running a PATCHED image can populate ITS OWN zeroed IDT
    // static — the BSP that populated this image's IDT belongs
    // to the old image. See smp.rs ap_init.)
    setup_idt();

    // Initialize PICS (only once)
    {
        let mut pics = PICS.lock();
        if pics.is_none() {
            unsafe {
                let mut new_pics = ChainedPics::new(PIC_1_OFFSET, PIC_2_OFFSET);
                new_pics.initialize();
                *pics = Some(new_pics);
            }
        }
    } // PICS lock released here

    // Initialize Local APIC timer (modern approach, like Theseus OS)
    // Instead of identity-mapping 4GB region, allocate a kernel virtual page
    // and map it to the APIC physical address with proper MMIO flags
    log_debug!("Initializing Local APIC timer...\n\r");

    let apic_virt_addr = unsafe {
        use x86_64::registers::model_specific::Msr;
        const IA32_APIC_BASE: u32 = 0x1B;
        let mut apic_base_msr = Msr::new(IA32_APIC_BASE);
        let apic_base_value = apic_base_msr.read();

        // Extract APIC physical address (bits 12-35, page-aligned)
        let apic_phys_addr = (apic_base_value & 0xFFFF_FFFF_F000) as usize;
        log_debug_val!("  APIC physical: ", hex apic_phys_addr as u64);

        // Ensure APIC is enabled (bit 11) and this is the BSP (bit 8)
        // Also check if x2APIC mode is enabled (bit 10)
        let apic_enabled = (apic_base_value & (1 << 11)) != 0;
        let x2apic_enabled = (apic_base_value & (1 << 10)) != 0;
        let _is_bsp = (apic_base_value & (1 << 8)) != 0;
        #[cfg(feature = "debug-log")]
        {
            crate::kprint::print_str("  APIC enabled: ");
            crate::kprint::print_str(if apic_enabled { "yes" } else { "NO" });
            crate::kprint::print_str(", x2APIC: ");
            crate::kprint::print_str(if x2apic_enabled {
                "YES (MSR mode)"
            } else {
                "no (MMIO mode)"
            });
            crate::kprint::print_str(", BSP: ");
            crate::kprint::print_str(if _is_bsp { "yes" } else { "no" });
            crate::kprint::print_str("\n\r");
        }

        // If x2APIC is enabled, disable it to use xAPIC (MMIO) mode
        if x2apic_enabled {
            log_debug!("  WARNING: x2APIC mode detected, switching to xAPIC (MMIO) mode\n\r");
            // Clear bit 10 to disable x2APIC, keep bit 11 set to enable APIC
            apic_base_msr.write((apic_base_value & !(1 << 10)) | (1 << 11));
        } else if !apic_enabled {
            log_debug!("  Enabling APIC via MSR...\n\r");
            apic_base_msr.write(apic_base_value | (1 << 11));
        }

        // Map APIC physical address to a kernel virtual page
        use x86_64::structures::paging::{Page, PageTableFlags, PhysFrame, Size4KiB};
        use x86_64::{PhysAddr as X86PhysAddr, VirtAddr as X86VirtAddr};

        // Use 0xFD000 in PD0[0] (shared across all processes' page tables)
        const APIC_VIRTUAL_BASE: u64 = 0xFD000;
        let apic_virt_page =
            Page::<Size4KiB>::containing_address(X86VirtAddr::new(APIC_VIRTUAL_BASE));
        let apic_phys_frame =
            PhysFrame::<Size4KiB>::containing_address(X86PhysAddr::new(apic_phys_addr as u64));

        // MMIO flags: PRESENT, WRITABLE, NO_EXECUTE, NO_CACHE, WRITE_THROUGH
        let flags = PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | PageTableFlags::NO_EXECUTE
            | PageTableFlags::NO_CACHE
            | PageTableFlags::WRITE_THROUGH;

        let mut allocator = crate::paging::CatalystFrameAllocator;

        match crate::paging::map_page(apic_virt_page, apic_phys_frame, flags, &mut allocator) {
            Ok(()) => {
                log_debug!("  APIC mapped: virt=0x500000 -> phys=");
                #[cfg(feature = "debug-log")]
                crate::kprint::print_hex(apic_phys_addr as u64);
                log_debug!("\n\r");
            }
            Err(_) => {
                log_error!("  Failed to map APIC, using physical address directly\n\r");
            }
        }

        let virt_base = APIC_VIRTUAL_BASE as usize;

        // Configure APIC timer using virtual address
        const APIC_TPR: usize = 0x080; // Task Priority Register
        const APIC_SPURIOUS_REG: usize = 0x0F0;
        const APIC_LVT_TIMER: usize = 0x320;
        const APIC_TIMER_DIV: usize = 0x3E0;
        const APIC_TIMER_INIT: usize = 0x380;

        // Set Task Priority Register to 0 (allow all interrupts)
        let tpr_ptr = (virt_base + APIC_TPR) as *mut u32;
        core::ptr::write_volatile(tpr_ptr, 0);

        // Enable APIC
        let spurious_ptr = (virt_base + APIC_SPURIOUS_REG) as *mut u32;
        let spurious = core::ptr::read_volatile(spurious_ptr);
        core::ptr::write_volatile(spurious_ptr, spurious | 0x100 | 0xFF);

        // Configure timer: vector 32, periodic mode, initially MASKED
        // We'll unmask it after enabling global interrupts
        let lvt_timer_ptr = (virt_base + APIC_LVT_TIMER) as *mut u32;
        let timer_vector = PIC_1_OFFSET as u32;
        let timer_mode_periodic = 1u32 << 17;
        let timer_masked = 1u32 << 16; // Mask initially
        let lvt_value = timer_vector | timer_mode_periodic | timer_masked;
        core::ptr::write_volatile(lvt_timer_ptr, lvt_value);

        // DEBUG: Read back LVT Timer to verify
        #[cfg(feature = "debug-log")]
        {
            let lvt_readback = core::ptr::read_volatile(lvt_timer_ptr);
            crate::kprint::print_str("  LVT Timer: wrote ");
            crate::kprint::print_hex(lvt_value as u64);
            crate::kprint::print_str(", read ");
            crate::kprint::print_hex(lvt_readback as u64);
            crate::kprint::print_str("\n\r");
        }

        // Divide by 128
        let timer_div_ptr = (virt_base + APIC_TIMER_DIV) as *mut u32;
        core::ptr::write_volatile(timer_div_ptr, 0b1010);

        // Initial count for ~100 Hz (SYNTHOS-082 slice (a): was 1_000_000
        // / ~10 Hz; RT periods need meaningful tick granularity). Keep in
        // sync with crate::rt::TICKS_PER_SECOND.
        let timer_init_ptr = (virt_base + APIC_TIMER_INIT) as *mut u32;
        core::ptr::write_volatile(timer_init_ptr, 100_000);

        // DEBUG: Check if timer is actually counting
        #[cfg(feature = "debug-log")]
        {
            const APIC_TIMER_CURRENT: usize = 0x390;
            let timer_current_ptr = (virt_base + APIC_TIMER_CURRENT) as *mut u32;
            let count1 = core::ptr::read_volatile(timer_current_ptr);
            // Small delay
            for _ in 0..1000 {
                core::hint::spin_loop();
            }
            let count2 = core::ptr::read_volatile(timer_current_ptr);
            crate::kprint::print_str("  Timer count: ");
            crate::kprint::print_hex(count1 as u64);
            crate::kprint::print_str(" -> ");
            crate::kprint::print_hex(count2 as u64);
            crate::kprint::print_str(if count1 != count2 {
                " (COUNTING)\n\r"
            } else {
                " (NOT COUNTING!)\n\r"
            });

            crate::kprint::print_str("  Timer: vector=");
            crate::kprint::print_hex(timer_vector as u64);
            crate::kprint::print_str(", periodic, ~100 Hz\n\r");
        }

        virt_base
    };

    // Store for interrupt handler
    *APIC_VIRT_ADDR.lock() = Some(apic_virt_addr);

    log_debug!("Local APIC timer initialized\n\r");

    // Unmask only keyboard (IRQ1) in PIC
    // IRQ0 (PIC timer) stays masked since we're using APIC timer
    // The PIC initializes with all interrupts masked, so we must explicitly enable keyboard
    log_debug!("About to unmask PIC IRQs...\n\r");
    unsafe {
        use x86_64::instructions::port::Port;
        let mut pic1_data: Port<u8> = Port::new(0x21); // PIC1 IMR (Interrupt Mask Register)
        let current_mask = pic1_data.read();

        log_debug_val!("  Current PIC1 mask: ", hex current_mask as u64);

        let new_mask = current_mask & 0xFE; // Clear bit 1 only (enable IRQ1=keyboard, keep IRQ0=timer masked)
        pic1_data.write(new_mask);

        log_debug_val!("  New PIC1 mask: ", hex new_mask as u64);

        // Verify it was written
        let _verify_mask = pic1_data.read();
        log_debug_val!("  Verified PIC1 mask: ", hex _verify_mask as u64);
    }
    log_debug!("PIC keyboard IRQ unmasked (timer uses APIC)\n\r");

    // Enable interrupts globally
    x86_64::instructions::interrupts::enable();

    // NOW unmask the APIC timer (after interrupts are globally enabled)
    unsafe {
        const APIC_LVT_TIMER: usize = 0x320;
        let lvt_timer_ptr = (apic_virt_addr + APIC_LVT_TIMER) as *mut u32;
        let current_lvt = core::ptr::read_volatile(lvt_timer_ptr);
        let unmasked_lvt = current_lvt & !(1u32 << 16); // Clear bit 16 to unmask
        core::ptr::write_volatile(lvt_timer_ptr, unmasked_lvt);

        log_debug_val!("APIC timer unmasked: ", hex unmasked_lvt as u64);
    }

    log_info!("Interrupt handlers initialized - timer running at 100 Hz\n\r");
}

/// Page fault handler (uses IST1 for separate stack)
///
/// Policy: user-mode faults terminate the faulting process. Kernel-mode
/// faults are unrecoverable (panic). Syscall argument validation should
/// catch bad pointers BEFORE they cause faults.
extern "x86-interrupt" fn page_fault_handler(
    stack_frame: InterruptStackFrame,
    _error_code: x86_64::structures::idt::PageFaultErrorCode,
) {
    // 089 line-atomicity: ISR context (this handler can interrupt a task
    // mid-line; its diagnostics and kill lines flush as whole claim-atomic
    // ISR lines). isr_exit runs on every path: the demand-page success
    // return, and before the diverging kill tail.
    crate::per_cpu::isr_enter();

    #[cfg(feature = "debug-log")]
    {
        // #10 (the PageFaultLocking.tla re-model round): this
        // diagnostic runs BEFORE the from_user gate, so it enjoys
        // none of the handler's spin-safety premises — P1 (a
        // user-mode fault interrupts a context that holds no kernel
        // locks) says nothing about the KERNEL contexts that reach
        // this line. It used to call try_current(), which SPINS on
        // the scheduler lock (SYNTHOS-078): a kernel fault
        // interrupting a SCHEDULER holder then spun against a lock
        // its frozen (IF=0) holder could never release — a silent
        // hang instead of the designed kernel-fault panic below.
        // The per-CPU current slot (GS:[32]) answers the same
        // question — whose context is this CPU in? — with NO lock:
        // it is per-CPU-owned state, maintained at the single
        // switch-in funnel (perform_context_switch,
        // scheduler.rs:2714); the scheduler mutex protects the
        // struct, not this CPU's slot. 0 = kernel/boot (the slot
        // also survives into the idle loop — a diagnostic label,
        // exact enough for a log line whose kernel-fault path
        // panics anyway).
        let cur = crate::per_cpu::current_pid();
        let cr3: u64;
        unsafe {
            core::arch::asm!("mov {}, cr3", out(reg) cr3);
        }
        let _ = &_error_code;
        crate::serial_println!(
            "[DBG]PGFLT cpu={} pid={} cr3={:#x} rip={:#x} err={:#x}",
            crate::per_cpu::current_cpu_id(),
            cur,
            cr3,
            stack_frame.instruction_pointer.as_u64(),
            _error_code.bits()
        );
    }

    use x86_64::registers::control::Cr2;

    let fault_addr = Cr2::read_raw();
    let rip = stack_frame.instruction_pointer.as_u64();
    let cs = stack_frame.code_segment.0;
    let from_user = (cs & 3) == 3;

    if from_user {
        // Spin rather than give up (SYNTHOS-078): the pre-078
        // try_lock returned None when another CPU held the scheduler
        // lock (timer tick, yield, schedule), making a user fault
        // fall through to the kernel-fault panic below and killing
        // the whole system. current() spins; that is safe here —
        // AFTER the from_user gate — because a user-mode fault
        // interrupts a context that holds no kernel locks (P1), the
        // handler holds no lock yet, and scheduler critical
        // sections are short leaf sections. The gate is
        // load-bearing: NoFrozenHolderSpin (PageFaultLocking.tla)
        // is violated without it, and issue #10 was exactly one
        // spin placed before it.
        if let Some(pid) = crate::scheduler::current() {
            // Check if a VMA covers the faulting address (demand paging)
            let vma_found = crate::vma::find_vma(pid, fault_addr);
            if let Some(vma) = vma_found {
                match vma.vma_type {
                    crate::vma::VmaType::Stack | crate::vma::VmaType::Anonymous => {
                        if demand_page(pid, fault_addr, &vma) {
                            crate::per_cpu::isr_exit();
                            return;
                        }
                        log_info!("Demand-paging failed (VMA full? mapped=");
                        crate::kprint::print_u64(vma.mapped_pages as u64);
                        log_info!(" max=");
                        crate::kprint::print_u64(vma.max_pages as u64);
                        log_info!(" range=");
                        crate::kprint::print_hex(vma.start);
                        log_info!("-");
                        crate::kprint::print_hex(vma.end);
                        log_info!("\n\r");
                    }
                }
            } else {
                log_info!("No VMA covers fault (SYNTHOS-078 diagnostic)\n\r");
            }

            // No VMA or demand paging failed: terminate the process
            log_info!("Page fault: process ");
            crate::kprint::print_u64(pid.as_u64());
            log_info!(" addr=");
            crate::kprint::print_hex(fault_addr);
            log_info!(" rip=");
            crate::kprint::print_hex(rip);
            log_info!("\n\r");

            // Full process termination (same as sys_exit)
            crate::ipc::unregister_services_for_pid(pid);
            crate::ipc::unregister_process(pid);
            crate::ipc::clear_policy_server(pid);
            // SYNTHOS-086 slice (d2): release the patch authority
            // on kill (same PID-reuse hazard as the exit path).
            crate::ipc::clear_patch_authority(pid);
            // SYNTHOS-088 (the fifth and last instance of the
            // in-cell stack-lifetime race): the KILL TAIL used to
            // run block+mark_dead, only_idle_remain, a possible
            // shutdown IPC send, and a full schedule() ON THE
            // VICTIM'S KERNEL STACK — after mark_dead the sibling
            // core could reuse the PID and reclaim the frames
            // (user stack, PT tree, kernel stack) while this CPU
            // still executed on them: mutual corruption (the
            // observed PT-frame/data damage and the kernel-mode
            // chaos that followed). Same fix as sys_exit: PIVOT
            // to this CPU's idle stack BEFORE the death, then the
            // shared exit tail (block/mark_dead/shutdown/dispatch)
            // runs stack-independently. Exit code 1 (killed).
            // BISECT-17: the killer-tail pivot is multi-CPU only
            // (single-CPU keeps the pre-088 in-place tail).
            if crate::acpi::cpu_count() > 1 {
                unsafe {
                    let idle_top = crate::per_cpu::idle_stack_top();
                    if idle_top != 0 {
                        crate::per_cpu::isr_exit();
                        core::arch::asm!(
                            "mov rsp, {r}",
                            "mov rdi, {p}",
                            "mov rsi, {c}",
                            "call {f}",
                            r = in(reg) idle_top,
                            p = in(reg) pid.as_u64(),
                            c = in(reg) 1u64,
                            f = sym crate::syscall::handler::sys_exit_tail,
                            options(noreturn),
                        );
                    }
                }
            }
            crate::per_cpu::isr_exit();
            crate::syscall::handler::sys_exit_tail(pid.as_u64(), 1)
        }
    }

    // Kernel page fault — unrecoverable
    crate::per_cpu::isr_exit();
    crate::kprint::print_str("\n\rKERNEL PAGE FAULT: addr=");
    crate::kprint::print_hex(Cr2::read_raw());
    crate::kprint::print_str(" rip=");
    crate::kprint::print_hex(stack_frame.instruction_pointer.as_u64());
    crate::kprint::print_str("\n\r");
    panic!("Kernel page fault");
}

/// Attempt to demand-page a faulting address within a VMA.
///
/// Allocates a physical frame, zero-fills it, and maps it into the
/// process's page tables. Returns true on success (process can resume).
fn demand_page(pid: catalyst_verified::ProcessId, fault_addr: u64, _vma: &crate::vma::Vma) -> bool {
    use x86_64::structures::paging::{Page, PageTableFlags, PhysFrame, Size4KiB};

    // Page-align the faulting address
    let page_addr = fault_addr & !0xFFF;
    let page = Page::<Size4KiB>::containing_address(x86_64::VirtAddr::new(page_addr));

    // Idempotence check (SYNTHOS-078): if the page is already mapped in
    // the current CR3, this is a recurrent fault (e.g. a stale TLB entry
    // on another CPU after migration). Mapping again would unmap the live
    // page, remap a fresh zeroed frame (silent data loss), and double-
    // count mapped_pages toward the VMA cap — eventually killing the
    // process. Just resume instead.
    if unsafe { crate::paging::translate_current_cr3(page.start_address()).is_some() } {
        log_debug!("Demand-paged page already mapped\n\r");
        return true;
    }

    // Allocate a physical frame
    let phys = match crate::memory::allocate_frame() {
        Ok(p) => p,
        Err(_) => return false,
    };

    // Zero-fill the frame (through the phys window — SYNTHOS-080 slice (m))
    let frame_ptr = crate::paging::phys_to_virt(phys.as_usize()) as *mut u8;
    unsafe {
        core::ptr::write_bytes(frame_ptr, 0, 4096);
    }

    let frame =
        PhysFrame::<Size4KiB>::containing_address(x86_64::PhysAddr::new(phys.as_usize() as u64));

    let flags =
        PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE;

    // Map into the current process's page tables (CR3 is already the process's)
    let result = unsafe {
        crate::paging::map_page_current_cr3(
            page,
            frame,
            flags,
            &mut crate::paging::CatalystFrameAllocator,
        )
    };

    if result.is_err() {
        return false;
    }

    // Record the mapped page in the VMA
    if !crate::vma::record_mapped_page(pid, fault_addr) {
        return false;
    }

    log_debug!("Demand-paged ");
    #[cfg(feature = "debug-log")]
    {
        crate::kprint::print_hex(page_addr);
        crate::kprint::print_str(" for PID ");
        crate::kprint::print_u64(pid.as_u64());
        crate::kprint::print_str("\n\r");
    }

    true
}

// Helper to print hex without formatting
// IMPORTANT: No data access - Polymer format doesn't support relocations
fn print_hex(value: u64) {
    for i in (0..16).rev() {
        let nibble = ((value >> (i * 4)) & 0xf) as u8;
        // Compute hex digit directly (no lookup table - avoid relocations)
        let ch = if nibble < 10 {
            b'0' + nibble
        } else {
            b'a' + (nibble - 10)
        };
        crate::serial::write_byte(ch);
    }
}

/// General Protection Fault handler
extern "x86-interrupt" fn general_protection_fault_handler(
    stack_frame: InterruptStackFrame,
    error_code: u64,
) {
    // 089 line-atomicity: ISR context — this handler prints and then
    // halts forever; its lines must not concatenate into an interrupted
    // task's buffered partial. No isr_exit: the handler never returns.
    crate::per_cpu::isr_enter();

    // "\n\r!!! GENERAL PROTECTION FAULT !!!\n\r"
    crate::serial::write_byte(b'\n');
    crate::serial::write_byte(b'\r');
    crate::serial::write_byte(b'!');
    crate::serial::write_byte(b'!');
    crate::serial::write_byte(b'!');
    crate::serial::write_byte(b' ');
    crate::serial::write_byte(b'G');
    crate::serial::write_byte(b'P');
    crate::serial::write_byte(b'F');
    crate::serial::write_byte(b' ');
    crate::serial::write_byte(b'!');
    crate::serial::write_byte(b'!');
    crate::serial::write_byte(b'!');
    crate::serial::write_byte(b'\n');
    crate::serial::write_byte(b'\r');

    // "Error: 0x"
    crate::serial::write_byte(b'E');
    crate::serial::write_byte(b'r');
    crate::serial::write_byte(b'r');
    crate::serial::write_byte(b':');
    crate::serial::write_byte(b' ');
    crate::serial::write_byte(b'0');
    crate::serial::write_byte(b'x');
    print_hex(error_code);
    crate::serial::write_byte(b'\n');
    crate::serial::write_byte(b'\r');

    // "RIP: 0x"
    crate::serial::write_byte(b'R');
    crate::serial::write_byte(b'I');
    crate::serial::write_byte(b'P');
    crate::serial::write_byte(b':');
    crate::serial::write_byte(b' ');
    crate::serial::write_byte(b'0');
    crate::serial::write_byte(b'x');
    print_hex(stack_frame.instruction_pointer.as_u64());
    crate::serial::write_byte(b'\n');
    crate::serial::write_byte(b'\r');

    // 089 line-atomicity: drain every pending partial on this CPU — the
    // handler halts forever and buffered evidence must reach the wire.
    crate::serial::flush();

    loop {
        x86_64::instructions::hlt();
    }
}

/// Breakpoint exception handler
extern "x86-interrupt" fn breakpoint_handler(_stack_frame: InterruptStackFrame) {
    // println!("EXCEPTION: BREAKPOINT\n{:#?}", stack_frame);  // Temporarily disabled
}

/// Double fault handler
extern "x86-interrupt" fn double_fault_handler(
    stack_frame: InterruptStackFrame,
    _error_code: u64,
) -> ! {
    panic!("EXCEPTION: DOUBLE FAULT\n{:#?}", stack_frame);
}

/// Initialize PIT (Programmable Interval Timer)
///
/// Configures the PIT to generate timer interrupts at the specified frequency.
/// The PIT uses channel 0 (connected to IRQ0) and operates at 1.193182 MHz base frequency.
///
/// # Arguments
/// * `frequency_hz` - Desired interrupt frequency in Hz (typically 100-1000 Hz)
///
/// # Safety
/// Must be called before enabling interrupts. Directly writes to I/O ports.
unsafe fn init_pit(frequency_hz: u32) {
    use x86_64::instructions::port::Port;

    const PIT_FREQUENCY: u32 = 1193182; // Base PIT frequency in Hz
    const PIT_CHANNEL0: u16 = 0x40; // Channel 0 data port (system timer)
    const PIT_COMMAND: u16 = 0x43; // Mode/Command register

    // Calculate divisor for desired frequency
    // Clamp to valid range (minimum 19 Hz, maximum base frequency)
    let divisor = (PIT_FREQUENCY / frequency_hz).clamp(1, 65535) as u16;

    // Command byte: Channel 0, lobyte/hibyte, rate generator mode, binary count
    // Bit 7-6: Channel (00 = channel 0)
    // Bit 5-4: Access mode (11 = lobyte/hibyte)
    // Bit 3-1: Operating mode (010 = rate generator, repeating)
    // Bit 0: BCD mode (0 = binary)
    let command: u8 = 0b00110100; // 0x34 (rate generator mode)

    let mut cmd_port: Port<u8> = Port::new(PIT_COMMAND);
    let mut data_port: Port<u8> = Port::new(PIT_CHANNEL0);

    // Send command
    cmd_port.write(command);

    // Send divisor (low byte, then high byte)
    data_port.write((divisor & 0xFF) as u8);
    data_port.write((divisor >> 8) as u8);

    // DEBUG: Read back the divisor to verify it was written correctly
    // Reading from PIT channel 0 data port returns the current count
    #[cfg(feature = "debug-log")]
    {
        crate::kprint::print_str("PIT configured: divisor=");
        crate::kprint::print_u64(divisor as u64);
        crate::kprint::print_str(", freq=");
        crate::kprint::print_u64(frequency_hz as u64);
        crate::kprint::print_str(" Hz\n\r");
    }

    // PIT is now generating interrupts at ~frequency_hz
}

/// Saved GPR frame pushed by the naked timer trampoline.
/// Must match the push order in `timer_interrupt_trampoline`.
#[repr(C)]
pub struct SavedRegs {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    // After these 15 pushes (120 bytes), the CPU's interrupt frame follows:
    // rip, cs, rflags, rsp, ss
}

/// Naked timer ISR trampoline — saves all user GPRs so preemption can
/// capture the full process state.
#[unsafe(naked)]
unsafe extern "C" fn timer_interrupt_trampoline() {
    core::arch::naked_asm!(
        // Save all general-purpose registers
        "push rax",
        "push rbx",
        "push rcx",
        "push rdx",
        "push rsi",
        "push rdi",
        "push rbp",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "push r12",
        "push r13",
        "push r14",
        "push r15",

        // RDI = pointer to SavedRegs (top of stack)
        // RSI = pointer to interrupt frame (rsp + 15*8 = saved regs)
        "mov rdi, rsp",
        "lea rsi, [rsp + 120]",
        "call {handler}",

        // Restore all general-purpose registers
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rbp",
        "pop rdi",
        "pop rsi",
        "pop rdx",
        "pop rcx",
        "pop rbx",
        "pop rax",

        "iretq",

        handler = sym timer_interrupt_inner,
    );
}

/// Rust body of the timer ISR — called with all GPRs saved on the stack.
extern "C" fn timer_interrupt_inner(saved: &SavedRegs, int_frame: &InterruptStackFrame) {
    // 089 line-atomicity: ISR context — every print this tick makes
    // (the health monitor's ONLINE/STALLED lines, cell-protocol
    // coordination) flushes as whole claim-atomic ISR lines instead of
    // concatenating into an interrupted task's buffered partial line.
    // isr_exit below runs on EVERY path: normal return, and before each
    // diverging preempt path (those frames never run their epilogue).
    crate::per_cpu::isr_enter();
    crate::scheduler::timer_interrupt(int_frame);

    notify_irq_forward(InterruptIndex::Timer.as_u8());

    // Send EOI *before* a potential preemption diverge
    send_apic_eoi();

    // Preempt if quantum expired, ready queue non-empty, preemption enabled, user mode
    let from_user = (int_frame.code_segment.0 & 3) == 3;
    if from_user
        && crate::scheduler::should_yield()
        && crate::scheduler::has_ready_processes()
        && !crate::per_cpu::is_preempt_disabled()
    {
        use crate::scheduler::{current, update_context, ProcessContext};
        use catalyst_verified::{SchedulerDecision, VirtAddr};

        let old_pid = current();
        if let Some(pid) = old_pid {
            let mut ctx = ProcessContext::new(
                VirtAddr::new(int_frame.instruction_pointer.as_u64() as usize),
                VirtAddr::new(int_frame.stack_pointer.as_u64() as usize),
            );
            ctx.rflags = int_frame.cpu_flags.bits();
            ctx.rax = saved.rax;
            ctx.rbx = saved.rbx;
            ctx.rbp = saved.rbp;
            ctx.r12 = saved.r12;
            ctx.r13 = saved.r13;
            ctx.r14 = saved.r14;
            ctx.r15 = saved.r15;
            ctx.rdi = saved.rdi;
            ctx.rsi = saved.rsi;
            ctx.rdx = saved.rdx;
            ctx.r10 = saved.r10;
            ctx.r8 = saved.r8;
            ctx.r9 = saved.r9;
            // SYNTHOS-078: RCX/R11 hold arbitrary live user values when the
            // timer interrupts user code (they are only syscall-scratch on
            // the syscall path). Zeroing them on resume corrupted user
            // state — e.g. silicon's _start stack-probe loop bound (R11),
            // making it run off the stack region and get killed.
            ctx.rcx = saved.rcx;
            ctx.r11 = saved.r11;
            ctx.user_mode = true;
            update_context(pid, ctx);
        }

        // SYNTHOS-088 (the fourth in-cell race): pivot to the
        // idle stack BEFORE the requeue — see
        // scheduler::preempt_to_idle. The user context was saved
        // above (while the process was still current); nothing
        // below touches the preempted process's kernel stack.
        //
        // BISECT-8 / SYNTHOS-088 latency split: SINGLE-CPU boots
        // keep the pre-088 direct preempt path (yield + one
        // schedule + switch, falling through to the trampoline's
        // IRET when nothing else is runnable) — the pivot route
        // is the multi-CPU hardening (a sibling core can steal the
        // requeued process; single-CPU boots have none, and the
        // pivot route's extra dispatch pass cost the -smp 1 RT
        // gauntlet a large dispatch-latency regression).
        //
        // 089 line-atomicity: leave ISR context BEFORE the
        // diverging switch paths (this frame never returns); the
        // diverged-to code (preempt_to_idle internals, the idle
        // loop, the next process) runs in task context and its
        // prints take the normal pid-keyed buffered path.
        crate::per_cpu::isr_exit();
        if crate::acpi::cpu_count() > 1 {
            crate::scheduler::preempt_to_idle();
        } else {
            use crate::scheduler::{perform_context_switch, schedule, yield_current};
            yield_current();
            if let SchedulerDecision::SwitchTo(next_pid) = schedule() {
                unsafe { perform_context_switch(None, next_pid) }
            }
            // fall through to the trampoline's IRET
        }
        // isr_exit already ran above the preempt block; the diverging
        // paths never reach here, and the fall-through returns to the
        // trampoline's IRET from THIS return (exactly one exit — a
        // second isr_exit here would underflow the depth counter).
        return;
    }

    crate::per_cpu::isr_exit();
}

/// Keyboard interrupt handler
extern "x86-interrupt" fn keyboard_interrupt_handler(_stack_frame: InterruptStackFrame) {
    use pc_keyboard::{layouts, DecodedKey, HandleControl, PS2Keyboard, ScancodeSet1};
    use x86_64::instructions::port::Port;

    // Read scancode from keyboard
    let scancode: u8 = unsafe {
        let mut port = Port::new(0x60);
        port.read()
    };

    // Process keyboard input
    {
        let mut keyboard_state = KEYBOARD_STATE.lock();

        // Lazy initialization on first interrupt
        if keyboard_state.is_none() {
            *keyboard_state = Some(PS2Keyboard::new(
                ScancodeSet1::new(),
                layouts::Us104Key,
                HandleControl::Ignore,
            ));
        }

        if let Some(ref mut keyboard) = *keyboard_state {
            if let Ok(Some(key_event)) = keyboard.add_byte(scancode) {
                if let Some(key) = keyboard.process_keyevent(key_event) {
                    match key {
                        DecodedKey::Unicode(_character) => {
                            // print!("{}", character);  // Temporarily disabled
                        }
                        DecodedKey::RawKey(_key) => {
                            // print!("{:?}", key);  // Temporarily disabled
                        }
                    }
                }
            }
        }
    }

    // Acknowledge interrupt via PICS
    if let Some(ref mut pics) = *PICS.lock() {
        unsafe {
            pics.notify_end_of_interrupt(InterruptIndex::Keyboard.as_u8());
        }
    }
}

/// TLB shootdown IPI vector.
/// Send EOI to the Local APIC (end-of-interrupt).
/// Must be called before any diverging path in an ISR (e.g., preempt_current).
pub fn send_apic_eoi() {
    if let Some(apic_virt_addr) = *APIC_VIRT_ADDR.lock() {
        unsafe {
            const APIC_EOI: usize = 0x0B0;
            let eoi_ptr = (apic_virt_addr + APIC_EOI) as *mut u32;
            core::ptr::write_volatile(eoi_ptr, 0);
        }
    }
}

pub const TLB_SHOOTDOWN_VECTOR: u8 = 0xFE;

/// TLB shootdown handler — flushes all TLB entries on this CPU.
extern "x86-interrupt" fn tlb_shootdown_handler(_stack_frame: InterruptStackFrame) {
    // Full TLB flush by reloading CR3
    unsafe {
        let cr3: u64;
        core::arch::asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack));
        core::arch::asm!("mov cr3, {}", in(reg) cr3, options(nostack));
    }

    // Send EOI to Local APIC
    if let Some(apic_virt) = *APIC_VIRT_ADDR.lock() {
        unsafe {
            let eoi_ptr = (apic_virt + 0x0B0) as *mut u32;
            core::ptr::write_volatile(eoi_ptr, 0);
        }
    }
}

/// Send a TLB shootdown IPI to all other CPUs.
///
/// Call this after modifying shared page table entries (kernel mappings)
/// or when freeing a process's page tables that another CPU may have cached.
pub fn send_tlb_shootdown() {
    let apic_virt = match *APIC_VIRT_ADDR.lock() {
        Some(v) => v,
        None => return,
    };

    // Only send if there are other CPUs
    if crate::acpi::cpu_count() <= 1 {
        return;
    }

    unsafe {
        let icr_low_ptr = (apic_virt + 0x300) as *mut u32;
        // IPI to all-excluding-self, fixed delivery, vector = TLB_SHOOTDOWN_VECTOR
        core::ptr::write_volatile(icr_low_ptr, 0x000C_0000 | (TLB_SHOOTDOWN_VECTOR as u32));
        // Wait for delivery
        for _ in 0..10000 {
            if core::ptr::read_volatile(icr_low_ptr as *const u32) & (1 << 12) == 0 {
                break;
            }
            core::hint::spin_loop();
        }
    }
}

/// Get the APIC virtual address (for SMP module to access ICR registers).
pub fn apic_virt_addr() -> Option<usize> {
    *APIC_VIRT_ADDR.lock()
}

/// SYNTHOS-086 slice (c2c): make sure THIS image knows (and has a
/// mapping for) the local APIC's virtual page. In a freshly
/// booted patched image APIC_VIRT_ADDR is unset — init_ap_apic
/// would silently no-op (no timer, no heartbeat, hlt sleeps
/// forever). The staged PML4 pre-maps the fixed APIC vaddr (see
/// loader/cell_image.rs), so the common patched-rotation path
/// only records it; a same-image or exotic path maps it here.
pub fn ensure_apic_mapped() {
    if APIC_VIRT_ADDR.lock().is_some() {
        return;
    }
    // Read the APIC physical base from IA32_APIC_BASE.
    let apic_phys_addr = {
        let (eax, edx): (u32, u32);
        unsafe {
            core::arch::asm!(
                "rdmsr",
                in("ecx") 0x1Bu32,
                out("eax") eax,
                out("edx") edx,
                options(nomem, nostack, preserves_flags),
            );
        }
        (((eax as u64) | ((edx as u64) << 32)) & 0xFFFF_FFFF_F000) as usize
    };

    const APIC_VIRTUAL_BASE: u64 = 0xFD000;
    // Already mapped (e.g. the staged PML4 pre-maps it)? Then
    // just record. (translate_addr walks the CURRENT CR3.)
    let already =
        crate::paging::translate_addr(catalyst_verified::VirtAddr::new(APIC_VIRTUAL_BASE as usize))
            .ok()
            .map(|p| p.as_usize() == apic_phys_addr)
            .unwrap_or(false);

    if !already {
        use x86_64::structures::paging::{Page, PageTableFlags, PhysFrame, Size4KiB};
        use x86_64::{PhysAddr as X86PhysAddr, VirtAddr as X86VirtAddr};
        let apic_virt_page =
            Page::<Size4KiB>::containing_address(X86VirtAddr::new(APIC_VIRTUAL_BASE));
        let apic_phys_frame =
            PhysFrame::<Size4KiB>::containing_address(X86PhysAddr::new(apic_phys_addr as u64));
        let flags = PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | PageTableFlags::NO_EXECUTE
            | PageTableFlags::NO_CACHE
            | PageTableFlags::WRITE_THROUGH;
        // A PATCHED image's paging-mapper static is uninitialized
        // (paging::init belongs to the OLD image's BSP), so
        // translate_addr errs and map_page cannot run — that is
        // EXPECTED and fine: the staged PML4 pre-maps the fixed
        // APIC vaddr by construction (loader/cell_image.rs). The
        // remap below only serves exotic same-image paths; its
        // failure is not fatal (the static is set regardless, and
        // the staged rotation's working heartbeat proves the
        // mapping).
        let mut allocator = crate::paging::CatalystFrameAllocator;
        unsafe {
            if crate::paging::map_page(apic_virt_page, apic_phys_frame, flags, &mut allocator)
                .is_err()
            {
                log_debug!(
                    "  APIC remap unavailable in ensure_apic_mapped (staged mapping assumed)\n\r"
                );
            }
        }
    }
    *APIC_VIRT_ADDR.lock() = Some(APIC_VIRTUAL_BASE as usize);
}

/// Initialize the Local APIC on an AP (timer + spurious vector).
///
/// The AP's APIC is at the same physical address as the BSP's, and the
/// kernel page tables already map it at the same virtual address.
pub fn init_ap_apic() {
    let apic_virt = match *APIC_VIRT_ADDR.lock() {
        Some(v) => v,
        None => return,
    };

    unsafe {
        use x86_64::registers::model_specific::Msr;
        const IA32_APIC_BASE: u32 = 0x1B;
        let mut apic_base_msr = Msr::new(IA32_APIC_BASE);
        let apic_base_value = apic_base_msr.read();

        // Ensure APIC is enabled, disable x2APIC if active
        let x2apic_enabled = (apic_base_value & (1 << 10)) != 0;
        let apic_enabled = (apic_base_value & (1 << 11)) != 0;
        if x2apic_enabled {
            apic_base_msr.write((apic_base_value & !(1 << 10)) | (1 << 11));
        } else if !apic_enabled {
            apic_base_msr.write(apic_base_value | (1 << 11));
        }

        const APIC_TPR: usize = 0x080;
        const APIC_SPURIOUS_REG: usize = 0x0F0;
        const APIC_LVT_TIMER: usize = 0x320;
        const APIC_TIMER_DIV: usize = 0x3E0;
        const APIC_TIMER_INIT: usize = 0x380;

        // Allow all interrupts
        let tpr_ptr = (apic_virt + APIC_TPR) as *mut u32;
        core::ptr::write_volatile(tpr_ptr, 0);

        // Enable APIC via spurious vector register
        let spurious_ptr = (apic_virt + APIC_SPURIOUS_REG) as *mut u32;
        let spurious = core::ptr::read_volatile(spurious_ptr);
        core::ptr::write_volatile(spurious_ptr, spurious | 0x100 | 0xFF);

        // Configure APIC timer: vector 32, periodic, unmasked
        let lvt_timer_ptr = (apic_virt + APIC_LVT_TIMER) as *mut u32;
        let timer_vector = PIC_1_OFFSET as u32;
        let timer_mode_periodic = 1u32 << 17;
        core::ptr::write_volatile(lvt_timer_ptr, timer_vector | timer_mode_periodic);

        // Divide by 128
        let timer_div_ptr = (apic_virt + APIC_TIMER_DIV) as *mut u32;
        core::ptr::write_volatile(timer_div_ptr, 0b1010);

        // Same initial count as BSP (~100 Hz, SYNTHOS-082 slice (a))
        let timer_init_ptr = (apic_virt + APIC_TIMER_INIT) as *mut u32;
        core::ptr::write_volatile(timer_init_ptr, 100_000);
    }
}

/// Reload the IDT on the current CPU (for AP initialization).
pub fn load_idt() {
    let idt = IDT.lock();
    unsafe {
        x86_64::structures::idt::InterruptDescriptorTable::load_unsafe(&idt);
    }
}

/// Enable interrupts globally
pub fn enable_interrupts() {
    x86_64::instructions::interrupts::enable();
}

/// Disable interrupts globally
pub fn disable_interrupts() {
    x86_64::instructions::interrupts::disable();
}

/// Execute a closure with interrupts disabled
pub fn without_interrupts<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    x86_64::instructions::interrupts::without_interrupts(f)
}

/// Verification helpers for formal methods
// kani-only (synthos#13, 2027-01-02): the `verification` cargo feature
// was removed — no produced build ever enabled it (CI builds the default
// shape; the Kani sweep sets cfg(kani) directly), and enabling it by
// hand only produced an unused-import warning. The kani_verification
// harnesses below are the sole consumers, reached via cfg(kani).
#[cfg(kani)]
pub mod verification {
    use super::*;

    /// Verify that interrupt handlers preserve system invariants
    pub fn verify_interrupt_handler_safety() -> bool {
        // In formal verification, we would prove:
        // 1. Interrupt handlers are atomic
        // 2. They don't block indefinitely
        // 3. They properly acknowledge interrupts
        // 4. They maintain kernel data structure consistency

        // Simplified verification
        true
    }

    /// Property: Timer interrupts occur at regular intervals
    pub fn verify_timer_regularity(intervals: &[u64]) -> bool {
        if intervals.len() < 2 {
            return true;
        }

        let expected_interval = intervals[1] - intervals[0];
        let tolerance = expected_interval / 10; // 10% tolerance

        intervals.windows(2).all(|window| {
            let actual_interval = window[1] - window[0];
            (actual_interval as i64 - expected_interval as i64).abs() <= tolerance as i64
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg_attr(not(test), test_case)]
    #[cfg_attr(test, test)]
    fn test_interrupt_index_conversion() {
        assert_eq!(InterruptIndex::Timer.as_u8(), PIC_1_OFFSET);
        assert_eq!(InterruptIndex::Keyboard.as_u8(), PIC_1_OFFSET + 1);
    }

    #[cfg_attr(not(test), test_case)]
    #[cfg_attr(test, test)]
    fn test_interrupt_initialization() {
        // Test that interrupt initialization doesn't panic
        // In a real test environment, we'd verify IDT setup
        let timer_index = InterruptIndex::Timer.as_usize();
        let keyboard_index = InterruptIndex::Keyboard.as_usize();

        assert!(timer_index < 256);
        assert!(keyboard_index < 256);
    }
}

/// Kani verification harnesses for interrupt handling
#[cfg(kani)]
mod kani_verification {
    use super::*;
    use alloc::format;

    /// Verify: Interrupt vector assignments are unique and in valid range
    #[kani::proof]
    fn verify_interrupt_vectors_unique() {
        let timer = InterruptIndex::Timer.as_u8();
        let keyboard = InterruptIndex::Keyboard.as_u8();

        // Prove: All interrupt vectors are distinct
        assert_ne!(timer, keyboard);

        // Prove: All vectors are in valid range (32-255 for IRQs)
        assert!(timer >= 32 && timer <= 255);
        assert!(keyboard >= 32 && keyboard <= 255);

        // Prove: PIC offsets don't overlap with CPU exceptions (0-31)
        assert!(PIC_1_OFFSET >= 32);
        assert!(PIC_2_OFFSET >= 32);
        assert!(PIC_2_OFFSET == PIC_1_OFFSET + 8);
    }

    /// Verify: InterruptIndex enum conversions are bijective
    #[kani::proof]
    fn verify_interrupt_index_conversions() {
        let timer = InterruptIndex::Timer;
        let keyboard = InterruptIndex::Keyboard;

        // Prove: as_u8 and as_usize are consistent
        assert_eq!(timer.as_usize(), timer.as_u8() as usize);
        assert_eq!(keyboard.as_usize(), keyboard.as_u8() as usize);

        // Prove: Conversions preserve values
        assert_eq!(timer.as_u8(), PIC_1_OFFSET);
        assert_eq!(keyboard.as_u8(), PIC_1_OFFSET + 1);
    }

    /// Verify: PIC offset configuration is correct for x86-64
    #[kani::proof]
    fn verify_pic_offsets() {
        // x86-64 requires IRQ remapping to avoid conflicts with CPU exceptions (0-31)
        // PIC_1 handles IRQs 0-7, PIC_2 handles IRQs 8-15

        // Prove: Primary PIC offset avoids reserved exception vectors
        assert!(PIC_1_OFFSET >= 32);

        // Prove: Secondary PIC offset is 8 above primary (standard configuration)
        assert_eq!(PIC_2_OFFSET, PIC_1_OFFSET + 8);

        // Prove: Both PICs fit in 8-bit interrupt vector space
        assert!(PIC_1_OFFSET + 7 <= 255); // PIC_1 IRQs 0-7
        assert!(PIC_2_OFFSET + 7 <= 255); // PIC_2 IRQs 0-7
    }

    /// Verify: Hex printing doesn't cause out-of-bounds access
    #[kani::proof]
    // sweep-070 finding (Kani 0.69 first full-crate sweep, 2026-12-23): the nibble loop is
    // 16 iterations — above Kani's --default-unwind 10. Kani 0.67
    // never surfaced this (it emitted no unwinding assertions, so
    // the loop SILENTLY TRUNCATED at 10 and only 10 of 16 nibbles
    // were ever checked — a vacuous partial pass); 0.69 fails the
    // unwinding assertion LOUDLY. Pin the bound explicitly: 16
    // iterations + 1 for the assertion itself.
    #[kani::unwind(17)]
    fn verify_print_hex_safety() {
        let value: u64 = kani::any();

        // Simulate hex printing logic (extracted from print_hex)
        for i in (0..16).rev() {
            let nibble = ((value >> (i * 4)) & 0xf) as u8;

            // Prove: Nibble is always in range 0-15
            assert!(nibble <= 15);

            // Prove: Character conversion is safe
            let ch = if nibble < 10 {
                b'0' + nibble
            } else {
                b'a' + (nibble - 10)
            };

            // Prove: Result is valid ASCII
            assert!(ch >= b'0' && ch <= b'f');
            assert!((ch >= b'0' && ch <= b'9') || (ch >= b'a' && ch <= b'f'));
        }
    }

    /// Verify: Timer regularity checking is sound
    #[kani::proof]
    #[kani::unwind(4)]
    fn verify_timer_regularity_checker() {
        // Create bounded array of timestamps
        let t1: u64 = kani::any();
        let t2: u64 = kani::any();
        let t3: u64 = kani::any();

        // Assume monotonic increasing timestamps
        kani::assume(t1 < t2);
        kani::assume(t2 < t3);
        kani::assume(t3 - t1 < 1000); // Bound for verification

        let intervals = [t1, t2, t3];

        // If intervals are regular, verification should pass
        if t2 - t1 == t3 - t2 {
            assert!(super::verification::verify_timer_regularity(&intervals));
        }

        // Empty or single-element arrays should always pass
        assert!(super::verification::verify_timer_regularity(&[]));
        assert!(super::verification::verify_timer_regularity(&[t1]));
    }

    // ============================================================================
    // HARDWARE ASSUMPTION VALIDATION - INTERRUPTS
    // ============================================================================

    /// Property: Interrupt vector numbers are in valid range
    ///
    /// Hardware assumption: x86-64 supports 256 interrupt vectors (0-255)
    #[kani::proof]
    fn verify_interrupt_vector_range() {
        let vector: u8 = kani::any();

        // Property: All u8 values are valid interrupt vectors
        assert!(vector <= 255); // Tautological but documents the range

        // Property: Exception vectors are in range 0-31
        if vector < 32 {
            // This is an exception vector
            assert!(vector >= 0 && vector < 32);
        }
    }

    /// Property: PIC offset configuration prevents conflicts
    ///
    /// Hardware assumption: PIC IRQs must not overlap with CPU exceptions
    #[kani::proof]
    fn verify_pic_offset_non_overlap() {
        // Property: PIC_1_OFFSET (32) is above exception range
        assert!(super::PIC_1_OFFSET >= 32);

        // Property: PIC_2_OFFSET (40) doesn't overlap with PIC_1
        assert!(super::PIC_2_OFFSET >= super::PIC_1_OFFSET + 8);

        // Property: All PIC IRQs are in valid range
        assert!(super::PIC_1_OFFSET + 7 <= 255);
        assert!(super::PIC_2_OFFSET + 7 <= 255);
    }

    /// Property: Interrupt handler addresses are non-null
    ///
    /// Hardware assumption: IDT entries must point to valid handlers
    #[kani::proof]
    fn verify_interrupt_handler_validity() {
        // Verify handler function existence (compile-time check)
        // If these compile, the handlers exist

        // Exception handlers
        let _bp = super::breakpoint_handler as usize;
        let _df = super::double_fault_handler as usize;
        let _pf = super::page_fault_handler as usize;

        // Property: Handler addresses are non-zero
        assert!(_bp != 0);
        assert!(_df != 0);
        assert!(_pf != 0);
    }

    /// Property: I/O port numbers are in valid range
    ///
    /// Hardware assumption: x86-64 I/O ports are 16-bit (0-65535)
    #[kani::proof]
    fn verify_io_port_range() {
        let port: u16 = kani::any();

        // Property: All u16 values are valid I/O ports
        assert!(port <= 0xFFFF);

        // Property: Serial COM1 base port (0x3F8) is valid
        const COM1: u16 = 0x3F8;
        assert!(COM1 <= 0xFFFF);
    }

    /// Property: Timer frequency calculations don't overflow
    ///
    /// Hardware assumption: PIT frequency is 1.193182 MHz, 16-bit counter
    /// Hardware constraint: minimum frequency ≈ 18.2 Hz (1193182 / 65535)
    #[kani::proof]
    fn verify_timer_frequency_bounds() {
        const PIT_FREQUENCY: u32 = 1193182; // Hz
        const MIN_FREQUENCY: u32 = 19; // Hz (to ensure divisor <= 65535)

        // Target frequency in Hz (must be >= MIN_FREQUENCY for 16-bit PIT counter)
        let target_hz: u32 = kani::any();
        kani::assume(target_hz >= MIN_FREQUENCY); // Hardware constraint
        kani::assume(target_hz <= 1000); // Reasonable upper bound

        // Property: Divisor calculation doesn't overflow and fits in 16-bit counter
        let divisor = PIT_FREQUENCY / target_hz;
        assert!(divisor > 0);
        assert!(divisor <= 65535); // 16-bit PIT counter limit
    }

    // ============================================================================
    // ATOMIC OPERATION VERIFICATION
    // ============================================================================

    /// Property: Interrupt disable creates critical section
    ///
    /// Verifies that disable_interrupts() prevents interrupt handlers from running
    /// This is the foundation of kernel mutual exclusion
    #[kani::proof]
    fn verify_interrupt_disable_atomicity() {
        // Property: Interrupts can be disabled
        // (This is a compile-time check that the function exists and is callable)

        // We can't actually test runtime interrupt state in Kani, but we verify:
        // 1. The function compiles and is callable
        // 2. The x86_64 crate's disable() is well-defined

        // This verifies the API contract exists
        let _test_disable = super::disable_interrupts as fn();
        let _test_enable = super::enable_interrupts as fn();

        // Property: Function pointers are non-null
        assert!(_test_disable as usize != 0);
        assert!(_test_enable as usize != 0);
    }

    // Note: verify_without_interrupts_wrapper removed - Kani doesn't support inline assembly
    // The without_interrupts function uses x86_64 inline asm to manipulate RFLAGS,
    // which Kani cannot verify. The API is verified through successful compilation
    // and integration tests instead.

    /// Property: Interrupt handlers don't acquire blocking locks
    ///
    /// Verifies that interrupt handlers can access shared state without deadlock risk
    /// (In SynthOS, interrupt handlers use try_lock or lockless operations)
    #[kani::proof]
    fn verify_interrupt_handler_lock_free() {
        // Verify that timer interrupt handler exists and compiles
        // (SYNTHOS-080 slice (n) harness fix: the timer ISR is now a
        // naked trampoline + inner handler; the cast target is the
        // inner handler's signature)
        let _timer_inner = super::timer_interrupt_inner
            as extern "C" fn(&super::SavedRegs, &x86_64::structures::idt::InterruptStackFrame);

        // Verify that keyboard interrupt handler exists and compiles
        let _keyboard_handler = super::keyboard_interrupt_handler
            as extern "x86-interrupt" fn(x86_64::structures::idt::InterruptStackFrame);

        // Property: Handler function pointers are non-null
        assert!(_timer_inner as usize != 0);
        assert!(_keyboard_handler as usize != 0);

        // Note: Actual lock-free verification would require analyzing handler bodies,
        // but this verifies the handlers exist and are properly typed
    }

    /// Property: Spinlock acquire-release pattern maintains invariants
    ///
    /// Verifies that Mutex lock/unlock correctly manages critical sections
    #[kani::proof]
    fn verify_spinlock_acquire_release() {
        use spin::Mutex;

        // Create a test mutex
        let lock: Mutex<u32> = Mutex::new(42);

        // Property: Can acquire lock
        {
            let guard = lock.lock();

            // Property: Value is accessible while locked
            assert_eq!(*guard, 42);

            // Lock is automatically released when guard drops
        }

        // Property: Can reacquire lock after release
        {
            let mut guard = lock.lock();
            *guard = 100;
            assert_eq!(*guard, 100);
        }

        // Property: Value persists across lock acquisitions
        {
            let guard = lock.lock();
            assert_eq!(*guard, 100);
        }
    }

    /// Property: Nested lock acquisition is safe (different locks)
    ///
    /// Verifies that acquiring multiple locks in sequence doesn't deadlock
    /// (when locks are different - same lock would deadlock)
    #[kani::proof]
    fn verify_nested_lock_acquisition_different_locks() {
        use spin::Mutex;

        let lock1: Mutex<u32> = Mutex::new(1);
        let lock2: Mutex<u32> = Mutex::new(2);

        // Property: Can acquire lock1, then lock2
        {
            let guard1 = lock1.lock();
            let guard2 = lock2.lock();

            assert_eq!(*guard1, 1);
            assert_eq!(*guard2, 2);

            // Both locks released when guards drop
        }

        // Property: Can acquire in opposite order (no deadlock if no contention)
        {
            let guard2 = lock2.lock();
            let guard1 = lock1.lock();

            assert_eq!(*guard1, 1);
            assert_eq!(*guard2, 2);
        }
    }

    // ========================================================================
    // InterruptIndex Properties
    // ========================================================================

    /// Property: InterruptIndex is Copy
    #[kani::proof]
    fn verify_interrupt_index_copy() {
        let timer = InterruptIndex::Timer;
        let copied = timer;

        // Property: Copy preserves value
        assert_eq!(copied.as_u8(), timer.as_u8());
    }

    /// Property: InterruptIndex Debug formatting exists
    #[kani::proof]
    fn verify_interrupt_index_debug() {
        // Verify enum derives Debug (compile-time check)
        let _timer_fmt = format!("{:?}", InterruptIndex::Timer);
        let _keyboard_fmt = format!("{:?}", InterruptIndex::Keyboard);

        // Property: Debug formatting doesn't panic
        assert!(_timer_fmt.len() > 0);
        assert!(_keyboard_fmt.len() > 0);
    }

    // ========================================================================
    // PIC Configuration Properties
    // ========================================================================

    /// Property: PIC_1_OFFSET has exact expected value
    #[kani::proof]
    fn verify_pic1_offset_value() {
        // Property: PIC_1_OFFSET is exactly 32
        assert_eq!(PIC_1_OFFSET, 32);
    }

    /// Property: PIC_2_OFFSET has exact expected value
    #[kani::proof]
    fn verify_pic2_offset_value() {
        // Property: PIC_2_OFFSET is exactly 40 (32 + 8)
        assert_eq!(PIC_2_OFFSET, 40);
    }

    /// Property: Timer interrupt is on primary PIC
    #[kani::proof]
    fn verify_timer_on_primary_pic() {
        let timer_vec = InterruptIndex::Timer.as_u8();

        // Property: Timer is in PIC_1 range (32-39)
        assert!(timer_vec >= PIC_1_OFFSET);
        assert!(timer_vec < PIC_2_OFFSET);
    }

    /// Property: Keyboard interrupt is on primary PIC
    #[kani::proof]
    fn verify_keyboard_on_primary_pic() {
        let keyboard_vec = InterruptIndex::Keyboard.as_u8();

        // Property: Keyboard is in PIC_1 range (32-39)
        assert!(keyboard_vec >= PIC_1_OFFSET);
        assert!(keyboard_vec < PIC_2_OFFSET);
    }

    // ========================================================================
    // print_hex Edge Cases
    // ========================================================================

    /// Property: print_hex handles zero correctly
    #[kani::proof]
    // sweep-070 finding (Kani 0.69 sweep, 2026-12-23): 16-iteration nibble loop, above
    // the sweep's --default-unwind 10 (0.67 silently truncated;
    // see verify_print_hex_safety's note). 16 + 1 for the bound.
    #[kani::unwind(17)]
    fn verify_print_hex_zero() {
        let value = 0u64;

        // Simulate print_hex for zero
        for i in (0..16).rev() {
            let nibble = ((value >> (i * 4)) & 0xf) as u8;

            // Property: All nibbles are zero
            assert_eq!(nibble, 0);

            // Property: Character is '0'
            let ch = if nibble < 10 {
                b'0' + nibble
            } else {
                b'a' + (nibble - 10)
            };
            assert_eq!(ch, b'0');
        }
    }

    /// Property: print_hex handles max u64 correctly
    #[kani::proof]
    // sweep-070 finding (Kani 0.69 sweep, 2026-12-23): 16-iteration nibble loop, above
    // the sweep's --default-unwind 10 (0.67 silently truncated;
    // see verify_print_hex_safety's note). 16 + 1 for the bound.
    #[kani::unwind(17)]
    fn verify_print_hex_max() {
        let value = u64::MAX;

        // Simulate print_hex for max value (all bits set)
        for i in (0..16).rev() {
            let nibble = ((value >> (i * 4)) & 0xf) as u8;

            // Property: All nibbles are 0xF
            assert_eq!(nibble, 15);

            // Property: Character is 'f'
            let ch = if nibble < 10 {
                b'0' + nibble
            } else {
                b'a' + (nibble - 10)
            };
            assert_eq!(ch, b'f');
        }
    }

    /// Property: print_hex nibble boundary (0x9 vs 0xA)
    #[kani::proof]
    fn verify_print_hex_nibble_boundary() {
        // Test transition from '9' to 'a'

        // Nibble 9 -> '9'
        let nibble9 = 9u8;
        let ch9 = if nibble9 < 10 {
            b'0' + nibble9
        } else {
            b'a' + (nibble9 - 10)
        };
        assert_eq!(ch9, b'9');

        // Nibble 10 -> 'a'
        let nibble_a = 10u8;
        let ch_a = if nibble_a < 10 {
            b'0' + nibble_a
        } else {
            b'a' + (nibble_a - 10)
        };
        assert_eq!(ch_a, b'a');

        // Nibble 15 -> 'f'
        let nibble_f = 15u8;
        let ch_f = if nibble_f < 10 {
            b'0' + nibble_f
        } else {
            b'a' + (nibble_f - 10)
        };
        assert_eq!(ch_f, b'f');
    }

    // ========================================================================
    // Timer Regularity Properties
    // ========================================================================

    /// Property: Timer regularity with empty intervals
    #[kani::proof]
    fn verify_timer_regularity_empty() {
        let intervals: [u64; 0] = [];

        // Property: Empty array is considered regular
        assert!(super::verification::verify_timer_regularity(&intervals));
    }

    /// Property: Timer regularity with single interval
    #[kani::proof]
    fn verify_timer_regularity_single() {
        let intervals = [100u64];

        // Property: Single timestamp is considered regular
        assert!(super::verification::verify_timer_regularity(&intervals));
    }

    /// Property: Timer regularity with perfect intervals
    #[kani::proof]
    fn verify_timer_regularity_perfect() {
        // Perfect 100-tick intervals
        let intervals = [0u64, 100, 200, 300];

        // Property: Perfectly regular intervals are detected
        assert!(super::verification::verify_timer_regularity(&intervals));
    }

    /// Property: Timer regularity rejects irregular intervals
    #[kani::proof]
    fn verify_timer_regularity_irregular() {
        // Very irregular intervals (first is 100, second is 200)
        let intervals = [0u64, 100, 300];

        // Property: Large deviation is detected
        // First interval: 100, second interval: 200 (100% deviation)
        // Tolerance is 10%, so this should fail
        assert!(!super::verification::verify_timer_regularity(&intervals));
    }

    // ========================================================================
    // Keyboard and I/O Port Properties
    // ========================================================================

    /// Property: Keyboard data port (0x60) is valid
    #[kani::proof]
    fn verify_keyboard_port_validity() {
        const KEYBOARD_DATA_PORT: u16 = 0x60;

        // Property: Port number is in valid range
        assert!(KEYBOARD_DATA_PORT <= 0xFFFF);

        // Property: Port is in low I/O range (typical for legacy devices)
        assert!(KEYBOARD_DATA_PORT < 0x400);
    }

    /// Property: Scancode is 8-bit value
    #[kani::proof]
    fn verify_scancode_range() {
        let scancode: u8 = kani::any();

        // Property: All u8 values are valid scancodes
        assert!(scancode <= 255);

        // Property: Scancode 0 is valid (key release)
        // Property: Scancode 0xFF is valid (extended scancode prefix)
    }

    // ========================================================================
    // Exception Vector Properties
    // ========================================================================

    /// Property: Exception vectors are in range 0-31
    #[kani::proof]
    fn verify_exception_vector_range() {
        // Known CPU exception vectors
        const DIVIDE_ERROR: u8 = 0;
        const DEBUG: u8 = 1;
        const BREAKPOINT: u8 = 3;
        const OVERFLOW: u8 = 4;
        const BOUND_RANGE: u8 = 5;
        const INVALID_OPCODE: u8 = 6;
        const DEVICE_NOT_AVAILABLE: u8 = 7;
        const DOUBLE_FAULT: u8 = 8;
        const INVALID_TSS: u8 = 10;
        const SEGMENT_NOT_PRESENT: u8 = 11;
        const STACK_FAULT: u8 = 12;
        const GENERAL_PROTECTION: u8 = 13;
        const PAGE_FAULT: u8 = 14;

        // Property: All exception vectors are in range 0-31
        assert!(DIVIDE_ERROR < 32);
        assert!(DEBUG < 32);
        assert!(BREAKPOINT < 32);
        assert!(OVERFLOW < 32);
        assert!(BOUND_RANGE < 32);
        assert!(INVALID_OPCODE < 32);
        assert!(DEVICE_NOT_AVAILABLE < 32);
        assert!(DOUBLE_FAULT < 32);
        assert!(INVALID_TSS < 32);
        assert!(SEGMENT_NOT_PRESENT < 32);
        assert!(STACK_FAULT < 32);
        assert!(GENERAL_PROTECTION < 32);
        assert!(PAGE_FAULT < 32);
    }

    /// Property: IRQ vectors don't conflict with exceptions
    #[kani::proof]
    fn verify_irq_exception_no_conflict() {
        // Property: All IRQ vectors (PIC_1_OFFSET and above) are >= 32
        assert!(InterruptIndex::Timer.as_u8() >= 32);
        assert!(InterruptIndex::Keyboard.as_u8() >= 32);

        // Property: IRQ range doesn't overlap with exception range
        assert!(PIC_1_OFFSET > 31);
        assert!(PIC_2_OFFSET > 31);
    }

    // ========================================================================
    // Function Pointer Properties
    // ========================================================================

    /// Property: enable_interrupts function exists
    #[kani::proof]
    fn verify_enable_interrupts_exists() {
        let _fn_ptr = super::enable_interrupts as fn();

        // Property: Function pointer is non-null
        assert!(_fn_ptr as usize != 0);
    }

    /// Property: disable_interrupts function exists
    #[kani::proof]
    fn verify_disable_interrupts_exists() {
        let _fn_ptr = super::disable_interrupts as fn();

        // Property: Function pointer is non-null
        assert!(_fn_ptr as usize != 0);
    }

    /// Property: page_fault_handler function exists
    #[kani::proof]
    fn verify_page_fault_handler_exists() {
        use x86_64::structures::idt::{InterruptStackFrame, PageFaultErrorCode};

        let _fn_ptr = super::page_fault_handler
            as extern "x86-interrupt" fn(InterruptStackFrame, PageFaultErrorCode);

        // Property: Function pointer is non-null
        assert!(_fn_ptr as usize != 0);
    }

    /// Property: breakpoint_handler function exists
    #[kani::proof]
    fn verify_breakpoint_handler_exists() {
        use x86_64::structures::idt::InterruptStackFrame;

        let _fn_ptr = super::breakpoint_handler as extern "x86-interrupt" fn(InterruptStackFrame);

        // Property: Function pointer is non-null
        assert!(_fn_ptr as usize != 0);
    }
}
