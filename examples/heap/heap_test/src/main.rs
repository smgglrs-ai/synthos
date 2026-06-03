//! Heap allocator test — exercises the user-space bump allocator
//!
//! 1. Initializes the heap with capability index 0
//! 2. Allocates 64 bytes, writes a pattern, reads back
//! 3. Allocates another 64 bytes, verifies different address
//! 4. Allocates across page boundary (>4KB total)
//! 5. Prints HEAP_OK on success

#![no_std]
#![no_main]

use libsynthos::process;
use libsynthos::alloc;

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

    // Step 4: Allocate across page boundary — allocate enough to cross 4KB
    // First alloc was at HEAP_START (0x4000_0000), used 128 bytes total so far.
    // Allocate 4096 bytes to force a second page mapping.
    let ptr3 = alloc::heap_alloc(4096, 8);
    if ptr3.is_null() {
        process::debug_print(b"[HEAP] FAIL: cross-page alloc returned null\n").ok();
        process::exit(1);
    }
    // Write to both ends of the large allocation
    unsafe {
        core::ptr::write_volatile(ptr3, 0xAA);
        core::ptr::write_volatile(ptr3.add(4095), 0xBB);
        let first = core::ptr::read_volatile(ptr3);
        let last = core::ptr::read_volatile(ptr3.add(4095));
        if first != 0xAA || last != 0xBB {
            process::debug_print(b"[HEAP] FAIL: cross-page readback\n").ok();
            process::exit(1);
        }
    }
    process::debug_print(b"[HEAP] Alloc 3: cross-page OK\n").ok();

    // Step 5: Success
    process::debug_print(b"HEAP_OK\n").ok();
    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[HEAP] PANIC!\n").ok();
    loop { core::hint::spin_loop(); }
}
