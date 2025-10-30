//! Page Table Setup for Bootloader
//!
//! Creates x86-64 page tables for the kernel before exiting boot services.
//!
//! Page table hierarchy (x86-64 long mode):
//! - PML4 (Level 4) - 512 entries, each covers 512 GB
//! - PDPT (Level 3) - 512 entries, each covers 1 GB
//! - PD (Level 2)   - 512 entries, each covers 2 MB
//! - PT (Level 1)   - 512 entries, each covers 4 KB

use core::ptr;
use uefi::boot::AllocateType;
use uefi::mem::memory_map::MemoryType;
use crate::memory::{LoadedSection, PAGE_SIZE};
use polymer_format::SectionType;

/// Page table entry flags (bits 0-11 and 52-62)
///
/// Complete enumeration per Intel SDM Vol 3A Section 4.5.
/// Some flags unused by bootloader but included for completeness.
#[repr(u64)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub enum PageFlags {
    Present = 1 << 0,
    Writable = 1 << 1,
    UserAccessible = 1 << 2,
    WriteThrough = 1 << 3,
    CacheDisable = 1 << 4,
    Accessed = 1 << 5,
    Dirty = 1 << 6,
    HugePage = 1 << 7,
    Global = 1 << 8,
    NoExecute = 1 << 63,
}

/// Page table (512 entries, 4 KB aligned)
#[repr(C, align(4096))]
struct PageTable {
    entries: [u64; 512],
}

impl PageTable {
    /// Set entry with physical address and flags
    fn set_entry(&mut self, index: usize, phys_addr: u64, flags: u64) {
        if index < 512 {
            // Physical address must be 4K aligned (bits 12-51)
            let addr_masked = phys_addr & 0x000F_FFFF_FFFF_F000;
            self.entries[index] = addr_masked | flags;
        }
    }
}

/// Page table structure for kernel
pub struct KernelPageTables {
    pml4_addr: u64,
}

impl KernelPageTables {
    /// Get PML4 (CR3) address
    pub fn pml4_addr(&self) -> u64 {
        self.pml4_addr
    }
}

/// Create page tables for the kernel
///
/// Creates identity mapping for bootloader and maps kernel sections
/// at their virtual addresses.
pub fn create_kernel_page_tables(
    sections: &[LoadedSection],
) -> Result<KernelPageTables, &'static str> {
    log::info!("Creating page tables for kernel...");

    // Allocate page tables (PML4, PDPT, PD)
    let pml4_addr = allocate_page_table()?;
    let pdpt_addr = allocate_page_table()?;
    let pd_addr = allocate_page_table()?;

    log::info!("  PML4 at: {:#x}", pml4_addr);
    log::info!("  PDPT at: {:#x}", pdpt_addr);
    log::info!("  PD at:   {:#x}", pd_addr);

    // Note: pdpt_addr and pd_addr aren't stored because page tables
    // are set up but not actually loaded (UEFI's identity mapping used instead)

    unsafe {
        // Get mutable references to page tables
        let pml4 = &mut *(pml4_addr as *mut PageTable);
        let pdpt = &mut *(pdpt_addr as *mut PageTable);
        let pd = &mut *(pd_addr as *mut PageTable);

        // Zero all tables
        ptr::write_bytes(pml4 as *mut PageTable, 0, 1);
        ptr::write_bytes(pdpt as *mut PageTable, 0, 1);
        ptr::write_bytes(pd as *mut PageTable, 0, 1);

        // Set up hierarchy: PML4[0] -> PDPT, PDPT[0] -> PD
        let flags = PageFlags::Present as u64
                  | PageFlags::Writable as u64
                  | PageFlags::UserAccessible as u64;

        pml4.set_entry(0, pdpt_addr, flags);
        pdpt.set_entry(0, pd_addr, flags);

        log::info!("  ✓ Page table hierarchy created");

        // Identity map first 4 MB (for bootloader and UEFI runtime)
        // Using 2 MB huge pages
        log::info!("  Creating identity mapping (0-4 MB)...");
        for i in 0..2 {
            let phys_addr = (i * 0x20_0000) as u64;  // 2 MB increments
            let flags = PageFlags::Present as u64
                      | PageFlags::Writable as u64
                      | PageFlags::HugePage as u64;
            pd.set_entry(i, phys_addr, flags);
        }
        log::info!("    ✓ Identity mapped 4 MB");

        // Map kernel sections
        log::info!("  Mapping kernel sections...");
        for (idx, section) in sections.iter().enumerate() {
            map_section(pd, section, idx)?;
        }
        log::info!("    ✓ Mapped {} sections", sections.len());
    }

    Ok(KernelPageTables { pml4_addr })
}

