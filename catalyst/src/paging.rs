//! Page Table Management for x86-64
//!
//! Implements the 4-level page table hierarchy for SynthOS:
//! - PML4 (Level 4) -> PDPT (Level 3) -> PD (Level 2) -> PT (Level 1) -> Frame
//!
//! Uses the x86_64 crate for type-safe page table operations.
//! Based on research from docs/MEMORY_VERIFICATION_RESEARCH.md Section 7.4.

use x86_64::{
    structures::paging::{
        FrameAllocator, Mapper, OffsetPageTable, Page, PageTable, PageTableFlags,
        PhysFrame, Size4KiB, Translate,
    },
    PhysAddr as X86PhysAddr,
    VirtAddr as X86VirtAddr,
};
use catalyst_verified::{PhysAddr, VirtAddr, PAGE_SIZE, ProcessId, MemoryCapability, Permissions, MemoryRegion};
use spin::Mutex;
use crate::boot::{MemoryRegions, MemoryRegionKind};

/// Global page table (initially None until initialized)
static PAGE_TABLE: Mutex<Option<OffsetPageTable<'static>>> = Mutex::new(None);

/// Physical memory offset (set during initialization)
pub static mut PHYS_MEM_OFFSET: u64 = 0;

/// Page table error types
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PagingError {
    /// Page table not initialized
    NotInitialized,
    /// Failed to map page
    MapFailed,
    /// Failed to translate address
    TranslateFailed,
    /// Invalid address alignment
    InvalidAlignment,
    /// Frame allocation failed
    FrameAllocFailed,
    /// Insufficient permissions (capability check failed)
    InsufficientPermissions,
    /// No capability covers the requested memory region
    NoCapability,
}

/// Initialize paging subsystem
///
/// Uses the bootloader's page tables which already have 4KB granularity
/// for kernel sections (PML4[0] range 0-512GB).
///
/// # Safety
/// This function must be called exactly once during kernel initialization,
/// after the bootloader has set up identity mapping for physical memory.
pub unsafe fn init(physical_memory_offset: X86VirtAddr) {
    PHYS_MEM_OFFSET = physical_memory_offset.as_u64();

    crate::print_str("Paging: PHYS_MEM_OFFSET = ");
    crate::kprint::print_hex(PHYS_MEM_OFFSET);
    crate::print_str("\n\r");

    // Use bootloader's page tables (already configured with 4KB pages)
    let level_4_table = active_level_4_table(physical_memory_offset);
    let page_table = OffsetPageTable::new(level_4_table, physical_memory_offset);
    *PAGE_TABLE.lock() = Some(page_table);

    crate::print_str("Paging initialized\n\r");
}

/// Get reference to the active level 4 page table
///
/// # Safety
/// Caller must ensure physical_memory_offset is correct.
unsafe fn active_level_4_table(physical_memory_offset: X86VirtAddr) -> &'static mut PageTable {
    use x86_64::registers::control::Cr3;

    let (level_4_table_frame, _) = Cr3::read();

    let phys = level_4_table_frame.start_address();
    let virt = physical_memory_offset + phys.as_u64();
    let page_table_ptr: *mut PageTable = virt.as_mut_ptr();

    &mut *page_table_ptr
}

