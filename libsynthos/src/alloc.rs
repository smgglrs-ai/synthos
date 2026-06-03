//! User-space bump allocator backed by SYS_MAP auto-allocation
//!
//! Provides a simple heap for user programs. Pages are requested from
//! the kernel on demand via SYS_MAP with phys_frame_idx=MAX (auto-allocate).

use crate::memory;

const PAGE_SIZE: usize = 4096;

/// Heap starts at 5MB (0x500000), within the user code PD entry
/// (PD0[2] covers 0x400000-0x600000). User code occupies 0x400000-0x404000,
/// so the heap has ~960KB before crossing into PD0[3].
const HEAP_START: usize = 0x50_0000;

/// Page table flags: PRESENT | WRITABLE | USER_ACCESSIBLE | NO_EXECUTE
const MAP_FLAGS: u64 = 0x8000_0000_0000_0007;

/// Heap allocator state
struct HeapState {
    initialized: bool,
    cap_idx: u64,
    heap_end: usize,
    next: usize,
}

static mut HEAP: HeapState = HeapState {
    initialized: false,
    cap_idx: 0,
    heap_end: HEAP_START,
    next: HEAP_START,
};

/// Initialize the heap allocator.
///
/// Must be called once before any allocations. `cap_idx` is the
/// capability table index used for SYS_MAP calls.
pub fn heap_init(cap_idx: u64) {
    unsafe {
        HEAP.cap_idx = cap_idx;
        HEAP.heap_end = HEAP_START;
        HEAP.next = HEAP_START;
        HEAP.initialized = true;
    }
}

/// Allocate `size` bytes with the given alignment.
///
/// Returns a pointer to the allocated memory, or null on failure.
/// Memory is zero-initialized by the kernel.
pub fn heap_alloc(size: usize, align: usize) -> *mut u8 {
    unsafe {
        if !HEAP.initialized || size == 0 {
            return core::ptr::null_mut();
        }

        // Align the next pointer
        let aligned = (HEAP.next + align - 1) & !(align - 1);
        let end = aligned + size;

        // Map new pages if needed
        while end > HEAP.heap_end {
            let vaddr = HEAP.heap_end as u64;
            match memory::map_page_auto(vaddr, MAP_FLAGS, HEAP.cap_idx) {
                Ok(_) => {
                    HEAP.heap_end += PAGE_SIZE;
                }
                Err(_) => {
                    return core::ptr::null_mut();
                }
            }
        }

        HEAP.next = end;
        aligned as *mut u8
    }
}

/// Free memory (no-op for bump allocator).
///
/// Memory is reclaimed when the process exits.
pub fn heap_free(_ptr: *mut u8) {}
