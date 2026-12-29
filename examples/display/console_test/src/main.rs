//! console_test — exercise the console service structured protocol
//!
//! Connects to console, writes styled text, moves cursor, tests
//! erase/fill/scroll, queries size. Reports results to serial.

#![no_std]
#![no_main]

use libsynthos::console::{ConsoleClient, Rgb, STYLE_BOLD, STYLE_DIM, STYLE_UNDERLINE};
use libsynthos::{print, process};

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[CON_TEST] Starting console test\n");

    let mut passed = 0u32;
    let mut failed = 0u32;

    // Test 1: Connect to console (wait for service)
    print::str(b"  Test 1: Connect to console...");
    let mut con_opt: Option<ConsoleClient> = None;
    for _ in 0..2000 {
        match ConsoleClient::connect() {
            Ok(c) => {
                con_opt = Some(c);
                break;
            }
            Err(_) => process::yield_now(),
        }
    }
    let con = match con_opt {
        Some(c) => {
            print::str(b" OK\n");
            passed += 1;
            c
        }
        None => {
            print::str(b" FAIL (timeout)\n");
            failed += 1;
            print::str(b"[CON_TEST] Cannot continue without console\n");
            report(passed, failed);
            process::exit(1);
        }
    };

    // Test 2: Get size
    print::str(b"  Test 2: Get size...");
    match con.get_size() {
        Ok((cols, rows)) => {
            if cols > 0 && rows > 0 && cols <= 200 && rows <= 100 {
                print::str(b" OK (");
                print::u64(cols as u64);
                print::str(b"x");
                print::u64(rows as u64);
                print::str(b")\n");
                passed += 1;
            } else {
                print::str(b" FAIL (bad dims)\n");
                failed += 1;
            }
        }
        Err(_) => {
            print::str(b" FAIL (IPC error)\n");
            failed += 1;
        }
    }

    // Test 3: Clear screen
    print::str(b"  Test 3: Clear...");
    match con.clear() {
        Ok(()) => {
            print::str(b" OK\n");
            passed += 1;
        }
        Err(_) => {
            print::str(b" FAIL\n");
            failed += 1;
        }
    }

    // Test 4: Write plain text
    print::str(b"  Test 4: Write text...");
    match con.write(b"Hello from SynthOS console!") {
        Ok(()) => {
            print::str(b" OK\n");
            passed += 1;
        }
        Err(_) => {
            print::str(b" FAIL\n");
            failed += 1;
        }
    }

    // Test 5: Set style and write colored text
    print::str(b"  Test 5: Styled write...");
    let ok = con
        .style(Rgb::new(0x55, 0xFF, 0x55), Rgb::new(0, 0, 0), STYLE_BOLD)
        .is_ok()
        && con.cursor_to(0, 2).is_ok()
        && con.write(b"Green bold text").is_ok();
    if ok {
        print::str(b" OK\n");
        passed += 1;
    } else {
        print::str(b" FAIL\n");
        failed += 1;
    }

    // Test 6: Write styled at position (one-shot)
    print::str(b"  Test 6: Write styled at...");
    match con.write_styled(
        0,
        4,
        Rgb::new(0xFF, 0x55, 0x55),
        Rgb::new(0, 0, 0x33),
        STYLE_UNDERLINE,
        b"Red underlined on dark blue",
    ) {
        Ok(()) => {
            print::str(b" OK\n");
            passed += 1;
        }
        Err(_) => {
            print::str(b" FAIL\n");
            failed += 1;
        }
    }

    // Test 7: Cursor save/restore
    print::str(b"  Test 7: Cursor save/restore...");
    let ok = con.cursor_to(10, 6).is_ok()
        && con.cursor_save().is_ok()
        && con.cursor_to(0, 7).is_ok()
        && con
            .write(b"(after restore, text should be at 10,6)")
            .is_ok()
        && con.cursor_restore().is_ok()
        && con.write(b"RESTORED").is_ok();
    if ok {
        print::str(b" OK\n");
        passed += 1;
    } else {
        print::str(b" FAIL\n");
        failed += 1;
    }

    // Test 8: Fill region
    print::str(b"  Test 8: Fill region...");
    match con.fill(
        0,
        9,
        20,
        2,
        b'#',
        Rgb::new(0xFF, 0xFF, 0x55),
        Rgb::new(0x33, 0x00, 0x33),
    ) {
        Ok(()) => {
            print::str(b" OK\n");
            passed += 1;
        }
        Err(_) => {
            print::str(b" FAIL\n");
            failed += 1;
        }
    }

    // Test 9: Erase line
    print::str(b"  Test 9: Erase line...");
    let ok = con.cursor_to(5, 12).is_ok()
        && con.write(b"VISIBLE text VISIBLE").is_ok()
        && con.cursor_to(5, 12).is_ok()
        && con.erase(1).is_ok(); // erase to end of line
    if ok {
        print::str(b" OK\n");
        passed += 1;
    } else {
        print::str(b" FAIL\n");
        failed += 1;
    }

    // Test 10: Scroll
    print::str(b"  Test 10: Scroll...");
    let ok = con
        .style(Rgb::new(0xAA, 0xAA, 0xAA), Rgb::new(0, 0, 0), 0)
        .is_ok()
        && con.cursor_to(0, 14).is_ok()
        && con.write(b"Line before scroll").is_ok()
        && con.scroll(0, 1).is_ok(); // scroll up 1
    if ok {
        print::str(b" OK\n");
        passed += 1;
    } else {
        print::str(b" FAIL\n");
        failed += 1;
    }

    // Test 11: Dim text
    print::str(b"  Test 11: Dim style...");
    match con.write_styled(
        0,
        15,
        Rgb::new(0xAA, 0xAA, 0xAA),
        Rgb::new(0, 0, 0),
        STYLE_DIM,
        b"This text should be dim",
    ) {
        Ok(()) => {
            print::str(b" OK\n");
            passed += 1;
        }
        Err(_) => {
            print::str(b" FAIL\n");
            failed += 1;
        }
    }

    // Test 12: 24-bit true color gradient
    print::str(b"  Test 12: True color gradient...");
    let mut gradient_ok = true;
    let mut i: u8 = 0;
    while i < 20 {
        let r = i * 12;
        let g = 50;
        let b = 255 - i * 12;
        if con
            .write_styled(i as u16, 17, Rgb::new(r, g, b), Rgb::new(0, 0, 0), 0, b"#")
            .is_err()
        {
            gradient_ok = false;
            break;
        }
        i += 1;
    }
    if gradient_ok {
        print::str(b" OK\n");
        passed += 1;
    } else {
        print::str(b" FAIL\n");
        failed += 1;
    }

    report(passed, failed);

    // Hold framebuffer content for external screendump capture
    for _ in 0..5000 {
        process::yield_now();
    }

    if failed == 0 {
        process::exit(0);
    } else {
        process::exit(1);
    }
}

fn report(passed: u32, failed: u32) {
    print::u64(passed as u64);
    print::str(b" passed, ");
    print::u64(failed as u64);
    print::str(b" failed\n");
    if failed == 0 {
        print::str(b"[CON_TEST] ALL TESTS PASSED\n");
    } else {
        print::str(b"[CON_TEST] TESTS FAILED\n");
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"console_test: PANIC!\n");
    loop {
        core::hint::spin_loop();
    }
}