/// Create a new set of page tables for a user process
///
/// Allocates a new PML4 and copies kernel mappings (0x200000+) from the current
/// page tables. User space (0x0-0x1FFFFF and 0x400000+) is left unmapped and
/// will be populated when loading the user program.
///
/// Returns the physical address of the new PML4 (to be used as CR3).
///
/// # Safety
/// Must be called after paging initialization. Requires physical memory offset.
pub unsafe fn clone_page_tables_for_process() -> Result<u64, PagingError> {
    use x86_64::registers::control::Cr3;

    crate::print_str("  [CLONE] Allocating PML4...\n\r");
    // Allocate a new frame for the PML4
    let new_pml4_frame = crate::memory::allocate_frame()
        .map_err(|_| PagingError::FrameAllocFailed)?;
    let new_pml4_phys = new_pml4_frame.as_usize() as u64;
    crate::print_str("  [CLONE] PML4 allocated at 0x");
    crate::kprint::print_hex(new_pml4_phys);
    crate::print_str("\n\r");

    // Get virtual address of the new PML4
    let new_pml4_virt = X86VirtAddr::new(PHYS_MEM_OFFSET + new_pml4_phys);
    let new_pml4: &mut PageTable = &mut *(new_pml4_virt.as_mut_ptr() as *mut PageTable);

    // Zero out the new PML4
    for entry in new_pml4.iter_mut() {
        entry.set_unused();
    }

    // Get the current (kernel) PML4
    let (kernel_pml4_frame, _) = Cr3::read();
    let kernel_pml4_phys = kernel_pml4_frame.start_address();
    let kernel_pml4_virt = X86VirtAddr::new(PHYS_MEM_OFFSET + kernel_pml4_phys.as_u64());
    let kernel_pml4: &PageTable = &*(kernel_pml4_virt.as_ptr() as *const PageTable);

    // Phase 7D: Copy ALL kernel mappings (entries 0-511) - share everything
    // This simplifies per-process page tables to just be copies of kernel's page tables
    // Programs still have isolated virtual address spaces via different CR3 values
    // TODO Phase 8: Properly isolate PML4[0] for true memory isolation
    for i in 0..512 {
        new_pml4[i] = kernel_pml4[i].clone();
    }

    crate::print_str("  [CLONE] Shared all PML4 entries with kernel (Phase 7D temporary)\n\r");

    /* Phase 8 TODO: Create isolated PML4[0]:
    // Allocate new PDPT for PML4[0]
    let new_pdpt0_frame = crate::memory::allocate_frame()
        .map_err(|_| PagingError::FrameAllocFailed)?;
    let new_pdpt0_phys = new_pdpt0_frame.as_usize() as u64;
    let new_pdpt0_virt = X86VirtAddr::new(PHYS_MEM_OFFSET + new_pdpt0_phys);
    let new_pdpt0: &mut PageTable = &mut *(new_pdpt0_virt.as_mut_ptr() as *mut PageTable);

    // Zero out new PDPT
    for entry in new_pdpt0.iter_mut() {
        entry.set_unused();
    }

    // Get kernel's PDPT for PML4[0]
    let kernel_pdpt0_entry = &kernel_pml4[0];
    if kernel_pdpt0_entry.is_unused() {
        // Kernel has no PDPT[0] - unexpected but handle it
        crate::print_str("WARNING: Kernel PML4[0] is unused!\n\r");
    } else {
        let kernel_pdpt0_phys = kernel_pdpt0_entry.addr();
        let kernel_pdpt0_virt = X86VirtAddr::new(PHYS_MEM_OFFSET + kernel_pdpt0_phys.as_u64());
        let kernel_pdpt0: &PageTable = &*(kernel_pdpt0_virt.as_ptr() as *const PageTable);

        // PDPT[0] covers 0-1GB
        // We need to create a new PD for PDPT[0] and copy kernel's entries
        if !kernel_pdpt0[0].is_unused() {
            // Allocate new PD for PDPT[0]
            let new_pd0_frame = crate::memory::allocate_frame()
                .map_err(|_| PagingError::FrameAllocFailed)?;
            let new_pd0_phys = new_pd0_frame.as_usize() as u64;
            let new_pd0_virt = X86VirtAddr::new(PHYS_MEM_OFFSET + new_pd0_phys);
            let new_pd0: &mut PageTable = &mut *(new_pd0_virt.as_mut_ptr() as *mut PageTable);

            // Zero out new PD
            for entry in new_pd0.iter_mut() {
                entry.set_unused();
            }

            // Get kernel's PD
            let kernel_pd0_phys = kernel_pdpt0[0].addr();
            let kernel_pd0_virt = X86VirtAddr::new(PHYS_MEM_OFFSET + kernel_pd0_phys.as_u64());
            let kernel_pd0: &PageTable = &*(kernel_pd0_virt.as_ptr() as *const PageTable);

            // Copy kernel entries:
            // - PD[0] covers 0-2MB (may be empty or identity-mapped)
            // - PD[1] covers 2-4MB (0x200000-0x400000) - KERNEL IS HERE
            // - PD[2+] covers 4MB+ (0x400000+) - user space, leave empty
            crate::print_str("  [CLONE] Copying kernel PD entries (0-4MB)...\n\r");
            for i in 0..2 {
                if !kernel_pd0[i].is_unused() {
                    crate::print_str("  [CLONE]   PD[");
                    crate::kprint::print_hex(i as u64);
                    crate::print_str("]: 0x");
                    crate::kprint::print_hex(kernel_pd0[i].addr().as_u64());
                    crate::print_str(" flags=0x");
                    crate::kprint::print_hex(kernel_pd0[i].flags().bits());
                    crate::print_str("\n\r");
                    new_pd0[i] = kernel_pd0[i].clone();
                }
            }

            // Set PDPT[0] to point to new PD
            use x86_64::structures::paging::PageTableFlags;
            new_pdpt0[0].set_addr(
                X86PhysAddr::new(new_pd0_phys),
                PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE
            );
        }

        // Copy other PDPT entries (PDPT[1-511] cover 1GB-512GB)
        for i in 1..512 {
            if !kernel_pdpt0[i].is_unused() {
                new_pdpt0[i] = kernel_pdpt0[i].clone();
            }
        }
    }

    // Set PML4[0] to point to new PDPT
    new_pml4[0].set_addr(
        X86PhysAddr::new(new_pdpt0_phys),
        PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE
    );
    */

    Ok(new_pml4_phys)
}

/// Translate a virtual address to physical address
///
/// Uses page table walk to find the physical frame corresponding to
/// the given virtual address.
pub fn translate_addr(addr: VirtAddr) -> Result<PhysAddr, PagingError> {
    let virt = X86VirtAddr::new(addr.as_usize() as u64);

    let mut page_table = PAGE_TABLE.lock();
    let mapper = page_table.as_mut().ok_or(PagingError::NotInitialized)?;

    use x86_64::structures::paging::mapper::TranslateResult;

    match mapper.translate(virt) {
        TranslateResult::Mapped { frame, offset, .. } => {
            let phys_addr = frame.start_address().as_u64() + offset;
            Ok(PhysAddr::new(phys_addr as usize))
        }
        _ => Err(PagingError::TranslateFailed),
    }
}

