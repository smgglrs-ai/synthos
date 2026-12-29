//! Heap allocator test — exercises the user-space size-class pool allocator
//!
//! 1. Initializes the heap with capability index 0
//! 2. Allocates 64 bytes, writes a pattern, reads back
//! 3. Allocates another 64 bytes, verifies different address
//! 4. Frees first allocation, re-allocates, verifies address reuse
//! 5. Allocates different size classes (32, 256, 1024)
//! 6. Frees in non-LIFO order to exercise bitmap-based freeing
//! 7. Allocates across page boundary (4096 bytes)
//! 8. Prints HEAP_OK on success

#![no_std]
#![no_main]

use libsynthos::alloc;
use libsynthos::process;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[HEAP] Starting heap allocator test\n").ok();

    // Step 1: Initialize heap with capability index 0
    alloc::heap_init(0);
    process::debug_print(b"[HEAP] Heap initialized\n").ok();

    // Step 2: Allocate 64 bytes, write pattern, read back
    let ptr1 = alloc::heap_alloc(64, 8);
    if ptr1.is_null() {
        process::debug_print(b"[HEAP] FAIL: first alloc returned null\n").ok();
        process::exit(1);
    }

    unsafe {
        let slice = core::slice::from_raw_parts_mut(ptr1, 64);
        for (i, byte) in slice.iter_mut().enumerate() {
            *byte = (i & 0xFF) as u8;
        }
        for (i, byte) in slice.iter().enumerate() {
            if *byte != (i & 0xFF) as u8 {
                process::debug_print(b"[HEAP] FAIL: pattern mismatch\n").ok();
                process::exit(1);
            }
        }
    }
    process::debug_print(b"[HEAP] Alloc 1: write/read OK\n").ok();

    // Step 3: Allocate another 64 bytes, verify different address
    let ptr2 = alloc::heap_alloc(64, 8);
    if ptr2.is_null() {
        process::debug_print(b"[HEAP] FAIL: second alloc returned null\n").ok();
        process::exit(1);
    }
    if ptr2 == ptr1 {
        process::debug_print(b"[HEAP] FAIL: second alloc same address\n").ok();
        process::exit(1);
    }
    process::debug_print(b"[HEAP] Alloc 2: different address OK\n").ok();

    // Step 4: Free first allocation, re-allocate, verify reuse
    alloc::heap_free(ptr1);
    let ptr1_reuse = alloc::heap_alloc(64, 8);
    if ptr1_reuse.is_null() {
        process::debug_print(b"[HEAP] FAIL: realloc after free returned null\n").ok();
        process::exit(1);
    }
    if ptr1_reuse != ptr1 {
        process::debug_print(b"[HEAP] FAIL: freed slot not reused\n").ok();
        process::exit(1);
    }
    process::debug_print(b"[HEAP] Free/reuse: slot reused OK\n").ok();

    // Step 5: Allocate different size classes
    let ptr_small = alloc::heap_alloc(32, 8);
    let ptr_medium = alloc::heap_alloc(256, 8);
    let ptr_large = alloc::heap_alloc(1024, 8);
    if ptr_small.is_null() || ptr_medium.is_null() || ptr_large.is_null() {
        process::debug_print(b"[HEAP] FAIL: multi-class alloc returned null\n").ok();
        process::exit(1);
    }
    // Verify they're in different size class regions (non-overlapping)
    unsafe {
        core::ptr::write_volatile(ptr_small, 0x11);
        core::ptr::write_volatile(ptr_medium, 0x22);
        core::ptr::write_volatile(ptr_large, 0x33);
        if core::ptr::read_volatile(ptr_small) != 0x11
            || core::ptr::read_volatile(ptr_medium) != 0x22
            || core::ptr::read_volatile(ptr_large) != 0x33
        {
            process::debug_print(b"[HEAP] FAIL: multi-class write/read\n").ok();
            process::exit(1);
        }
    }
    process::debug_print(b"[HEAP] Multi-class alloc: OK\n").ok();

    // Step 6: Free in non-LIFO order (medium, small, large)
    alloc::heap_free(ptr_medium);
    alloc::heap_free(ptr_small);
    alloc::heap_free(ptr_large);

    // Re-allocate to verify freed slots are reusable
    let ptr_small2 = alloc::heap_alloc(32, 8);
    let ptr_medium2 = alloc::heap_alloc(256, 8);
    let ptr_large2 = alloc::heap_alloc(1024, 8);
    if ptr_small2.is_null() || ptr_medium2.is_null() || ptr_large2.is_null() {
        process::debug_print(b"[HEAP] FAIL: realloc after non-LIFO free\n").ok();
        process::exit(1);
    }
    if ptr_small2 != ptr_small || ptr_medium2 != ptr_medium || ptr_large2 != ptr_large {
        process::debug_print(b"[HEAP] FAIL: non-LIFO freed slots not reused\n").ok();
        process::exit(1);
    }
    alloc::heap_free(ptr_small2);
    alloc::heap_free(ptr_medium2);
    alloc::heap_free(ptr_large2);
    process::debug_print(b"[HEAP] Non-LIFO free/reuse: OK\n").ok();

    // Step 7: Allocate across page boundary — 4096 bytes (one full page class)
    let ptr_page = alloc::heap_alloc(4096, 8);
    if ptr_page.is_null() {
        process::debug_print(b"[HEAP] FAIL: page-size alloc returned null\n").ok();
        process::exit(1);
    }
    unsafe {
        core::ptr::write_volatile(ptr_page, 0xAA);
        core::ptr::write_volatile(ptr_page.add(4095), 0xBB);
        let first = core::ptr::read_volatile(ptr_page);
        let last = core::ptr::read_volatile(ptr_page.add(4095));
        if first != 0xAA || last != 0xBB {
            process::debug_print(b"[HEAP] FAIL: page-size readback\n").ok();
            process::exit(1);
        }
    }
    alloc::heap_free(ptr_page);
    process::debug_print(b"[HEAP] Page-size alloc/free: OK\n").ok();

    // Clean up remaining allocations
    alloc::heap_free(ptr1_reuse);
    alloc::heap_free(ptr2);

    // Step 8: Success
    process::debug_print(b"HEAP_OK\n").ok();
    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[HEAP] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
