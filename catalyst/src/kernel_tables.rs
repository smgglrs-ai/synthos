//! Boot-allocated runtime-length kernel tables (SYNTHOS-080 slice (b))
//!
//! The per-process kernel tables (scheduler process table, ready queue,
//! VMA table, ramfs FD table, IPC tables) are sized at boot from the
//! effective process limit and are immutable in length afterwards —
//! the no-runtime-allocation axiom is preserved: everything is carved
//! once, here, before the first process exists.
//!
//! The region is the low identity range phys 16-32MB: with
//! PHYS_MEM_OFFSET == 0 these tables are reached via the identity map,
//! so they must live below loader::polymer::USER_MIN_VADDR (32MB) —
//! user mappings can never shadow them — and inside the kernel span
//! that clone_page_tables_for_process shares with every address space.
//! The main frame allocator never hands out frames in this region
//! (memory::init reserves it).

use core::sync::atomic::{AtomicUsize, Ordering};

/// Region bounds (must stay in sync with the paging layout and
/// loader::polymer::USER_MIN_VADDR).
pub const TABLES_BASE: usize = 0x1000000; // 16MB
pub const TABLES_END: usize = 0x2000000;  // 32MB == USER_MIN_VADDR

/// SYNTHOS-085 slice (b): the region is split into per-cell
/// grants. Cell 0 (the BSP cell, which hosts all user processes
/// this slice) gets the low half; the AP cell gets the high half.
/// The split is static, page-granular, and the ONLY per-cell
/// memory-grant mechanism this slice (frame allocator and PT pool
/// stay shared — honest gap, item notes).
const CELL_REGION_SIZE: usize = (TABLES_END - TABLES_BASE) / crate::cells::MAX_CELLS;

#[inline]
fn region_base_for(cell_id: usize) -> usize {
    TABLES_BASE + cell_id * CELL_REGION_SIZE
}

#[inline]
fn region_end_for(cell_id: usize) -> usize {
    region_base_for(cell_id) + CELL_REGION_SIZE
}

/// Bump pointers, one per cell (physical == virtual in this
/// region). Only written during each cell's single-threaded table
/// carve (BSP boot / first-AP ensure_cell_tables).
#[allow(clippy::declare_interior_mutable_const)]
static NEXT_OFFSET: [AtomicUsize; crate::cells::MAX_CELLS] = {
    const INIT: AtomicUsize = AtomicUsize::new(0);
    [INIT; crate::cells::MAX_CELLS]
};

// Under Kani (and host unit tests, if ever enabled), the identity-
// mapped region does not exist — back the allocator with a static
// BSS region instead. Capacities there are small (bounded harnesses).
// static MUT + forced alignment — an immutable all-zero static lands
// in .rodata (read-only; the host-test write SIGSEGVs) and a plain
// [u8] static are 1-aligned, so even the aligned-offset math can
// produce misaligned T pointers (from_raw_parts_mut precondition).
// Kani's memory model enforces neither, so every harness passed.
// Found by the host-test repair.
#[cfg(any(kani, test))]
#[repr(align(64))]
struct AlignedRegion([u8; 256 * 1024]);

#[cfg(any(kani, test))]
static mut FALLBACK_REGION: AlignedRegion = AlignedRegion([0; 256 * 1024]);
// SYNTHOS-082: the test-path bump pointer is an ATOMIC — cargo test
// runs tests in parallel threads sharing this static, and plain
// read-modify-write lost updates handed overlapping slices to
// concurrent tests (a ReadyQueue corrupted by another test's
// ProcessEntry writes). Compare-exchange loop = no lost updates.
#[cfg(any(kani, test))]
static FALLBACK_NEXT: AtomicUsize = AtomicUsize::new(0);

/// Total bytes handed out (diagnostics), per cell.
#[allow(clippy::declare_interior_mutable_const)]
static ALLOCATED: [AtomicUsize; crate::cells::MAX_CELLS] = {
    const INIT: AtomicUsize = AtomicUsize::new(0);
    [INIT; crate::cells::MAX_CELLS]
};

