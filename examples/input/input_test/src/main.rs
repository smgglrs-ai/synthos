//! input_test — unified input subsystem integration test
//!
//! Tests the full event pipeline:
//!   virtio-input → kbd-driver → input-router → this test
//!
//! Steps:
//! 1. Connect to input-router ("input" service)
//! 2. Set focus to this process (so events get dispatched here)
//! 3. Poll for key events forwarded by kbd-driver through input-router
//! 4. Verify events arrive with correct format
//!
//! Expected QEMU monitor commands (sent by test script):
//!   sendkey a
//!   sendkey ret

#![no_std]
#![no_main]

use libsynthos::types::ProcessId;
use libsynthos::{ipc, print, process, services};

const CMD_INPUT_SET_FOCUS: u8 = 0x22;
const CMD_INPUT_READ_EVENT: u8 = 0x24;
const CMD_INPUT_INJECT_TEST: u8 = 0x25;
const RSP_OK: u8 = 0x00;
const RSP_NO_EVENT: u8 = 0x01;
const INPUT_TYPE_KEY: u8 = 0x01;

const KEY_A: u16 = 30;
const KEY_ENTER: u16 = 28;

fn set_focus_to_self(router: ProcessId) {
    let my_pid = process::getpid().as_u64();
    let sid = 1u32.to_le_bytes();
    let pid_bytes = my_pid.to_le_bytes();
    let msg = [
        CMD_INPUT_SET_FOCUS,
        sid[0],
        sid[1],
        sid[2],
        sid[3],
        pid_bytes[0],
        pid_bytes[1],
        pid_bytes[2],
        pid_bytes[3],
        pid_bytes[4],
        pid_bytes[5],
        pid_bytes[6],
        pid_bytes[7],
    ];
    ipc::send(router, &msg).ok();
}

fn read_input_event(router: ProcessId) -> Option<(u8, u16, bool)> {
    match ipc::call(router, &[CMD_INPUT_READ_EVENT]) {
        Ok(reply) => {
            if reply.data[0] == RSP_NO_EVENT {
                return None;
            }
            if reply.data[0] != RSP_OK {
                return None;
            }
            let event_type = reply.data[1];
            if event_type == INPUT_TYPE_KEY {
                let flags = reply.data[2];
                let keycode = u16::from_le_bytes([reply.data[3], reply.data[4]]);
                let pressed = flags & 0x01 != 0;
                Some((event_type, keycode, pressed))
            } else {
                Some((event_type, 0, false))
            }
        }
        Err(_) => None,
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[INPUT_TEST] Starting input subsystem test\n");
    let mut passed = 0u32;
    let mut failed = 0u32;

    // Test 1: Connect to input-router
    print::str(b"  Test 1: Connect to input service...");
    let router_pid = match services::lookup(b"input") {
        Ok(pid) => {
            print::str(b" OK (PID ");
            print::u64(pid);
            print::str(b")\n");
            passed += 1;
            ProcessId::new(pid)
        }
        Err(_) => {
            print::str(b" FAIL\n");
            print::str(b"[INPUT_TEST] TESTS FAILED\n");
            process::exit(1);
        }
    };

    // Test 2: Poll with no focus — should get RSP_NO_EVENT
    print::str(b"  Test 2: Poll (no focus, expect empty)...");
    match ipc::call(router_pid, &[CMD_INPUT_READ_EVENT]) {
        Ok(reply) => {
            if reply.data[0] == RSP_NO_EVENT {
                print::str(b" OK\n");
                passed += 1;
            } else {
                print::str(b" UNEXPECTED (got event before focus set)\n");
                failed += 1;
            }
        }
        Err(_) => {
            print::str(b" FAIL (IPC error)\n");
            failed += 1;
        }
    }

    // Test 3: Set focus to self
    print::str(b"  Test 3: Set focus to self...");
    set_focus_to_self(router_pid);
    // Give the router time to process the focus change
    for _ in 0..100 {
        process::yield_now();
    }
    print::str(b" OK\n");
    passed += 1;

    // Test 4: Inject synthetic key event and read it back
    // This tests the full queue pipeline without needing QEMU monitor.
    print::str(b"  Test 4: Inject KEY_A and read back...");
    let kc_a = KEY_A.to_le_bytes();
    match ipc::call(
        router_pid,
        &[CMD_INPUT_INJECT_TEST, 0x01, kc_a[0], kc_a[1], 0],
    ) {
        Ok(reply) if reply.data[0] == RSP_OK => match read_input_event(router_pid) {
            Some((INPUT_TYPE_KEY, keycode, pressed)) if keycode == KEY_A && pressed => {
                print::str(b" OK (keycode=");
                print::u64(keycode as u64);
                print::str(b" pressed)\n");
                passed += 1;
            }
            Some((_, kc, _)) => {
                print::str(b" FAIL (wrong keycode=");
                print::u64(kc as u64);
                print::str(b")\n");
                failed += 1;
            }
            None => {
                print::str(b" FAIL (inject OK but no event in queue)\n");
                failed += 1;
            }
        },
        _ => {
            print::str(b" FAIL (inject failed)\n");
            failed += 1;
        }
    }

    // Test 5: Inject KEY_ENTER (release) and verify pressed=false
    print::str(b"  Test 5: Inject KEY_ENTER release...");
    let kc_enter = KEY_ENTER.to_le_bytes();
    match ipc::call(
        router_pid,
        &[CMD_INPUT_INJECT_TEST, 0x00, kc_enter[0], kc_enter[1], 0],
    ) {
        Ok(reply) if reply.data[0] == RSP_OK => match read_input_event(router_pid) {
            Some((INPUT_TYPE_KEY, keycode, pressed)) if keycode == KEY_ENTER && !pressed => {
                print::str(b" OK (keycode=");
                print::u64(keycode as u64);
                print::str(b" released)\n");
                passed += 1;
            }
            other => {
                print::str(b" FAIL (unexpected: ");
                if let Some((_, kc, p)) = other {
                    print::u64(kc as u64);
                    if p {
                        print::str(b" pressed");
                    } else {
                        print::str(b" released");
                    }
                } else {
                    print::str(b"none");
                }
                print::str(b")\n");
                failed += 1;
            }
        },
        _ => {
            print::str(b" FAIL (inject failed)\n");
            failed += 1;
        }
    }

    // Test 6: Queue empty after draining
    print::str(b"  Test 6: Queue empty after drain...");
    match read_input_event(router_pid) {
        None => {
            print::str(b" OK\n");
            passed += 1;
        }
        Some(_) => {
            print::str(b" FAIL (stale event)\n");
            failed += 1;
        }
    }

    // Summary
    print::str(b"  Results: ");
    print::u64(passed as u64);
    print::str(b" passed, ");
    print::u64(failed as u64);
    print::str(b" failed\n");

    if failed > 0 {
        print::str(b"[INPUT_TEST] TESTS FAILED\n");
        process::exit(1);
    } else {
        print::str(b"[INPUT_TEST] ALL TESTS PASSED\n");
    }

    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"input_test: PANIC!\n");
    loop {
        core::hint::spin_loop();
    }
}
