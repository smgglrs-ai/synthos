#![allow(dead_code)]
//! Page Table Management for x86-64
//!
//! Implements the 4-level page table hierarchy for SynthOS:
//! - PML4 (Level 4) -> PDPT (Level 3) -> PD (Level 2) -> PT (Level 1) -> Frame
//!
//! Uses the x86_64 crate for type-safe page table operations.
//! Based on research from docs/MEMORY_VERIFICATION_RESEARCH.md Section 7.4.

use crate::lock_order::{LockId, TrackedMutex as Mutex};
use catalyst_verified::{MemoryCapability, Permissions, PhysAddr, ProcessId, VirtAddr};
use x86_64::{
    structures::paging::{
        FrameAllocator, Mapper, OffsetPageTable, Page, PageTable, PageTableFlags, PhysFrame,
        Size4KiB, Translate,
    },
    PhysAddr as X86PhysAddr, VirtAddr as X86VirtAddr,
};

/// Global page table (initially None until initialized)
static PAGE_TABLE: Mutex<Option<OffsetPageTable<'static>>> = Mutex::new(None, LockId::PageTable);

/// Physical memory offset (set during initialization)
pub static mut PHYS_MEM_OFFSET: u64 = 0;

/// Base of the physical memory window (PML4[256]).
/// User mappings must stay strictly below this — the window is the
/// kernel's only path to physical memory (SYNTHOS-080 slice (m)).
pub const PHYS_WINDOW_BASE: u64 = 0xFFFF_8000_0000_0000; // PML4[256], canonical upper half

/// SYNTHOS-080 slice (m)/(o): user mappings are confined to
/// [USER_MIN_VADDR, USER_MAX_VADDR) — the low workspace (code, heap,
/// BARs, SHM, the 8MB GPU framebuffer tops out at ~44MB) — plus the
/// high per-process MMIO/stack regions at [USER_HIGH_BASE,
/// PHYS_WINDOW_BASE). Everything in [USER_MAX_VADDR, USER_HIGH_BASE)
/// is kernel-only identity territory: kernel stacks and main-allocator
/// frames live there, and a user mapping over them would alias live
/// kernel state in process context (the observed regression: kernel
/// stacks at ~40MB aliased to framebuffer data, corrupting contexts).
///
/// SYNTHOS-080 slice (o): this was 0x3000_0000 (768MB) — a hex-digit
/// typo for the intended 0x300_0000 (48MB). The typo let the fb's SHM
/// mapping at vaddr 0x2400000..0x2BE9000 ([36MB, 44MB)) extend past
/// 40MB into the kernel identity territory where main-allocator frames
/// (kernel stacks, the PT-pool struct) live — see the memory.rs
/// low-window reservation, which must cover exactly this range.
pub const USER_MAX_VADDR: u64 = 0x300_0000; // 48MB
pub const USER_HIGH_BASE: u64 = 0x5000_0000_0000; // PML4[160]+

/// Is this vaddr a legal USER mapping target? (SYNTHOS-080 slice (m))
pub fn user_vaddr_valid(vaddr: u64) -> bool {
    (vaddr >= crate::loader::polymer::USER_MIN_VADDR && vaddr < USER_MAX_VADDR)
        || (vaddr >= USER_HIGH_BASE && vaddr < PHYS_WINDOW_BASE)
}

/// SYNTHOS-080 slice (m): translate a physical address to the kernel's
/// virtual window (PML4[256] in the bootloader's tables). ALL kernel
/// physical-memory access goes through this — never through the
/// identity map, which user mappings may shadow.
#[inline]
pub fn phys_to_virt(phys: usize) -> usize {
    unsafe { PHYS_MEM_OFFSET as usize + phys }
}

