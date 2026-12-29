//! net_test — exercises the net0 service via shared-memory packet ring
//!
//! Tests:
//! 1. Connect + info (IPC wakeup of wait_events)
//! 2. send_frame — ARP request via shared memory
//! 3. recv_frame — ARP reply via shared memory
//! 4. ICMP echo request → reply (validates IP + ICMP path end-to-end)

#![no_std]
#![no_main]

use libsynthos::net::NetClient;
use libsynthos::{print, process};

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

fn print_mac(mac: &[u8; 6]) {
    for i in 0..6 {
        let hi = mac[i] >> 4;
        let lo = mac[i] & 0xF;
        process::debug_print(&[
            if hi < 10 { b'0' + hi } else { b'a' + hi - 10 },
            if lo < 10 { b'0' + lo } else { b'a' + lo - 10 },
        ])
        .ok();
        if i < 5 {
            process::debug_print(b":").ok();
        }
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[NET_TEST] Starting\n");

    let mut passed = 0u32;
    let mut failed = 0u32;

    // Test 1: Connect and get info
    print::str(b"  Test 1: Connect + info...");
    let client = match NetClient::connect() {
        Ok(c) => {
            match c.info() {
                Ok((mac, link)) => {
                    print::str(b" OK (MAC=");
                    print_mac(&mac);
                    print::str(b", link=");
                    print::u64(link as u64);
                    print::str(b")\n");
                    passed += 1;
                }
                Err(_) => {
                    print::str(b" FAIL (info)\n");
                    failed += 1;
                }
            }
            c
        }
        Err(_) => {
            print::str(b" FAIL (connect)\n");
            process::exit(1);
        }
    };

    let (our_mac, _) = client.info().unwrap_or(([0; 6], false));
    let our_ip: [u8; 4] = [10, 0, 2, 15];
    let gw_ip: [u8; 4] = [10, 0, 2, 2];

    // Test 2: Send ARP request
    print::str(b"  Test 2: send_frame (ARP)...");
    let mut frame = [0u8; 42];
    frame[0..6].copy_from_slice(&[0xFF; 6]);
    frame[6..12].copy_from_slice(&our_mac);
    frame[12] = 0x08;
    frame[13] = 0x06;
    frame[14] = 0x00;
    frame[15] = 0x01;
    frame[16] = 0x08;
    frame[17] = 0x00;
    frame[18] = 6;
    frame[19] = 4;
    frame[20] = 0x00;
    frame[21] = 0x01;
    frame[22..28].copy_from_slice(&our_mac);
    frame[28..32].copy_from_slice(&our_ip);
    frame[32..38].copy_from_slice(&[0; 6]);
    frame[38..42].copy_from_slice(&gw_ip);

    match client.send_frame(&frame) {
        Ok(()) => {
            print::str(b" OK\n");
            passed += 1;
        }
        Err(_) => {
            print::str(b" FAIL\n");
            failed += 1;
        }
    }

    // Test 3: Receive ARP reply — extract gateway MAC for ICMP test
    print::str(b"  Test 3: recv_frame (ARP reply)...");
    let mut gw_mac = [0u8; 6];
    let mut got_arp = false;
    let mut rx_buf = [0u8; 2048];
    for _ in 0..1000 {
        match client.recv_frame(&mut rx_buf) {
            Ok(Some(len)) => {
                if len >= 42
                    && rx_buf[12] == 0x08
                    && rx_buf[13] == 0x06
                    && rx_buf[20] == 0x00
                    && rx_buf[21] == 0x02
                {
                    gw_mac.copy_from_slice(&rx_buf[22..28]);
                    print::str(b" OK (MAC=");
                    print_mac(&gw_mac);
                    print::str(b")\n");
                    got_arp = true;
                    passed += 1;
                    break;
                }
            }
            _ => {}
        }
        process::yield_now();
    }
    if !got_arp {
        print::str(b" FAIL (no reply)\n");
        failed += 1;
    }

    // Test 4: ICMP echo request to gateway
    if got_arp {
        print::str(b"  Test 4: ICMP ping 10.0.2.2...");

        // Build: Ethernet(14) + IPv4(20) + ICMP Echo(8) + payload(4) = 46 bytes
        let mut ping = [0u8; 46];

        // Ethernet header
        ping[0..6].copy_from_slice(&gw_mac);
        ping[6..12].copy_from_slice(&our_mac);
        ping[12] = 0x08;
        ping[13] = 0x00; // IPv4

        // IPv4 header (20 bytes at offset 14)
        let ip_total = 20 + 8 + 4; // IP header + ICMP header + 4 bytes payload
        ping[14] = 0x45; // Version=4, IHL=5
        ping[15] = 0; // DSCP
        ping[16] = (ip_total >> 8) as u8;
        ping[17] = ip_total as u8;
        ping[18] = 0;
        ping[19] = 0; // ID
        ping[20] = 0x40;
        ping[21] = 0; // Don't Fragment
        ping[22] = 64; // TTL
        ping[23] = 1; // Protocol: ICMP
        ping[24] = 0;
        ping[25] = 0; // Checksum (computed below)
        ping[26..30].copy_from_slice(&our_ip);
        ping[30..34].copy_from_slice(&gw_ip);

        let ip_cksum = ip_checksum(&ping[14..34]);
        ping[24] = (ip_cksum >> 8) as u8;
        ping[25] = ip_cksum as u8;

        // ICMP Echo Request (8 bytes at offset 34) + 4 bytes payload
        ping[34] = 8; // Type: Echo Request
        ping[35] = 0; // Code: 0
        ping[36] = 0;
        ping[37] = 0; // Checksum (computed below)
        ping[38] = 0x00;
        ping[39] = 0x01; // Identifier
        ping[40] = 0x00;
        ping[41] = 0x01; // Sequence number
                         // Payload
        ping[42] = 0xDE;
        ping[43] = 0xAD;
        ping[44] = 0xBE;
        ping[45] = 0xEF;

        let icmp_cksum = ip_checksum(&ping[34..46]);
        ping[36] = (icmp_cksum >> 8) as u8;
        ping[37] = icmp_cksum as u8;

        match client.send_frame(&ping) {
            Ok(()) => {}
            Err(_) => {
                print::str(b" FAIL (send)\n");
                failed += 1;
            }
        }

        // Wait for ICMP echo reply
        let mut got_ping = false;
        for _ in 0..1000 {
            match client.recv_frame(&mut rx_buf) {
                Ok(Some(len)) => {
                    // Check: IPv4 (0x0800), ICMP (proto 1), Echo Reply (type 0)
                    if len >= 42
                        && rx_buf[12] == 0x08
                        && rx_buf[13] == 0x00
                        && rx_buf[23] == 1
                        && rx_buf[34] == 0
                        && rx_buf[35] == 0
                    {
                        // Verify payload
                        if len >= 46
                            && rx_buf[42] == 0xDE
                            && rx_buf[43] == 0xAD
                            && rx_buf[44] == 0xBE
                            && rx_buf[45] == 0xEF
                        {
                            print::str(b" OK (echo reply, payload verified)\n");
                            got_ping = true;
                            passed += 1;
                            break;
                        } else {
                            print::str(b" OK (echo reply, ");
                            print::u64(len as u64);
                            print::str(b" bytes)\n");
                            got_ping = true;
                            passed += 1;
                            break;
                        }
                    }
                }
                _ => {}
            }
            process::yield_now();
        }
        if !got_ping {
            print::str(b" FAIL (no echo reply)\n");
            failed += 1;
        }
    } else {
        print::str(b"  Test 4: SKIP (no gateway MAC)\n");
    }

    // Summary
    print::str(b"\n  Results: ");
    print::u64(passed as u64);
    print::str(b" passed, ");
    print::u64(failed as u64);
    print::str(b" failed\n");

    if failed == 0 {
        print::str(b"[NET_TEST] ALL TESTS PASSED\n");
        process::exit(0);
    } else {
        print::str(b"[NET_TEST] TESTS FAILED\n");
        process::exit(1);
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"[NET_TEST] PANIC!\n");
    loop {
        core::hint::spin_loop();
    }
}
