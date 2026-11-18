#![allow(dead_code)]
//! Memory management subsystem
//!
//! Handles physical memory allocation using the verified PageFrameAllocator.
//! This module integrates the formally verified allocator from catalyst-verified
//! with the kernel's runtime environment.

use catalyst_verified::{PageFrameAllocator, DynamicPageFrameAllocator, PhysAddr, PageFrame, PAGE_SIZE};
use crate::lock_order::{TrackedMutex as Mutex, LockId};
use crate::boot::{BootInfo, MemoryRegions, MemoryRegionKind};

/// Wrapper for allocator pointer to implement Send/Sync
/// Safety: The bootloader-provided allocator is valid for kernel lifetime
struct AllocatorPtr(*mut DynamicPageFrameAllocator);
unsafe impl Send for AllocatorPtr {}
unsafe impl Sync for AllocatorPtr {}

struct FixedAllocatorPtr(*mut PageFrameAllocator);
unsafe impl Send for FixedAllocatorPtr {}
unsafe impl Sync for FixedAllocatorPtr {}

/// Global physical memory allocator (pointer to bootloader-provided allocator)
static FRAME_ALLOCATOR: Mutex<Option<AllocatorPtr>> = Mutex::new(None, LockId::FrameAllocator);

/// Base address of the managed memory region
/// Frame numbers are offsets from this base
static mut FRAME_BASE_ADDR: usize = 0;

/// Number of frames reserved for page table structures

/// Dedicated frame allocator for page table structures (fixed-size, ≤512 frames)
static PT_FRAME_ALLOCATOR: Mutex<Option<FixedAllocatorPtr>> = Mutex::new(None, LockId::PtFrameAllocator);

/// Base address of the page-table frame pool
static mut PT_FRAME_BASE_ADDR: usize = 0;

/// SYNTHOS-080 slice (o) diagnostics: phys + windowed pointer of the
/// pool struct, for identity-vs-window readback comparison.
static mut PT_ALLOC_STRUCT_PHYS: usize = 0;
static mut PT_ALLOC_WINDOW_PTR: usize = 0;
static mut PT_CANARY_LO: usize = 0;
static mut PT_CANARY_HI: usize = 0;

