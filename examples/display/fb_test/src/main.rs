//! fb_test — framebuffer smoke test
//!
//! Opens the GOP framebuffer, validates dimensions, draws test patterns.

#![no_std]
#![no_main]

use libsynthos::framebuffer::Framebuffer;
use libsynthos::{print, process};

const FB_VADDR: u64 = 0x6F00_0000_0000; // PML4[222]: per-process user MMIO region

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[FB_TEST] Starting framebuffer test\n");

    let mut passed = 0u32;
    let mut failed = 0u32;

    // Test 1: Open framebuffer
    print::str(b"  Test 1: Open framebuffer...");
    let fb = match Framebuffer::open(FB_VADDR) {
        Ok(fb) => {
            print::str(b" OK (");
            print::u64(fb.width() as u64);
            print::str(b"x");
            print::u64(fb.height() as u64);
            print::str(b")\n");
            passed += 1;
            fb
        }
        Err(_) => {
            print::str(b" FAIL\n");
            failed += 1;
            print::str(b"[FB_TEST] Cannot continue without framebuffer\n");
            process::exit(1);
        }
    };

    // Test 2: Validate dimensions
    print::str(b"  Test 2: Dimensions valid...");
    if fb.width() > 0
        && fb.height() > 0
        && fb.width() <= 4096
        && fb.height() <= 4096
        && fb.info.stride >= fb.width() * 4
        && fb.info.bpp == 32
    {
        print::str(b" OK\n");
        passed += 1;
    } else {
        print::str(b" FAIL\n");
        failed += 1;
    }

    // Test 3: Draw a red bar at top (10 pixels tall)
    print::str(b"  Test 3: Draw red bar...");
    fb.fill_rect(0, 0, fb.width(), 10, 0xFF, 0x00, 0x00);
    print::str(b" OK\n");
    passed += 1;

    // Test 4: Draw a green bar below
    print::str(b"  Test 4: Draw green bar...");
    fb.fill_rect(0, 10, fb.width(), 10, 0x00, 0xFF, 0x00);
    print::str(b" OK\n");
    passed += 1;

    // Test 5: Draw a blue bar below
    print::str(b"  Test 5: Draw blue bar...");
    fb.fill_rect(0, 20, fb.width(), 10, 0x00, 0x00, 0xFF);
    print::str(b" OK\n");
    passed += 1;

    // Test 6: Out-of-bounds pixel (should be no-op, not crash)
    print::str(b"  Test 6: Out-of-bounds pixel...");
    fb.put_pixel(fb.width(), fb.height(), 0xFF, 0xFF, 0xFF);
    fb.put_pixel(u32::MAX, u32::MAX, 0xFF, 0xFF, 0xFF);
    print::str(b" OK (no crash)\n");
    passed += 1;

    // Test 7: Fill rect that extends beyond framebuffer (should clip)
    print::str(b"  Test 7: Clipped fill_rect...");
    fb.fill_rect(fb.width() - 5, fb.height() - 5, 100, 100, 0xFF, 0xFF, 0x00);
    print::str(b" OK (clipped)\n");
    passed += 1;

    // Summary
    print::u64(passed as u64);
    print::str(b" passed, ");
    print::u64(failed as u64);
    print::str(b" failed\n");

    if failed == 0 {
        print::str(b"[FB_TEST] ALL TESTS PASSED\n");
        process::exit(0);
    } else {
        print::str(b"[FB_TEST] TESTS FAILED\n");
        process::exit(1);
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"fb_test: PANIC!\n");
    loop {
        core::hint::spin_loop();
    }
}