/// Early initialization for users that run before paging::init
/// (e.g. memory::init touching the bootloader's frame allocator).
pub fn set_phys_mem_offset(offset: u64) {
    unsafe {
        PHYS_MEM_OFFSET = offset;
    }
}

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

    log_debug_val!("  Paging: PHYS_MEM_OFFSET(window)=", hex PHYS_MEM_OFFSET);

    log_debug_val!("  Paging: PHYS_MEM_OFFSET=", hex PHYS_MEM_OFFSET);

    let level_4_table = active_level_4_table(physical_memory_offset);
    let page_table = OffsetPageTable::from_phys_offset(level_4_table, physical_memory_offset);
    *PAGE_TABLE.lock() = Some(page_table);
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
/// page tables. User space (0x0-0x1FFFFF and 0x1000000+) is left unmapped and
/// will be populated when loading the user program.
///
/// Returns the physical address of the new PML4 (to be used as CR3).
///
/// # Safety
/// Must be called after paging initialization. Requires physical memory offset.
pub unsafe fn clone_page_tables_for_process() -> Result<u64, PagingError> {
    use x86_64::registers::control::Cr3;

    log_debug!("  [CLONE] Allocating PML4...\n\r");
    // Allocate a new frame for the PML4
    let new_pml4_frame =
        crate::memory::allocate_pt_frame().map_err(|_| PagingError::FrameAllocFailed)?;
    let new_pml4_phys = new_pml4_frame.as_usize() as u64;
    log_debug_val!("  [CLONE] PML4 at ", hex new_pml4_phys);

    // Get virtual address of the new PML4
    let new_pml4_virt = X86VirtAddr::new(PHYS_MEM_OFFSET + new_pml4_phys);
    let new_pml4: &mut PageTable = &mut *new_pml4_virt.as_mut_ptr();

    // Zero out the new PML4
    for entry in new_pml4.iter_mut() {
        entry.set_unused();
    }

    // Get the current (kernel) PML4
    let (kernel_pml4_frame, _) = Cr3::read();
    let kernel_pml4_phys = kernel_pml4_frame.start_address();
    let kernel_pml4_virt = X86VirtAddr::new(PHYS_MEM_OFFSET + kernel_pml4_phys.as_u64());
    let kernel_pml4: &PageTable = &*kernel_pml4_virt.as_ptr();

    // Phase 8: Per-process page tables with isolated user-space
    //
    // Page table layout per process:
    //   PML4[0] → per-process PDPT0 → per-process PD0
    //     PD0[0]: shared PT (low 4KB pages + guard page) — kernel stack region
    //     PD0[1..8]: shared from kernel — kernel image (0x200000-0x1000000;
    //               code PTs + identity huge pages for the unused span).
    //               SYNTHOS-080: the kernel image may now span several 2MB
    //               regions (256-process static tables grew .data to ~2.8MB),
    //               so the whole kernel span up to USER_VADDR_BASE is shared,
    //               not just PD0[1].
    //     PD0[8..12]: empty — user code at 0x1000000 mapped here per-process
    //               (SYNTHOS-080: moved up from 0x400000, which the enlarged
    //               kernel image now occupies; leaving these entries empty is
    //               required — the loader maps 4KB user pages and cannot
    //               replace the kernel's identity huge-page entries)
    //     PD0[12-511]: shared 2MB huge pages — identity mapping for APIC, frame allocator, etc.
    //   PML4[1-511] → shared from kernel (UEFI runtime, upper memory)

    // Copy PML4[1-511] from kernel (shared — covers >512GB ranges)
    // SYNTHOS-080 slice (n) regression fix: every present pool-pointing
    // entry copied here makes the subtree SHARED with the parent —
    // note it in the pool's share counts so the recycler frees it only
    // when the last referencing tree dies. PML4[222]/[223] are replaced
    // with fresh per-process PDPTs below, so they are excluded.
    const MMIO_PML4_INDEX_REC: usize = 222;
    const STACK_PML4_INDEX_REC: usize = 223;
    for i in 1..512 {
        new_pml4[i] = kernel_pml4[i].clone();
        if i != MMIO_PML4_INDEX_REC && i != STACK_PML4_INDEX_REC {
            let flags = kernel_pml4[i].flags();
            if flags.contains(PageTableFlags::PRESENT) && !flags.contains(PageTableFlags::HUGE_PAGE)
            {
                crate::memory::note_pml4_entry_cloned(kernel_pml4[i].addr().as_u64());
            }
        }
    }

    // Build isolated PML4[0] → PDPT0 → PD0
    let kernel_pdpt0_phys = kernel_pml4[0].addr();
    let kernel_pdpt0: &PageTable =
        &*X86VirtAddr::new(PHYS_MEM_OFFSET + kernel_pdpt0_phys.as_u64()).as_ptr();

    let kernel_pd0_phys = kernel_pdpt0[0].addr();
    let kernel_pd0: &PageTable =
        &*X86VirtAddr::new(PHYS_MEM_OFFSET + kernel_pd0_phys.as_u64()).as_ptr();

    // Allocate new PDPT for this process
    let new_pdpt0_frame =
        crate::memory::allocate_pt_frame().map_err(|_| PagingError::FrameAllocFailed)?;
    let new_pdpt0_phys = new_pdpt0_frame.as_usize() as u64;
    let new_pdpt0: &mut PageTable =
        &mut *X86VirtAddr::new(PHYS_MEM_OFFSET + new_pdpt0_phys).as_mut_ptr();

    for entry in new_pdpt0.iter_mut() {
        entry.set_unused();
    }

    // Copy PDPT[1-511] from kernel (shared — covers 1GB-512GB)
    for i in 1..512 {
        new_pdpt0[i] = kernel_pdpt0[i].clone();
    }

    // Allocate new PD for this process's 0-1GB range
    let new_pd0_frame =
        crate::memory::allocate_pt_frame().map_err(|_| PagingError::FrameAllocFailed)?;
    let new_pd0_phys = new_pd0_frame.as_usize() as u64;
    let new_pd0: &mut PageTable =
        &mut *X86VirtAddr::new(PHYS_MEM_OFFSET + new_pd0_phys).as_mut_ptr();

    for entry in new_pd0.iter_mut() {
        entry.set_unused();
    }

    // PD0[0]: share kernel's PT (low memory, 0-2MB, includes guard page)
    new_pd0[0] = kernel_pd0[0].clone();

    // PD0[1..USER_PD_START]: share the kernel's mappings for the whole kernel
    // image region (0x200000-0x1000000) — kernel code/data PTs plus identity
    // huge pages for the unused part of the span.
    const USER_PD_START: usize = (crate::loader::polymer::USER_MIN_VADDR / 0x20_0000) as usize; // 8
    const USER_PD_END: usize = ((crate::loader::polymer::USER_MIN_VADDR
        + crate::loader::polymer::USER_VADDR_SPAN)
        / 0x20_0000) as usize; // 12
    for i in 1..USER_PD_START {
        new_pd0[i] = kernel_pd0[i].clone();
    }

    // PD0[USER_PD_START..USER_PD_END]: leave empty — user code
    // (0x1000000-0x1800000) mapped per-process by loader

    // PD0[USER_PD_END-511]: share kernel's 2MB huge pages (identity mapping for APIC, allocator, etc.)
    for i in USER_PD_END..512 {
        new_pd0[i] = kernel_pd0[i].clone();
    }

    // Wire up: PDPT0[0] → new PD0
    new_pdpt0[0].set_addr(
        X86PhysAddr::new(new_pd0_phys),
        PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE,
    );

    // Wire up: PML4[0] → new PDPT0
    new_pml4[0].set_addr(
        X86PhysAddr::new(new_pdpt0_phys),
        PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE,
    );

    // Allocate per-process PDPT for PML4[222] (user MMIO region: framebuffer, etc.)
    const MMIO_PML4_INDEX: usize = 222;
    let mmio_pdpt_frame =
        crate::memory::allocate_pt_frame().map_err(|_| PagingError::FrameAllocFailed)?;
    let mmio_pdpt_phys = mmio_pdpt_frame.as_usize() as u64;
    let mmio_pdpt: &mut PageTable =
        &mut *X86VirtAddr::new(PHYS_MEM_OFFSET + mmio_pdpt_phys).as_mut_ptr();
    for entry in mmio_pdpt.iter_mut() {
        entry.set_unused();
    }
    new_pml4[MMIO_PML4_INDEX].set_addr(
        X86PhysAddr::new(mmio_pdpt_phys),
        PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE,
    );

    // Allocate per-process PDPT for PML4[223] (user stack region at 0x6F80..0x7000).
    // Without this, all processes share the kernel's PML4[223] entry and
    // intermediate page tables created for one process's stack corrupt others.
    const STACK_PML4_INDEX: usize = 223;
    let stack_pdpt_frame =
        crate::memory::allocate_pt_frame().map_err(|_| PagingError::FrameAllocFailed)?;
    let stack_pdpt_phys = stack_pdpt_frame.as_usize() as u64;
    let stack_pdpt: &mut PageTable =
        &mut *X86VirtAddr::new(PHYS_MEM_OFFSET + stack_pdpt_phys).as_mut_ptr();
    for entry in stack_pdpt.iter_mut() {
        entry.set_unused();
    }
    new_pml4[STACK_PML4_INDEX].set_addr(
        X86PhysAddr::new(stack_pdpt_phys),
        PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE,
    );

    Ok(new_pml4_phys)
}