/// Allocate a page table (4 KB page, zeroed)
fn allocate_page_table() -> Result<u64, &'static str> {
    let ptr = uefi::boot::allocate_pages(
        AllocateType::AnyPages,
        MemoryType::LOADER_DATA,
        1,  // 1 page (4 KB)
    )
    .map_err(|_| "Failed to allocate page table")?;

    let addr = ptr.as_ptr() as u64;

    // Zero the page table
    unsafe {
        ptr::write_bytes(ptr.as_ptr(), 0, PAGE_SIZE);
    }

    Ok(addr)
}

/// Map a loaded section in the page directory
///
/// For simplicity, we map kernel sections starting at 4 MB (after identity map)
/// using 4 KB pages.
fn map_section(
    pd: &mut PageTable,
    section: &LoadedSection,
    section_idx: usize,
) -> Result<(), &'static str> {
    // Determine page flags based on section type
    let flags = match section.section_type {
        SectionType::Code => {
            // Code: Present + UserAccessible (READ + EXECUTE, not writable)
            PageFlags::Present as u64 | PageFlags::UserAccessible as u64
        }
        SectionType::RoData => {
            // RoData: Present + UserAccessible + NoExecute (READ only)
            PageFlags::Present as u64
            | PageFlags::UserAccessible as u64
            | PageFlags::NoExecute as u64
        }
        SectionType::Data => {
            // Data: Present + Writable + UserAccessible + NoExecute (READ + WRITE)
            PageFlags::Present as u64
            | PageFlags::Writable as u64
            | PageFlags::UserAccessible as u64
            | PageFlags::NoExecute as u64
        }
        SectionType::Bss => {
            // BSS: Same as Data
            PageFlags::Present as u64
            | PageFlags::Writable as u64
            | PageFlags::UserAccessible as u64
            | PageFlags::NoExecute as u64
        }
        _ => return Err("Unsupported section type for mapping"),
    };

    log::info!("    [{section_idx}] {:?}: {:#x} identity-mapped (flags: {:#x})",
               section.section_type, section.base_addr, flags);

    // Identity map: virtual address = physical address
    // This allows the kernel to run at the address where it was loaded

    // Calculate PD index from physical address
    // Each PD entry covers 2 MB (with huge pages)
    let base_pd_index = (section.base_addr / 0x20_0000) as usize;  // 2 MB per entry

    for page_i in 0..section.pages {
        // For tiny sections (< 2 MB), map as a single 2 MB huge page
        let phys_addr = section.base_addr + (page_i as u64 * PAGE_SIZE as u64);
        let pd_index = base_pd_index + (page_i / 512);  // 512 pages per 2 MB

        if pd_index >= 512 {
            return Err("Section address too high - exceeds page directory");
        }

        // Map as 2 MB huge page for simplicity
        // Align physical address to 2 MB boundary for huge page
        let aligned_phys = (phys_addr / 0x20_0000) * 0x20_0000;
        pd.set_entry(pd_index, aligned_phys, flags | PageFlags::HugePage as u64);
    }

    Ok(())
}
