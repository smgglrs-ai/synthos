//! Page Table Setup for Bootloader
//!
//! Creates x86-64 page tables for the kernel before exiting boot services.
//!
//! Page table hierarchy (x86-64 long mode):
//! - PML4 (Level 4) - 512 entries, each covers 512 GB
//! - PDPT (Level 3) - 512 entries, each covers 1 GB
//! - PD (Level 2)   - 512 entries, each covers 2 MB
//! - PT (Level 1)   - 512 entries, each covers 4 KB

use crate::memory::{LoadedSection, PAGE_SIZE};
use alloc::vec::Vec;
use core::ptr;
use polymer_format::SectionType;
use uefi::boot::AllocateType;
use uefi::mem::memory_map::MemoryType;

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

    // Allocate PML4, PDPT0, and PD0
    let pml4_addr = allocate_page_table()?;
    let pdpt0_addr = allocate_page_table()?;
    let pd0_addr = allocate_page_table()?;

    log::info!("  PML4 at: {:#x}", pml4_addr);
    log::info!("  PDPT0 at: {:#x}", pdpt0_addr);
    log::info!("  PD0 at:   {:#x}", pd0_addr);

    // Get UEFI's current CR3 to copy their page tables
    let uefi_cr3: u64;
    unsafe {
        core::arch::asm!(
            "mov {cr3}, cr3",
            cr3 = out(reg) uefi_cr3,
        );
    }
    let uefi_pml4_addr = uefi_cr3 & 0x000F_FFFF_FFFF_F000;
    log::info!("  UEFI CR3 (will copy from): {:#x}", uefi_pml4_addr);

    unsafe {
        // Get references to page tables
        let uefi_pml4 = &*(uefi_pml4_addr as *const PageTable);
        let pml4 = &mut *(pml4_addr as *mut PageTable);
        let pdpt0 = &mut *(pdpt0_addr as *mut PageTable);
        let pd0 = &mut *(pd0_addr as *mut PageTable);

        // CRITICAL: Copy UEFI's entire PML4
        ptr::copy_nonoverlapping(uefi_pml4 as *const PageTable, pml4 as *mut PageTable, 1);
        log::info!("  Copied UEFI's PML4 (all 512 entries)");

        // CRITICAL: Get and copy UEFI's entire PDPT0
        // UEFI has all 512 PDPT0 entries populated!
        let uefi_pdpt0_addr = uefi_pml4.entries[0] & 0x000F_FFFF_FFFF_F000;
        let uefi_pdpt0 = &*(uefi_pdpt0_addr as *const PageTable);
        ptr::copy_nonoverlapping(uefi_pdpt0 as *const PageTable, pdpt0 as *mut PageTable, 1);
        log::info!("  Copied UEFI's PDPT0 (all 512 entries)");

        // Zero only our new PD0
        ptr::write_bytes(pd0 as *mut PageTable, 0, 1);

        // Now modify PDPT0[0] to point to our custom PD0
        let flags =
            PageFlags::Present as u64 | PageFlags::Writable as u64 | PageFlags::Accessed as u64;

        let old_pdpt0_0 = pdpt0.entries[0];
        pdpt0.set_entry(0, pd0_addr, flags);
        log::info!(
            "  Modified PDPT0[0]: {:#x} -> {:#x}",
            old_pdpt0_0,
            pdpt0.entries[0]
        );

        // Update PML4[0] to point to our modified PDPT0
        let old_pml4_0 = pml4.entries[0];
        pml4.set_entry(0, pdpt0_addr, flags);
        log::info!(
            "  Modified PML4[0]: {:#x} -> {:#x}",
            old_pml4_0,
            pml4.entries[0]
        );

        log::info!("  ✓ Page table hierarchy created");

        // CRITICAL: Must identity map BOTH:
        // 1. The bootloader code executing "mov cr3" (~6-8MB)
        // 2. The page table structures themselves (PML4/PDPT/PD at their physical addresses)
        //
        // Map in PD0 (for 0-512GB virtual range):
        // - Bootloader code at ~6-8MB
        // - Page tables at ~97MB (pml4_addr, pdpt0_addr, pd0_addr)
        // - Kernel sections
        log::info!("  Creating identity mapping in PD0 (0-1GB)...");
        log::info!(
            "    Page tables: PML4={:#x} (copied from UEFI), PDPT0={:#x}, PD0={:#x}",
            pml4_addr,
            pdpt0_addr,
            pd0_addr
        );

        // Map kernel sections at their expected virtual addresses using 4KB pages
        // This allows arbitrary virtual→physical mappings regardless of UEFI allocation
        //
        // SYNTHOS-080: the kernel image may span multiple 2MB PD regions (the
        // 256-process static tables grew .data to ~2.8MB). One PT is now
        // allocated per spanned 2MB region and linked into PD0. Previously a
        // single PT was linked only at the kernel's base region; pages beyond
        // 2MB wrapped around (pt_index = virt/4K % 512) and clobbered the
        // Code mappings with NoExecute Data flags — the kernel faulted at
        // entry (instruction fetch on a present page).
        let mut kernel_pd_entries: Vec<usize> = Vec::new();

        if !sections.is_empty() {
            // (pd_index, pt_addr) — one page table per spanned 2MB region
            let mut pts: Vec<(usize, u64)> = Vec::new();

            // Map each kernel section page-by-page
            for section in sections {
                match section.section_type {
                    SectionType::Code
                    | SectionType::RoData
                    | SectionType::Data
                    | SectionType::Bss => {
                        // Determine page flags based on section type
                        // Kernel pages: NO UserAccessible flag.
                        // Only Ring 0 (kernel mode) can access these.
                        let section_flags = match section.section_type {
                            SectionType::Code => {
                                PageFlags::Present as u64 | PageFlags::Accessed as u64
                            }
                            SectionType::RoData => {
                                PageFlags::Present as u64
                                    | PageFlags::NoExecute as u64
                                    | PageFlags::Accessed as u64
                            }
                            SectionType::Data | SectionType::Bss => {
                                PageFlags::Present as u64
                                    | PageFlags::Writable as u64
                                    | PageFlags::NoExecute as u64
                                    | PageFlags::Accessed as u64
                                    | PageFlags::Dirty as u64
                            }
                            _ => unreachable!(),
                        };

                        // Align virtual and physical addresses to page boundaries
                        // This preserves the offset within pages (e.g., if virt is at +0x140, phys will also be +0x140)
                        let virt_page_base = section.virtual_addr & !0xFFF; // Round down to 4KB
                        let phys_page_base = section.base_addr & !0xFFF; // Round down to 4KB

                        log::info!(
                            "    Mapping {:?}: virt {:#x} → phys {:#x} ({} pages)",
                            section.section_type,
                            virt_page_base,
                            phys_page_base,
                            section.pages
                        );

                        // Map each 4KB page in this section.
                        // For BSS: skip the first page if it shares a page with the
                        // data section (the data section already mapped that page with
                        // initialized content — remapping would overwrite it with zeros).
                        let start_page = if section.section_type == SectionType::Bss
                            && (section.virtual_addr & 0xFFF) != 0
                        {
                            1
                        } else {
                            0
                        };

                        for page_idx in start_page..section.pages {
                            let virt_addr = virt_page_base + (page_idx as u64 * 0x1000);
                            let phys_addr = phys_page_base + (page_idx as u64 * 0x1000);

                            // Which 2MB PD region this page belongs to
                            let pd_index = (virt_addr / 0x20_0000) as usize;
                            if pd_index >= 512 {
                                return Err("Section address too high - exceeds page directory");
                            }

                            // Find or allocate the PT for this 2MB region
                            let pt_addr = match pts.iter().find(|(pd, _)| *pd == pd_index) {
                                Some((_, addr)) => *addr,
                                None => {
                                    let addr = allocate_page_table()?;
                                    pts.push((pd_index, addr));
                                    addr
                                }
                            };
                            let pt = &mut *(pt_addr as *mut PageTable);

                            // PT index is bits 12-20 of virtual address
                            let pt_index = ((virt_addr / 0x1000) % 512) as usize;

                            // SYNTHOS-080: sections can share a 4K page (tight
                            // packing — the Bss skip-first-page above exists for
                            // the same reason). Union the permissions instead of
                            // letting the later section clobber the earlier one
                            // (a Code tail page shared with a Data section lost
                            // execute): writable if either section needs it,
                            // executable unless both are NoExecute. Keep the
                            // first mapping's physical address.
                            let old = pt.entries[pt_index];
                            if old & PageFlags::Present as u64 != 0 {
                                let nx = PageFlags::NoExecute as u64;
                                let combined =
                                    ((old | section_flags) & !nx) | ((old & section_flags) & nx);
                                pt.entries[pt_index] = (old & 0x000F_FFFF_FFFF_F000) | combined;
                            } else {
                                pt.set_entry(pt_index, phys_addr, section_flags);
                            }
                        }
                    }
                    _ => {} // Skip metadata sections
                }
            }

            // Link every PT into PD0 at its 2MB region
            let pt_flags =
                PageFlags::Present as u64 | PageFlags::Writable as u64 | PageFlags::Accessed as u64;
            for (pd_index, pt_addr) in &pts {
                pd0.set_entry(*pd_index, *pt_addr, pt_flags);
                kernel_pd_entries.push(*pd_index);
            }

            log::info!(
                "    ✓ Linked {} PT(s) into PD0 for kernel virtual range",
                pts.len()
            );
            log::info!("    ✓ Kernel mapped with 4KB pages (allows arbitrary virt→phys)");
        }

        // Create identity mapping for 0-1GB using 2MB huge pages
        let huge_flags = PageFlags::Present as u64
            | PageFlags::Writable as u64
            | PageFlags::Accessed as u64
            | PageFlags::Dirty as u64
            | PageFlags::HugePage as u64;

        // Split PD0[0] (0x0-0x200000) into 4KB pages to add a stack guard page.
        // The kernel stack is at 0x100000; guard page at 0xFF000 is left non-present
        // so a stack overflow triggers a page fault instead of silent corruption.
        let pt_low_addr = allocate_page_table()?;
        let pt_low = &mut *(pt_low_addr as *mut PageTable);

        let small_flags = PageFlags::Present as u64
            | PageFlags::Writable as u64
            | PageFlags::Accessed as u64
            | PageFlags::Dirty as u64;

        let guard_page_index = 0xFF000u64 / 0x1000; // Page index for 0xFF000 = 255

        for i in 0..512u64 {
            if i == guard_page_index {
                // Guard page: leave entry as 0 (non-present)
                continue;
            }
            let phys_addr = i * 0x1000;
            pt_low.set_entry(i as usize, phys_addr, small_flags);
        }

        // Link PT into PD0[0]
        let pt_link_flags =
            PageFlags::Present as u64 | PageFlags::Writable as u64 | PageFlags::Accessed as u64;
        pd0.set_entry(0, pt_low_addr, pt_link_flags);
        log::info!("    ✓ PD0[0]: Split into 4KB pages with guard page at 0xFF000");

        // Create identity mapping for 0-1GB, EXCEPT PD0[0] (already split) and kernel PTs
        // (PD0 can cover 512 * 2MB = 1GB with huge pages)
        for i in 1..512 {
            // Start at 1 — PD0[0] already handled above
            if kernel_pd_entries.contains(&i) {
                // Skip this entry - already has PT for kernel virtual mapping
                continue;
            }
            let phys_addr = (i * 0x20_0000) as u64;
            pd0.set_entry(i, phys_addr, huge_flags);
        }
        log::info!(
            "    ✓ PD0: Mapped 2MB-1GB identity (skipped {} kernel PT entries)",
            kernel_pd_entries.len()
        );

        // SYNTHOS-080 slice (m): PHYSICAL MEMORY WINDOW at PML4[256]
        // (0x8000_0000_0000). The kernel accesses ALL physical memory
        // through this window (PHYS_MEM_OFFSET), so user mappings at
        // identity vaddrs can never corrupt kernel phys accesses —
        // eliminating the identity-aliasing bug class (three distinct
        // bugs in SYNTHOS-080: the 4-6MB hole luck, the 0x1783000 PT
        // fault, the 0x187d000 collision).
        //
        // Mapped with 1GB huge pages over phys 0..64GB (QEMU's
        // practical maximum; entries beyond installed RAM are present
        // but harmless while untouched). The window is shared into
        // every address space via PML4 — clone_page_tables_for_
        // process copies PML4[1-511] wholesale, which includes it.
        {
            const PHYS_WINDOW_PML4: usize = 256; // 0xFFFF_8000_0000_0000
            const PHYS_WINDOW_GB: usize = 64;

            // 1GB pages live at the PDPT level (PS bit on a PDPT entry);
            // the first version put HugePage on PD entries — which are
            // 2MB pages — so only the first 2MB of the window worked.
            let pdpt_win_addr = allocate_page_table()?;
            let pdpt_win = &mut *(pdpt_win_addr as *mut PageTable);

            let win_flags = PageFlags::Present as u64
                | PageFlags::Writable as u64
                | PageFlags::Accessed as u64
                | PageFlags::Dirty as u64
                | PageFlags::HugePage as u64;
            for i in 0..PHYS_WINDOW_GB {
                pdpt_win.set_entry(i, (i as u64) * 0x4000_0000, win_flags);
            }
            let link_flags =
                PageFlags::Present as u64 | PageFlags::Writable as u64 | PageFlags::Accessed as u64;
            pml4.set_entry(PHYS_WINDOW_PML4, pdpt_win_addr, link_flags);
            let rb_pml4 = pml4.entries[PHYS_WINDOW_PML4];
            log::info!("    ✓ PML4[256]: physical memory window (64GB, 1GB pages)");
            log::info!(
                "    ✓ window readback: pml4[256]={:#x} pdpt[0]={:#x}",
                rb_pml4,
                pdpt_win.entries[0]
            );
        }

        // Note: PML4[1-511] are copied from UEFI (we only modified PML4[0])
    }

    // Return our PML4 address (which contains UEFI's PML4[1-511] + our custom PML4[0])
    Ok(KernelPageTables { pml4_addr })
}

