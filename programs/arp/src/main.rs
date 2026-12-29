//! arp — display and manage the ARP table
//!
//! Queries the net-driver's ARP cache and displays known IP-to-MAC mappings.

#![no_std]
#![no_main]

use libsynthos::net::NetClient;
use libsynthos::{print, process};

fn print_ip(ip: &[u8; 4]) {
    for i in 0..4 {
        print::u64(ip[i] as u64);
        if i < 3 {
            process::debug_print(b".").ok();
        }
    }
}

fn print_mac(mac: &[u8; 6]) {
    for i in 0..6 {
        let hi = mac[i] >> 4;
        let lo = mac[i] & 0x0F;
        let hex = |n: u8| if n < 10 { b'0' + n } else { b'a' + n - 10 };
        process::debug_print(&[hex(hi), hex(lo)]).ok();
        if i < 5 {
            process::debug_print(b":").ok();
        }
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let client = match NetClient::connect() {
        Ok(c) => c,
        Err(_) => {
            print::str(b"arp: cannot connect to net0\n");
            process::exit(1);
        }
    };

    match client.arp_table() {
        Ok(entries) => {
            let mut count = 0u32;
            for (ip, mac, valid) in &entries {
                if !valid {
                    continue;
                }
                print_ip(ip);
                print::str(b" at ");
                print_mac(mac);
                print::str(b"\n");
                count += 1;
            }
            if count == 0 {
                print::str(b"arp: no entries\n");
            } else {
                print::u64(count as u64);
                print::str(b" entries\n");
            }
        }
        Err(_) => {
            print::str(b"arp: failed to query table\n");
        }
    }

    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"arp: PANIC!\n");
    loop {
        core::hint::spin_loop();
    }
}
