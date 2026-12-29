//! Block device test — verifies virtio-blk read/write via blk0 service

#![no_std]
#![no_main]

use libsynthos::{blk, process, services};

fn print_u64(val: u64) {
    let mut buf = [b'0'; 10];
    let mut v = val;
    for i in (0..10).rev() {
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    let start = buf.iter().position(|&b| b != b'0').unwrap_or(9);
    process::debug_print(&buf[start..]).ok();
}

fn print_hex_u8(val: u8) {
    let hi = val >> 4;
    let lo = val & 0xF;
    let buf = [
        if hi < 10 { b'0' + hi } else { b'a' + hi - 10 },
        if lo < 10 { b'0' + lo } else { b'a' + lo - 10 },
    ];
    process::debug_print(&buf).ok();
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[BLK-TEST] Starting block device test\n").ok();

    // Wait for blk0 service to appear
    let mut retries = 0;
    loop {
        match services::lookup(b"blk0") {
            Ok(_) => break,
            Err(_) => {
                retries += 1;
                if retries > 200 {
                    process::debug_print(b"[BLK-TEST] FAIL: blk0 not found\n").ok();
                    process::exit(1);
                }
                process::yield_now();
            }
        }
    }
    process::debug_print(b"[BLK-TEST] Found blk0 service\n").ok();

    // Query capacity
    match blk::capacity() {
        Ok(cap) => {
            process::debug_print(b"[BLK-TEST] Capacity: ").ok();
            print_u64(cap);
            process::debug_print(b" sectors\n").ok();
        }
        Err(_) => {
            process::debug_print(b"[BLK-TEST] FAIL: capacity\n").ok();
            process::exit(1);
        }
    }

    // Write sector 0 filled with 0xAB
    process::debug_print(b"[BLK-TEST] Writing sector 0 (fill=0xAB)...\n").ok();
    match blk::write_sector(0, 0xAB) {
        Ok(status) => {
            process::debug_print(b"[BLK-TEST] Write status: ").ok();
            print_u64(status as u64);
            process::debug_print(b"\n").ok();
            if status != 0 {
                process::debug_print(b"[BLK-TEST] FAIL: write status\n").ok();
                process::exit(1);
            }
        }
        Err(_) => {
            process::debug_print(b"[BLK-TEST] FAIL: write IPC\n").ok();
            process::exit(1);
        }
    }

    // Read sector 0 back
    process::debug_print(b"[BLK-TEST] Reading sector 0...\n").ok();
    match blk::read_sector(0) {
        Ok((data, status)) => {
            process::debug_print(b"[BLK-TEST] Read status: ").ok();
            print_u64(status as u64);
            process::debug_print(b", data: ").ok();
            for &b in &data {
                print_hex_u8(b);
                process::debug_print(b" ").ok();
            }
            process::debug_print(b"\n").ok();

            if status != 0 {
                process::debug_print(b"[BLK-TEST] FAIL: read status\n").ok();
                process::exit(1);
            }

            // Verify all 4 bytes are 0xAB
            if data == [0xAB, 0xAB, 0xAB, 0xAB] {
                process::debug_print(b"BLK_TEST_OK\n").ok();
            } else {
                process::debug_print(b"[BLK-TEST] FAIL: data mismatch\n").ok();
                process::exit(1);
            }
        }
        Err(_) => {
            process::debug_print(b"[BLK-TEST] FAIL: read IPC\n").ok();
            process::exit(1);
        }
    }

    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[BLK-TEST] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
