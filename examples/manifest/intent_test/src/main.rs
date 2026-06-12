//! Intent enforcement test (Phase 26)
//!
//! This program has a manifest allowing IPC to PID 2 only.
//! It verifies that:
//! 1. Sending to PID 2 succeeds (allowed by manifest)
//! 2. Sending to PID 3 fails with ManifestDenied

#![no_std]
#![no_main]

use libsynthos::process;
use libsynthos::ipc;
use libsynthos::types::ProcessId;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[INTENT-TEST] Starting manifest enforcement test\n").ok();

    // Test 1: Send to PID 2 (allowed by manifest)
    process::debug_print(b"[INTENT-TEST] Test 1: Send to allowed PID 2... ").ok();
    let r1 = ipc::send(ProcessId::new(2), &[0x42, 0x00, 0x00, 0x00]);
    if r1.is_ok() {
        process::debug_print(b"PASS\n").ok();
    } else {
        process::debug_print(b"FAIL\n").ok();
    }

    // Test 2: Send to PID 3 (NOT in manifest — should be denied)
    process::debug_print(b"[INTENT-TEST] Test 2: Send to denied PID 3... ").ok();
    let r2 = ipc::send(ProcessId::new(3), &[0x42, 0x00, 0x00, 0x00]);
    match r2 {
        Err(libsynthos::types::SyscallError::ManifestDenied) => {
            process::debug_print(b"PASS (manifest denied)\n").ok();
        }
        Ok(()) => {
            process::debug_print(b"FAIL (should have been denied)\n").ok();
        }
        Err(_) => {
            process::debug_print(b"FAIL (wrong error)\n").ok();
        }
    }

    process::debug_print(b"[INTENT-TEST] Test complete\n").ok();
    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[INTENT-TEST] PANIC\n").ok();
    process::exit(1);
}