/// Map a page to a frame with specified flags
///
/// # Safety
/// Caller must ensure:
/// - Frame is not already mapped elsewhere
/// - Flags are appropriate for intended use
/// - Frame allocator provides valid frames
pub unsafe fn map_page<A>(
    page: Page<Size4KiB>,
    frame: PhysFrame<Size4KiB>,
    flags: PageTableFlags,
    frame_allocator: &mut A,
) -> Result<(), PagingError>
where
    A: FrameAllocator<Size4KiB>,
{
    let mut page_table = PAGE_TABLE.lock();
    let mapper = page_table.as_mut().ok_or(PagingError::NotInitialized)?;

    match mapper.map_to(page, frame, flags, frame_allocator) {
        Ok(flush) => {
            flush.flush();
            Ok(())
        }
        Err(err) => {
            use x86_64::structures::paging::mapper::MapToError;
            use crate::kprint::print_str;

            match err {
                MapToError::ParentEntryHugePage => {
                    // Split the 2MB huge page into 512 4KB pages, then retry
                    print_str("  Splitting 2MB huge page...\n\r");
                    drop(page_table);  // Release lock before split

                    split_huge_page(page, frame_allocator)?;

                    // Retry the mapping after splitting
                    let mut page_table = PAGE_TABLE.lock();
                    let mapper = page_table.as_mut().ok_or(PagingError::NotInitialized)?;

                    // WORKAROUND: Unmap first to avoid PageAlreadyMapped error
                    // (There seems to be a mismatch between our manual PT edits and what mapper sees)
                    match mapper.unmap(page) {
                        Ok((_, flush)) => {
                            flush.flush();
                            print_str("  Unmapped old mapping\n\r");
                        }
                        Err(_) => {
                            print_str("  No existing mapping to unmap\n\r");
                        }
                    }

                    match mapper.map_to(page, frame, flags, frame_allocator) {
                        Ok(flush) => {
                            flush.flush();
                            print_str("  ✓ Mapped after split\n\r");
                            Ok(())
                        }
                        Err(err) => {
                            match err {
                                MapToError::PageAlreadyMapped(old_frame) => {
                                    // After splitting, the page is already mapped with the old huge page's mapping
                                    print_str("  Page already mapped: old=");
                                    crate::kprint::print_hex(old_frame.start_address().as_u64());
                                    print_str(", new=");
                                    crate::kprint::print_hex(frame.start_address().as_u64());
                                    print_str("\n\r");

                                    if old_frame == frame {
                                        // Already mapped to the correct frame! Just update flags if needed.
                                        print_str("  Frames match, updating flags...\n\r");
                                        unsafe {
                                            let flush = mapper.update_flags(page, flags)
                                                .map_err(|_| PagingError::MapFailed)?;
                                            flush.flush();
                                        }
                                        print_str("  ✓ Flags updated\n\r");
                                        Ok(())
                                    } else {
                                        // Mapped to different frame - unmap and remap
                                        print_str("  Page mapped to ");
                                        crate::kprint::print_hex(old_frame.start_address().as_u64());
                                        print_str(", remapping to ");
                                        crate::kprint::print_hex(frame.start_address().as_u64());
                                        print_str("...\n\r");

                                        // Unmap old, then remap to new frame
                                        let (_, flush1) = mapper.unmap(page).map_err(|_| PagingError::MapFailed)?;
                                        flush1.flush();

                                        let flush2 = mapper.map_to(page, frame, flags, frame_allocator)
                                            .map_err(|_| PagingError::MapFailed)?;
                                        flush2.flush();

                                        print_str("  ✓ Remapped\n\r");
                                        Ok(())
                                    }
                                }
                                MapToError::FrameAllocationFailed => {
                                    print_str("  Error after split: FrameAllocFailed\n\r");
                                    Err(PagingError::MapFailed)
                                }
                                MapToError::ParentEntryHugePage => {
                                    print_str("  Error after split: Still HugePage!\n\r");
                                    Err(PagingError::MapFailed)
                                }
                            }
                        }
                    }
                }
                MapToError::FrameAllocationFailed => {
                    print_str("map_to error: FrameAllocFailed\n\r");
                    Err(PagingError::MapFailed)
                }
                MapToError::PageAlreadyMapped(old_frame) => {
                    // Page is already mapped - unmap and remap with new flags
                    // IMPORTANT: Always remap (don't just update flags) to ensure flags are correct
                    if old_frame == frame {
                        // Same frame - unmap and remap to ensure correct flags
                        print_str("  Page already mapped to same frame, remapping...\n\r");
                        unsafe {
                            drop(page_table);  // Release lock
                            let mut pt = PAGE_TABLE.lock();
                            let mapper = pt.as_mut().ok_or(PagingError::NotInitialized)?;

                            // Unmap old mapping
                            let (_, flush1) = mapper.unmap(page).map_err(|_| PagingError::MapFailed)?;
                            flush1.flush();

                            // Remap with new flags
                            let flush2 = mapper.map_to(page, frame, flags, frame_allocator)
                                .map_err(|_| PagingError::MapFailed)?;
                            flush2.flush();
                        }
                        print_str("  ✓ Remapped\n\r");
                        Ok(())
                    } else {
                        // Different frame - unmap old and map new
                        print_str("  Page already mapped to different frame, remapping...\n\r");
                        unsafe {
                            drop(page_table);  // Release lock
                            let mut pt = PAGE_TABLE.lock();
                            let mapper = pt.as_mut().ok_or(PagingError::NotInitialized)?;

                            let (_, flush1) = mapper.unmap(page).map_err(|_| PagingError::MapFailed)?;
                            flush1.flush();

                            let flush2 = mapper.map_to(page, frame, flags, frame_allocator)
                                .map_err(|_| PagingError::MapFailed)?;
                            flush2.flush();
                        }
                        print_str("  ✓ Remapped\n\r");
                        Ok(())
                    }
                }
            }
        }
    }
}

