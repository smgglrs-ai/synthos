//! Memory syscall test — exercises SYS_MAP and SYS_UNMAP via capability
//!
//! 1. Identifies capability at index 0 (granted at process creation)
//! 2. Maps the capability's physical page to a user virtual address
//! 3. Writes a test pattern, reads it back
//! 4. Unmaps the page
//! 5. Prints result

#![no_std]
#![no_main]

use libsynthos::capabilities::{self, CapabilityInfo};
use libsynthos::memory;
use libsynthos::process;

const USER_MAP_ADDR: u64 = 0x21F_0000;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[MEM-TEST] Starting memory syscall test\n").ok();

    // Step 1: Identify capability at index 0
    let mut info = CapabilityInfo {
        base_addr: 0,
        size: 0,
        permissions: 0,
        owner: 0,
        capability_id: 0,
    };
    match capabilities::identify(0, &mut info) {
        Ok(()) => {
            process::debug_print(b"[MEM-TEST] Cap 0: base=").ok();
            print_hex(info.base_addr);
            process::debug_print(b" size=").ok();
            print_hex(info.size);
            process::debug_print(b" perms=").ok();
            print_hex(info.permissions);
            process::debug_print(b"\n").ok();
        }
        Err(_) => {
            process::debug_print(b"[MEM-TEST] FAIL: cap_identify failed\n").ok();
            process::exit(1);
        }
    }

    // Step 2: Map the capability's physical page to user virtual address
    let frame_idx = info.base_addr / 4096;
    // PageTableFlags: PRESENT(1) | WRITABLE(2) | USER_ACCESSIBLE(4) | NO_EXECUTE(bit63)
    let flags: u64 = 0x8000_0000_0000_0007;
    match memory::map_page(USER_MAP_ADDR, frame_idx, flags, 0) {
        Ok(()) => {
            process::debug_print(b"[MEM-TEST] Mapped ").ok();
            print_hex(USER_MAP_ADDR);
            process::debug_print(b" -> frame ").ok();
            print_hex(frame_idx);
            process::debug_print(b"\n").ok();
        }
        Err(_) => {
            process::debug_print(b"[MEM-TEST] FAIL: map_page failed\n").ok();
            process::exit(1);
        }
    }

    // Step 3: Write test pattern and read back
    let ptr = USER_MAP_ADDR as *mut u64;
    unsafe {
        core::ptr::write_volatile(ptr, 0xDEAD_BEEF_CAFE_BABE);
        let readback = core::ptr::read_volatile(ptr);
        if readback == 0xDEAD_BEEF_CAFE_BABE {
            process::debug_print(b"[MEM-TEST] Write/read OK\n").ok();
        } else {
            process::debug_print(b"[MEM-TEST] FAIL: readback mismatch\n").ok();
            process::exit(1);
        }
    }

    // Step 4: Unmap the page
    match memory::unmap_page(USER_MAP_ADDR, 0) {
        Ok(()) => {
            process::debug_print(b"[MEM-TEST] Unmapped OK\n").ok();
        }
        Err(_) => {
            process::debug_print(b"[MEM-TEST] FAIL: unmap failed\n").ok();
            process::exit(1);
        }
    }

    // Step 5: Report success
    process::debug_print(b"MEMORY_OK\n").ok();
    process::exit(0);
}

fn print_hex(val: u64) {
    let mut buf = [b'0'; 16];
    let mut v = val;
    for i in (0..16).rev() {
        let nibble = (v & 0xf) as u8;
        buf[i] = if nibble < 10 {
            b'0' + nibble
        } else {
            b'a' + nibble - 10
        };
        v >>= 4;
    }
    process::debug_print(&buf).ok();
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[MEM-TEST] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
