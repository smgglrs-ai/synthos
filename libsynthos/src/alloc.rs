//! User-space size-class pool allocator backed by SYS_MAP
//!
//! Replaces the bump allocator with 8 size-class pools (32B–4096B).
//! Each pool is a fixed-size slot allocator with bitmap tracking.
//! Fragmentation is structurally impossible within each class.
//! Conservation (free + allocated = capacity) holds by construction.
//!
//! Allocations >4096B fall back to direct page-aligned SYS_MAP/SYS_UNMAP.
//!
//! Design follows the same principles as the kernel's TypedPool (Phase 21):
//!   - Thermodynamics: phase-space restriction (fixed slots → no fragmented states)
//!   - Noether: conservation is a structural invariant, not a runtime check
//!   - Biology: process exit reclaims all pages atomically (kernel-side apoptosis)

use crate::memory;

const PAGE_SIZE: usize = 4096;

/// Heap starts at 0x1100000 (SYNTHOS-080 user workspace, above 16MB).
const HEAP_START: usize = 0x210_0000;

/// Page table flags: PRESENT | WRITABLE | USER_ACCESSIBLE | NO_EXECUTE
const MAP_FLAGS: u64 = 0x8000_0000_0000_0007;

const NUM_CLASSES: usize = 8;
const SIZE_CLASSES: [usize; NUM_CLASSES] = [32, 64, 128, 256, 512, 1024, 2048, 4096];
const MAX_PAGES_PER_CLASS: usize = 8;
const MAX_LARGE_ALLOCS: usize = 8;

const fn slots_per_page(slot_size: usize) -> usize {
    PAGE_SIZE / slot_size
}

const fn max_slots_for_class(slot_size: usize) -> usize {
    slots_per_page(slot_size) * MAX_PAGES_PER_CLASS
}

const fn bitmap_words_needed(slot_size: usize) -> usize {
    (max_slots_for_class(slot_size) + 63) / 64
}

// Maximum bitmap words across all classes (32B class = 128 slots/page × 8 pages = 1024 slots → 16 words)
const MAX_BITMAP_WORDS: usize = bitmap_words_needed(32);

struct SizeClassPool {
    backing_pages: [usize; MAX_PAGES_PER_CLASS],
    num_pages: usize,
    slot_size: usize,
    slots_per_page: usize,
    capacity: usize,
    allocated: usize,
    slot_bitmap: [u64; MAX_BITMAP_WORDS],
}

impl SizeClassPool {
    const fn new(slot_size: usize) -> Self {
        SizeClassPool {
            backing_pages: [0; MAX_PAGES_PER_CLASS],
            num_pages: 0,
            slot_size,
            slots_per_page: slots_per_page(slot_size),
            capacity: 0,
            allocated: 0,
            slot_bitmap: [0; MAX_BITMAP_WORDS],
        }
    }

    fn grow(&mut self, next_vaddr: usize, cap_idx: u64) -> Option<usize> {
        if self.num_pages >= MAX_PAGES_PER_CLASS {
            return None;
        }

        match memory::map_page_auto(next_vaddr as u64, MAP_FLAGS, cap_idx) {
            Ok(_) => {
                self.backing_pages[self.num_pages] = next_vaddr;
                self.num_pages += 1;
                self.capacity += self.slots_per_page;
                Some(next_vaddr + PAGE_SIZE)
            }
            Err(_) => None,
        }
    }

    fn allocate(&mut self) -> Option<*mut u8> {
        if self.allocated >= self.capacity {
            return None;
        }

        let bitmap_words = (self.capacity + 63) / 64;
        for w in 0..bitmap_words {
            let word = self.slot_bitmap[w];
            if word != u64::MAX {
                let bit = (!word).trailing_zeros() as usize;
                let slot_index = w * 64 + bit;
                if slot_index >= self.capacity {
                    break;
                }
                self.slot_bitmap[w] |= 1u64 << bit;
                self.allocated += 1;
                return Some(self.slot_vaddr(slot_index));
            }
        }

        None
    }

    fn free_ptr(&mut self, ptr: *mut u8) -> bool {
        let addr = ptr as usize;

        for page_idx in 0..self.num_pages {
            let page_base = self.backing_pages[page_idx];
            if addr >= page_base && addr < page_base + PAGE_SIZE {
                let offset = addr - page_base;
                if offset % self.slot_size != 0 {
                    return false;
                }
                let slot_within_page = offset / self.slot_size;
                let slot_index = page_idx * self.slots_per_page + slot_within_page;

                let word = slot_index / 64;
                let bit = slot_index % 64;
                let mask = 1u64 << bit;

                if (self.slot_bitmap[word] & mask) == 0 {
                    return false;
                }

                self.slot_bitmap[word] &= !mask;
                self.allocated -= 1;
                return true;
            }
        }

        false
    }

    fn slot_vaddr(&self, slot_index: usize) -> *mut u8 {
        let page_index = slot_index / self.slots_per_page;
        let slot_within_page = slot_index % self.slots_per_page;
        let base = self.backing_pages[page_index];
        (base + slot_within_page * self.slot_size) as *mut u8
    }

    fn owns(&self, ptr: *mut u8) -> bool {
        let addr = ptr as usize;
        for i in 0..self.num_pages {
            let page_base = self.backing_pages[i];
            if addr >= page_base && addr < page_base + PAGE_SIZE {
                return true;
            }
        }
        false
    }
}

