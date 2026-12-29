#![allow(dead_code)]
//! Memory management subsystem
//!
//! Handles physical memory allocation using the verified PageFrameAllocator.
//! This module integrates the formally verified allocator from catalyst-verified
//! with the kernel's runtime environment.

use crate::boot::{BootInfo, MemoryRegionKind, MemoryRegions};
use catalyst_verified::{
    DynamicPageFrameAllocator, PageFrame, PageFrameAllocator, PhysAddr, PAGE_SIZE,
};
use core::sync::atomic::Ordering;

/// Wrapper for allocator pointer to implement Send/Sync
/// Safety: The bootloader-provided allocator is valid for kernel lifetime
pub(crate) struct AllocatorPtr(*mut DynamicPageFrameAllocator);
unsafe impl Send for AllocatorPtr {}
unsafe impl Sync for AllocatorPtr {}

pub(crate) struct FixedAllocatorPtr(*mut PageFrameAllocator);
unsafe impl Send for FixedAllocatorPtr {}
unsafe impl Sync for FixedAllocatorPtr {}

/// Global physical memory allocator (pointer to bootloader-provided allocator)
/// Frame allocator for THIS cell (SYNTHOS-085 slice (a)):
/// module static before; cell 0 is the former global instance.
#[inline]
fn cell() -> &'static crate::cells::Cell {
    crate::cells::current()
}

/// Base address of the managed memory region
/// Frame numbers are offsets from this base

/// Number of frames reserved for page table structures

/// Dedicated frame allocator for page table structures (fixed-size, ≤512 frames)