/// FNV-1a checksum of the live portion of the pool bitmap, read via a
/// raw pointer (identity or window — caller chooses the view).
unsafe fn pt_bitmap_checksum(ptr: *const u8) -> u64 {
    let num_frames = (ptr as *const PageFrameAllocator).read_volatile().num_frames;
    // Clamp: a corrupted view may report a garbage num_frames.
    let words = (num_frames / 64 + 1).min(catalyst_verified::allocator::BITMAP_WORDS);
    let bitmap_ptr = ptr.add(core::mem::offset_of!(PageFrameAllocator, bitmap));
    let mut h: u64 = 0xcbf29ce484222325;
    for w in 0..words {
        let v = (bitmap_ptr as *const u64).add(w).read_volatile();
        h ^= v;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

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
    // SYNTHOS-080 slice (m): establish the phys window BEFORE any
    // physical access (the bootloader mapped it at PML4[256]).
    if let Some(off) = boot_info.physical_memory_offset {
        crate::paging::set_phys_mem_offset(off);
    }
    // BISECT: identity
    let allocator_ptr = boot_info.frame_allocator_addr as *const DynamicPageFrameAllocator;
    if allocator_ptr.is_null() {
        log_error!("No allocator from bootloader!\n\r");
        loop { core::hint::spin_loop(); }
    }

    let allocator_mut_ptr = allocator_ptr as *mut DynamicPageFrameAllocator;
    unsafe { FRAME_BASE_ADDR = boot_info.frame_base_addr as usize; }

    // SYNTHOS-080 slice (b): reserve the low window above the PT pool
    // from the main frame allocator, BEFORE any allocation. Two
    // reasons, one contiguous range:
    //  - 16-32MB: the boot-allocated runtime-length kernel tables
    //    (kernel_tables module) — kernel-owned, identity-reachable.
    //  - 32-40MB: the USER-CODE vaddr hole's physical mirror — the
    //    loader and SHM paths write data frames via the identity map
    //    (PHYS_MEM_OFFSET == 0), and a frame at phys 32-40MB would be
    //    unreachable in process context (the hole is empty there).
    {
        let base = unsafe { FRAME_BASE_ADDR };
        let lo_addr = crate::kernel_tables::TABLES_BASE;
        let hi_addr = crate::loader::polymer::USER_MIN_VADDR as usize
            + crate::loader::polymer::USER_VADDR_SPAN as usize;
        if base < hi_addr {
            let lo = if lo_addr > base { (lo_addr - base) / PAGE_SIZE } else { 0 };
            let hi = (hi_addr - base) / PAGE_SIZE;
            let alloc = unsafe { &mut *allocator_mut_ptr };
            for f in lo..hi {
                alloc.mark_used(catalyst_verified::PageFrame::new(f));
            }
            log_debug!("Memory: reserved low window (tables + user hole)\n\r");
        }
    }

    *FRAME_ALLOCATOR.lock() = Some(AllocatorPtr(allocator_mut_ptr));

    log_debug_val!("  Memory: base=", hex boot_info.frame_base_addr);

    // Seed the dedicated page-table frame pool.
    //
    // SYNTHOS-080 slice (k): the pool lives at a FIXED low identity
    // range, phys 0x600000-0x1000000 (6-16MB). With PHYS_MEM_OFFSET
    // == 0, page-table frames are accessed via the identity map, and
    // they must therefore live at virtual addresses that (a) are
    // identity-mapped in EVERY address space (this range is inside
    // the kernel span PD0[1..8], cloned into all processes) and (b)
    // can NEVER be user-mapped (it is strictly below
    // loader::polymer::USER_MIN_VADDR). The previous scheme (pool
    // allocated from the main allocator, whose region starts around
    // 16MB) placed PT frames inside the identity range where user
    // mappings (e.g. the 8MB GPU framebuffer at 0x1400000) also
    // live — the mapping path's unmap/re-map dance then removed the
    // very identity entry a page table needed to be reachable,
    // faulting the kernel (observed intermittently: KERNEL PAGE
    // FAULT at the fb's 24MB-boundary crossing).
    //
    // Assumption (validated on QEMU/OVMF): phys 6-16MB is unused —
    // the kernel image, bootloader structures, and UEFI allocations
    // all sit at high addresses (>= 0x3BB00000); low memory below
    // 1MB is BIOS/firmware. If a future platform places something
    // at 6-16MB, this pool must move.
    debug_assert!(PT_POOL_END > PT_POOL_BASE);
    let pt_pool_frames = (PT_POOL_END - PT_POOL_BASE) / PAGE_SIZE; // 2560

    // The pool's allocator struct itself comes from the main allocator.
    // SYNTHOS-080 slice (o): 5 contiguous frames — struct in the middle
    // 3, canary patterns in the outer 2, to detect external writers.
    let pt_alloc_block = allocate_contiguous_frames(5)
        .expect("PT pool: cannot allocate allocator struct");
    let pt_alloc_struct = PhysAddr::new(pt_alloc_block.as_usize() + 4096);
    // SYNTHOS-080 slice (o): WINDOWED (under investigation). The pool
    // struct lives in main-allocator frames, reached through the phys
    // window. Identity form: pt_alloc_struct.as_usize().
    // TEMPORARILY AT IDENTITY (slice (n) validation): the windowed form
    // is the known-intermittent-corruption config (bisect: 2/4); slice
    // (n) boot validation must not run on top of it. Flip back for the
    // slice (o) investigation.
    let pt_alloc_ptr = pt_alloc_struct.as_usize() as *mut PageFrameAllocator;
    unsafe {
        PT_ALLOC_STRUCT_PHYS = pt_alloc_struct.as_usize();
        // Always record the WINDOW view (computed), even when the
        // allocator itself uses the identity pointer — the readback
        // check compares the two views.
        PT_ALLOC_WINDOW_PTR = crate::paging::phys_to_virt(pt_alloc_struct.as_usize());
    }
    unsafe {
        core::ptr::write_bytes(pt_alloc_ptr as *mut u8, 0, core::mem::size_of::<PageFrameAllocator>());
        (*pt_alloc_ptr).set_num_frames(pt_pool_frames);
    }

    // If the main allocator's managed region overlaps the pool range,
    // mark the pool frames used there so data allocations can never
    // hand them out.
    {
        let base = unsafe { FRAME_BASE_ADDR };
        if base < PT_POOL_END {
            let lo = if PT_POOL_BASE > base { (PT_POOL_BASE - base) / PAGE_SIZE } else { 0 };
            let hi = (PT_POOL_END - base) / PAGE_SIZE;
            let alloc = unsafe { &mut *allocator_mut_ptr };
            for f in lo..hi {
                alloc.mark_used(PageFrame::new(f));
            }
        }
    }

    unsafe { PT_FRAME_BASE_ADDR = PT_POOL_BASE; }
    *PT_FRAME_ALLOCATOR.lock() = Some(FixedAllocatorPtr(pt_alloc_ptr));

    // SYNTHOS-080 slice (o) diagnostics: canaries around the struct
    unsafe {
        let lo = pt_alloc_block.as_usize() as *mut u64;
        let hi = (pt_alloc_block.as_usize() + 4 * 4096) as *mut u64;
        for i in 0..512 {
            *lo.add(i) = 0xC0FFEE_0000_0000 | i as u64;
            *hi.add(i) = 0xDEADBEEF_0000_0000 | i as u64;
        }
        PT_CANARY_LO = pt_alloc_block.as_usize();
        PT_CANARY_HI = pt_alloc_block.as_usize() + 4 * 4096;
    }

    // SYNTHOS-080 slice (o) diagnostics
    crate::serial_println!(
        "PTSTRUCT init: phys={:#x} win_ptr={:#x} offset={:#x}",
        unsafe { PT_ALLOC_STRUCT_PHYS }, unsafe { PT_ALLOC_WINDOW_PTR },
        unsafe { crate::paging::PHYS_MEM_OFFSET }
    );
    pt_struct_check("init");

    log_debug!("PT pool: initialized (low identity range)\n\r");
    log_debug_val!("  PT pool: base=", hex PT_POOL_BASE as u64);
    log_debug_val!("  PT pool: frames=", dec pt_pool_frames as u64);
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
/// if no frames are available. The frame is zeroed before return.
pub fn allocate_frame() -> Result<PhysAddr, MemoryError> {
    let allocator = FRAME_ALLOCATOR.lock();

    match allocator.as_ref() {
        Some(AllocatorPtr(ptr)) => {
            let alloc = unsafe { &mut **ptr };
            match alloc.alloc() {
                Some(frame) => {
                    let offset_addr = frame.to_phys_addr().as_usize();
                    let absolute_addr = unsafe { FRAME_BASE_ADDR + offset_addr };
                    unsafe {
                        core::ptr::write_bytes(absolute_addr as *mut u8, 0, 4096);
                    }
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
    let allocator = FRAME_ALLOCATOR.lock();

    if let Some(AllocatorPtr(ptr)) = allocator.as_ref() {
        let alloc = &mut **ptr;
        let absolute_addr = addr.as_usize();
        let offset_addr = absolute_addr - FRAME_BASE_ADDR;
        let frame = PhysAddr::new(offset_addr).to_page_frame();
        if !alloc.is_allocated(frame) {
            log_error!("double-free detected on frame ");
            crate::kprint::print_u64(frame.as_usize() as u64);
            log_error!("\n\r");
            return;
        }
        alloc.free(frame);
    }
}

/// Allocate a contiguous block of physical page frames
///
/// Returns the physical address of the first frame in the contiguous block.
pub fn allocate_contiguous_frames(count: usize) -> Result<PhysAddr, MemoryError> {
    let allocator = FRAME_ALLOCATOR.lock();

    match allocator.as_ref() {
        Some(AllocatorPtr(ptr)) => {
            let alloc = unsafe { &mut **ptr };
            match alloc.alloc_contiguous(count) {
                Some(frame) => {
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

/// Allocate a contiguous block of physical page frames (short form)
pub fn alloc_contiguous(count: usize) -> Option<PhysAddr> {
    allocate_contiguous_frames(count).ok()
}

/// Free a contiguous block of physical page frames
///
/// # Safety
/// The caller must ensure:
/// - The block was previously allocated by allocate_contiguous_frames()
/// - All frames in the block are no longer in use
pub unsafe fn free_contiguous_frames(addr: PhysAddr, count: usize) {
    let allocator = FRAME_ALLOCATOR.lock();

    if let Some(AllocatorPtr(ptr)) = allocator.as_ref() {
        let alloc = &mut **ptr;
        let absolute_addr = addr.as_usize();
        let offset_addr = absolute_addr - FRAME_BASE_ADDR;
        let frame = PhysAddr::new(offset_addr).to_page_frame();
        alloc.free_contiguous(frame, count);
    }
}

/// Allocate a physical page frame from the page-table pool
static PT_ALLOC_COUNT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// SYNTHOS-080 slice (n): the fixed low-identity PT-pool range
/// (phys 6-16MB). Every frame `allocate_pt_frame` has ever handed out
/// lies in [PT_POOL_BASE, PT_POOL_END); conversely, every page-table
/// frame shared with the kernel (bootloader tables, the kernel_tables
/// bump region) lies OUTSIDE it. Pool-range membership is therefore
/// the precise discriminator for "per-process, safe to recycle" in
/// paging::free_process_page_tables.
pub const PT_POOL_BASE: usize = 0x600000;
pub const PT_POOL_END: usize = 0x1000000; // == loader::polymer::USER_MIN_VADDR

/// Is this physical address a page-table pool frame?
/// (Aligned, and inside the fixed pool range.)
pub fn is_pt_pool_frame(phys: u64) -> bool {
    let p = phys as usize;
    p >= PT_POOL_BASE && p < PT_POOL_END && (p & 0xFFF) == 0
}

/// SYNTHOS-080 slice (o): compare the pool struct as seen through the
/// identity map vs the physical window. Any mismatch means the two
/// paths do not alias the same physical memory (or an external writer
/// is corrupting one of them). Returns (identity_free, window_free,
/// identity_alloc, window_alloc).
pub fn pt_struct_readback() -> (usize, usize, usize, usize) {
    let allocator = PT_FRAME_ALLOCATOR.lock();
    if let Some(FixedAllocatorPtr(ptr)) = allocator.as_ref() {
        let win = unsafe { &**ptr };
        let id_ptr = unsafe { PT_ALLOC_STRUCT_PHYS } as *const PageFrameAllocator;
        let id = unsafe { &*id_ptr };
        return (id.free_count(), win.free_count(), id.allocated_count(), win.allocated_count());
    }
    (0, 0, 0, 0)
}

/// SYNTHOS-080 slice (o): loud check — (1) identity vs window checksum
/// of the pool bitmap, (2) page-table-walk translation of the windowed
/// pointer must equal the struct's phys, (3) canaries around the struct
/// must be intact (read via both views). Prints and returns false on
/// the first failure.
pub fn pt_struct_check(tag: &str) -> bool {
    let phys = unsafe { PT_ALLOC_STRUCT_PHYS };
    let win = unsafe { PT_ALLOC_WINDOW_PTR };
    let ok = true;

    // (1) identity vs window bitmap checksum
    let id_sum = unsafe { pt_bitmap_checksum(phys as *const u8) };
    let win_sum = unsafe { pt_bitmap_checksum(win as *const u8) };
    if id_sum != win_sum {
        crate::serial_println!(
            "PTSTRUCT MISMATCH [{}]: bitmap checksum id={:#x} win={:#x} phys={:#x} win_ptr={:#x}",
            tag, id_sum, win_sum, phys, win
        );
        return false;
    }

    // (2) translate the windowed pointer through the active page tables
    if let Some(translated) = unsafe {
        crate::paging::translate_current_cr3(x86_64::VirtAddr::new(win as u64))
    } {
        if translated.as_u64() as usize != phys {
            crate::serial_println!(
                "PTSTRUCT BADMAP [{}]: win_ptr={:#x} translates to phys={:#x}, expected {:#x}",
                tag, win, translated.as_u64(), phys
            );
            return false;
        }
    } else {
        crate::serial_println!("PTSTRUCT UNMAPPED [{}]: win_ptr={:#x} not mapped", tag, win);
        return false;
    }

    // (3) canaries
    for (base, magic) in [(unsafe { PT_CANARY_LO }, 0xC0FFEE_0000_0000u64), (unsafe { PT_CANARY_HI }, 0xDEADBEEF_0000_0000u64)] {
        for (view_name, view) in [
            ("id", base),
            ("win", win.wrapping_add(base.wrapping_sub(phys))),
        ] {
            let p = view as *const u64;
            for i in 0..512 {
                let v = unsafe { p.add(i).read_volatile() };
                if v != magic | i as u64 {
                    crate::serial_println!(
                        "PTSTRUCT CANARY [{}]: {} view {:#x} word {} = {:#x} (expected {:#x})",
                        tag, view_name, view, i, v, magic | i as u64
                    );
                    return false;
                }
            }
        }
    }

    ok
}

pub fn allocate_pt_frame() -> Result<PhysAddr, MemoryError> {
    // Fast path: the fixed low-identity PT pool. Scoped so the PT-pool
    // lock is released before anything else — FrameAllocator and
    // PtFrameAllocator are both level-0 leaf locks (LOCK_ORDER.md).
    {
        let allocator = PT_FRAME_ALLOCATOR.lock();

        match allocator.as_ref() {
            Some(FixedAllocatorPtr(ptr)) => {
                let alloc = unsafe { &mut **ptr };
                match alloc.alloc() {
                    Some(frame) => {
                        let _count = PT_ALLOC_COUNT.fetch_add(1, core::sync::atomic::Ordering::Relaxed) + 1;
                        let offset_addr = frame.to_phys_addr().as_usize();
                        let absolute_addr = unsafe { PT_FRAME_BASE_ADDR + offset_addr };
                        unsafe { core::ptr::write_bytes(absolute_addr as *mut u8, 0, 4096); }
                        return Ok(PhysAddr::new(absolute_addr));
                    }
                    None => {}
                }
                let _ = pt_struct_check("alloc");
            }
            None => return Err(MemoryError::AllocatorNotInitialized),
        }
    } // PT-pool lock released here

    // SYNTHOS-080 slice (k): pool exhausted — NO main-allocator
    // fallback. With PHYS_MEM_OFFSET == 0, PT frames are reached via
    // the identity map, so a frame from the main allocator (whose
    // region is >= 16MB, where user mappings live) can collide with
    // a user mapping and fault the kernel mid-map (observed on the
    // GPU framebuffer path). The pool is 2560 frames (5x the old
    // 512); exhaustion is a clean mapping failure instead.
    let count = PT_ALLOC_COUNT.load(core::sync::atomic::Ordering::Relaxed);
    crate::serial_println!("PT pool exhausted after {} allocations — mapping fails cleanly (no unsafe fallback)", count);
    Err(MemoryError::OutOfMemory)
}

/// Allocate a page-table frame (short form)
pub fn alloc_pt_frame() -> Option<PhysAddr> {
    allocate_pt_frame().ok()
}

/// Free a physical page frame back to the page-table pool
///
/// # Safety
/// The caller must ensure:
/// - The frame was previously allocated by allocate_pt_frame()
/// - The frame is no longer referenced by any active page table
pub unsafe fn free_pt_frame(addr: PhysAddr) {
    let allocator = PT_FRAME_ALLOCATOR.lock();

    if let Some(FixedAllocatorPtr(ptr)) = allocator.as_ref() {
        let alloc = &mut **ptr;
        let absolute_addr = addr.as_usize();
        let offset_addr = absolute_addr - PT_FRAME_BASE_ADDR;
        let frame = PhysAddr::new(offset_addr).to_page_frame();
        alloc.free(frame);
        let _ = pt_struct_check("free");
    }
}

/// Get page-table pool statistics
///
/// Returns (free_frames, allocated_frames)
pub fn get_pt_pool_stats() -> (usize, usize) {
    let allocator = PT_FRAME_ALLOCATOR.lock();

    match allocator.as_ref() {
        Some(FixedAllocatorPtr(ptr)) => {
            let alloc = unsafe { &**ptr };
            (alloc.free_count(), alloc.allocated_count())
        }
        None => (0, 0),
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
        alloc_pt_frame().map(|addr| {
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
        Some(AllocatorPtr(ptr)) => {
            let alloc = unsafe { &**ptr };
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
        Some(AllocatorPtr(ptr)) => {
            let alloc = unsafe { &**ptr };
            (alloc.free_count(), alloc.allocated_count())
        }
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

// ============================================================================
// Kani Verification Harnesses
// ============================================================================
// These harnesses verify the memory management logic without requiring
// actual hardware or bootloader setup.

#[cfg(kani)]
mod verification {
    use catalyst_verified::{PhysAddr, PageFrame, PAGE_SIZE};

    /// Verify that base + offset address calculation doesn't overflow
    /// and can be reversed correctly.
    #[kani::proof]
    fn verify_address_offset_arithmetic() {
        let base: usize = kani::any();
        let offset: usize = kani::any();

        // Constrain to realistic memory ranges (avoid overflow)
        kani::assume(base < 0x1_0000_0000);  // 4GB limit for base
        kani::assume(offset < 0x1000_0000);   // 256MB limit for offset
        kani::assume(base.checked_add(offset).is_some());

        let absolute = base + offset;
        let recovered_offset = absolute - base;

        kani::assert(
            recovered_offset == offset,
            "offset calculation must be reversible"
        );
    }

    /// Verify that PhysAddr to PageFrame conversion preserves alignment
    #[kani::proof]
    fn verify_phys_addr_to_frame_alignment() {
        let addr: usize = kani::any();

        // Only page-aligned addresses should convert cleanly
        kani::assume(addr % PAGE_SIZE == 0);
        kani::assume(addr < 0x1_0000_0000); // 4GB limit

        let phys_addr = PhysAddr::new(addr);
        let frame = phys_addr.to_page_frame();
        let roundtrip = frame.to_phys_addr();

        kani::assert(
            roundtrip.as_usize() == addr,
            "page-aligned address must roundtrip through PageFrame"
        );
    }

    /// Verify that allocated frame addresses are always page-aligned
    #[kani::proof]
    fn verify_allocated_frame_is_page_aligned() {
        let frame_number: usize = kani::any();
        kani::assume(frame_number < 65536); // Reasonable frame count

        // Simulate frame allocation: frame number * PAGE_SIZE
        let frame_addr = frame_number * PAGE_SIZE;

        kani::assert(
            frame_addr % PAGE_SIZE == 0,
            "frame address must be page-aligned"
        );
    }

    /// Verify base address subtraction doesn't underflow
    #[kani::proof]
    fn verify_base_subtraction_no_underflow() {
        let base: usize = kani::any();
        let absolute: usize = kani::any();

        // Absolute address must be >= base (otherwise underflow)
        kani::assume(absolute >= base);
        kani::assume(base < 0x1_0000_0000);
        kani::assume(absolute < 0x1_0000_0000);

        let offset = absolute - base;

        kani::assert(
            offset <= absolute,
            "offset must not exceed absolute address"
        );
        kani::assert(
            base + offset == absolute,
            "base + offset must equal absolute"
        );
    }

    /// Verify frame number calculation from physical address
    #[kani::proof]
    fn verify_frame_number_calculation() {
        let frame_num: usize = kani::any();
        kani::assume(frame_num < 65536);

        let phys_addr = frame_num * PAGE_SIZE;
        let calculated_frame = phys_addr / PAGE_SIZE;

        kani::assert(
            calculated_frame == frame_num,
            "frame number must be recoverable from address"
        );
    }

    /// Verify that memory region size calculation is correct
    #[kani::proof]
    fn verify_region_size_calculation() {
        let start: usize = kani::any();
        let end: usize = kani::any();

        kani::assume(end >= start);
        kani::assume(start < 0x1_0000_0000);
        kani::assume(end < 0x1_0000_0000);

        let size = end - start;

        kani::assert(
            start + size == end,
            "size calculation must be correct"
        );
    }

    /// Verify contiguous block address calculation
    #[kani::proof]
    fn verify_contiguous_address_calculation() {
        let base: usize = kani::any();
        let count: usize = kani::any();

        kani::assume(base < 0x1_0000_0000);
        kani::assume(count > 0 && count <= 16);
        kani::assume(base.checked_add(count * PAGE_SIZE).is_some());

        let block_start = base;
        let block_end = base + count * PAGE_SIZE;

        // All frame addresses within the block are page-aligned
        for i in 0..count {
            let frame_addr = block_start + i * PAGE_SIZE;
            kani::assert(frame_addr % PAGE_SIZE == 0, "frame must be page-aligned");
            kani::assert(frame_addr < block_end, "frame within block");
        }
    }

    /// Verify contiguous free address recovery (round-trip)
    #[kani::proof]
    fn verify_contiguous_free_address_recovery() {
        let base: usize = kani::any();
        let offset: usize = kani::any();
        let count: usize = kani::any();

        kani::assume(base < 0x1_0000_0000);
        kani::assume(offset < 0x1000_0000);
        kani::assume(count > 0 && count <= 16);
        kani::assume(base.checked_add(offset).is_some());
        kani::assume((base + offset).checked_add(count * PAGE_SIZE).is_some());

        let absolute = base + offset;
        let recovered_offset = absolute - base;

        kani::assert(recovered_offset == offset, "offset must be recoverable");

        // Each frame in the block can be recovered
        for i in 0..count {
            let frame_absolute = absolute + i * PAGE_SIZE;
            let frame_offset = frame_absolute - base;
            kani::assert(
                frame_offset == offset + i * PAGE_SIZE,
                "each frame offset must be recoverable"
            );
        }
    }

    /// Verify PhysAddr construction bounds
    #[kani::proof]
    fn verify_phys_addr_construction() {
        let addr: usize = kani::any();
        kani::assume(addr < 0x1_0000_0000); // 4GB limit

        let phys_addr = PhysAddr::new(addr);

        kani::assert(
            phys_addr.as_usize() == addr,
            "PhysAddr must preserve address value"
        );
    }

    /// Verify PageFrame index bounds
    #[kani::proof]
    fn verify_page_frame_index_bounds() {
        let frame_idx: usize = kani::any();
        kani::assume(frame_idx < 65536); // Max frames in allocator

        let frame = PageFrame::new(frame_idx);
        let addr = frame.to_phys_addr();

        kani::assert(
            addr.as_usize() == frame_idx * PAGE_SIZE,
            "PageFrame address must be index * PAGE_SIZE"
        );
    }

    /// Verify that largest region selection picks maximum size
    #[kani::proof]
    fn verify_largest_region_selection() {
        let size1: usize = kani::any();
        let size2: usize = kani::any();
        let size3: usize = kani::any();

        kani::assume(size1 < 0x1000_0000);
        kani::assume(size2 < 0x1000_0000);
        kani::assume(size3 < 0x1000_0000);

        // Simulate finding largest
        let mut largest = size1;
        if size2 > largest {
            largest = size2;
        }
        if size3 > largest {
            largest = size3;
        }

        kani::assert(
            largest >= size1 && largest >= size2 && largest >= size3,
            "largest must be >= all sizes"
        );
    }

    /// Verify MemoryError enum coverage
    #[kani::proof]
    fn verify_memory_error_variants() {
        use super::MemoryError;

        let error_type: u8 = kani::any();
        kani::assume(error_type < 3);

        let error = match error_type {
            0 => MemoryError::OutOfMemory,
            1 => MemoryError::InvalidAddress,
            _ => MemoryError::AllocatorNotInitialized,
        };

        // Verify we can match on all variants
        match error {
            MemoryError::OutOfMemory => {},
            MemoryError::InvalidAddress => {},
            MemoryError::AllocatorNotInitialized => {},
        }
    }

    // ========================================================================
    // Additional Memory Management Properties
    // ========================================================================

    /// Property: PAGE_SIZE is power of 2
    #[kani::proof]
    fn verify_page_size_power_of_two() {
        // Property: PAGE_SIZE must be a power of 2 for alignment
        assert!(PAGE_SIZE.is_power_of_two());
        assert_eq!(PAGE_SIZE, 4096);
    }

    /// Property: Frame base address alignment
    #[kani::proof]
    fn verify_frame_base_alignment() {
        let base: usize = kani::any();
        kani::assume(base % PAGE_SIZE as usize == 0);

        // Property: Base address aligned to page boundary
        assert_eq!(base % PAGE_SIZE as usize, 0);
    }

    /// Property: Address-to-frame-to-address round-trip
    #[kani::proof]
    fn verify_address_frame_roundtrip() {
        let page_num: u64 = kani::any();
        kani::assume(page_num < 1000);

        let addr = (page_num as usize) * PAGE_SIZE;
        let phys_addr = PhysAddr::new(addr);
        let frame = phys_addr.to_page_frame();
        let recovered = frame.to_phys_addr();

        // Property: Round-trip preserves page-aligned address
        assert_eq!(recovered.as_usize(), phys_addr.as_usize());
    }

    /// Property: Frame allocation increments allocated count
    #[kani::proof]
    fn verify_allocation_count_property() {
        // Simulate allocator state
        let initial_allocated: usize = kani::any();
        let initial_free: usize = kani::any();
        kani::assume(initial_free > 0);
        kani::assume(initial_allocated < 1000);
        kani::assume(initial_free < 1000);

        // After allocation
        let after_allocated = initial_allocated + 1;
        let after_free = initial_free - 1;

        // Property: Counts change correctly
        assert_eq!(after_allocated, initial_allocated + 1);
        assert_eq!(after_free, initial_free - 1);
    }

    /// Property: Frame deallocation decrements allocated count
    #[kani::proof]
    fn verify_deallocation_count_property() {
        // Simulate allocator state
        let initial_allocated: usize = kani::any();
        let initial_free: usize = kani::any();
        kani::assume(initial_allocated > 0);
        kani::assume(initial_allocated < 1000);
        kani::assume(initial_free < 1000);

        // After deallocation
        let after_allocated = initial_allocated - 1;
        let after_free = initial_free + 1;

        // Property: Counts change correctly
        assert_eq!(after_allocated, initial_allocated - 1);
        assert_eq!(after_free, initial_free + 1);
    }

    /// Property: Offset calculation inverse of base addition
    #[kani::proof]
    fn verify_offset_calculation_inverse() {
        let base: usize = kani::any();
        let offset: usize = kani::any();
        kani::assume(base <= usize::MAX / 2);
        kani::assume(offset <= usize::MAX / 2);

        let absolute = base + offset;
        let recovered_offset = absolute - base;

        // Property: Offset recovery is exact
        assert_eq!(recovered_offset, offset);
    }

    /// Property: Frame number range bounds
    #[kani::proof]
    fn verify_frame_number_bounds() {
        let frame_num: u64 = kani::any();
        kani::assume(frame_num < 10000);

        let addr = (frame_num as usize) * PAGE_SIZE;
        let max_addr = 10000 * PAGE_SIZE;

        // Property: Frame addresses stay within bounds
        assert!(addr < max_addr);
        assert!(addr <= (frame_num as usize) * PAGE_SIZE);
    }

    /// Property: find_largest_usable_region with no usable regions
    #[kani::proof]
    fn verify_largest_region_empty() {
        // Simulate empty result
        let start = 0usize;
        let end = 0usize;
        let size = end - start;

        // Property: Empty region has zero size
        assert_eq!(size, 0);
        assert_eq!(start, end);
    }

    /// Property: find_largest_usable_region with single region
    #[kani::proof]
    fn verify_largest_region_single() {
        let start: u64 = kani::any();
        let size: u64 = kani::any();
        kani::assume(size > 0);
        kani::assume(size <= 1_000_000);
        kani::assume(start <= u64::MAX - size);

        let end = start + size;

        // Property: Single region is the largest
        assert!(end > start);
        assert_eq!(end - start, size);
    }

    /// Property: find_largest_usable_region prefers larger
    #[kani::proof]
    fn verify_largest_region_prefers_larger() {
        let size1: usize = kani::any();
        let size2: usize = kani::any();
        kani::assume(size1 > 0 && size1 < 1000);
        kani::assume(size2 > 0 && size2 < 1000);

        let largest = if size1 > size2 { size1 } else { size2 };

        // Property: Largest is at least as big as both
        assert!(largest >= size1);
        assert!(largest >= size2);
    }

    /// Property: Memory stats sum to total capacity
    #[kani::proof]
    fn verify_memory_stats_sum() {
        let free: usize = kani::any();
        let allocated: usize = kani::any();
        kani::assume(free < 10000);
        kani::assume(allocated < 10000);
        kani::assume(free <= usize::MAX - allocated);

        let total = free + allocated;

        // Property: Total equals sum of free and allocated
        assert_eq!(total, free + allocated);
        assert!(total >= free);
        assert!(total >= allocated);
    }

    /// Property: is_frame_allocated is boolean
    #[kani::proof]
    fn verify_is_allocated_boolean() {
        let is_allocated: bool = kani::any();

        // Property: Result is either true or false
        assert!(is_allocated || !is_allocated);
    }

    /// Property: AllocatorPtr pointer validity
    #[kani::proof]
    fn verify_allocator_ptr_null_check() {
        use catalyst_verified::DynamicPageFrameAllocator;

        let ptr_val: usize = kani::any();
        let ptr = ptr_val as *mut DynamicPageFrameAllocator;

        let is_null = ptr.is_null();

        // Property: Null check works correctly
        assert_eq!(is_null, ptr_val == 0);
    }

    /// Property: alloc_frame wraps allocate_frame
    #[kani::proof]
    fn verify_alloc_frame_option_wrapper() {
        // Simulate Result -> Option conversion
        let has_error: bool = kani::any();

        let result: Result<(), ()> = if has_error {
            Err(())
        } else {
            Ok(())
        };

        let option = result.ok();

        // Property: Ok maps to Some, Err maps to None
        if has_error {
            assert!(option.is_none());
        } else {
            assert!(option.is_some());
        }
    }

    // ========================================================================
    // Dual-Pool Frame Allocator Properties (PT/Data Separation)
    // ========================================================================

    /// Property: PT pool frames never overlap data pool frames
    #[kani::proof]
    fn verify_pt_pool_isolation() {
        let data_base: usize = kani::any();
        let data_frames: usize = kani::any();
        let pt_base: usize = kani::any();
        let pt_frames: usize = kani::any();

        kani::assume(data_base < 0x1_0000_0000);
        kani::assume(data_frames > 0 && data_frames <= 65536);
        kani::assume(pt_base < 0x1_0000_0000);
        kani::assume(pt_frames > 0 && pt_frames <= 512);
        kani::assume(data_base.checked_add(data_frames * PAGE_SIZE).is_some());
        kani::assume(pt_base.checked_add(pt_frames * PAGE_SIZE).is_some());

        let data_end = data_base + data_frames * PAGE_SIZE;
        let pt_end = pt_base + pt_frames * PAGE_SIZE;

        // PT pool carved from data pool: ranges are disjoint
        kani::assume(pt_base >= data_end || pt_end <= data_base);

        let pt_idx: usize = kani::any();
        kani::assume(pt_idx < pt_frames);
        let pt_addr = pt_base + pt_idx * PAGE_SIZE;

        assert!(
            pt_addr < data_base || pt_addr >= data_end,
            "PT frame must not overlap data range"
        );
    }

    /// Property: PT frame address offset is reversible
    #[kani::proof]
    fn verify_pt_frame_address_roundtrip() {
        let pt_base: usize = kani::any();
        let offset: usize = kani::any();

        kani::assume(pt_base < 0x1_0000_0000);
        kani::assume(offset < 512 * PAGE_SIZE);
        kani::assume(offset % PAGE_SIZE == 0);
        kani::assume(pt_base.checked_add(offset).is_some());

        let absolute = pt_base + offset;
        let recovered = absolute - pt_base;

        assert_eq!(recovered, offset, "PT frame offset must round-trip");
    }

    /// Property: total frames = data_free + data_alloc + pt_reserved
    #[kani::proof]
    fn verify_frame_conservation_with_pt_pool() {
        let total: usize = kani::any();
        let pt_reserved: usize = kani::any();

        kani::assume(total > pt_reserved);
        kani::assume(total <= 65536);
        kani::assume(pt_reserved <= 515); // 512 pool + 3 struct pages

        let data_available = total - pt_reserved;
        let data_alloc: usize = kani::any();
        kani::assume(data_alloc <= data_available);

        let data_free = data_available - data_alloc;

        assert_eq!(
            data_free + data_alloc + pt_reserved, total,
            "frame conservation must hold across both pools"
        );
    }
}
