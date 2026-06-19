//! ping — ICMP echo request/reply
//!
//! The first real SynthOS user program (not a test harness).
//! Sends ICMP echo requests and reports replies.

#![no_std]
#![no_main]

use libsynthos::{process, print};
use libsynthos::net::NetClient;

const OUR_IP: [u8; 4] = [10, 0, 2, 15];
const TARGET_IP: [u8; 4] = [10, 0, 2, 2];
const PING_COUNT: u32 = 4;

fn ip_checksum(data: &[u8]) -> u16 {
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

/// Resolve an IP to a MAC via ARP
fn arp_resolve(client: &NetClient, our_mac: &[u8; 6], target_ip: &[u8; 4]) -> Option<[u8; 6]> {
    let mut frame = [0u8; 42];
    frame[0..6].copy_from_slice(&[0xFF; 6]);
    frame[6..12].copy_from_slice(our_mac);
    frame[12] = 0x08; frame[13] = 0x06;
    frame[14] = 0x00; frame[15] = 0x01;
    frame[16] = 0x08; frame[17] = 0x00;
    frame[18] = 6; frame[19] = 4;
    frame[20] = 0x00; frame[21] = 0x01;
    frame[22..28].copy_from_slice(our_mac);
    frame[28..32].copy_from_slice(&OUR_IP);
    frame[32..38].copy_from_slice(&[0; 6]);
    frame[38..42].copy_from_slice(target_ip);

    client.send_frame(&frame).ok()?;

    let mut rx = [0u8; 128];
    for _ in 0..2000 {
        if let Ok(Some(len)) = client.recv_frame(&mut rx) {
            if len >= 42 && rx[12] == 0x08 && rx[13] == 0x06
                && rx[20] == 0x00 && rx[21] == 0x02
            {
                let mut mac = [0u8; 6];
                mac.copy_from_slice(&rx[22..28]);
                return Some(mac);
            }
        }
        process::yield_now();
    }
    None
}

/// Build and send an ICMP echo request, wait for reply.
/// Returns true if reply received.
fn ping_once(
    client: &NetClient,
    our_mac: &[u8; 6],
    dst_mac: &[u8; 6],
    seq: u16,
) -> bool {
    let mut pkt = [0u8; 46]; // 14 eth + 20 ip + 8 icmp + 4 payload

    // Ethernet
    pkt[0..6].copy_from_slice(dst_mac);
    pkt[6..12].copy_from_slice(our_mac);
    pkt[12] = 0x08; pkt[13] = 0x00;

    // IPv4
    let ip_total: u16 = 20 + 12; // IP + ICMP(8) + payload(4)
    pkt[14] = 0x45;
    pkt[16] = (ip_total >> 8) as u8;
    pkt[17] = ip_total as u8;
    pkt[20] = 0x40; // DF
    pkt[22] = 64;   // TTL
    pkt[23] = 1;    // ICMP
    pkt[26..30].copy_from_slice(&OUR_IP);
    pkt[30..34].copy_from_slice(&TARGET_IP);
    let ip_ck = ip_checksum(&pkt[14..34]);
    pkt[24] = (ip_ck >> 8) as u8;
    pkt[25] = ip_ck as u8;

    // ICMP Echo Request
    pkt[34] = 8; // Type
    pkt[38] = 0x00; pkt[39] = 0x01; // ID
    pkt[40] = (seq >> 8) as u8;
    pkt[41] = seq as u8;
    pkt[42] = 0xCA; pkt[43] = 0xFE;
    pkt[44] = 0xBA; pkt[45] = 0xBE;
    let icmp_ck = ip_checksum(&pkt[34..46]);
    pkt[36] = (icmp_ck >> 8) as u8;
    pkt[37] = icmp_ck as u8;

    if client.send_frame(&pkt).is_err() {
        return false;
    }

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
    print::str(b"PING ");
    print_ip(&TARGET_IP);
    print::str(b" from ");
    print_ip(&OUR_IP);
    print::str(b"\n");

    let client = match NetClient::connect() {
        Ok(c) => c,
        Err(_) => {
            print::str(b"ping: cannot connect to net0\n");
            process::exit(1);
        }
    };

    let (our_mac, _) = client.info().unwrap_or(([0; 6], false));

    // Resolve target MAC via ARP
    let dst_mac = match arp_resolve(&client, &our_mac, &TARGET_IP) {
        Some(mac) => mac,
        None => {
            print::str(b"ping: ARP resolution failed\n");
            process::exit(1);
        }
    };

    let mut received = 0u32;
    for seq in 1..=PING_COUNT {
        if ping_once(&client, &our_mac, &dst_mac, seq as u16) {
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
