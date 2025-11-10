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

    mapper
        .map_to(page, frame, flags, frame_allocator)
        .map_err(|_| PagingError::MapFailed)?
        .flush();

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
fn flags_to_permissions(flags: PageTableFlags) -> Permissions {
    let mut perms_bits = Permissions::READ.bits(); // All pages need read

    if flags.contains(PageTableFlags::WRITABLE) {
        perms_bits |= Permissions::WRITE.bits();
    }

    // NO_EXECUTE means execute is NOT allowed
    // So if NO_EXECUTE is clear, we need execute permission
    if !flags.contains(PageTableFlags::NO_EXECUTE) {
        perms_bits |= Permissions::EXECUTE.bits();
    }

    Permissions::from_bits(perms_bits)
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