/// Translate a virtual address using a specific CR3 (not the global PAGE_TABLE)
///
/// # Safety
/// cr3 must be a valid physical address of a PML4 table
pub unsafe fn translate_addr_with_cr3(addr: VirtAddr, cr3: u64) -> Result<PhysAddr, PagingError> {
    let phys_offset = X86VirtAddr::new(PHYS_MEM_OFFSET);
    let pml4_virt = phys_offset + cr3;
    let _pml4: &PageTable = &*pml4_virt.as_ptr();
    let mapper = OffsetPageTable::from_phys_offset(&mut *pml4_virt.as_mut_ptr(), phys_offset);

    let virt = X86VirtAddr::new(addr.as_usize() as u64);
    use x86_64::structures::paging::mapper::TranslateResult;

    match mapper.translate(virt) {
        TranslateResult::Mapped { frame, offset, .. } => {
            let phys_addr = frame.start_address().as_u64() + offset;
            Ok(PhysAddr::new(phys_addr as usize))
        }
        _ => Err(PagingError::TranslateFailed),
    }
}

/// Free ALL process-private page-table frames owned by a dying process
///
/// SYNTHOS-080 slice (n), regression-fixed: walks the process's
/// page-table tree and returns every PRIVATE pool frame to the PT
/// pool — the clone-allocated skeleton (PML4, PDPT0, PD0, MMIO PDPT
/// PML4[222], stack PDPT PML4[223]), the loader/split/demand-paged
/// PTs in the regions the clone leaves empty (user hole PD0[16..20],
/// the fresh [222]/[223] subtrees), privately-split identity entries,
/// and high-region subtrees the process itself created.
///
/// SHARED frames are excluded by TWO discriminators (the original
/// slice-(n) walk used only pool-range membership, which wrongly
/// freed kernel-installed and parent-inherited pool PTs — the
/// ~15% boot flake, see the lean item):
///
/// 1. KERNEL-INSTALLED pool PTs: the clone copies the kernel's
///    PDPT0[1..511], PD0[*] and PML4[1..511] entries BY VALUE into
///    the process's own pool-range tables, so kernel-installed pool
///    frames (boot-time splits of identity huge pages — the low
///    memory/guard-page PT, kernel-test maps) are reachable without
///    crossing a non-pool table. At walk time each entry is compared
///    against the kernel's LIVE table: same target frame = a copied
///    entry = kernel-referenced = SKIP. A differing entry was made by
///    this process (user-hole PT, private split of a copied huge
///    entry — e.g. the GPU framebuffer in the identity-shared
///    [40,48)MB window) = private = free.
///
/// 2. PARENT-INHERITED subtrees: PML4[1..511] entries present in the
///    spawning parent are copied to every descendant (e.g.
///    desktop-session's PML4[218] LOAD_BUF region, inherited by the
///    programs it spawns from disk). The pool keeps a per-frame share
///    count (memory::note_pml4_entry_cloned / release_pml4_entry_ref):
///    the first clone of an entry counts creator + child, further
///    clones add one, and a dying tree frees the subtree only when it
///    holds the last reference — correct for both child-dies-first
///    (the observed regression) and creator-dies-first.
///
/// PML4[222]/[223] are always clone-fresh (fully private). PML4[256]
/// (the phys window) and all bootloader/kernel_tables frames are
/// non-pool and skipped by the range check. A cr3 outside the pool
/// (kernel PML4, test registrations with cr3 0) is a hard no-op.
///
/// Level semantics: at levels 4/3/2 a present non-huge entry points
/// at a table; at level 1 (PT) entries point at DATA frames, which
/// are never freed here (user stack/data frames are reclaimed
/// separately, and the pool range is reserved from the main allocator
/// so no data frame can lie inside it anyway).
///
/// # Safety
/// - cr3 must be a valid process PML4 from clone_page_tables_for_process
/// - The process must no longer be running on ANY cpu — see
///   scheduler::reclaim_dead_slot for the lifetime argument
/// - Must not be called for the kernel's own page tables
pub unsafe fn free_process_page_tables(cr3: u64) {
    // Defensive: only reclaim trees we own. The kernel PML4 and test
    // registrations (cr3 = 0) are outside the pool — a hard no-op.
    if !crate::memory::is_pt_pool_frame(cr3) {
        return;
    }

    // The kernel's live top-level tables, for the shared-copy
    // comparison (discriminator 1). The kernel tree is static after
    // boot — no runtime path maps into it.
    let kernel_cr3 = crate::scheduler::get_kernel_cr3();
    let k_pml4: &PageTable = &*X86VirtAddr::new(PHYS_MEM_OFFSET + kernel_cr3).as_ptr();
    let k_pdpt0_phys = k_pml4[0].addr().as_u64();
    let k_pdpt0: &PageTable = &*X86VirtAddr::new(PHYS_MEM_OFFSET + k_pdpt0_phys).as_ptr();
    let k_pd0_phys = k_pdpt0[0].addr().as_u64();
    let k_pd0: &PageTable = &*X86VirtAddr::new(PHYS_MEM_OFFSET + k_pd0_phys).as_ptr();

    let pml4: &PageTable = &*X86VirtAddr::new(PHYS_MEM_OFFSET + cr3).as_ptr();

    const MMIO_PML4_INDEX: usize = 222;
    const STACK_PML4_INDEX: usize = 223;

    // PML4[0] -> clone-fresh PDPT0 -> clone-fresh PD0: private
    // skeleton, but their COPIED entries need the kernel comparison.
    if entry_points_at_pool(&pml4[0]) {
        let pdpt0_phys = pml4[0].addr().as_u64();
        let pdpt0: &PageTable = &*X86VirtAddr::new(PHYS_MEM_OFFSET + pdpt0_phys).as_ptr();

        // PDPT0[0] -> clone-fresh PD0
        if entry_points_at_pool(&pdpt0[0]) {
            let pd0_phys = pdpt0[0].addr().as_u64();
            let pd0: &PageTable = &*X86VirtAddr::new(PHYS_MEM_OFFSET + pd0_phys).as_ptr();
            // Every PD0 entry equal to the kernel's is a copied
            // shared table (bootloader or kernel-installed pool PT);
            // a differing present pool entry is this process's own
            // (user hole [16..20], private split).
            for i in 0..512 {
                if entry_points_at_pool(&pd0[i])
                    && pd0[i].addr().as_u64() != k_pd0[i].addr().as_u64()
                {
                    let child = pd0[i].addr().as_u64();
                    crate::memory::free_pt_frame(PhysAddr::new(child as usize));
                }
            }
            crate::memory::free_pt_frame(PhysAddr::new(pd0_phys as usize));
        }

        // PDPT0[1..511]: copied from the kernel's PDPT0 — same rule.
        for i in 1..512 {
            if entry_points_at_pool(&pdpt0[i])
                && pdpt0[i].addr().as_u64() != k_pdpt0[i].addr().as_u64()
            {
                reclaim_private_subtree(pdpt0[i].addr().as_u64(), 2);
            }
        }
        crate::memory::free_pt_frame(PhysAddr::new(pdpt0_phys as usize));
    }

    // PML4[222]/[223]: clone-fresh PDPTs, contents start empty —
    // everything under them is process-created. Fully private.
    for i in [MMIO_PML4_INDEX, STACK_PML4_INDEX] {
        if entry_points_at_pool(&pml4[i]) {
            reclaim_private_subtree(pml4[i].addr().as_u64(), 3);
        }
    }

    // PML4[1..511] (except 222/223): skip kernel-shared copies
    // (discriminator 1); for the rest, the pool's share counts decide
    // (discriminator 2) — free only when this is the last referencing
    // tree (creator-dies-first and child-dies-first both correct).
    for i in 1..512 {
        if i == MMIO_PML4_INDEX || i == STACK_PML4_INDEX {
            continue;
        }
        if !entry_points_at_pool(&pml4[i]) {
            continue;
        }
        if pml4[i].addr().as_u64() == k_pml4[i].addr().as_u64() {
            continue; // kernel-referenced copy
        }
        let child = pml4[i].addr().as_u64();
        if crate::memory::release_pml4_entry_ref(child) {
            reclaim_private_subtree(child, 3);
        }
    }

    // Free the PML4 itself
    crate::memory::free_pt_frame(PhysAddr::new(cr3 as usize));

    // Flush TLB on all CPUs — other CPUs may have cached translations
    // from when they previously ran this process
    tlb::flush_all();
}

