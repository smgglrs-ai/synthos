//! IFC adversarial test
//!
//! This process has security_label = 0b10 (Internal category).
//! It verifies that Bell-LaPadula no-write-down is enforced:
//! - IPC to label-0 (unclassified) processes MUST be denied
//! - The denial must return PermissionDenied, not hang or crash

#![no_std]
#![no_main]

use libsynthos::{ipc, process, services};

fn print_str(s: &[u8]) {
    process::debug_print(s).ok();
}

fn print_u64(val: u64) {
    let mut buf = [b'0'; 20];
    let mut v = val;
    if v == 0 {
        process::debug_print(b"0").ok();
        return;
    }
    let mut i = 19;
    while v > 0 {
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if i == 0 {
            break;
        }
        i -= 1;
    }
    process::debug_print(&buf[i + 1..]).ok();
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print_str(b"[IFC_TEST] Starting (label=Internal)\n");

    let mut passed = 0u32;
    let mut failed = 0u32;

    // Test 1: IPC to StorageServer (label 0) MUST BE DENIED
    // We have label 0b10 (Internal), StorageServer has label 0 (unclassified).
    // Bell-LaPadula: (0b10 & !0b00) = 0b10 ≠ 0 → DENIED
    print_str(b"  Test 1: IPC to label-0 service (expect DENIED)...");
    match services::lookup(b"fs") {
        Ok(fs_pid) => {
            let target = libsynthos::ProcessId::new(fs_pid);
            let req = [5u8, 0]; // FS_CMD_STAT fd=0
            match ipc::call(target, &req) {
                Ok(_) => {
                    print_str(b" FAIL (IPC should have been denied!)\n");
                    failed += 1;
                }
                Err(_) => {
                    print_str(b" OK (denied as expected)\n");
                    passed += 1;
                }
            }
        }
        Err(_) => {
            print_str(b" SKIP (no fs service)\n");
        }
    }

    // Test 2: IPC to NVMe driver (label 0) MUST BE DENIED
    print_str(b"  Test 2: IPC to NVMe (expect DENIED)...");
    match services::lookup(b"blk0") {
        Ok(blk_pid) => {
            let target = libsynthos::ProcessId::new(blk_pid);
            let req = [3u8]; // BLK_CMD_CAPACITY
            match ipc::call(target, &req) {
                Ok(_) => {
                    print_str(b" FAIL (IPC should have been denied!)\n");
                    failed += 1;
                }
                Err(_) => {
                    print_str(b" OK (denied as expected)\n");
                    passed += 1;
                }
            }
        }
        Err(_) => {
            print_str(b" SKIP (no blk0 service)\n");
        }
    }

    // Test 3: IPC send (not call) to label-0 MUST BE DENIED
    print_str(b"  Test 3: Send to label-0 (expect DENIED)...");
    match services::lookup(b"fs") {
        Ok(fs_pid) => {
            let target = libsynthos::ProcessId::new(fs_pid);
            match ipc::send(target, &[0u8]) {
                Ok(()) => {
                    print_str(b" FAIL (send should have been denied!)\n");
                    failed += 1;
                }
                Err(_) => {
                    print_str(b" OK (denied as expected)\n");
                    passed += 1;
                }
            }
        }
        Err(_) => {
            print_str(b" SKIP\n");
        }
    }

    print_str(b"\n  IFC Results: ");
    print_u64(passed as u64);
    print_str(b" passed, ");
    print_u64(failed as u64);
    print_str(b" failed\n");

    if failed == 0 {
        print_str(b"[IFC_TEST] ALL IFC TESTS PASSED\n");
    } else {
        print_str(b"[IFC_TEST] IFC TESTS FAILED - SECURITY VIOLATION\n");
    }

    process::exit(if failed == 0 { 0 } else { 1 });
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print_str(b"[IFC_TEST] PANIC!\n");
    loop {
        core::hint::spin_loop();
    }
}
