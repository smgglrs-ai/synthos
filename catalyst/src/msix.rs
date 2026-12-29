//! MSI-X Interrupt Support
//!
//! Provides MSI-X capability discovery, vector allocation, and table
//! programming for PCI devices. MSI-X writes directly to the local
//! APIC (0xFEE0xxxx), bypassing I/O APIC entirely.

use core::sync::atomic::{AtomicU32, Ordering};

const MSIX_CAP_ID: u8 = 0x11;
const MSIX_VECTOR_START: u8 = 48;
const MSIX_VECTOR_END: u8 = 254;
const MSIX_VECTOR_COUNT: usize = (MSIX_VECTOR_END - MSIX_VECTOR_START + 1) as usize;
const BITMAP_WORDS: usize = MSIX_VECTOR_COUNT.div_ceil(32);

static VECTOR_BITMAP: [AtomicU32; BITMAP_WORDS] = {
    const ZERO: AtomicU32 = AtomicU32::new(0);
    [ZERO; BITMAP_WORDS]
};

#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct MsixCapability {
    pub config_offset: u8,
    pub table_size: u16,
    pub table_bar: u8,
    pub table_offset: u32,
    pub pba_bar: u8,
    pub pba_offset: u32,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct MsixTableEntry {
    pub msg_addr_lo: u32,
    pub msg_addr_hi: u32,
    pub msg_data: u32,
    pub vector_ctrl: u32,
}