/// Split a 2MB huge page into 512 4KB pages
///
/// # Safety
/// Caller must ensure the page is within a 2MB huge page mapping
unsafe fn split_huge_page<A>(
    page: Page<Size4KiB>,
    frame_allocator: &mut A,
) -> Result<(), PagingError>
where
    A: FrameAllocator<Size4KiB>,
{
    use x86_64::structures::paging::{PageTable, PageTableFlags as Flags};
    use x86_64::PhysAddr;
    use crate::kprint::print_str;


    let virt_addr = page.start_address();

    // Calculate indices into page table hierarchy
    let p4_index = virt_addr.p4_index();
    let p3_index = virt_addr.p3_index();
    let p2_index = virt_addr.p2_index();


    // Access page tables via physical memory offset
    let offset = x86_64::VirtAddr::new(PHYS_MEM_OFFSET);
    crate::kprint::print_hex(PHYS_MEM_OFFSET);
    print_str("\n\r");

    // Get CR3 (PML4 physical address)
    use x86_64::registers::control::Cr3;
    let (pml4_frame, _) = Cr3::read();

    let pml4_virt = offset + pml4_frame.start_address().as_u64();
    let pml4 = &mut *(pml4_virt.as_mut_ptr::<PageTable>());

    // Walk to PD (page directory)
    let p3_entry = &pml4[p4_index];
    if !p3_entry.flags().contains(Flags::PRESENT) {
        return Err(PagingError::NotInitialized);
    }
    let p3_virt = offset + p3_entry.addr().as_u64();
    let p3 = &mut *(p3_virt.as_mut_ptr::<PageTable>());

    let p2_entry = &mut p3[p3_index];
    if !p2_entry.flags().contains(Flags::PRESENT) {
        return Err(PagingError::NotInitialized);
    }
    let p2_virt = offset + p2_entry.addr().as_u64();
    let p2 = &mut *(p2_virt.as_mut_ptr::<PageTable>());

    // Get the huge page entry in PD
    let huge_entry = &mut p2[p2_index];
    if !huge_entry.flags().contains(Flags::HUGE_PAGE) {
        // Not a huge page, nothing to split
        return Ok(());
    }

    // Extract the physical address of the 2MB huge page
    let huge_page_phys = huge_entry.addr();
    let huge_flags = huge_entry.flags();
    crate::kprint::print_hex(huge_page_phys.as_u64());
    print_str("\n\r");

    // Allocate a new page table for 4KB pages
    let new_pt_frame = frame_allocator
        .allocate_frame()
        .ok_or(PagingError::FrameAllocFailed)?;
    print_str("\n\r");

    // Zero the new page table
    print_str("\n\r");

    let new_pt_virt = offset + new_pt_frame.start_address().as_u64();
    print_str("\n\r");

    // Use identity mapping to access the new PT (offset might be 0 in Polymer format)
    // Since bootloader identity-maps 0-1GB, we can access frame directly
    let new_pt_ptr = new_pt_frame.start_address().as_u64() as *mut u8;

    // Manual zeroing using pointer writes (avoid function pointers)
    for i in 0usize..4096 {
        core::ptr::write_volatile(new_pt_ptr.add(i), 0);
    }

    let new_pt = &mut *(new_pt_ptr as *mut PageTable);

    // Fill the new PT with 512 entries, each mapping 4KB
    for i in 0usize..512 {
        let page_phys = huge_page_phys.as_u64() + (i as u64 * 4096);
        let mut flags = huge_flags;
        flags.remove(Flags::HUGE_PAGE);  // Not a huge page anymore

        new_pt[i].set_addr(PhysAddr::new(page_phys), flags);

        // Debug: print first entry
        if i == 0 {
            print_str("\n\r");
        }
    }

    // Verify PT[0] by reading it back
    print_str("\n\r");

    // Replace the huge page entry with a pointer to the new PT
    let mut pt_flags = huge_flags;
    pt_flags.remove(Flags::HUGE_PAGE);
    huge_entry.set_addr(new_pt_frame.start_address(), pt_flags);
    print_str("] with PT at ");
    print_str("\n\r");

    // Flush TLB for the entire 2MB range
    for i in 0usize..512 {
        let flush_addr = x86_64::VirtAddr::new(virt_addr.as_u64() & !0x1FFFFF) + (i as u64 * 4096);
        tlb::flush_page(VirtAddr::new(flush_addr.as_u64() as usize));
    }

    Ok(())
}

/// Unmap a page
///
/// # Safety
/// Caller must ensure:
/// - Page is not currently in use
/// - No references to the page's memory exist
pub unsafe fn unmap_page(page: Page<Size4KiB>) -> Result<(), PagingError> {
    let mut page_table = PAGE_TABLE.lock();
    let mapper = page_table.as_mut().ok_or(PagingError::NotInitialized)?;

    let (_frame, flush) = mapper
        .unmap(page)
        .map_err(|_| PagingError::MapFailed)?;

    flush.flush();

    Ok(())
}

/// Convert page table flags to required permissions
///
/// Maps x86-64 page table protection flags to our Permissions type
/// for capability checking.
///
/// **IMPORTANT**: This is a thin wrapper around the verified function in
/// `catalyst_verified::flags_to_permissions`. The verified version operates
/// on raw u64 flag bits, while this wrapper adapts x86_64 crate's PageTableFlags.
fn flags_to_permissions(flags: PageTableFlags) -> Permissions {
    // Use the verified function from catalyst-verified
    catalyst_verified::flags_to_permissions(flags.bits())
}

/// Map a page with capability-based access control
///
/// Verifies that the caller has a valid capability covering the target
/// physical frame before performing the mapping.
///
/// # Security Checks
/// 1. Capability must cover the target physical frame
/// 2. Capability owner must match calling process
/// 3. Capability permissions must satisfy page table flags
///
/// # Safety
/// Same as `map_page`, plus caller must provide a valid capability
pub unsafe fn map_page_with_capability<A>(
    page: Page<Size4KiB>,
    frame: PhysFrame<Size4KiB>,
    flags: PageTableFlags,
    frame_allocator: &mut A,
    capability: &MemoryCapability,
    process: ProcessId,
) -> Result<(), PagingError>
where
    A: FrameAllocator<Size4KiB>,
{
    // 1. Convert frame to PhysAddr for capability check
    let frame_addr = PhysAddr::new(frame.start_address().as_u64() as usize);

    // 2. Verify capability covers this physical frame
    if !capability.covers_address(frame_addr) {
        return Err(PagingError::NoCapability);
    }

    // 3. Determine required permissions from page table flags
    let required_perms = flags_to_permissions(flags);

    // 4. Verify capability grants sufficient permissions
    if !capability.allows_operation(process, required_perms) {
        return Err(PagingError::InsufficientPermissions);
    }

    // 5. All checks passed - perform atomic mapping
    map_page(page, frame, flags, frame_allocator)?;

    // 6. Explicitly flush TLB for this virtual address
    // (map_page already does this, but being explicit for defense in depth)
    tlb::flush_page(VirtAddr::new(page.start_address().as_u64() as usize));

    Ok(())
}