/// Remaining bytes in the calling cell's region.
/// Diagnostics only — no in-kernel caller since SYNTHOS-080
/// slice (b) (region exhaustion surfaces via alloc_slice's
/// None). Exposed for the debug-log build and future gauntlets.
#[allow(dead_code)]
pub fn remaining() -> usize {
    let cell = crate::cells::id();
    region_end_for(cell) - region_base_for(cell) - NEXT_OFFSET[cell].load(Ordering::Relaxed)
}

/// Bytes handed out so far (calling cell).
/// Diagnostics only — see `remaining` above.
#[allow(dead_code)]
pub fn allocated() -> usize {
    ALLOCATED[crate::cells::id()].load(Ordering::Relaxed)
}

/// Carve a zeroed, suitably aligned slice of `count` elements of `T`
/// from the table region. Returns None if the region is exhausted.
///
/// MUST be called only during boot initialization (single-threaded,
/// before the scheduler starts). The result is leaked forever.
///
/// Kani note: the element-wise zeroing loop below is bounded by the
/// concrete `count` of each instantiation (all call sites pass
/// concrete limits), but it exceeds the sweep's --default-unwind 10
/// on any larger table. POLICY (sweep-070 finding, Kani 0.69 first full-crate sweep,
/// 2026-12-23): the earlier guidance here — raise the sweep's
/// --default-unwind above the largest table (8192) — is WRONG: a
/// global bound that high lets CAS-loop harnesses (the
/// verify_pml4_share_count_protocol precedent) unwind thousands of
/// iterations and diverge. The sweep default stays 10, and every
/// harness that instantiates alloc_slice with count > 10 carries its
/// own #[kani::unwind(n)] sized above its table count (precedents:
/// verify_capability_table_capacity, the ipc.rs revocation trio,
/// verify_multiple_process_registration). A harness that forgets the
/// annotation fails its unwinding assertion LOUDLY under Kani 0.69 —
/// the desired behavior (under 0.67 the loop silently truncated and
/// the table stayed partially symbolic: an unsound vacuous pass).
pub fn alloc_slice<T>(count: usize) -> Option<&'static mut [T]> {
    if count == 0 {
        return Some(&mut []);
    }
    let size = count * core::mem::size_of::<T>();
    // align_of is always a power of two — REQUIRED for the mask math
    // below. The old `.max(size_of)` invented non-pow2 "alignments"
    // for large entries (ProcessEntry ~1.2KB — the old "~6KB" claim
    // was wrong, measured 1232 bytes on e46652d), making
    // `(cur + align - 1) & !(align - 1)` produce garbage offsets and
    // overlapping allocations (host: SIGSEGV in the region write;
    // Kani did not fault on the unaligned/overlapping writes — the
    // harnesses passed by luck of single-allocation usage).
    let align = core::mem::align_of::<T>();
    debug_assert!(align.is_power_of_two());
    let _ = align; // (mask math below)

    #[cfg(any(kani, test))]
    {
        // BSS-backed: no identity mapping outside the booted kernel.
        // Atomic compare-exchange claim (SYNTHOS-082): parallel test
        // threads share this bump pointer — a lost update would hand
        // overlapping slices to concurrent tests.
        let region_len = unsafe { FALLBACK_REGION.0.len() };
        loop {
            let cur = FALLBACK_NEXT.load(Ordering::Relaxed);
            let aligned = (cur + align - 1) & !(align - 1);
            let new = aligned + size;
            if new > region_len {
                return None;
            }
            if FALLBACK_NEXT
                .compare_exchange_weak(cur, new, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
            {
                unsafe {
                    let ptr = (&raw const FALLBACK_REGION).cast::<u8>().add(aligned) as *mut T;
                    // SYNTHOS-082: zero ELEMENT-WISE, not via write_bytes.
                    // CBMC does not concretize bulk write_bytes on the raw
                    // region — the entries stayed non-deterministic, which
                    // the old O(1) queue operations absorbed but the EDF
                    // queue's O(n) ordered insert under symbolic table data
                    // turned into path explosion (verify_tick_per_cpu_
                    // isolation: 30h+ solver time). Tracked per-element
                    // writes make every harness see concrete zeroed tables.
                    // (All table element types are zero-valid: Options are
                    // None, integers 0, bools false — see ProcessEntry::new.)
                    for i in 0..count {
                        ptr.add(i).write(core::mem::zeroed::<T>());
                    }
                    return Some(core::slice::from_raw_parts_mut(ptr, count));
                }
            }
        }
    }

    #[cfg(not(any(kani, test)))]
    {
        // SYNTHOS-085 slice (b): carve from the CALLING cell's grant.
        // Cell 0's calls all happen on the BSP; cell 1's on its first
        // AP (before any other cell-1 CPU runs — once-flag in cells).
        let cell = crate::cells::id();
        let base = region_base_for(cell);
        let end = region_end_for(cell);
        let cur = NEXT_OFFSET[cell].load(Ordering::Relaxed);
        let aligned = (cur + align - 1) & !(align - 1);
        let new = aligned + size;
        if base + new > end {
            return None;
        }
        NEXT_OFFSET[cell].store(new, Ordering::Relaxed);
        ALLOCATED[cell].fetch_add(size, Ordering::Relaxed);

        // SYNTHOS-080 slice (m): the region is physical; access via the
        // kernel's phys window (set by memory::init before any alloc).
        let ptr = crate::paging::phys_to_virt(base + aligned) as *mut T;
        // The region is identity-mapped present|writable in every address
        // space (kernel-span shared entries).
        unsafe {
            core::ptr::write_bytes(ptr as *mut u8, 0, size);
            Some(core::slice::from_raw_parts_mut(ptr, count))
        }
    }
}