struct LargeAlloc {
    vaddr: usize,
    num_pages: usize,
}

struct SizeClassAllocator {
    pools: [SizeClassPool; NUM_CLASSES],
    large_allocs: [LargeAlloc; MAX_LARGE_ALLOCS],
    num_large: usize,
    cap_idx: u64,
    next_page_vaddr: usize,
    initialized: bool,
}

impl SizeClassAllocator {
    const fn new() -> Self {
        SizeClassAllocator {
            pools: [
                SizeClassPool::new(32),
                SizeClassPool::new(64),
                SizeClassPool::new(128),
                SizeClassPool::new(256),
                SizeClassPool::new(512),
                SizeClassPool::new(1024),
                SizeClassPool::new(2048),
                SizeClassPool::new(4096),
            ],
            large_allocs: [const {
                LargeAlloc {
                    vaddr: 0,
                    num_pages: 0,
                }
            }; MAX_LARGE_ALLOCS],
            num_large: 0,
            cap_idx: 0,
            next_page_vaddr: HEAP_START,
            initialized: false,
        }
    }
}

static mut ALLOCATOR: SizeClassAllocator = SizeClassAllocator::new();

fn size_class_index(size: usize) -> Option<usize> {
    for (i, &class_size) in SIZE_CLASSES.iter().enumerate() {
        if size <= class_size {
            return Some(i);
        }
    }
    None
}

/// Initialize the heap allocator.
///
/// Must be called once before any allocations. `cap_idx` is the
/// capability table index used for SYS_MAP calls.
pub fn heap_init(cap_idx: u64) {
    unsafe {
        ALLOCATOR.cap_idx = cap_idx;
        ALLOCATOR.next_page_vaddr = HEAP_START;
        ALLOCATOR.num_large = 0;
        ALLOCATOR.initialized = true;
    }
}

/// Allocate `size` bytes with the given alignment.
///
/// Returns a pointer to the allocated memory, or null on failure.
/// Memory is zero-initialized by the kernel.
pub fn heap_alloc(size: usize, align: usize) -> *mut u8 {
    unsafe {
        if !ALLOCATOR.initialized || size == 0 {
            return core::ptr::null_mut();
        }

        let effective_size = if align > size { align } else { size };

        match size_class_index(effective_size) {
            Some(class_idx) => {
                let pool = &mut ALLOCATOR.pools[class_idx];

                if let Some(ptr) = pool.allocate() {
                    return ptr;
                }

                if let Some(new_vaddr) = pool.grow(ALLOCATOR.next_page_vaddr, ALLOCATOR.cap_idx) {
                    ALLOCATOR.next_page_vaddr = new_vaddr;
                    if let Some(ptr) = pool.allocate() {
                        return ptr;
                    }
                }

                core::ptr::null_mut()
            }
            None => alloc_large(effective_size),
        }
    }
}

/// Free previously allocated memory.
///
/// For pool-backed allocations, the slot is returned to its size class.
/// For large allocations, pages are unmapped via SYS_UNMAP.
pub fn heap_free(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }

    unsafe {
        if !ALLOCATOR.initialized {
            return;
        }

        for class_idx in 0..NUM_CLASSES {
            if ALLOCATOR.pools[class_idx].owns(ptr) {
                ALLOCATOR.pools[class_idx].free_ptr(ptr);
                return;
            }
        }

        free_large(ptr);
    }
}

unsafe fn alloc_large(size: usize) -> *mut u8 {
    if ALLOCATOR.num_large >= MAX_LARGE_ALLOCS {
        return core::ptr::null_mut();
    }

    let num_pages = (size + PAGE_SIZE - 1) / PAGE_SIZE;
    let base_vaddr = ALLOCATOR.next_page_vaddr;

    for i in 0..num_pages {
        let vaddr = base_vaddr + i * PAGE_SIZE;
        match memory::map_page_auto(vaddr as u64, MAP_FLAGS, ALLOCATOR.cap_idx) {
            Ok(_) => {}
            Err(_) => {
                for j in 0..i {
                    let _ =
                        memory::unmap_page((base_vaddr + j * PAGE_SIZE) as u64, ALLOCATOR.cap_idx);
                }
                return core::ptr::null_mut();
            }
        }
    }

    ALLOCATOR.next_page_vaddr = base_vaddr + num_pages * PAGE_SIZE;
    ALLOCATOR.large_allocs[ALLOCATOR.num_large] = LargeAlloc {
        vaddr: base_vaddr,
        num_pages,
    };
    ALLOCATOR.num_large += 1;

    base_vaddr as *mut u8
}

unsafe fn free_large(ptr: *mut u8) {
    let addr = ptr as usize;

    for i in 0..ALLOCATOR.num_large {
        if ALLOCATOR.large_allocs[i].vaddr == addr {
            let num_pages = ALLOCATOR.large_allocs[i].num_pages;
            for p in 0..num_pages {
                let _ = memory::unmap_page((addr + p * PAGE_SIZE) as u64, ALLOCATOR.cap_idx);
            }

            // Compact: move last entry into this slot
            ALLOCATOR.num_large -= 1;
            if i < ALLOCATOR.num_large {
                ALLOCATOR.large_allocs[i] = LargeAlloc {
                    vaddr: ALLOCATOR.large_allocs[ALLOCATOR.num_large].vaddr,
                    num_pages: ALLOCATOR.large_allocs[ALLOCATOR.num_large].num_pages,
                };
            }
            return;
        }
    }
}