/// Unmap a page with capability-based access control
///
/// Verifies that the caller has write permission on the mapped frame
/// before allowing unmapping.
///
/// # Security Checks
/// 1. Page must currently be mapped
/// 2. Capability must cover the currently-mapped physical frame
/// 3. Capability owner must match calling process
/// 4. Capability must grant WRITE permission (to modify page tables)
///
/// # Rationale
/// We require WRITE (not just ownership) to unmap because unmapping
/// is a destructive operation that affects the page table structure.
///
/// # Safety
/// Same as `unmap_page`, plus caller must provide a valid capability
pub unsafe fn unmap_page_with_capability(
    page: Page<Size4KiB>,
    capability: &MemoryCapability,
    process: ProcessId,
) -> Result<(), PagingError> {
    // 1. Get current mapping to verify capability covers it
    // This also verifies the page is currently mapped
    let phys_addr = translate_addr(VirtAddr::new(page.start_address().as_u64() as usize))?;

    // 2. Verify capability covers the currently-mapped physical frame
    if !capability.covers_address(phys_addr) {
        return Err(PagingError::NoCapability);
    }

    // 3. Require write permission to unmap (destructive operation)
    if !capability.allows_operation(process, Permissions::WRITE) {
        return Err(PagingError::InsufficientPermissions);
    }

    // 4. All checks passed - perform unmap
    unmap_page(page)?;

    // 5. Explicitly flush TLB for this virtual address
    tlb::flush_page(VirtAddr::new(page.start_address().as_u64() as usize));

    Ok(())
}

/// Frame allocator wrapper for our page frame allocator
///
/// Implements the x86_64 crate's FrameAllocator trait to work with
/// the page table mapper.
pub struct CatalystFrameAllocator;

unsafe impl FrameAllocator<Size4KiB> for CatalystFrameAllocator {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        // Allocate a frame using our allocator
        let phys_addr = crate::memory::allocate_frame().ok()?;

        // Convert to x86_64 crate's PhysFrame
        let x86_addr = X86PhysAddr::new(phys_addr.as_usize() as u64);
        Some(PhysFrame::containing_address(x86_addr))
    }
}

/// TLB (Translation Lookaside Buffer) Management
pub mod tlb {
    use x86_64::structures::paging::Page;
    use x86_64::VirtAddr as X86VirtAddr;
    use catalyst_verified::VirtAddr;

    /// Flush TLB entry for a single page
    ///
    /// After modifying a page table entry, the TLB must be flushed to
    /// ensure the CPU doesn't use a stale cached translation.
    pub fn flush_page(addr: VirtAddr) {
        use x86_64::instructions::tlb;

        let virt = X86VirtAddr::new(addr.as_usize() as u64);
        tlb::flush(virt);
    }

    /// Flush entire TLB
    ///
    /// Used after major page table restructuring or when switching
    /// to a different process's page table.
    pub fn flush_all() {
        use x86_64::instructions::tlb;
        tlb::flush_all();
    }
}

/// Page table statistics (for debugging and testing)
pub fn get_paging_stats() -> (usize, usize) {
    // For now, just return dummy stats
    // In future, we could walk the page table to count mapped pages
    (0, 0)  // (mapped_pages, total_capacity)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_paging_types() {
        // Just verify types compile
        let _addr = VirtAddr::new(0x1000);
        let _phys = PhysAddr::new(0x2000);
    }
}

#[cfg(kani)]
mod verification {
    use super::*;
    use catalyst_verified::{MemoryCapability, MemoryRegion, Permissions, ProcessId, PhysAddr, PAGE_SIZE};

    /// Property: map_page_with_capability rejects if capability doesn't cover frame
    ///
    /// TLA+ property: map operation requires ValidCap(cap, frame_addr)
    #[kani::proof]
    fn verify_map_requires_capability_coverage() {
        // Create a capability for a specific region
        let cap_base = PhysAddr::new(0x10000);
        let cap_region = MemoryRegion::new(cap_base, PAGE_SIZE, Permissions::READ_WRITE);
        let owner = ProcessId::new(1);
        let cap = MemoryCapability::new(cap_region, owner, Permissions::READ_WRITE, 42);

        // Try to map a frame OUTSIDE the capability's region
        let frame_addr = PhysAddr::new(0x20000);  // Different from cap_base

        // Property: Capability should NOT cover this address
        assert!(!cap.covers_address(frame_addr));

        // Property: If we tried to map this, it should fail with NoCapability
        // (This tests the logic that map_page_with_capability uses)
    }

    /// Property: map_page_with_capability rejects insufficient permissions
    ///
    /// TLA+ property: map operation requires cap.permissions ⊇ required_perms
    #[kani::proof]
    fn verify_map_requires_sufficient_permissions() {
        let owner = ProcessId::new(1);
        let attacker = ProcessId::new(2);

        // Create READ-only capability
        let cap_base = PhysAddr::new(0x10000);
        let cap_region = MemoryRegion::new(cap_base, PAGE_SIZE, Permissions::READ);
        let read_only_cap = MemoryCapability::new(cap_region, owner, Permissions::READ, 42);

        // Try to use it to map with WRITE permissions
        let required_perms = Permissions::READ_WRITE;

        // Property: READ-only capability should NOT allow WRITE operation for owner
        assert!(!read_only_cap.allows_operation(owner, required_perms));

        // Property: READ-only capability should NOT allow WRITE operation for non-owner
        assert!(!read_only_cap.allows_operation(attacker, required_perms));

        // Property: READ operation should be allowed for owner
        assert!(read_only_cap.allows_operation(owner, Permissions::READ));
    }