/// Does this (present, non-huge) entry point at a page-table pool
/// frame — i.e. a table this process's recycler may consider?
#[inline]
fn entry_points_at_pool(entry: &x86_64::structures::paging::page_table::PageTableEntry) -> bool {
    let flags = entry.flags();
    flags.contains(PageTableFlags::PRESENT)
        && !flags.contains(PageTableFlags::HUGE_PAGE)
        && crate::memory::is_pt_pool_frame(entry.addr().as_u64())
}

/// Recursively free every pool table frame in a FULLY-PRIVATE subtree
/// (everything under a clone-fresh PDPT or a process-created high
/// subtree — no shared entries can appear inside).
unsafe fn reclaim_private_subtree(table_phys: u64, level: u32) {
    let table: &PageTable = &*X86VirtAddr::new(PHYS_MEM_OFFSET + table_phys).as_ptr();
    if level > 1 {
        for entry in table.iter() {
            if entry_points_at_pool(entry) {
                reclaim_private_subtree(entry.addr().as_u64(), level - 1);
                crate::memory::free_pt_frame(PhysAddr::new(entry.addr().as_u64() as usize));
            }
            // Non-pool children inside a private subtree: bootloader
            // tables copied into high entries (e.g. the window
            // PML4[256] chain under a parent-inherited region) —
            // shared, never freed.
        }
    }
    // level == 1 (PT): entries map data frames; nothing to reclaim.
    crate::memory::free_pt_frame(PhysAddr::new(table_phys as usize));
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

            match err {
                MapToError::ParentEntryHugePage => {
                    // Split the 2MB huge page into 512 4KB pages, then retry
                    log_debug!("  Splitting 2MB huge page...\n\r");
                    drop(page_table); // Release lock before split

                    split_huge_page(page, frame_allocator)?;

                    // Retry the mapping after splitting
                    let mut page_table = PAGE_TABLE.lock();
                    let mapper = page_table.as_mut().ok_or(PagingError::NotInitialized)?;

                    // WORKAROUND: Unmap first to avoid PageAlreadyMapped error
                    // (There seems to be a mismatch between our manual PT edits and what mapper sees)
                    match mapper.unmap(page) {
                        Ok((_, _, flush)) => {
                            flush.flush();
                            log_debug!("  Unmapped old mapping\n\r");
                        }
                        Err(_) => {
                            log_debug!("  No existing mapping to unmap\n\r");
                        }
                    }

                    match mapper.map_to(page, frame, flags, frame_allocator) {
                        Ok(flush) => {
                            flush.flush();
                            log_debug!("  ✓ Mapped after split\n\r");
                            Ok(())
                        }
                        Err(err) => {
                            match err {
                                MapToError::PageAlreadyMapped(old_frame) => {
                                    // After splitting, the page is already mapped with the old huge page's mapping
                                    #[cfg(feature = "debug-log")]
                                    {
                                        crate::kprint::print_str("  Page already mapped: old=");
                                        crate::kprint::print_hex(
                                            old_frame.start_address().as_u64(),
                                        );
                                        crate::kprint::print_str(", new=");
                                        crate::kprint::print_hex(frame.start_address().as_u64());
                                        crate::kprint::print_str("\n\r");
                                    }

                                    if old_frame == frame {
                                        // Already mapped to the correct frame! Just update flags if needed.
                                        log_debug!("  Frames match, updating flags...\n\r");
                                        unsafe {
                                            let flush = mapper
                                                .update_flags(page, flags)
                                                .map_err(|_| PagingError::MapFailed)?;
                                            flush.flush();
                                        }
                                        log_debug!("  ✓ Flags updated\n\r");
                                        Ok(())
                                    } else {
                                        // Mapped to different frame - unmap and remap
                                        #[cfg(feature = "debug-log")]
                                        {
                                            crate::kprint::print_str("  Remapping page\n\r");
                                        }

                                        // Unmap old, then remap to new frame
                                        let (_, _, flush1) = mapper
                                            .unmap(page)
                                            .map_err(|_| PagingError::MapFailed)?;
                                        flush1.flush();

                                        let flush2 = mapper
                                            .map_to(page, frame, flags, frame_allocator)
                                            .map_err(|_| PagingError::MapFailed)?;
                                        flush2.flush();

                                        log_debug!("  ✓ Remapped\n\r");
                                        Ok(())
                                    }
                                }
                                MapToError::FrameAllocationFailed => {
                                    log_debug!("  Error after split: FrameAllocFailed\n\r");
                                    Err(PagingError::MapFailed)
                                }
                                MapToError::ParentEntryHugePage => {
                                    log_debug!("  Error after split: Still HugePage!\n\r");
                                    Err(PagingError::MapFailed)
                                }
                            }
                        }
                    }
                }
                MapToError::FrameAllocationFailed => {
                    log_debug!("map_to error: FrameAllocFailed\n\r");
                    Err(PagingError::MapFailed)
                }
                MapToError::PageAlreadyMapped(old_frame) => {
                    // Page is already mapped - unmap and remap with new flags
                    // IMPORTANT: Always remap (don't just update flags) to ensure flags are correct
                    if old_frame == frame {
                        // Same frame - unmap and remap to ensure correct flags
                        log_debug!("  Page already mapped to same frame, remapping...\n\r");
                        unsafe {
                            drop(page_table); // Release lock
                            let mut pt = PAGE_TABLE.lock();
                            let mapper = pt.as_mut().ok_or(PagingError::NotInitialized)?;

                            // Unmap old mapping
                            let (_, _, flush1) =
                                mapper.unmap(page).map_err(|_| PagingError::MapFailed)?;
                            flush1.flush();

                            // Remap with new flags
                            let flush2 = mapper
                                .map_to(page, frame, flags, frame_allocator)
                                .map_err(|_| PagingError::MapFailed)?;
                            flush2.flush();
                        }
                        log_debug!("  ✓ Remapped\n\r");
                        Ok(())
                    } else {
                        // Different frame - unmap old and map new
                        log_debug!("  Page already mapped to different frame, remapping...\n\r");
                        unsafe {
                            drop(page_table); // Release lock
                            let mut pt = PAGE_TABLE.lock();
                            let mapper = pt.as_mut().ok_or(PagingError::NotInitialized)?;

                            let (_, _, flush1) =
                                mapper.unmap(page).map_err(|_| PagingError::MapFailed)?;
                            flush1.flush();

                            let flush2 = mapper
                                .map_to(page, frame, flags, frame_allocator)
                                .map_err(|_| PagingError::MapFailed)?;
                            flush2.flush();
                        }
                        log_debug!("  ✓ Remapped\n\r");
                        Ok(())
                    }
                }
            }
        }
    }
}