pub fn allocate_vector() -> Option<u8> {
    for word_idx in 0..BITMAP_WORDS {
        loop {
            let current = VECTOR_BITMAP[word_idx].load(Ordering::Relaxed);
            if current == 0xFFFF_FFFF {
                break;
            }
            let bit = current.trailing_ones() as u8;
            if bit >= 32 {
                break;
            }
            let vector = MSIX_VECTOR_START + (word_idx as u8 * 32) + bit;
            if vector > MSIX_VECTOR_END {
                return None;
            }
            let new_val = current | (1 << bit);
            if VECTOR_BITMAP[word_idx]
                .compare_exchange(current, new_val, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
            {
                return Some(vector);
            }
        }
    }
    None
}

pub fn free_vector(vector: u8) {
    if !(MSIX_VECTOR_START..=MSIX_VECTOR_END).contains(&vector) {
        return;
    }
    let idx = (vector - MSIX_VECTOR_START) as usize;
    let word_idx = idx / 32;
    let bit = idx % 32;
    VECTOR_BITMAP[word_idx].fetch_and(!(1u32 << bit), Ordering::Release);
}

pub fn find_msix_capability(bus: u8, device: u8, function: u8) -> Option<MsixCapability> {
    let status = unsafe { crate::pci::pci_config_read(bus, device, function, 0x04) };
    if (status >> 16) & (1 << 4) == 0 {
        return None;
    }

    let cap_ptr_reg = unsafe { crate::pci::pci_config_read(bus, device, function, 0x34) };
    let mut offset = (cap_ptr_reg & 0xFF) as u8;

    while offset != 0 {
        let cap_header = unsafe { crate::pci::pci_config_read(bus, device, function, offset) };
        let cap_id = (cap_header & 0xFF) as u8;
        let next = ((cap_header >> 8) & 0xFF) as u8;

        if cap_id == MSIX_CAP_ID {
            let msg_ctrl = (cap_header >> 16) as u16;
            let table_size = (msg_ctrl & 0x7FF) + 1;

            let table_reg =
                unsafe { crate::pci::pci_config_read(bus, device, function, offset + 4) };
            let table_bar = (table_reg & 0x7) as u8;
            let table_offset = table_reg & !0x7;

            let pba_reg = unsafe { crate::pci::pci_config_read(bus, device, function, offset + 8) };
            let pba_bar = (pba_reg & 0x7) as u8;
            let pba_offset = pba_reg & !0x7;

            return Some(MsixCapability {
                config_offset: offset,
                table_size,
                table_bar,
                table_offset,
                pba_bar,
                pba_offset,
            });
        }

        offset = next;
    }
    None
}

pub fn enable_msix(bus: u8, device: u8, function: u8, config_offset: u8) {
    let val = unsafe { crate::pci::pci_config_read(bus, device, function, config_offset) };
    let enabled = val | (1 << 31);
    unsafe { crate::pci::pci_config_write(bus, device, function, config_offset, enabled) };
}

pub fn disable_function_mask(bus: u8, device: u8, function: u8, config_offset: u8) {
    let val = unsafe { crate::pci::pci_config_read(bus, device, function, config_offset) };
    let unmasked = val & !(1 << 30);
    unsafe { crate::pci::pci_config_write(bus, device, function, config_offset, unmasked) };
}

pub unsafe fn write_table_entry(table_base: *mut u8, index: u16, vector: u8, dest_apic_id: u8) {
    let entry_ptr = table_base.add(index as usize * 16) as *mut u32;

    let msg_addr_lo: u32 = 0xFEE0_0000 | ((dest_apic_id as u32) << 12);
    let msg_addr_hi: u32 = 0;
    let msg_data: u32 = vector as u32;
    let vector_ctrl: u32 = 0;

    core::ptr::write_volatile(entry_ptr, msg_addr_lo);
    core::ptr::write_volatile(entry_ptr.add(1), msg_addr_hi);
    core::ptr::write_volatile(entry_ptr.add(2), msg_data);
    core::ptr::write_volatile(entry_ptr.add(3), vector_ctrl);
}

#[allow(dead_code)]
pub unsafe fn mask_table_entry(table_base: *mut u8, index: u16) {
    let ctrl_ptr = table_base.add(index as usize * 16 + 12) as *mut u32;
    let val = core::ptr::read_volatile(ctrl_ptr);
    core::ptr::write_volatile(ctrl_ptr, val | 1);
}

pub fn configure_device_msix(
    device_index: usize,
    vector: u8,
    table_entry: u16,
) -> Result<(), &'static str> {
    let dev = crate::pci::get_device(device_index).ok_or("invalid device")?;
    let cap =
        find_msix_capability(dev.bus, dev.device, dev.function).ok_or("no MSI-X capability")?;

    if table_entry >= cap.table_size {
        return Err("table entry out of range");
    }

    let (bar_base, is_mmio, _) = dev
        .bar_base(cap.table_bar as usize)
        .ok_or("invalid table BAR")?;
    if !is_mmio {
        return Err("table BAR is not MMIO");
    }

    let table_phys = bar_base + cap.table_offset as u64;

    // Map the MSI-X table page into kernel address space
    // BAR addresses may be above the 1GB identity map
    let table_page_phys = table_phys & !0xFFF;
    let table_page_offset = (table_phys & 0xFFF) as usize;
    let table_virt = {
        use x86_64::structures::paging::{Page, PageTableFlags, PhysFrame, Size4KiB};
        use x86_64::PhysAddr as X86PhysAddr;
        use x86_64::VirtAddr as X86VirtAddr;

        // Use a dedicated kernel virtual address for MSI-X table access
        static MSIX_MAP_VADDR: core::sync::atomic::AtomicU64 =
            core::sync::atomic::AtomicU64::new(0x0000_0100_0010_0000);
        let vaddr = MSIX_MAP_VADDR.fetch_add(0x1000, core::sync::atomic::Ordering::SeqCst);

        let page = Page::<Size4KiB>::containing_address(X86VirtAddr::new(vaddr));
        let frame = PhysFrame::<Size4KiB>::containing_address(X86PhysAddr::new(table_page_phys));
        let flags = PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | PageTableFlags::NO_EXECUTE
            | PageTableFlags::WRITE_THROUGH;
        unsafe {
            let mut allocator = crate::paging::CatalystFrameAllocator;
            crate::paging::map_page_current_cr3(page, frame, flags, &mut allocator)
                .map_err(|_| "failed to map MSI-X table page")?;
        }
        vaddr + table_page_offset as u64
    };

    let apic_id = unsafe {
        if let Some(apic_virt) = crate::interrupts::apic_virt_addr() {
            let id_ptr = (apic_virt + 0x020) as *const u32;
            (core::ptr::read_volatile(id_ptr) >> 24) as u8
        } else {
            0
        }
    };

    unsafe {
        write_table_entry(table_virt as *mut u8, table_entry, vector, apic_id);
    }

    enable_msix(dev.bus, dev.device, dev.function, cap.config_offset);
    disable_function_mask(dev.bus, dev.device, dev.function, cap.config_offset);

    log_info!("MSI-X: BAR");
    crate::kprint::print_u64(cap.table_bar as u64);
    log_info!(" phys=");
    crate::kprint::print_hex(table_phys);
    log_info!(" virt=");
    crate::kprint::print_hex(table_virt);
    log_info!("\n\r");

    log_info!("MSI-X: device ");
    crate::kprint::print_u64(device_index as u64);
    log_info!(" entry ");
    crate::kprint::print_u64(table_entry as u64);
    log_info!(" -> vector ");
    crate::kprint::print_u64(vector as u64);
    log_info!("\n\r");

    Ok(())
}
