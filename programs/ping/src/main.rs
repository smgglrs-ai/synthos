//! ping — ICMP echo request/reply
//!
//! The first real SynthOS user program (not a test harness).
//! Sends ICMP echo requests and reports replies.

#![no_std]
#![no_main]

use libsynthos::{process, print};
use libsynthos::net::{NetClient, SendIpError};

const TARGET_IP: [u8; 4] = [10, 0, 2, 2];
const PING_COUNT: u32 = 4;

fn icmp_checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i + 1 < data.len() {
        sum += ((data[i] as u32) << 8) | data[i + 1] as u32;
        i += 2;
    }
    if i < data.len() {
        sum += (data[i] as u32) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

fn print_ip(ip: &[u8; 4]) {
    for i in 0..4 {
        print::u64(ip[i] as u64);
        if i < 3 { process::debug_print(b".").ok(); }
    }
}

/// Build and send an ICMP echo request via send_ip(), wait for reply.
fn ping_once(client: &NetClient, seq: u16) -> bool {
    // ICMP payload: type(1) + code(1) + checksum(2) + id(2) + seq(2) + data(4) = 12 bytes
    let mut icmp = [0u8; 12];
    icmp[0] = 8; // Echo Request
    icmp[1] = 0; // Code
    // checksum at [2..4], computed below
    icmp[4] = 0x00; icmp[5] = 0x01; // ID
    icmp[6] = (seq >> 8) as u8;
    icmp[7] = seq as u8;
    icmp[8] = 0xCA; icmp[9] = 0xFE;
    icmp[10] = 0xBA; icmp[11] = 0xBE;
    let ck = icmp_checksum(&icmp);
    icmp[2] = (ck >> 8) as u8;
    icmp[3] = ck as u8;

    // send_ip handles Ethernet + IPv4 headers; protocol 1 = ICMP
    let mut retries = 0;
    loop {
        match client.send_ip(TARGET_IP, 1, &icmp) {
            Ok(()) => break,
            Err(SendIpError::ArpNeeded) if retries < 5 => {
                // Driver sent ARP request, wait and retry
                for _ in 0..200 { process::yield_now(); }
                retries += 1;
            }
            Err(_) => return false,
        }
    }

    // Wait for ICMP echo reply
    let mut rx = [0u8; 128];
    for _ in 0..2000 {
        if let Ok(Some(len)) = client.recv_frame(&mut rx) {
            if len >= 42 && rx[12] == 0x08 && rx[13] == 0x00
                && rx[23] == 1 && rx[34] == 0 // Echo Reply
            {
                return true;
            }
        }
        process::yield_now();
    }
    false
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let client = match NetClient::connect() {
        Ok(c) => c,
        Err(_) => {
            print::str(b"ping: cannot connect to net0\n");
            process::exit(1);
        }
    };

    let info = match client.info() {
        Ok(i) => i,
        Err(_) => {
            print::str(b"ping: cannot get NIC info\n");
            process::exit(1);
        }
    };

    print::str(b"PING ");
    print_ip(&TARGET_IP);
    print::str(b" from ");
    print_ip(&info.ip);
    print::str(b"\n");

    let mut received = 0u32;
    for seq in 1..=PING_COUNT {
        if ping_once(&client, seq as u16) {
            print::str(b"  reply from ");
            print_ip(&TARGET_IP);
            print::str(b" seq=");
            print::u64(seq as u64);
            print::str(b"\n");
            received += 1;
        } else {
            print::str(b"  timeout seq=");
            print::u64(seq as u64);
            print::str(b"\n");
        }
    }

    print::str(b"--- ");
    print_ip(&TARGET_IP);
    print::str(b" ping statistics ---\n");
    print::u64(PING_COUNT as u64);
    print::str(b" transmitted, ");
    print::u64(received as u64);
    print::str(b" received\n");

    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"ping: PANIC!\n");
    loop { core::hint::spin_loop(); }
}