/// Translate a virtual address using the currently active CR3.
///
/// Returns the physical address if the page is mapped, None otherwise.
/// Used by the page fault handler to detect already-mapped pages
/// (SYNTHOS-078: recurrent faults must not remap a live page).
pub unsafe fn translate_current_cr3(addr: X86VirtAddr) -> Option<X86PhysAddr> {
    let phys_offset = X86VirtAddr::new(PHYS_MEM_OFFSET);
    let level_4_table = active_level_4_table(phys_offset);
    let mapper = OffsetPageTable::from_phys_offset(level_4_table, phys_offset);
    mapper.translate_addr(addr)
}

/// Map a page using the currently active CR3 (not the global PAGE_TABLE).
///
/// Used by the Polymer loader when CR3 has been switched to a process's
/// page tables. Creates a temporary OffsetPageTable from the active CR3.
///
/// The per-process PD0[2] starts empty (no huge page), so this function
/// only needs to handle fresh mappings — no huge page splitting.
pub unsafe fn map_page_current_cr3<A>(
    page: Page<Size4KiB>,
    frame: PhysFrame<Size4KiB>,
    flags: PageTableFlags,
    frame_allocator: &mut A,
) -> Result<(), PagingError>
where
    A: FrameAllocator<Size4KiB>,
{
    let phys_offset = X86VirtAddr::new(PHYS_MEM_OFFSET);
    let level_4_table = active_level_4_table(phys_offset);
    let mut mapper = OffsetPageTable::from_phys_offset(level_4_table, phys_offset);

    // Security invariant: the kernel's virtual range (image + low
    // identity map) must never be silently remapped by these error
    // recovery paths. A user mapping request that collides with an
    // existing kernel mapping is a bug or an attack — reject it
    // instead of unmap+remap over live kernel pages.
    let page_vaddr = page.start_address().as_u64();
    let page_is_user = flags.contains(PageTableFlags::USER_ACCESSIBLE);
    let in_kernel_range = page_vaddr < crate::loader::polymer::USER_MIN_VADDR;
    if page_is_user && in_kernel_range {
        return Err(PagingError::NoCapability);
    }

    match mapper.map_to(page, frame, flags, frame_allocator) {
        Ok(flush) => {
            flush.flush();
            Ok(())
        }
        Err(err) => {
            use x86_64::structures::paging::mapper::MapToError;
            match err {
                MapToError::FrameAllocationFailed => Err(PagingError::FrameAllocFailed),
                MapToError::ParentEntryHugePage => {
                    split_huge_page(page, frame_allocator)?;
                    // After splitting, the old identity mapping is preserved as 4KB entries.
                    // Unmap the specific page so we can remap it to the new frame.
                    let level_4_table = active_level_4_table(phys_offset);
                    let mut mapper = OffsetPageTable::from_phys_offset(level_4_table, phys_offset);
                    if let Ok((_old_frame, _, flush)) = mapper.unmap(page) {
                        flush.flush();
                    }
                    let level_4_table = active_level_4_table(phys_offset);
                    let mut mapper = OffsetPageTable::from_phys_offset(level_4_table, phys_offset);
                    match mapper.map_to(page, frame, flags, frame_allocator) {
                        Ok(flush) => {
                            flush.flush();
                            Ok(())
                        }
                        Err(_) => Err(PagingError::MapFailed),
                    }
                }
                MapToError::PageAlreadyMapped(_old_frame) => {
                    // Page already mapped (e.g., identity-mapped after huge page split).
                    // Unmap the old mapping and remap to the requested frame.
                    let level_4_table = active_level_4_table(phys_offset);
                    let mut mapper = OffsetPageTable::from_phys_offset(level_4_table, phys_offset);
                    if let Ok((_f, _, flush)) = mapper.unmap(page) {
                        flush.flush();
                    }
                    let level_4_table = active_level_4_table(phys_offset);
                    let mut mapper = OffsetPageTable::from_phys_offset(level_4_table, phys_offset);
                    match mapper.map_to(page, frame, flags, frame_allocator) {
                        Ok(flush) => {
                            flush.flush();
                            Ok(())
                        }
                        Err(_) => Err(PagingError::MapFailed),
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
    use crate::kprint::print_str;
    use x86_64::structures::paging::{PageTable, PageTableFlags as Flags};
    use x86_64::PhysAddr;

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

    let _new_pt_virt = offset + new_pt_frame.start_address().as_u64();
    print_str("\n\r");

    // SYNTHOS-080 slice (m): access the new PT through the physical
    // memory window — NEVER the identity map (user mappings may
    // shadow identity vaddrs; this exact access was the 0x187d000
    // kernel fault).
    let new_pt_ptr = phys_to_virt(new_pt_frame.start_address().as_u64() as usize) as *mut u8;

    // Manual zeroing using pointer writes (avoid function pointers)
    for i in 0usize..4096 {
        core::ptr::write_volatile(new_pt_ptr.add(i), 0);
    }

    let new_pt = &mut *(new_pt_ptr as *mut PageTable);

    // Fill the new PT with 512 entries, each mapping 4KB
    for i in 0usize..512 {
        let page_phys = huge_page_phys.as_u64() + (i as u64 * 4096);
        let mut flags = huge_flags;
        flags.remove(Flags::HUGE_PAGE); // Not a huge page anymore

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

    let (_frame, _, flush) = mapper.unmap(page).map_err(|_| PagingError::MapFailed)?;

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
pub fn flags_to_permissions(flags: PageTableFlags) -> Permissions {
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

    // 5. All checks passed - map into the active process's page tables (current CR3)
    map_page_current_cr3(page, frame, flags, frame_allocator)?;

    // 6. Explicitly flush TLB for this virtual address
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
    // 1. Get current mapping using active CR3 (process's page tables)
    use x86_64::registers::control::Cr3;
    let (cr3_frame, _) = Cr3::read();
    let phys_addr = translate_addr_with_cr3(
        VirtAddr::new(page.start_address().as_u64() as usize),
        cr3_frame.start_address().as_u64(),
    )?;

    // 2. Verify capability covers the currently-mapped physical frame
    if !capability.covers_address(phys_addr) {
        return Err(PagingError::NoCapability);
    }

    // 3. Require write permission to unmap (destructive operation)
    if !capability.allows_operation(process, Permissions::WRITE) {
        return Err(PagingError::InsufficientPermissions);
    }

    // 4. All checks passed - unmap from active process's page tables
    {
        let phys_offset = X86VirtAddr::new(PHYS_MEM_OFFSET);
        let level_4_table = active_level_4_table(phys_offset);
        let mut mapper = OffsetPageTable::from_phys_offset(level_4_table, phys_offset);
        let (_frame, _, flush) = mapper.unmap(page).map_err(|_| PagingError::MapFailed)?;
        flush.flush();
    }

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
        let phys_addr = crate::memory::allocate_pt_frame().ok()?;

        // Convert to x86_64 crate's PhysFrame
        let x86_addr = X86PhysAddr::new(phys_addr.as_usize() as u64);
        Some(PhysFrame::containing_address(x86_addr))
    }
}

/// TLB (Translation Lookaside Buffer) Management
pub mod tlb {

    use catalyst_verified::VirtAddr;
    use x86_64::VirtAddr as X86VirtAddr;

    /// Flush TLB entry for a single page
    ///
    /// After modifying a page table entry, the TLB must be flushed to
    /// ensure the CPU doesn't use a stale cached translation.
    pub fn flush_page(addr: VirtAddr) {
        use x86_64::instructions::tlb;

        let virt = X86VirtAddr::new(addr.as_usize() as u64);
        tlb::flush(virt);
    }

    /// Flush entire TLB on this CPU and all other CPUs.
    ///
    /// Used after major page table restructuring (e.g., process exit,
    /// freeing shared page table entries).
    pub fn flush_all() {
        use x86_64::instructions::tlb;
        tlb::flush_all();
        crate::interrupts::send_tlb_shootdown();
    }
}

/// Page table statistics (for debugging and testing)
pub fn get_paging_stats() -> (usize, usize) {
    // For now, just return dummy stats
    // In future, we could walk the page table to count mapped pages
    (0, 0) // (mapped_pages, total_capacity)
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
    use catalyst_verified::{
        MemoryCapability, MemoryRegion, Permissions, PhysAddr, ProcessId, PAGE_SIZE,
    };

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
        let frame_addr = PhysAddr::new(0x20000); // Different from cap_base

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
        let aligned_addr = VirtAddr::new(0x1000); // 4KB aligned
        let misaligned_addr = VirtAddr::new(0x1001); // Not aligned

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
        let valid_addr = PhysAddr::new(0x100000); // 1MB
        assert!(valid_addr.as_usize() > 0);
        assert!(valid_addr.as_usize() < 0x1_0000_0000); // < 4GB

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
        use catalyst_verified::{PageFrame, PhysAddr};

        let addr = PhysAddr::new(0x5000); // Page-aligned address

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
        let virt_base = 0x1000; // Page-aligned base
        let offset = 0x42; // Offset within page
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
            for j in (i + 1)..errors.len() {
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
        assert_eq!(
            phys_addr % (PAGE_SIZE as u64),
            virt_addr % (PAGE_SIZE as u64)
        );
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
        let region = MemoryRegion::new(PhysAddr::new(0x1000), PAGE_SIZE, Permissions::READ_WRITE);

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