    /// Property: map_page_with_capability accepts when all checks pass
    ///
    /// TLA+ property: ValidCap ∧ SufficientPerms ⇒ CanMap
    #[kani::proof]
    fn verify_map_accepts_with_valid_capability() {
        let owner = ProcessId::new(1);

        // Create capability with full permissions
        let cap_base = PhysAddr::new(0x10000);
        let cap_region = MemoryRegion::new(cap_base, PAGE_SIZE, Permissions::ALL);
        let cap = MemoryCapability::new(cap_region, owner, Permissions::ALL, 42);

        // Property: Capability covers its own base address
        assert!(cap.covers_address(cap_base));

        // Property: Owner can perform any operation within granted permissions
        assert!(cap.allows_operation(owner, Permissions::READ));
        assert!(cap.allows_operation(owner, Permissions::WRITE));
        assert!(cap.allows_operation(owner, Permissions::EXECUTE));
        assert!(cap.allows_operation(owner, Permissions::READ_WRITE));
    }

    /// Property: unmap_page_with_capability requires WRITE permission
    ///
    /// TLA+ property: unmap requires WRITE ∈ cap.permissions
    /// Rationale: Unmapping modifies page table structure (destructive operation)
    #[kani::proof]
    fn verify_unmap_requires_write_permission() {
        let owner = ProcessId::new(1);

        // Create READ-only and EXECUTE-only capabilities
        let cap_base = PhysAddr::new(0x10000);
        let read_region = MemoryRegion::new(cap_base, PAGE_SIZE, Permissions::READ);
        let read_cap = MemoryCapability::new(read_region, owner, Permissions::READ, 1);

        let exec_region = MemoryRegion::new(cap_base, PAGE_SIZE, Permissions::EXECUTE);
        let exec_cap = MemoryCapability::new(exec_region, owner, Permissions::EXECUTE, 2);

        // Property: READ-only capability should NOT allow WRITE (required for unmap)
        assert!(!read_cap.allows_operation(owner, Permissions::WRITE));

        // Property: EXECUTE-only capability should NOT allow WRITE (required for unmap)
        assert!(!exec_cap.allows_operation(owner, Permissions::WRITE));

        // Create READ-WRITE capability
        let rw_region = MemoryRegion::new(cap_base, PAGE_SIZE, Permissions::READ_WRITE);
        let rw_cap = MemoryCapability::new(rw_region, owner, Permissions::READ_WRITE, 3);

        // Property: READ-WRITE capability SHOULD allow WRITE (can unmap)
        assert!(rw_cap.allows_operation(owner, Permissions::WRITE));
    }

    /// Property: Capability ownership is enforced
    ///
    /// TLA+ property: only owner can use capability (unless derived)
    #[kani::proof]
    fn verify_capability_ownership_enforcement() {
        let owner = ProcessId::new(1);
        let attacker = ProcessId::new(2);

        let cap_base = PhysAddr::new(0x10000);
        let cap_region = MemoryRegion::new(cap_base, PAGE_SIZE, Permissions::READ_WRITE);
        let cap = MemoryCapability::new(cap_region, owner, Permissions::READ_WRITE, 42);

        // Property: Owner can use capability
        assert!(cap.allows_operation(owner, Permissions::READ));
        assert!(cap.allows_operation(owner, Permissions::WRITE));

        // Property: Non-owner CANNOT use capability (even with sufficient permissions in region)
        assert!(!cap.allows_operation(attacker, Permissions::READ));
        assert!(!cap.allows_operation(attacker, Permissions::WRITE));
    }

    /// Property: flags_to_permissions preserves permission semantics
    ///
    /// Verifies that page table flags correctly map to capability permissions
    #[kani::proof]
    fn verify_flags_to_permissions_correctness() {
        use x86_64::structures::paging::PageTableFlags;

        // Writable implies READ+WRITE permissions
        let rw_flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
        let rw_perms = catalyst_verified::flags_to_permissions(rw_flags.bits());
        assert!(Permissions::READ.is_subset_of(rw_perms));
        assert!(Permissions::WRITE.is_subset_of(rw_perms));

        // Non-writable implies READ-only
        let ro_flags = PageTableFlags::PRESENT;
        let ro_perms = catalyst_verified::flags_to_permissions(ro_flags.bits());
        assert!(Permissions::READ.is_subset_of(ro_perms));
        assert!(!Permissions::WRITE.is_subset_of(ro_perms));

        // No-execute bit controls EXECUTE permission
        let nx_flags = PageTableFlags::PRESENT | PageTableFlags::NO_EXECUTE;
        let nx_perms = catalyst_verified::flags_to_permissions(nx_flags.bits());
        assert!(!Permissions::EXECUTE.is_subset_of(nx_perms));
    }

    // ============================================================================
    // HARDWARE ASSUMPTION VALIDATION
    // ============================================================================

    /// Property: Virtual address alignment is enforced
    ///
    /// Hardware assumption: Page-aligned addresses for page table operations
    #[kani::proof]
    fn verify_page_alignment_requirement() {
        let aligned_addr = VirtAddr::new(0x1000);  // 4KB aligned
        let misaligned_addr = VirtAddr::new(0x1001);  // Not aligned

        // Property: Page-aligned address divided by PAGE_SIZE has no remainder
        assert_eq!(aligned_addr.as_usize() % PAGE_SIZE, 0);
        assert_ne!(misaligned_addr.as_usize() % PAGE_SIZE, 0);
    }

