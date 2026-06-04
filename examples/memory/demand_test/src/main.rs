//! Demand paging test — exercises lazy stack growth
//!
//! The kernel maps only 16KB (4 pages) at the top of the 64KB stack region.
//! This test allocates a large local array that pushes RSP below the initial
//! mapping, triggering the demand paging page fault handler. If the handler
//! works, the write succeeds and the process continues.

#![no_std]
#![no_main]

use libsynthos::process;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[DEMAND] Starting demand paging test\n").ok();

    // Phase 1: Basic stack usage within initial 16KB — should not fault
    let small: [u8; 128] = [0xAA; 128];
    if small[0] == 0xAA && small[127] == 0xAA {
        process::debug_print(b"[DEMAND] Small stack OK\n").ok();
    }

    // Phase 2: Force demand paging by using more than 16KB of stack.
    // This pushes RSP into pages that were not eagerly mapped.
    // Use a function call to ensure the compiler doesn't optimize it away.
    let result = use_deep_stack();
    if result == 0x42 {
        process::debug_print(b"[DEMAND] Deep stack OK\n").ok();
    } else {
        process::debug_print(b"[DEMAND] FAIL: deep stack returned wrong value\n").ok();
        process::exit(1);
    }

    process::debug_print(b"DEMAND_OK\n").ok();
    process::exit(0);
}

/// Use >16KB of stack to trigger demand paging.
#[inline(never)]
fn use_deep_stack() -> u8 {
    // 20KB array — exceeds the initial 16KB mapping
    let mut big: [u8; 20480] = [0; 20480];

    // Write a pattern to force actual memory access (prevent optimization)
    big[0] = 0x42;
    big[4096] = 0x43;
    big[8192] = 0x44;
    big[16384] = 0x45;
    big[20479] = 0x46;

    // Read back to verify
    unsafe {
        core::ptr::read_volatile(&big[0])
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[DEMAND] PANIC!\n").ok();
    loop { core::hint::spin_loop(); }
}
