//! Debug print helpers for user-space programs

use crate::process;

pub fn str(s: &[u8]) {
    process::debug_print(s).ok();
}

pub fn u64(val: u64) {
    if val == 0 {
        process::debug_print(b"0").ok();
        return;
    }
    let mut buf = [b'0'; 20];
    let mut v = val;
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

pub fn hex(val: u64) {
    let mut buf = [b'0'; 16];
    for i in (0..16).rev() {
        let nibble = ((val >> (i * 4)) & 0xF) as u8;
        buf[15 - i] = if nibble < 10 {
            b'0' + nibble
        } else {
            b'a' + nibble - 10
        };
    }
    process::debug_print(b"0x").ok();
    let start = buf.iter().position(|&b| b != b'0').unwrap_or(15);
    process::debug_print(&buf[start..]).ok();
}