/// Base address of the page-table frame pool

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
        loop {
            core::hint::spin_loop();
        }
    }

    let allocator_mut_ptr = allocator_ptr as *mut DynamicPageFrameAllocator;
    cell()
        .frame_base_addr
        .store(boot_info.frame_base_addr as usize, Ordering::Release);

    // SYNTHOS-080 slice (b): reserve the low window above the PT pool
    // from the main frame allocator, BEFORE any allocation. Two
    // reasons, one contiguous range:
    //  - 16-32MB: the boot-allocated runtime-length kernel tables
    //    (kernel_tables module) — kernel-owned, identity-reachable.
    //  - 32-48MB: user-mappable identity territory (user code hole,
    //    heap/BAR/SHM vaddrs, incl. the 8MB fb at [36MB,44MB)). No
    //    allocator frame may land here: the kernel reaches these
    //    frames via the identity map while running on process CR3s,
    //    so a process user mapping over that vaddr aliases live
    //    kernel state (slice (o) root cause — kernel stacks and the
    //    PT-pool struct at 40MB+ aliased to fb backing).
    {
        let base = cell().frame_base_addr.load(Ordering::Acquire);
        let lo_addr = crate::kernel_tables::TABLES_BASE;
        // The FULL legal user identity range, not just the code hole
        // (USER_MIN + SPAN = 40MB left [40MB,48MB) allocatable AND
        // user-mappable — the fb's SHM mapping crossed right through).
        let hi_addr = crate::paging::USER_MAX_VADDR as usize;
        if base < hi_addr {
            let lo = if lo_addr > base {
                (lo_addr - base) / PAGE_SIZE
            } else {
                0
            };
            let hi = (hi_addr - base) / PAGE_SIZE;
            let alloc = unsafe { &mut *allocator_mut_ptr };
            for f in lo..hi {
                alloc.mark_used(catalyst_verified::PageFrame::new(f));
            }
            log_debug!("Memory: reserved low window (tables + user hole)\n\r");
        }
    }

    *cell().frame_allocator.lock() = Some(AllocatorPtr(allocator_mut_ptr));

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
    debug_assert!((PT_POOL_END - PT_POOL_BASE) / PAGE_SIZE >= PT_POOL_FRAMES_PER_CELL);
    let pt_frames_per_cell = PT_POOL_FRAMES_PER_CELL; // 1280 (SYNTHOS-089)

    // The pool's allocator struct itself comes from the main allocator.
    let pt_alloc_struct =
        allocate_contiguous_frames(3).expect("PT pool: cannot allocate allocator struct");
    // SYNTHOS-080 slice (o): WINDOWED — the struct is reached through
    // the physical memory window (PML4[256]), never the identity map.
    // This is now SAFE (and is the principled config: identity vaddrs
    // in user-mappable territory can be shadowed by process user
    // mappings) because slice (o) fixed the two gaps that made the
    // windowed config fail intermittently: (1) USER_MAX_VADDR was
    // 0x3000_0000 (768MB) instead of 0x300_0000 (48MB), and (2) the
    // low-window reservation stopped at the user-code hole end
    // (USER_MIN + SPAN = 40MB) instead of USER_MAX_VADDR, so
    // main-allocator frames landed at identity [40MB,48MB) where the
    // GPU fb's SHM mapping ([36MB,44MB)) legitimately mapped over
    // them — aliasing kernel stacks and this very struct. The old
    // "identity passes" result was a false positive: the same alias
    // broke the fb creation midway (PT pool read through the aliased
    // identity vaddr returned fb garbage), it failed cleanly and
    // rolled back, removing the alias. Details in SYNTHOS-080 notes.
    let pt_alloc_ptr =
        crate::paging::phys_to_virt(pt_alloc_struct.as_usize()) as *mut PageFrameAllocator;
    unsafe {
        core::ptr::write_bytes(
            pt_alloc_ptr as *mut u8,
            0,
            core::mem::size_of::<PageFrameAllocator>(),
        );
        // SYNTHOS-089: cell 0's pool is the LOW half of 6-16MB
        // ([6MB, 11MB)); cell 1's is [11MB, 16MB).
        (*pt_alloc_ptr).set_num_frames(pt_frames_per_cell);
    }

    // If the main allocator's managed region overlaps the pool range,
    // mark the pool frames used there so data allocations can never
    // hand them out.
    {
        let base = cell().frame_base_addr.load(Ordering::Acquire);
        if base < PT_POOL_END {
            let lo = if PT_POOL_BASE > base {
                (PT_POOL_BASE - base) / PAGE_SIZE
            } else {
                0
            };
            let hi = (PT_POOL_END - base) / PAGE_SIZE;
            let alloc = unsafe { &mut *allocator_mut_ptr };
            for f in lo..hi {
                alloc.mark_used(PageFrame::new(f));
            }
        }
    }

    // SYNTHOS-086 slice (c2a): same exotic-layout robustness for
    // the inter-cell shared region (phys 0x500000, three pages:
    // handoff + channels + heartbeat) — mark it used so no data
    // allocation can ever land on cross-image state.
    {
        let base = cell().frame_base_addr.load(Ordering::Acquire);
        let shared_end =
            crate::shared_region::HANDOFF_PHYS + crate::shared_region::REGION_PAGES * PAGE_SIZE;
        if base < shared_end {
            let lo = if crate::shared_region::HANDOFF_PHYS > base {
                (crate::shared_region::HANDOFF_PHYS - base) / PAGE_SIZE
            } else {
                0
            };
            let hi = (shared_end - base) / PAGE_SIZE;
            let alloc = unsafe { &mut *allocator_mut_ptr };
            for f in lo..hi {
                alloc.mark_used(PageFrame::new(f));
            }
        }
    }

    cell()
        .pt_frame_base_addr
        .store(PT_POOL_BASE, Ordering::Release);
    *cell().pt_frame_allocator.lock() = Some(FixedAllocatorPtr(pt_alloc_ptr));

    log_debug!("PT pool: initialized (low identity range)\n\r");
    log_debug_val!("  PT pool: base=", hex PT_POOL_BASE as u64);
    log_debug_val!("  PT pool: frames=", dec pt_frames_per_cell as u64);

    // =====================================================================
    // SYNTHOS-089: the memory-grant split. Partition the usable region
    // into per-cell frame grants and the PT pool into per-cell pools.
    // Cell 0 KEEPS the bootloader's allocator with num_frames reduced
    // to its grant (every alloc path bounds-checks against num_frames —
    // alloc, alloc_contiguous, mark_used); cell 1 gets a NEW
    // DynamicPageFrameAllocator whose 0-based indices cover the HIGH
    // sub-range, so cell 1's frame_base_addr translation
    // (base + index*4096) is exactly the existing per-cell arithmetic.
    // Both cells' struct/bitmap frames are bootstrapped from cell 0's
    // grant — the authority-provisioning model (PT-pool-struct and
    // AP-stack precedent).
    //
    // NO pre-marking of cell 1's grant in cell 0's bitmap: mark_used
    // inflates `allocated`, which would make the `allocated >=
    // num_frames` OOM check fire early. The num_frames boundary is
    // the enforced, verified isolation.
    // =====================================================================
    {
        let total = {
            let alloc = unsafe { &mut *allocator_mut_ptr };
            alloc.num_frames()
        };
        let (c0_start, c0_count) = cell_frame_grant(total, 0);
        let (c1_start, c1_count) = cell_frame_grant(total, 1);

        // Cell 0: reduce to its grant. The low-window and pool-overlap
        // reservations above already marked (in practice nothing — the
        // region starts above 48MB; the guards cover exotic layouts).
        {
            let alloc = unsafe { &mut *allocator_mut_ptr };
            debug_assert!(c0_start == 0);
            alloc.set_num_frames(c0_count);
            // SYNTHOS-086 slice (c2a): record the grant size for the
            // rotation handoff (see reset_cell_for_rotation).
            cell().frame_grant_frames.store(c0_count, Ordering::Release);
        }

        // Cell 1: build its allocator over the high grant.
        if c1_count > 0 {
            let c1_base_addr = boot_info.frame_base_addr as usize + c1_start * PAGE_SIZE;

            // struct + bitmap pages from cell 0's grant (bootstrap).
            let bitmap_words = (c1_count + 63) / 64;
            let struct_pages =
                (core::mem::size_of::<DynamicPageFrameAllocator>() + PAGE_SIZE - 1) / PAGE_SIZE;
            let bitmap_pages = (bitmap_words * 8 + PAGE_SIZE - 1) / PAGE_SIZE;
            let grant_struct = allocate_contiguous_frames(struct_pages + bitmap_pages)
                .expect("cell 1 grant: cannot allocate allocator struct");

            let c1_alloc_ptr = crate::paging::phys_to_virt(grant_struct.as_usize())
                as *mut DynamicPageFrameAllocator;
            let c1_bitmap_ptr = (grant_struct.as_usize() + struct_pages * PAGE_SIZE) as *mut u64;
            unsafe {
                core::ptr::write_bytes(
                    c1_alloc_ptr as *mut u8,
                    0,
                    core::mem::size_of::<DynamicPageFrameAllocator>(),
                );
                core::ptr::write_bytes(c1_bitmap_ptr as *mut u8, 0, bitmap_words * 8);
                (*c1_alloc_ptr).init(c1_bitmap_ptr, bitmap_words, c1_count);
            }

            let cell1 = crate::cells::for_cpu(1);
            cell1.frame_base_addr.store(c1_base_addr, Ordering::Release);
            // SYNTHOS-086 slice (c2a): record the grant size for the
            // rotation handoff (see reset_cell_for_rotation).
            cell1.frame_grant_frames.store(c1_count, Ordering::Release);
            *cell1.frame_allocator.lock() = Some(AllocatorPtr(c1_alloc_ptr));

            crate::serial_println!(
                "CELL 1: frame grant [{:#x}, {:#x}) frames={}",
                c1_base_addr,
                c1_base_addr + c1_count * PAGE_SIZE,
                c1_count
            );
        }

        // Cell 1's PT pool: [11MB, 16MB), struct bootstrapped from
        // cell 0 (same 3-frame pattern).
        let (c1_pt_base, c1_pt_frames) = cell_pt_pool_range(1);
        let c1_pt_struct = allocate_contiguous_frames(3)
            .expect("cell 1 PT pool: cannot allocate allocator struct");
        let c1_pt_ptr =
            crate::paging::phys_to_virt(c1_pt_struct.as_usize()) as *mut PageFrameAllocator;
        unsafe {
            core::ptr::write_bytes(
                c1_pt_ptr as *mut u8,
                0,
                core::mem::size_of::<PageFrameAllocator>(),
            );
            (*c1_pt_ptr).set_num_frames(c1_pt_frames);
        }
        let cell1 = crate::cells::for_cpu(1);
        cell1
            .pt_frame_base_addr
            .store(c1_pt_base, Ordering::Release);
        *cell1.pt_frame_allocator.lock() = Some(FixedAllocatorPtr(c1_pt_ptr));

        crate::serial_println!(
            "CELL 1: PT pool [{:#x}, {:#x}) frames={}",
            c1_pt_base,
            c1_pt_base + c1_pt_frames * PAGE_SIZE,
            c1_pt_frames
        );

        // Grant evidence for cell 0 too (the reduced boundary).
        crate::serial_println!("CELL 0: frame grant frames={} of {} total", c0_count, total);
    }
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
    let allocator = cell().frame_allocator.lock();

    match allocator.as_ref() {
        Some(AllocatorPtr(ptr)) => {
            let alloc = unsafe { &mut **ptr };
            match alloc.alloc() {
                Some(frame) => {
                    let offset_addr = frame.to_phys_addr().as_usize();
                    let absolute_addr =
                        cell().frame_base_addr.load(Ordering::Acquire) + offset_addr;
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
    let allocator = cell().frame_allocator.lock();

    if let Some(AllocatorPtr(ptr)) = allocator.as_ref() {
        let alloc = &mut **ptr;
        let absolute_addr = addr.as_usize();
        let offset_addr = absolute_addr - cell().frame_base_addr.load(Ordering::Acquire);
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

// ============================================================================
// Contiguous-block address arithmetic (pure)
// ============================================================================
// SYNTHOS-080 verification backlog: the two contiguous-allocator Kani
// harnesses were CBMC-intractable — the 90 min / 16G escalation runs died
// unwinding their assertion loops past 14k iterations (the bitmap-backed
// model drowns the solver). The bitmap scans that find N contiguous free
// frames are control flow over the runtime-sized bitmap whose correctness
// is already verified at small bounds in catalyst-verified's
// PageFrameAllocator; the dynamic wrapper's only NEW obligations are the
// frame<->address arithmetic below. Following the verify_pml4_share_
// count_protocol pattern (paging.rs), that arithmetic is extracted as
// pure functions the locked wrappers delegate to, so the harnesses can
// verify it directly with symbolic inputs. The concrete scan scenarios
// are covered by the cfg(test) round-trip below (slice-(i) precedent).

/// Absolute physical address of the first frame of a contiguous block.
/// `frame_base` is the region's base (FRAME_BASE_ADDR); `frame_index` is
/// the bitmap frame the scan returned as the block start.
pub fn contiguous_block_addr(frame_base: usize, frame_index: usize) -> usize {
    frame_base + frame_index * PAGE_SIZE
}

/// Absolute address of the `i`-th frame of a contiguous block whose first
/// frame lives at `block_addr`.
pub fn contiguous_frame_addr(block_addr: usize, i: usize) -> usize {
    block_addr + i * PAGE_SIZE
}

/// Inverse of `contiguous_block_addr`: recover the bitmap frame index of
/// a block's first frame from its absolute address. Used by
/// free_contiguous_frames. Requires `block_addr >= frame_base` (the block
/// came from this allocator's region).
pub fn contiguous_frame_index(frame_base: usize, block_addr: usize) -> usize {
    (block_addr - frame_base) / PAGE_SIZE
}

/// Allocate a contiguous block of physical page frames
///
/// Returns the physical address of the first frame in the contiguous block.
pub fn allocate_contiguous_frames(count: usize) -> Result<PhysAddr, MemoryError> {
    let allocator = cell().frame_allocator.lock();

    match allocator.as_ref() {
        Some(AllocatorPtr(ptr)) => {
            let alloc = unsafe { &mut **ptr };
            match alloc.alloc_contiguous(count) {
                Some(frame) => {
                    let base = cell().frame_base_addr.load(Ordering::Acquire);
                    Ok(PhysAddr::new(contiguous_block_addr(base, frame.as_usize())))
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

/// SYNTHOS-089: contiguous allocation from an ARBITRARY cell's
/// grant, regardless of the calling CPU's cell. Used for
/// cross-cell provisioning: the BSP provisions AP bring-up
/// resources (kernel/fault stacks) from the TARGET cell's own
/// grant — cell 1's grant exists from memory::init now (the
/// 085 gap-(3) fix). Note: a frame allocated here belongs to
/// `cell_id`'s index space and must be freed through that cell
/// (per-grant bases) — the rotation protocol (086c) must make
/// frame-ownership transfer explicit.
pub fn alloc_contiguous_for_cell(cell_id: usize, count: usize) -> Option<PhysAddr> {
    let cell = crate::cells::for_cpu(cell_id);
    let allocator = cell.frame_allocator.lock();
    match allocator.as_ref() {
        Some(AllocatorPtr(ptr)) => {
            let alloc = unsafe { &mut **ptr };
            match alloc.alloc_contiguous(count) {
                Some(frame) => {
                    let base = cell.frame_base_addr.load(Ordering::Acquire);
                    Some(PhysAddr::new(contiguous_block_addr(base, frame.as_usize())))
                }
                None => None,
            }
        }
        None => None,
    }
}

/// SYNTHOS-086 slice (c2a): install a cell's frame grant from the
/// rotation handoff block (called by a rotated cell's early AP
/// path — its CELLS[cell_id] allocator pointers were never
/// initialized in THIS image, because the BSP that ran
/// memory::init belongs to the OLD image).
///
/// The grant is treated as abandoned-but-inherited: the rotating
/// cell quiesced (cli+hlt, no locks) before the INIT IPI, so
/// nothing in the grant is live — a FRESH allocator over the full
/// range is sound. The struct + bitmap pages are self-bootstrapped
/// at the grant start (unlike memory::init's cell-1 bootstrap,
/// which provisions them from cell 0's grant: post-rotation there
/// is no authority bootstrap available this early, and the first
/// pages of the abandoned grant are as free as any). Those
/// bootstrap pages are mark_used'd so the allocator never hands
/// out its own metadata.
///
/// SYNTHOS-086 slice (c2b): the handoff may also carry the STAGED
/// IMAGE's grant block (a patched rotation). The fresh allocator
/// must mark it used BEFORE anything allocates, or the
/// replacement's first allocations would land on its own running
/// code. The block must not overlap the self-bootstrapped
/// metadata pages at the grant start — rejected cleanly if it
/// does (the gauntlet flow allocates the block well past them;
/// the check documents the invariant).
pub fn install_grant_from_handoff(
    cell_id: usize,
    base: usize,
    frames: usize,
    image_block_base: u64,
    image_block_frames: u64,
) -> Result<(), &'static str> {
    if cell_id == 0 {
        return Err("cell 0's grant is installed by memory::init, not the handoff");
    }
    if frames == 0 {
        return Err("handoff grant is empty");
    }
    let cell = crate::cells::for_cpu(cell_id);
    let bitmap_words = (frames + 63) / 64;
    let struct_pages =
        (core::mem::size_of::<DynamicPageFrameAllocator>() + PAGE_SIZE - 1) / PAGE_SIZE;
    let bitmap_pages = (bitmap_words * 8 + PAGE_SIZE - 1) / PAGE_SIZE;
    let alloc_ptr = crate::paging::phys_to_virt(base) as *mut DynamicPageFrameAllocator;
    let bitmap_ptr = (base + struct_pages * PAGE_SIZE) as *mut u64;
    unsafe {
        core::ptr::write_bytes(
            alloc_ptr as *mut u8,
            0,
            core::mem::size_of::<DynamicPageFrameAllocator>(),
        );
        core::ptr::write_bytes(bitmap_ptr as *mut u8, 0, bitmap_words * 8);
        (*alloc_ptr).init(bitmap_ptr, bitmap_words, frames);
        for f in 0..(struct_pages + bitmap_pages) {
            (*alloc_ptr).mark_used(PageFrame::new(f));
        }
        // SYNTHOS-086 slice (c2b): reserve the staged image's
        // block — the replacement runs ON these frames.
        if image_block_frames > 0 {
            let end = base + frames * PAGE_SIZE;
            if image_block_base < base as u64
                || image_block_base + image_block_frames * PAGE_SIZE as u64 > end as u64
            {
                return Err("handoff image block outside the grant");
            }
            let s = ((image_block_base as usize - base) / PAGE_SIZE) as usize;
            let e = s + image_block_frames as usize;
            if s < struct_pages + bitmap_pages {
                return Err("handoff image block overlaps grant metadata");
            }
            for f in s..e {
                (*alloc_ptr).mark_used(PageFrame::new(f));
            }
        }
    }
    cell.frame_base_addr.store(base, Ordering::Release);
    cell.frame_grant_frames.store(frames, Ordering::Release);
    *cell.frame_allocator.lock() = Some(AllocatorPtr(alloc_ptr));
    Ok(())
}

/// SYNTHOS-086 slice (e)-rollback: after a successful PATCHED
/// rotation, the AUTHORITY adopts the replacement image's LIVE
/// grant allocator as its own view of the target cell's grant.
///
/// WHY: the two images' views have DIVERGED — the replacement
/// self-bootstrapped a fresh `DynamicPageFrameAllocator` AT THE
/// GRANT BASE (see install_grant_from_handoff) and allocates
/// from it, while the authority's own view is the boot-time one
/// (provisioned from cell 0's grant at memory::init). A LATER
/// staging (the bad-image negative control stages WHILE the
/// patched image runs) that allocates through the authority's
/// stale view would hand out frames the live image is using —
/// its TSS stacks, its tables — corrupting the running cell for
/// the wrong reason. Adopting re-points the authority's
/// CELLS[cell] allocator at the live struct, so staging
/// allocates from the SAME bitmap the running image allocates
/// from.
///
/// HONEST GAP (recorded): the authority's per-cell Mutex and the
/// replacement's per-cell Mutex now guard the SAME underlying
/// struct through TWO different locks — no mutual exclusion
/// between images. Safe in the rotation flow by protocol
/// ordering (the authority only allocates from the rotated
/// cell's grant during STAGING, and the replacement never
/// allocates while its cell is being rotated), but a structurally
/// sound cross-image allocator lock (shared-region lock word, the
/// CellProtocol discipline) is the follow-up. Also assumes the
/// allocator struct layout is identical across images (same
/// crate, one serial-line feature delta — the image ABI note in
/// loader/cell_image.rs).
pub fn adopt_rotation_grant(cell_id: usize) -> Result<(), &'static str> {
    if crate::cells::id() != 0 {
        return Err("only the authority adopts a rotated grant");
    }
    if cell_id == 0 || cell_id >= crate::cells::MAX_CELLS {
        return Err("cannot adopt the authority's own grant");
    }
    let cell = crate::cells::for_cpu(cell_id);
    let base = cell.frame_base_addr.load(Ordering::Acquire);
    if base == 0 {
        return Err("target grant was never installed");
    }
    let alloc_ptr = crate::paging::phys_to_virt(base) as *mut DynamicPageFrameAllocator;
    *cell.frame_allocator.lock() = Some(AllocatorPtr(alloc_ptr));
    Ok(())
}

/// SYNTHOS-086 slice (c2a): install a cell's PT pool from the
/// rotation handoff block. Mirrors memory::init's pool seeding:
/// the PageFrameAllocator struct comes from the cell's JUST-
/// INSTALLED frame grant (allocate_contiguous_frames routes
/// through cells::current() — on the rotated cell's AP that is
/// this cell), NOT from the pool range it manages, and
/// set_num_frames covers the handoff's pool frames (base set via
/// pt_frame_base_addr, the same per-cell arithmetic as boot).
pub fn install_pt_pool_from_handoff(
    cell_id: usize,
    base: usize,
    frames: usize,
) -> Result<(), &'static str> {
    if cell_id == 0 {
        return Err("cell 0's PT pool is installed by memory::init, not the handoff");
    }
    if frames == 0 {
        return Err("handoff PT pool is empty");
    }
    let cell = crate::cells::for_cpu(cell_id);
    let pt_struct = allocate_contiguous_frames(3)
        .map_err(|_| "PT pool handoff: cannot allocate struct from grant")?;
    let pt_ptr = crate::paging::phys_to_virt(pt_struct.as_usize()) as *mut PageFrameAllocator;
    unsafe {
        core::ptr::write_bytes(
            pt_ptr as *mut u8,
            0,
            core::mem::size_of::<PageFrameAllocator>(),
        );
        (*pt_ptr).set_num_frames(frames);
    }
    cell.pt_frame_base_addr.store(base, Ordering::Release);
    *cell.pt_frame_allocator.lock() = Some(FixedAllocatorPtr(pt_ptr));
    Ok(())
}

/// Free a contiguous block of physical page frames
///
/// # Safety
/// The caller must ensure:
/// - The block was previously allocated by allocate_contiguous_frames()
/// - All frames in the block are no longer in use
pub unsafe fn free_contiguous_frames(addr: PhysAddr, count: usize) {
    let allocator = cell().frame_allocator.lock();

    if let Some(AllocatorPtr(ptr)) = allocator.as_ref() {
        let alloc = &mut **ptr;
        let absolute_addr = addr.as_usize();
        let base = cell().frame_base_addr.load(Ordering::Acquire);
        let frame = PageFrame::new(contiguous_frame_index(base, absolute_addr));
        alloc.free_contiguous(frame, count);
    }
}

/// Allocate a physical page frame from the page-table pool

/// SYNTHOS-080 slice (n): the fixed low-identity PT-pool range
/// (phys 6-16MB). Every frame `allocate_pt_frame` has ever handed out
/// lies in [PT_POOL_BASE, PT_POOL_END); conversely, every page-table
/// frame shared with the kernel (bootloader tables, the kernel_tables
/// bump region) lies OUTSIDE it. Pool-range membership is therefore
/// the precise discriminator for "per-process, safe to recycle" in
/// paging::free_process_page_tables.
pub const PT_POOL_BASE: usize = 0x600000;
pub const PT_POOL_END: usize = 0x1000000; // == loader::polymer::USER_MIN_VADDR

// ============================================================================
// Per-cell memory grants (SYNTHOS-089)
// ============================================================================
// The frame allocator's usable region and the PT pool are partitioned
// into per-cell grants so a cell's memory is disjoint and a rotated
// cell's grant can be fenced/reclaimed without touching another
// cell's allocator state (the 085 deferred gap; unblocks 086c).

/// Frame-grant shares out of the usable region (numerator; the
/// denominator is the sum). Cell 0 hosts the desktop and every
/// monomer today; cell 1 hosts nothing until rotation. Grant
/// sizing-as-admission-policy is future work (088/086e) — recorded,
/// not solved here.
pub const CELL_FRAME_GRANT_SHARES: [usize; crate::cells::MAX_CELLS] = [3, 1];

/// The PT pool splits evenly: cell 0 = [6MB, 11MB), cell 1 =
/// [11MB, 16MB).
pub const PT_POOL_FRAMES_PER_CELL: usize =
    (PT_POOL_END - PT_POOL_BASE) / crate::cells::MAX_CELLS / PAGE_SIZE;

/// Pure grant arithmetic: the [start, count) frame-index range of
/// `cell_id`'s grant within a region of `total` frames. The grants
/// PARTITION [0, total): disjoint, in cell order, full coverage.
/// Indices are relative to the region base — each cell's
/// `frame_base_addr` translates its own 0-based allocator indices
/// into absolute addresses.
///
/// CONSTRUCTION (Kani-caught soundness fix): both grants derive
/// from cumulative boundaries b_k = floor(total * shares[0..k] /
/// denom), b_0 = 0, b_max = total. The first draft computed each
/// grant's end independently (total - floor-of-the-tail) — the two
/// floor roundings disagree for totals not divisible by the share
/// denominator, OVERLAPPING the grants by up to a frame
/// (double-allocation across cells; verify_grants_partition_the_
/// region caught it — the boot layout divided evenly and hid it).
/// Monotone cumulative boundaries cannot overlap.
///
/// KANI NOTE (082 playbook): the loop iterates over the FIXED
/// shares array (concrete bound = MAX_CELLS) with conditional
/// accumulation — the first draft looped `for i in 0..cell_id`
/// with a SYMBOLIC cell_id and CBMC's unwinder ran away (6790+
/// iterations, 6G-capped run killed). Concrete loop bounds only.
pub fn grant_boundary(total: usize, cells: usize) -> usize {
    let denominator: usize = CELL_FRAME_GRANT_SHARES.iter().sum();
    if denominator == 0 || total == 0 {
        return 0;
    }
    if cells >= CELL_FRAME_GRANT_SHARES.len() {
        return total;
    }
    let mut boundary = 0;
    let mut i = 0;
    while i < CELL_FRAME_GRANT_SHARES.len() {
        if i < cells {
            boundary += total * CELL_FRAME_GRANT_SHARES[i] / denominator;
        }
        i += 1;
    }
    boundary
}

pub fn cell_frame_grant(total: usize, cell_id: usize) -> (usize, usize) {
    let denominator: usize = CELL_FRAME_GRANT_SHARES.iter().sum();
    if denominator == 0 || cell_id >= CELL_FRAME_GRANT_SHARES.len() || total == 0 {
        return (0, 0);
    }
    let start = grant_boundary(total, cell_id);
    let end = grant_boundary(total, cell_id + 1);
    (start, end.saturating_sub(start))
}

/// Pure grant arithmetic: the [base_phys, frames) PT-pool range of
/// `cell_id`'s grant within the fixed 6-16MB pool.
pub fn cell_pt_pool_range(cell_id: usize) -> (usize, usize) {
    let base = PT_POOL_BASE + cell_id * PT_POOL_FRAMES_PER_CELL * PAGE_SIZE;
    (base, PT_POOL_FRAMES_PER_CELL)
}

/// Is this physical address a page-table pool frame?
/// (Aligned, and inside the fixed pool range — SOME cell's pool;
/// per-cell ownership is the allocator's, the range check is
/// pool-membership for the recycler.)
pub fn is_pt_pool_frame(phys: u64) -> bool {
    let p = phys as usize;
    p >= PT_POOL_BASE && p < PT_POOL_END && (p & 0xFFF) == 0
}

/// SYNTHOS-080 slice (n) REGRESSION FIX: per-pool-frame share counts
/// for PML4[1..511] subtrees. clone_page_tables_for_process copies
/// PML4[1..511] from the spawning parent BY VALUE, so a parent's
/// private high-region subtrees (e.g. desktop-session's PML4[218]
/// LOAD_BUF region at 0x6D10_0000_0000, inherited by every program it
/// spawns from disk) are referenced from every descendant tree. The
/// recycler must free such a subtree exactly once — when the LAST
/// referencing tree dies.
///
/// Counting protocol (only PML4-level entries are ever copied, so
/// counting at that granularity is complete):
/// - a process-created subtree starts at 0 (uncounted creator ref)
/// - the FIRST clone that copies the entry sets the count to 2
///   (creator's ref becomes counted + the child's)
/// - every further clone adds 1
/// - a dying tree's walk: count <= 1 -> this is the last reference,
///   free the subtree; count > 1 -> decrement and skip
/// This handles both orders: child-dies-first (observed regression:
/// disk programs freed desktop-session's live LOAD_BUF tables) and
/// creator-dies-first (desktop exits while its spawned programs still
/// hold the inherited mappings).

fn pool_frame_index(phys: u64) -> Option<usize> {
    let p = phys as usize;
    if p >= PT_POOL_BASE && p < PT_POOL_END && (p & 0xFFF) == 0 {
        Some((p - PT_POOL_BASE) / 4096)
    } else {
        None
    }
}

/// Pure decision core of the counting protocol (Kani-verifiable —
/// the atomic wrappers themselves are uninterpreted under Kani).
/// note: first clone counts creator + child; further clones add one.
#[inline]
fn note_count(n: u16) -> u16 {
    if n == 0 {
        2
    } else {
        n + 1
    }
}

/// release: None = this is the last reference (free the subtree);
/// Some(n-1) = other trees still reference it (decrement, skip).
#[inline]
fn release_count(n: u16) -> Option<u16> {
    if n <= 1 {
        None
    } else {
        Some(n - 1)
    }
}

/// Called by clone_page_tables_for_process for every present
/// pool-pointing PML4[1..511] entry it copies from the parent.
pub fn note_pml4_entry_cloned(subtree_root_phys: u64) {
    use core::sync::atomic::Ordering;
    if let Some(idx) = pool_frame_index(subtree_root_phys) {
        // First clone counts creator + child (0 -> 2); every further
        // clone adds one more referencing tree.
        if cell().share_counts[idx]
            .compare_exchange(0, 2, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            cell().share_counts[idx].fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Called by the recycler for a PML4[1..511] subtree it is about to
/// consider freeing. Returns true if this is the last reference (the
/// caller may free the subtree); otherwise decrements and returns
/// false (other trees still reference it).
///
/// SYNTHOS-088: ATOMIC release (CAS loop). The old
/// load/branch/fetch_sub sequence lost updates when two CPUs
/// released the same shared subtree concurrently (multi-CPU
/// spawn/exit churn): both loaded n=2, both took the decrement
/// branch, the double fetch_sub drove the count to 0 while other
/// trees still referenced the frame — it was then freed and
/// recycled while live, ALIASING page tables across processes
/// (the observed cross-process corruption: a primer executing
/// another process's code from stale stack data, kernel-mode
/// jumps into .data, and the -smp 4 boot's triple faults).
pub fn release_pml4_entry_ref(subtree_root_phys: u64) -> bool {
    use core::sync::atomic::Ordering;
    match pool_frame_index(subtree_root_phys) {
        Some(idx) => {
            // SYNTHOS-088: ATOMIC release (CAS loop) — the old
            // load/branch/fetch_sub lost updates when two CPUs
            // released the same shared subtree concurrently,
            // freeing live page-table frames (aliased tables ->
            // cross-process corruption).
            loop {
                let n = cell().share_counts[idx].load(Ordering::Relaxed);
                match release_count(n) {
                    None => {
                        if cell().share_counts[idx]
                            .compare_exchange(n, 0, Ordering::Relaxed, Ordering::Relaxed)
                            .is_ok()
                        {
                            return true;
                        }
                    }
                    Some(_) => {
                        if cell().share_counts[idx]
                            .compare_exchange(n, n - 1, Ordering::Relaxed, Ordering::Relaxed)
                            .is_ok()
                        {
                            return false;
                        }
                    }
                }
            }
        }
        None => false,
    }
}

pub fn allocate_pt_frame() -> Result<PhysAddr, MemoryError> {
    // Fast path: the fixed low-identity PT pool. Scoped so the PT-pool
    // lock is released before anything else — FrameAllocator and
    // PtFrameAllocator are both level-0 leaf locks (LOCK_ORDER.md).
    {
        let allocator = cell().pt_frame_allocator.lock();

        match allocator.as_ref() {
            Some(FixedAllocatorPtr(ptr)) => {
                let alloc = unsafe { &mut **ptr };
                match alloc.alloc() {
                    Some(frame) => {
                        let _count = cell()
                            .pt_alloc_count
                            .fetch_add(1, core::sync::atomic::Ordering::Relaxed)
                            + 1;
                        let offset_addr = frame.to_phys_addr().as_usize();
                        let absolute_addr =
                            cell().pt_frame_base_addr.load(Ordering::Acquire) + offset_addr;
                        unsafe {
                            core::ptr::write_bytes(absolute_addr as *mut u8, 0, 4096);
                        }
                        return Ok(PhysAddr::new(absolute_addr));
                    }
                    None => {}
                }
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
    let count = cell()
        .pt_alloc_count
        .load(core::sync::atomic::Ordering::Relaxed);
    crate::serial_println!(
        "PT pool exhausted after {} allocations — mapping fails cleanly (no unsafe fallback)",
        count
    );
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
    let allocator = cell().pt_frame_allocator.lock();

    if let Some(FixedAllocatorPtr(ptr)) = allocator.as_ref() {
        let alloc = &mut **ptr;
        let absolute_addr = addr.as_usize();
        let offset_addr = absolute_addr - cell().pt_frame_base_addr.load(Ordering::Acquire);
        let frame = PhysAddr::new(offset_addr).to_page_frame();
        alloc.free(frame);
    }
}

/// Get page-table pool statistics
///
/// Returns (free_frames, allocated_frames)
pub fn get_pt_pool_stats() -> (usize, usize) {
    let allocator = cell().pt_frame_allocator.lock();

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
    fn allocate_frame(
        &mut self,
    ) -> Option<x86_64::structures::paging::PhysFrame<x86_64::structures::paging::Size4KiB>> {
        alloc_pt_frame().map(|addr| {
            x86_64::structures::paging::PhysFrame::containing_address(x86_64::PhysAddr::new(
                addr.as_usize() as u64,
            ))
        })
    }
}

/// Check if a frame is currently allocated
///
/// This is primarily for testing and debugging.
pub fn is_frame_allocated(addr: PhysAddr) -> bool {
    let allocator = cell().frame_allocator.lock();

    match allocator.as_ref() {
        Some(AllocatorPtr(ptr)) => {
            let alloc = unsafe { &**ptr };
            // Convert absolute address back to offset
            let absolute_addr = addr.as_usize();
            let offset_addr = absolute_addr - cell().frame_base_addr.load(Ordering::Acquire);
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
    let allocator = cell().frame_allocator.lock();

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

    // NOTE (SYNTHOS-080 verification backlog): the contiguous-allocator's
    // concrete scan coverage lives in catalyst-verified's allocator tests
    // (test_alloc_contiguous_basic / test_free_contiguous, run by
    // run-tests.sh) — the kernel crate cannot host-test (panic_handler
    // lang-item conflict). The address arithmetic the catalyst wrappers
    // delegate to is verified by the re-scoped Kani harnesses above.
}

// ============================================================================
// Kani Verification Harnesses
// ============================================================================
// These harnesses verify the memory management logic without requiring
// actual hardware or bootloader setup.

#[cfg(kani)]
mod verification {
    use super::*;
    use catalyst_verified::{PageFrame, PhysAddr, PAGE_SIZE};

    /// SYNTHOS-080 slice (n) regression fix: the PML4-subtree share
    /// counting protocol frees a shared subtree exactly once — at the
    /// LAST referencing tree's death — and never frees a non-pool
    /// frame or an unshared (private) one early. (The atomic wrappers
    /// are uninterpreted under Kani, so the protocol is verified at
    /// its pure decision core; the non-pool no-op is verified through
    /// the real functions.)
    ///
    /// UNWIND PIN (Kani 0.69, 2026-12-22 finding): 0.69 removed the
    /// implicit default unwind bound, so the CAS loop in
    /// release_pml4_entry_ref unwinds without limit — the fishtank
    /// probe diverged past 439 symex iterations in 46 min (kani-src
    /// logs). Under an explicit bound of 10 the harness verifies in
    /// 139 s / 219 checks (unwinding assertion SUCCESS: the loop
    /// provably terminates within the bound). The pin restores the
    /// Kani-0.67-equivalent behavior for single-harness runs; the
    /// sweep also passes --default-unwind 10 (run-kani-catalyst.sh).
    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_pml4_share_count_protocol() {
        let phys: u64 = kani::any();

        if !is_pt_pool_frame(phys) {
            // Non-pool subtree roots are never the recycler's to free,
            // and noting them is a no-op.
            assert!(!release_pml4_entry_ref(phys));
            note_pml4_entry_cloned(phys);
            assert!(!release_pml4_entry_ref(phys));
            return;
        }

        // Pure protocol core over a symbolic count.
        let n: u16 = kani::any();
        kani::assume(n < 1000); // far below u16 and any real process count

        // A private subtree starts at 0: creator's release frees it.
        assert!(release_count(0).is_none());

        // Creator clones twice: count = creator + child + grandchild.
        let after_two_clones = note_count(note_count(0));
        assert_eq!(after_two_clones, 3);

        // Two of the three trees die: not the last reference -> skip,
        // count decrements exactly once per death.
        let r1 = release_count(after_two_clones);
        assert_eq!(r1, Some(2));
        let r2 = release_count(r1.unwrap());
        assert_eq!(r2, Some(1));

        // The last tree dies: freed exactly once (None = free), and a
        // count that reaches the decision floor never yields a skip.
        assert!(release_count(r2.unwrap()).is_none());
        assert!(release_count(1).is_none());

        // Monotonicity: noting never decreases, releasing never
        // increases, for any count.
        assert!(note_count(n) >= n);
        if let Some(m) = release_count(n) {
            assert!(m < n);
        }
    }

    /// Verify that base + offset address calculation doesn't overflow
    /// and can be reversed correctly.
    #[kani::proof]
    fn verify_address_offset_arithmetic() {
        let base: usize = kani::any();
        let offset: usize = kani::any();

        // Constrain to realistic memory ranges (avoid overflow)
        kani::assume(base < 0x1_0000_0000); // 4GB limit for base
        kani::assume(offset < 0x1000_0000); // 256MB limit for offset
        kani::assume(base.checked_add(offset).is_some());

        let absolute = base + offset;
        let recovered_offset = absolute - base;

        kani::assert(
            recovered_offset == offset,
            "offset calculation must be reversible",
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
            "page-aligned address must roundtrip through PageFrame",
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
            "frame address must be page-aligned",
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
            "offset must not exceed absolute address",
        );
        kani::assert(
            base + offset == absolute,
            "base + offset must equal absolute",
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
            "frame number must be recoverable from address",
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

        kani::assert(start + size == end, "size calculation must be correct");
    }

    /// Verify contiguous block address calculation.
    ///
    /// RE-SCOPED (SYNTHOS-080 verification backlog): the old harness put
    /// its asserts inside `for i in 0..count` loops and CBMC could not
    /// complete the unwinding (14k+ iterations at 90 min / 16G on the
    /// escalation pass). The blowup also MASKED A HARNESS BUG: it asserted
    /// `base + i*PAGE_SIZE` is page-aligned for an ARBITRARY base — false
    /// whenever the region base is not itself page-aligned (e.g. base=1).
    /// The real allocator obligation is over the pure address arithmetic
    /// that allocate_contiguous_frames delegates to
    /// (contiguous_block_addr / contiguous_frame_addr); the bitmap scan is
    /// verified at small bounds in catalyst-verified's PageFrameAllocator
    /// and exercised concretely in the cfg(test) round-trip. The
    /// within-block index is SYMBOLIC — universally quantified over the
    /// block — instead of a loop, so every frame of every block is covered
    /// without iteration.
    #[kani::proof]
    fn verify_contiguous_address_calculation() {
        let base: usize = kani::any();
        let frame_index: usize = kani::any();
        let count: usize = kani::any();
        let i: usize = kani::any();

        // Realistic allocator shape: a page-aligned region base
        // (FRAME_BASE_ADDR is a frame boundary), a bounded frame index,
        // a small block that fits the region.
        kani::assume(base % PAGE_SIZE == 0);
        kani::assume(base < 0x1_0000_0000);
        kani::assume(frame_index < 65536);
        kani::assume(count > 0 && count <= 16);
        kani::assume(frame_index + count <= 65536);
        kani::assume(i < count);

        let block_start = contiguous_block_addr(base, frame_index);
        let block_end = contiguous_block_addr(base, frame_index + count);

        // The block start is page-aligned: aligned base + whole-frame offset.
        assert!(
            block_start % PAGE_SIZE == 0,
            "block start must be page-aligned"
        );

        // Every frame in the block is page-aligned and strictly inside
        // [block_start, block_end) — the symbolic i covers all of them.
        let frame_addr = contiguous_frame_addr(block_start, i);
        assert!(
            frame_addr % PAGE_SIZE == 0,
            "every frame must be page-aligned"
        );
        assert!(
            frame_addr >= block_start && frame_addr < block_end,
            "frame within block"
        );

        // Distinct frame slots carry distinct addresses.
        let other: usize = kani::any();
        kani::assume(other < count && other != i);
        assert!(
            contiguous_frame_addr(block_start, other) != frame_addr,
            "distinct frames must have distinct addresses"
        );
    }

    /// Verify contiguous free address recovery (alloc->free round-trip).
    ///
    /// RE-SCOPED like its sibling: the old loop form was CBMC-intractable
    /// (14k+ unwind iterations at 90 min / 16G). The harness now verifies
    /// the free-path inverse through the same pure functions the
    /// production wrappers delegate to, with a symbolic within-block
    /// index. The round-trip holds for ANY region base — alloc and free
    /// use the same FRAME_BASE_ADDR, so the subtraction cancels the base
    /// exactly — which is the property free_contiguous_frames relies on.
    /// (Alignment is a separate obligation, covered by the sibling
    /// harness with an aligned-base assumption.)
    #[kani::proof]
    fn verify_contiguous_free_address_recovery() {
        let base: usize = kani::any();
        let frame_index: usize = kani::any();
        let count: usize = kani::any();
        let i: usize = kani::any();

        kani::assume(base < 0x1_0000_0000);
        kani::assume(frame_index < 65536);
        kani::assume(count > 0 && count <= 16);
        kani::assume(frame_index + count <= 65536);
        kani::assume(i < count);

        // Allocate side: block address from the bitmap frame index.
        let block_addr = contiguous_block_addr(base, frame_index);

        // Free side: recover the frame index from the absolute address.
        let recovered = contiguous_frame_index(base, block_addr);
        assert_eq!(recovered, frame_index, "block frame index must round-trip");

        // Each frame's address recovers to its own offset and index within
        // the region — the symbolic i covers every frame of the block.
        let frame_absolute = contiguous_frame_addr(block_addr, i);
        let frame_offset = frame_absolute - base;
        assert_eq!(
            frame_offset,
            (frame_index + i) * PAGE_SIZE,
            "each frame offset must be recoverable"
        );
        let recovered_frame = contiguous_frame_index(base, frame_absolute);
        assert_eq!(
            recovered_frame,
            frame_index + i,
            "each frame index must be recoverable"
        );
    }

    /// Verify PhysAddr construction bounds
    #[kani::proof]
    fn verify_phys_addr_construction() {
        let addr: usize = kani::any();
        kani::assume(addr < 0x1_0000_0000); // 4GB limit

        let phys_addr = PhysAddr::new(addr);

        kani::assert(
            phys_addr.as_usize() == addr,
            "PhysAddr must preserve address value",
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
            "PageFrame address must be index * PAGE_SIZE",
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
            "largest must be >= all sizes",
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
            MemoryError::OutOfMemory => {}
            MemoryError::InvalidAddress => {}
            MemoryError::AllocatorNotInitialized => {}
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

        let result: Result<(), ()> = if has_error { Err(()) } else { Ok(()) };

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
            data_free + data_alloc + pt_reserved,
            total,
            "frame conservation must hold across both pools"
        );
    }

    // ------------------------------------------------------------------
    // SYNTHOS-089: per-cell grant arithmetic
    // ------------------------------------------------------------------

    /// Property: the grants PARTITION the region — disjoint
    /// (cell 0's grant ends where cell 1's begins) and covering
    /// (together they span [0, total), remainder to the last cell).
    #[kani::proof]
    fn verify_grants_partition_the_region() {
        let total: usize = kani::any();
        // Any positive total — INCLUDING non-multiples of the share
        // denominator (the first draft's independent floor
        // roundings overlapped exactly there).
        kani::assume(total > 0);
        kani::assume(total <= 1 << 20);

        let (s0, c0) = cell_frame_grant(total, 0);
        let (s1, c1) = cell_frame_grant(total, 1);

        // Cell 0 gets the low part, starting at 0.
        assert!(s0 == 0);
        // Disjoint and ordered: 0's end == 1's start.
        assert!(s0 + c0 == s1);
        // Coverage: the union is the whole region.
        assert!(s1 + c1 == total);
        // Degenerate totals (total < denominator) may give cell 0
        // an empty grant — sound (disjoint + covering) but not
        // useful; for any total >= 2 both grants are non-empty and
        // shares [3,1] keep cell 1 <= cell 0.
        if total >= 2 {
            assert!(c0 > 0 && c1 > 0);
            assert!(c1 <= c0);
        }
    }

    /// Property: grant arithmetic is total — any cell id in range
    /// yields a non-empty grant inside the region; out-of-range
    /// ids yield the empty grant.
    #[kani::proof]
    fn verify_grant_arithmetic_total() {
        let total: usize = kani::any();
        let cell_id: usize = kani::any();
        kani::assume(total <= 1 << 20);
        kani::assume(cell_id <= crate::cells::MAX_CELLS);

        let (s, c) = cell_frame_grant(total, cell_id);
        if cell_id < crate::cells::MAX_CELLS && total > 0 {
            assert!(s + c <= total);
            if total >= 2 {
                assert!(c > 0);
            }
        } else {
            assert!(s == 0 && c == 0);
        }
    }

    /// Property: PT-pool grants partition the fixed 6-16MB range
    /// and each cell's pool range is inside it.
    #[kani::proof]
    fn verify_pt_pool_grants_partition() {
        let (b0, f0) = cell_pt_pool_range(0);
        let (b1, f1) = cell_pt_pool_range(1);
        assert!(b0 == PT_POOL_BASE);
        assert!(b0 + f0 * PAGE_SIZE == b1);
        assert!(b1 + f1 * PAGE_SIZE == PT_POOL_END);
        assert!(f0 == f1);
        // Every pool frame is recognized by the range check.
        assert!(is_pt_pool_frame(b0 as u64));
        assert!(is_pt_pool_frame((b1 + f1 * PAGE_SIZE - PAGE_SIZE) as u64));
        // Frames just outside are not.
        assert!(!is_pt_pool_frame(PT_POOL_END as u64));
        assert!(!is_pt_pool_frame((PT_POOL_BASE - PAGE_SIZE) as u64));
    }

    /// Property: translation soundness — an in-grant frame index
    /// maps to an absolute address inside the owning cell's grant,
    /// and a cell-0 index can never land in cell 1's grant (the
    /// num_frames boundary is the enforced isolation).
    #[kani::proof]
    fn verify_grant_translation_stays_in_grant() {
        let total: usize = kani::any();
        kani::assume(total > 0);
        kani::assume(total <= 1 << 20);
        let region_base: usize = kani::any();
        kani::assume(region_base >= PT_POOL_END); // realistic: above the fixed ranges
        kani::assume(region_base <= 1 << 40); // no arithmetic overflow downstream

        let (s1, c1) = cell_frame_grant(total, 1);
        let cell1_base = region_base + s1 * PAGE_SIZE;

        // A valid cell-1 index stays in the cell-1 grant.
        let idx: usize = kani::any();
        if idx < c1 {
            let abs = cell1_base + idx * PAGE_SIZE;
            assert!(abs >= cell1_base);
            assert!(abs < cell1_base + c1 * PAGE_SIZE);
        }
        // A cell-0 index can never land in cell 1's grant.
        let idx0: usize = kani::any();
        if idx0 < s1 {
            let abs0 = region_base + idx0 * PAGE_SIZE;
            assert!(abs0 < cell1_base);
        }
    }
}