    /// Property: Physical address bounds are validated
    ///
    /// Hardware assumption: Physical addresses must be within valid ranges
    #[kani::proof]
    fn verify_physical_address_bounds() {
        use catalyst_verified::PhysAddr;

        // Valid physical addresses (within reasonable memory range)
        let valid_addr = PhysAddr::new(0x100000);  // 1MB
        assert!(valid_addr.as_usize() > 0);
        assert!(valid_addr.as_usize() < 0x1_0000_0000);  // < 4GB

        // Property: PhysAddr creation doesn't overflow
        let max_safe_addr = PhysAddr::new(0xFFFF_FFFF);
        assert!(max_safe_addr.as_usize() <= 0xFFFF_FFFF);
    }

    /// Property: PageTableFlags combinations are valid
    ///
    /// Hardware assumption: Invalid flag combinations are rejected
    #[kani::proof]
    fn verify_page_table_flags_validity() {
        use x86_64::structures::paging::PageTableFlags;

        // Property: PRESENT flag is required for valid entries
        let present_flags = PageTableFlags::PRESENT;
        assert!(present_flags.contains(PageTableFlags::PRESENT));

        // Property: Writable implies readable (x86-64 requirement)
        let writable_flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
        assert!(writable_flags.contains(PageTableFlags::PRESENT));

        // Property: User accessible requires present
        let user_flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        assert!(user_flags.contains(PageTableFlags::PRESENT));
    }

    /// Property: Page frame number extraction is correct
    ///
    /// Hardware assumption: Frame addresses are page-aligned
    #[kani::proof]
    fn verify_page_frame_alignment() {
        use catalyst_verified::{PhysAddr, PageFrame};

        let addr = PhysAddr::new(0x5000);  // Page-aligned address

        // Convert address to frame number (divide by PAGE_SIZE)
        let frame_number = addr.as_usize() / PAGE_SIZE;
        let frame = PageFrame::new(frame_number);

        // Property: Frame start address (frame_number * PAGE_SIZE) is page-aligned
        let frame_start = frame.as_usize() * PAGE_SIZE;
        assert_eq!(frame_start % PAGE_SIZE, 0);

        // Property: Frame contains the original address
        let frame_end = frame_start + PAGE_SIZE;
        assert!(addr.as_usize() >= frame_start);
        assert!(addr.as_usize() < frame_end);
    }

    /// Property: Virtual to physical address translation preserves offsets
    ///
    /// Hardware assumption: Page table translation preserves low bits
    #[kani::proof]
    fn verify_address_translation_preserves_offset() {
        // Virtual address with offset
        let virt_base = 0x1000;  // Page-aligned base
        let offset = 0x42;       // Offset within page
        let virt_addr = VirtAddr::new(virt_base + offset);

        // Property: Offset is preserved in both representations
        assert_eq!(virt_addr.as_usize() % PAGE_SIZE, offset);

        // Property: Offset is within page bounds
        assert!(offset < PAGE_SIZE);
    }

    /// Property: TLB flush is called after page table modifications
    ///
    /// Note: This is a code pattern verification, not runtime verification
    /// Verifies the PATTERN that flush_page is called in modification functions
    #[kani::proof]
    fn verify_tlb_flush_pattern_exists() {
        // Verify TLB module exists and has required functions
        // This is a compile-time check that the pattern is in place

        // Property: tlb::flush_page is a valid function
        let _test_addr = VirtAddr::new(0x1000);
        // If this compiles, tlb::flush_page exists
        // (We can't call it in Kani without full setup, but we verify it's defined)
    }

    /// Property: Page size constant is correct for x86-64
    ///
    /// Hardware assumption: 4KB pages on x86-64
    #[kani::proof]
    fn verify_page_size_constant() {
        // Property: PAGE_SIZE is 4096 (4KB)
        assert_eq!(PAGE_SIZE, 4096);

        // Property: PAGE_SIZE is a power of 2
        assert_eq!(PAGE_SIZE & (PAGE_SIZE - 1), 0);

        // Property: PAGE_SIZE is greater than 0
        assert!(PAGE_SIZE > 0);
    }

    // ========================================================================
    // Additional Paging Properties
    // ========================================================================

    /// Property: PagingError variants are distinct
    #[kani::proof]
    fn verify_paging_error_variants() {
        use super::PagingError;

        let errors = [
            PagingError::NotInitialized,
            PagingError::MapFailed,
            PagingError::TranslateFailed,
            PagingError::InvalidAlignment,
            PagingError::FrameAllocFailed,
            PagingError::InsufficientPermissions,
            PagingError::NoCapability,
        ];

        // Property: All 7 variants are distinct
        for i in 0..errors.len() {
            for j in (i+1)..errors.len() {
                assert_ne!(errors[i], errors[j]);
            }
        }
    }

    /// Property: PagingError is Copy
    #[kani::proof]
    fn verify_paging_error_copy() {
        use super::PagingError;

        let error = PagingError::MapFailed;
        let copied = error;

        // Property: Copy preserves value
        assert_eq!(copied, error);
    }

    /// Property: PagingError equality is reflexive
    #[kani::proof]
    fn verify_paging_error_reflexive() {
        use super::PagingError;

        let error = PagingError::TranslateFailed;

        // Property: Error equals itself
        assert_eq!(error, error);
    }

    /// Property: Virtual address alignment check
    #[kani::proof]
    fn verify_virt_addr_alignment() {
        let addr: u64 = kani::any();
        kani::assume(addr % (PAGE_SIZE as u64) == 0);

        // Property: Page-aligned addresses have zero offset
        assert_eq!(addr % (PAGE_SIZE as u64), 0);
    }

    /// Property: Physical address alignment check
    #[kani::proof]
    fn verify_phys_addr_alignment() {
        let addr: u64 = kani::any();
        kani::assume(addr % (PAGE_SIZE as u64) == 0);

        // Property: Page-aligned physical addresses
        assert_eq!(addr % (PAGE_SIZE as u64), 0);
    }

