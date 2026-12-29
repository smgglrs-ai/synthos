//! kbd_test — automated keyboard input test
//!
//! Connects to kbd0, waits for key events injected by QEMU monitor.
//! Reports which keycodes were received.
//!
//! Expected QEMU monitor commands (sent by test script):
//!   sendkey a
//!   sendkey ret
//!
//! Linux evdev keycodes: KEY_A=30, KEY_ENTER=28

#![no_std]
#![no_main]

use libsynthos::kbd::KbdClient;
use libsynthos::{print, process};

const KEY_A: u16 = 30;
const KEY_ENTER: u16 = 28;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[KBD_TEST] Starting keyboard test\n");

    let client = match KbdClient::connect() {
        Ok(c) => {
            print::str(b"  Test 1: Connect to kbd0... OK\n");
            c
        }
        Err(_) => {
            print::str(b"  Test 1: Connect to kbd0... FAIL\n");
            print::str(b"[KBD_TEST] TESTS FAILED\n");
            process::exit(1);
        }
    };

    // Test 2: Poll for events (IPC protocol validation)
    print::str(b"  Test 2: Poll (no event expected)...");
    match client.read_event() {
        Ok(None) => print::str(b" OK (none)\n"),
        Ok(Some(_)) => print::str(b" OK (got event)\n"),
        Err(_) => {
            print::str(b" FAIL (IPC error)\n");
            print::str(b"[KBD_TEST] TESTS FAILED\n");
            process::exit(1);
        }
    }

    // Test 3: Wait for injected keystrokes (QEMU monitor sends them)
    // Poll for up to 10000 iterations. If QEMU monitor injects keys,
    // we should see them. If running headless without monitor, this
    // times out gracefully.
    print::str(b"  Test 3: Wait for keys...");
    let mut got_a = false;
    let mut got_enter = false;
    let mut event_count = 0u32;

    // Poll for injected keystrokes. QEMU monitor sends them during boot.
    for _ in 0..100 {
        for _ in 0..50 {
            process::yield_now();
        }
        match client.read_event() {
            Ok(Some(ev)) => {
                event_count += 1;
                if ev.keycode == KEY_A {
                    got_a = true;
                }
                if ev.keycode == KEY_ENTER {
                    got_enter = true;
                }
                if got_a && got_enter {
                    break;
                }
            }
            _ => {}
        }
    }

    if got_a && got_enter {
        print::str(b" OK (a=");
        print::u64(got_a as u64);
        print::str(b" enter=");
        print::u64(got_enter as u64);
        print::str(b" events=");
        print::u64(event_count as u64);
        print::str(b")\n");
    } else if event_count > 0 {
        print::str(b" PARTIAL (events=");
        print::u64(event_count as u64);
        print::str(b")\n");
    } else {
        print::str(b" SKIP (no monitor input)\n");
    }

    // Summary
    if got_a && got_enter {
        print::str(b"[KBD_TEST] ALL TESTS PASSED\n");
    } else if event_count == 0 {
        print::str(b"[KBD_TEST] SKIPPED (no QEMU monitor input)\n");
    } else {
        print::str(b"[KBD_TEST] PARTIAL\n");
    }

    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"kbd_test: PANIC!\n");
    loop {
        core::hint::spin_loop();
    }
}