/// Maximum number of processes a cell's table region can host,
/// given the per-process byte cost of all tables combined. Used
/// by system_limits as the structural cap that replaces the
/// compile-time HARD_MAX. SYNTHOS-089: PER-CELL — each cell's
/// limit derives from its own tables grant (085 gap (2): cell 1's
/// limit was total-memory-derived).
pub fn process_capacity_for(cell_id: usize, per_process_bytes: usize) -> usize {
    if per_process_bytes == 0 {
        return usize::MAX;
    }
    (region_end_for(cell_id) - region_base_for(cell_id)) / per_process_bytes
}

/// SYNTHOS-086 slice (c1): reset a cell's bump region for
/// ROTATION (authority-only via cells::reset_cell_for_rotation).
/// Valid by construction: the rotating cell has acked quiescence
/// and hosted nothing — its tables are abandoned (no processes,
/// no shared objects reference them), so re-carving from the
/// region start is sound. The 085 "half-existing tables" hazard
/// is exactly what the quiesce-ack gate rules out.
pub fn reset_region(cell_id: usize) {
    if cell_id >= crate::cells::MAX_CELLS {
        return;
    }
    NEXT_OFFSET[cell_id].store(0, Ordering::Release);
    ALLOCATED[cell_id].store(0, Ordering::Release);
}

/// The boot limit (cell 0: the BSP carves the boot-time tables
/// from cell 0's grant).
pub fn process_capacity(per_process_bytes: usize) -> usize {
    process_capacity_for(0, per_process_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_scales_with_region() {
        // SYNTHOS-085 slice (b): cell 0's grant is half the old
        // 16MB region (8MB); ~7KB per process -> ~1150 processes.
        // Still far above the largest derived limit (384 at 16GB).
        let cap = process_capacity(7 * 1024);
        assert!(cap > 1000, "cap={}", cap);
        assert!(cap < 1300, "cap={}", cap);
    }

    #[test]
    fn per_cell_capacity_uses_own_grant() {
        // SYNTHOS-089: every cell's capacity is derived from its
        // own grant — same grant size for cells 0 and 1, so the
        // same capacity; and it is strictly less than a
        // total-region computation would be.
        let cap0 = process_capacity_for(0, 7 * 1024);
        let cap1 = process_capacity_for(1, 7 * 1024);
        assert_eq!(cap0, cap1);
        assert!(cap1 > 1000 && cap1 < 1300);
    }
}