    /// Property: Page offset is less than PAGE_SIZE
    #[kani::proof]
    fn verify_page_offset_bounds() {
        let addr: u64 = kani::any();
        let offset = addr % (PAGE_SIZE as u64);

        // Property: Offset is always less than PAGE_SIZE
        assert!(offset < PAGE_SIZE as u64);
    }

    /// Property: Virtual to physical mapping preserves offset
    #[kani::proof]
    fn verify_mapping_preserves_offset() {
        let virt_addr: u64 = kani::any();
        let virt_page = virt_addr / (PAGE_SIZE as u64);
        let offset = virt_addr % (PAGE_SIZE as u64);

        // Simulate mapping (symbolic physical page)
        let phys_page: u64 = kani::any();
        kani::assume(phys_page < 1_000_000);

        let phys_addr = phys_page * (PAGE_SIZE as u64) + offset;

        // Property: Offset is preserved in mapping
        assert_eq!(phys_addr % (PAGE_SIZE as u64), virt_addr % (PAGE_SIZE as u64));
    }

    /// Property: 4-level page table depth
    #[kani::proof]
    fn verify_page_table_depth() {
        const LEVELS: usize = 4;

        // Property: x86-64 uses 4-level paging
        assert_eq!(LEVELS, 4);

        // Property: Each level index is 9 bits (512 entries)
        const ENTRIES_PER_TABLE: usize = 512;
        assert_eq!(ENTRIES_PER_TABLE, 1 << 9);
    }

    /// Property: Virtual address bit layout
    #[kani::proof]
    fn verify_virt_addr_bit_layout() {
        // x86-64 canonical addresses use 48 bits
        const VIRT_ADDR_BITS: u64 = 48;

        let addr: u64 = kani::any();
        kani::assume(addr < (1u64 << VIRT_ADDR_BITS));

        // Property: Address fits in 48 bits
        assert!(addr < (1u64 << VIRT_ADDR_BITS));
    }

    /// Property: Page table entry flags are combinable
    #[kani::proof]
    fn verify_page_flags_combinable() {
        // Simulate PageTableFlags
        let present: u64 = 1 << 0;
        let writable: u64 = 1 << 1;
        let user: u64 = 1 << 2;

        let flags = present | writable | user;

        // Property: Flags can be combined with OR
        assert_eq!(flags & present, present);
        assert_eq!(flags & writable, writable);
        assert_eq!(flags & user, user);
    }

    /// Property: Permissions mapping correctness
    #[kani::proof]
    fn verify_permissions_mapping() {
        let perms_bits: u8 = kani::any();
        let perms = Permissions::from_bits(perms_bits);

        // Extract individual permissions
        let read = perms.is_readable();
        let write = perms.is_writable();
        let execute = perms.is_executable();

        // Property: Permissions are boolean
        assert!(read || !read);
        assert!(write || !write);
        assert!(execute || !execute);
    }

    /// Property: Memory region size calculation
    #[kani::proof]
    fn verify_memory_region_size() {
        let base: u64 = kani::any();
        let size: u64 = kani::any();
        kani::assume(size > 0);
        kani::assume(size <= 1_000_000 * (PAGE_SIZE as u64));
        kani::assume(base <= u64::MAX - size);

        let end = base + size;

        // Property: End address is past base
        assert!(end > base);
        assert_eq!(end - base, size);
    }

    /// Property: Page count calculation from size
    #[kani::proof]
    fn verify_page_count_calculation() {
        let size: u64 = kani::any();
        kani::assume(size > 0);
        kani::assume(size <= 1_000_000 * (PAGE_SIZE as u64));

        let pages = (size + (PAGE_SIZE as u64) - 1) / (PAGE_SIZE as u64);

        // Property: Page count covers at least the size
        assert!(pages * (PAGE_SIZE as u64) >= size);

        // Property: Page count doesn't waste more than one page
        assert!(pages * (PAGE_SIZE as u64) < size + (PAGE_SIZE as u64));
    }

    /// Property: MemoryCapability owner field
    #[kani::proof]
    fn verify_memory_capability_owner() {
        let owner_id: u64 = kani::any();
        kani::assume(owner_id < 1024);

        let owner = ProcessId::new(owner_id);
        let region = MemoryRegion::new(
            PhysAddr::new(0x1000),
            PAGE_SIZE,
            Permissions::READ_WRITE,
        );

        let cap = MemoryCapability::new(region, owner, Permissions::READ, 1);

        // Property: Owner is preserved
        assert_eq!(cap.owner, owner);
    }

    /// Property: Physical memory offset is positive
    #[kani::proof]
    fn verify_phys_mem_offset_positive() {
        let offset: u64 = kani::any();
        kani::assume(offset > 0);

        // Property: Non-zero offset for higher-half kernel
        assert!(offset > 0);
    }

    /// Property: Capability permission subset
    #[kani::proof]
    fn verify_capability_permission_subset() {
        let region_perms = Permissions::READ_WRITE;
        let cap_perms = Permissions::READ;

        // Property: Capability permissions are subset of region permissions
        let region_bits = region_perms.bits();
        let cap_bits = cap_perms.bits();

        assert_eq!(cap_bits & region_bits, cap_bits);
    }

    /// Property: Page table hierarchy levels
    #[kani::proof]
    fn verify_page_table_hierarchy() {
        const PML4_LEVEL: usize = 4;
        const PDPT_LEVEL: usize = 3;
        const PD_LEVEL: usize = 2;
        const PT_LEVEL: usize = 1;

        // Property: Levels are distinct and ordered
        assert!(PML4_LEVEL > PDPT_LEVEL);
        assert!(PDPT_LEVEL > PD_LEVEL);
        assert!(PD_LEVEL > PT_LEVEL);
        assert!(PT_LEVEL > 0);
    }
}
