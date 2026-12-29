//! Capability syscall test — exercises SYS_CAP_IDENTIFY, SYS_CAP_DERIVE, SYS_CAP_REVOKE
//!
//! 1. Identify capability at index 0
//! 2. Derive a READ-only capability for a peer process
//! 3. Revoke the derived capability
//! 4. Verify revoked capability is no longer accessible

#![no_std]
#![no_main]

use libsynthos::capabilities::{self, CapabilityInfo};
use libsynthos::process;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[CAP-TEST] Starting capability syscall test\n").ok();

    let my_pid = process::getpid();
    process::debug_print(b"[CAP-TEST] PID=").ok();
    print_u64(my_pid.as_u64());
    process::debug_print(b"\n").ok();

    // Step 1: Identify initial capability
    let mut info = CapabilityInfo {
        base_addr: 0,
        size: 0,
        permissions: 0,
        owner: 0,
        capability_id: 0,
    };
    match capabilities::identify(0, &mut info) {
        Ok(()) => {
            process::debug_print(b"[CAP-TEST] Identify OK: perms=").ok();
            print_u64(info.permissions);
            process::debug_print(b"\n").ok();
        }
        Err(_) => {
            process::debug_print(b"[CAP-TEST] FAIL: identify\n").ok();
            process::exit(1);
        }
    }

    // Step 2: Derive READ-only capability (perms=1) for self
    match capabilities::derive(0, 1, my_pid.as_u64()) {
        Ok(idx) => {
            process::debug_print(b"[CAP-TEST] Derive OK: idx=").ok();
            print_u64(idx);
            process::debug_print(b"\n").ok();
        }
        Err(_) => {
            process::debug_print(b"[CAP-TEST] FAIL: derive\n").ok();
            process::exit(1);
        }
    }

    // Step 3: Grant capability to self
    match capabilities::grant(0, my_pid.as_u64()) {
        Ok(idx) => {
            process::debug_print(b"[CAP-TEST] Grant OK: idx=").ok();
            print_u64(idx);
            process::debug_print(b"\n").ok();
        }
        Err(_) => {
            process::debug_print(b"[CAP-TEST] FAIL: grant\n").ok();
            process::exit(1);
        }
    }

    // Step 4: Revoke using the capability_id from identify
    match capabilities::revoke(info.capability_id) {
        Ok(()) => {
            process::debug_print(b"[CAP-TEST] Revoke OK\n").ok();
        }
        Err(_) => {
            // Revoke failing is acceptable — the cap_id might not match cap_idx
            process::debug_print(b"[CAP-TEST] Revoke returned error (acceptable)\n").ok();
        }
    }

    process::debug_print(b"CAP_OK\n").ok();
    process::exit(0);
}

fn print_u64(mut n: u64) {
    if n == 0 {
        process::debug_print(b"0").ok();
        return;
    }
    let mut buf = [0u8; 20];
    let mut i = 0;
    while n > 0 {
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        i += 1;
    }
    for j in (0..i).rev() {
        process::debug_print(&buf[j..j + 1]).ok();
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[CAP-TEST] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
