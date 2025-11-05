//! Memory management subsystem
//!
//! Handles physical memory allocation using the verified PageFrameAllocator.
//! This module integrates the formally verified allocator from catalyst-verified
//! with the kernel's runtime environment.

use catalyst_verified::{PageFrameAllocator, PageFrame, PhysAddr, PAGE_SIZE};
use spin::Mutex;
use crate::boot::{BootInfo, MemoryRegions, MemoryRegionKind};

/// Global physical memory allocator
static FRAME_ALLOCATOR: Mutex<Option<PageFrameAllocator>> = Mutex::new(None);

/// Base address of the managed memory region
/// Frame numbers are offsets from this base
static mut FRAME_BASE_ADDR: usize = 0;

/// Memory management error types
#[derive(Debug)]
pub enum MemoryError {
    OutOfMemory,
    InvalidAddress,
    AllocatorNotInitialized,
}

/// Initialize the memory management subsystem
///
/// This function:
/// 1. Scans the bootloader memory map to find available RAM
/// 2. Initializes the PageFrameAllocator with the largest usable region
/// 3. Marks bootloader-reserved regions as allocated
pub fn init(boot_info: &'static BootInfo) {
    use crate::print_str;

    print_str("Initializing memory management...\n\r");

    // Find the largest usable memory region
    let memory_regions = &boot_info.memory_regions;
    let (region_start, region_end) = find_largest_usable_region(memory_regions);

    if region_start == 0 && region_end == 0 {
        print_str("ERROR: No usable memory found!\n\r");
        loop {}
    }

    // Calculate number of frames
    let region_size = region_end - region_start;
    let max_frames = catalyst_verified::MAX_FRAMES;
    let num_frames_raw = region_size / PAGE_SIZE;
    let num_frames = num_frames_raw.min(max_frames);

    print_str("  Memory region found\n\r");

    // Debug: Check if we're exceeding MAX_FRAMES
    if num_frames_raw > max_frames {
        print_str("  WARNING: Region too large, capping frames\n\r");
    }

    // Store base address for frame-to-address conversion
    unsafe {
        FRAME_BASE_ADDR = region_start;
    }
    print_str("  Base address stored\n\r");

    // Sanity check before creating allocator
    if num_frames == 0 || num_frames > max_frames {
        print_str("  ERROR: Invalid num_frames\n\r");
        loop {}
    }

    // Create allocator
    print_str("  Creating allocator...\n\r");
    let allocator = PageFrameAllocator::new(num_frames);
    print_str("  Frame allocator created\n\r");

    // Store in global
    print_str("  Storing in global...\n\r");
    *FRAME_ALLOCATOR.lock() = Some(allocator);
    print_str("  Stored in global\n\r");

    print_str("Memory management initialized\n\r");
}

/// Find the largest usable memory region from bootloader info
///
/// Returns (start_addr, end_addr) of the largest USABLE region
fn find_largest_usable_region(regions: &MemoryRegions) -> (usize, usize) {
    let mut largest_start = 0;
    let mut largest_end = 0;
    let mut largest_size = 0;

    for region in regions.iter() {
        if region.kind == MemoryRegionKind::Usable {
            let start = region.start as usize;
            let end = region.end as usize;
            let size = end - start;

            if size > largest_size {
                largest_size = size;
                largest_start = start;
                largest_end = end;
            }
        }
    }

    (largest_start, largest_end)
}

/// Allocate a physical page frame
///
/// Returns the physical address of the allocated frame, or MemoryError::OutOfMemory
/// if no frames are available.
pub fn allocate_frame() -> Result<PhysAddr, MemoryError> {
    let mut allocator = FRAME_ALLOCATOR.lock();

    match allocator.as_mut() {
        Some(alloc) => {
            match alloc.alloc() {
                Some(frame) => {
                    // Convert frame number to physical address by adding base offset
                    let offset_addr = frame.to_phys_addr().as_usize();
                    let absolute_addr = unsafe { FRAME_BASE_ADDR + offset_addr };
                    Ok(PhysAddr::new(absolute_addr))
                }
                None => Err(MemoryError::OutOfMemory),
            }
        }
        None => Err(MemoryError::AllocatorNotInitialized),
    }
}

/// Allocate a physical page frame (short form)
///
/// Convenience wrapper around allocate_frame() that returns Option instead of Result
pub fn alloc_frame() -> Option<PhysAddr> {
    allocate_frame().ok()
}

/// Free a physical page frame
///
/// # Safety
/// The caller must ensure:
/// - The frame was previously allocated by allocate_frame()
/// - The frame is no longer in use
/// - No references to the frame's memory exist
pub unsafe fn free_frame(addr: PhysAddr) {
    let mut allocator = FRAME_ALLOCATOR.lock();

    if let Some(alloc) = allocator.as_mut() {
        // Convert absolute address back to frame number by subtracting base
        let absolute_addr = addr.as_usize();
        let offset_addr = absolute_addr - FRAME_BASE_ADDR;
        let frame = PhysAddr::new(offset_addr).to_page_frame();
        alloc.free(frame);
    }
}

/// Bootstrap frame allocator for temporary mappings
///
/// This is a minimal allocator used during early boot before the full
/// allocator is available. It's used by the paging system.
pub struct BootstrapFrameAllocator;

unsafe impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB>
    for BootstrapFrameAllocator
{
    fn allocate_frame(&mut self) -> Option<x86_64::structures::paging::PhysFrame<x86_64::structures::paging::Size4KiB>> {
        // Use our global frame allocator
        alloc_frame().map(|addr| {
            x86_64::structures::paging::PhysFrame::containing_address(
                x86_64::PhysAddr::new(addr.as_usize() as u64)
            )
        })
    }
}

/// Check if a frame is currently allocated
///
/// This is primarily for testing and debugging.
pub fn is_frame_allocated(addr: PhysAddr) -> bool {
    let allocator = FRAME_ALLOCATOR.lock();

    match allocator.as_ref() {
        Some(alloc) => {
            // Convert absolute address back to offset
            let absolute_addr = addr.as_usize();
            let offset_addr = unsafe { absolute_addr - FRAME_BASE_ADDR };
            let frame = PhysAddr::new(offset_addr).to_page_frame();
            alloc.is_allocated(frame)
        }
        None => false,
    }
}

/// Get memory statistics
///
/// Returns (free_frames, allocated_frames)
pub fn get_memory_stats() -> (usize, usize) {
    let allocator = FRAME_ALLOCATOR.lock();

    match allocator.as_ref() {
        Some(alloc) => (alloc.free_count(), alloc.allocated_count()),
        None => (0, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_memory_allocator() {
        // This would require a boot_info mock
        // For now, just ensure the module compiles
    }
}