/// Allocate a page table (4 KB page, zeroed)
///
/// Uses LOADER_DATA to match typical page table allocation.
///
/// Allocates from MaxAddress to ensure it's in low memory (below 4GB)
fn allocate_page_table() -> Result<u64, &'static str> {
    let ptr = uefi::boot::allocate_pages(
        AllocateType::MaxAddress(0xFFFFFFFF), // Below 4GB
        MemoryType::LOADER_DATA,              // Standard memory type for page tables
        1,                                    // 1 page (4 KB)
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
#[allow(dead_code)]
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

    log::info!(
        "    [{section_idx}] {:?}: {:#x} identity-mapped (flags: {:#x})",
        section.section_type,
        section.base_addr,
        flags
    );

    // Identity map: virtual address = physical address
    // This allows the kernel to run at the address where it was loaded

    // Calculate PD index from physical address
    // Each PD entry covers 2 MB (with huge pages)
    let base_pd_index = (section.base_addr / 0x20_0000) as usize; // 2 MB per entry

    for page_i in 0..section.pages {
        // For tiny sections (< 2 MB), map as a single 2 MB huge page
        let phys_addr = section.base_addr + (page_i as u64 * PAGE_SIZE as u64);
        let pd_index = base_pd_index + (page_i / 512); // 512 pages per 2 MB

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
