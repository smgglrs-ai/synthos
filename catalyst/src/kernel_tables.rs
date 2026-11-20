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

/// Bump pointer (physical == virtual in this region).
static NEXT_OFFSET: AtomicUsize = AtomicUsize::new(0);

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
#[cfg(any(kani, test))]
static mut FALLBACK_NEXT: usize = 0;

/// Total bytes handed out (diagnostics).
static ALLOCATED: AtomicUsize = AtomicUsize::new(0);

/// Remaining bytes in the region.
pub fn remaining() -> usize {
    TABLES_END - TABLES_BASE - NEXT_OFFSET.load(Ordering::Relaxed)
}

/// Bytes handed out so far.
pub fn allocated() -> usize {
    ALLOCATED.load(Ordering::Relaxed)
}

/// Carve a zeroed, suitably aligned slice of `count` elements of `T`
/// from the table region. Returns None if the region is exhausted.
///
/// MUST be called only during boot initialization (single-threaded,
/// before the scheduler starts). The result is leaked forever.
pub fn alloc_slice<T>(count: usize) -> Option<&'static mut [T]> {
    if count == 0 {
        return Some(&mut []);
    }
    let size = count * core::mem::size_of::<T>();
    // align_of is always a power of two — REQUIRED for the mask math
    // below. The old `.max(size_of)` invented non-pow2 "alignments"
    // for large entries (ProcessEntry ~6KB), making
    // `(cur + align - 1) & !(align - 1)` produce garbage offsets and
    // overlapping allocations (host: SIGSEGV in the region write;
    // Kani did not fault on the unaligned/overlapping writes — the
    // harnesses passed by luck of single-allocation usage).
    let align = core::mem::align_of::<T>();
    debug_assert!(align.is_power_of_two());
    let _ = align; // (mask math below)

    #[cfg(any(kani, test))]
    {
        // BSS-backed: no identity mapping outside the booted kernel
        let cur = unsafe { FALLBACK_NEXT };
        let aligned = (cur + align - 1) & !(align - 1);
        let new = aligned + size;
        if new > unsafe { FALLBACK_REGION.0.len() } {
            return None;
        }
        unsafe {
            FALLBACK_NEXT = new;
            let ptr = (&raw const FALLBACK_REGION).cast::<u8>().add(aligned) as *mut T;
            core::ptr::write_bytes(ptr as *mut u8, 0, size);
            return Some(core::slice::from_raw_parts_mut(ptr, count));
        }
    }

    #[cfg(not(any(kani, test)))]
    {
        let cur = NEXT_OFFSET.load(Ordering::Relaxed);
        let aligned = (cur + align - 1) & !(align - 1);
        let new = aligned + size;
        if TABLES_BASE + new > TABLES_END {
            return None;
        }
        NEXT_OFFSET.store(new, Ordering::Relaxed);
        ALLOCATED.fetch_add(size, Ordering::Relaxed);

        // SYNTHOS-080 slice (m): the region is physical; access via the
        // kernel's phys window (set by memory::init before any alloc).
        let ptr = crate::paging::phys_to_virt(TABLES_BASE + aligned) as *mut T;
        // The region is identity-mapped present|writable in every address
        // space (kernel-span shared entries).
        unsafe {
            core::ptr::write_bytes(ptr as *mut u8, 0, size);
            Some(core::slice::from_raw_parts_mut(ptr, count))
        }
    }
}

/// Maximum number of processes the table region can host, given the
/// per-process byte cost of all tables combined. Used by system_limits
/// as the structural cap that replaces the compile-time HARD_MAX.
pub fn process_capacity(per_process_bytes: usize) -> usize {
    if per_process_bytes == 0 {
        return usize::MAX;
    }
    (TABLES_END - TABLES_BASE) / per_process_bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_scales_with_region() {
        // 16MB region, ~7KB per process -> ~2300 processes
        let cap = process_capacity(7 * 1024);
        assert!(cap > 2000, "cap={}", cap);
        assert!(cap < 2400, "cap={}", cap);
    }
}
