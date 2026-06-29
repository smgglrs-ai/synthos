//! Network driver monomer
//!
//! Discovers a NIC via PCI, initializes the appropriate hardware backend
//! (currently igb/82576), and serves network I/O over IPC as "net0".
//! Handles ARP, ICMP echo reply, and datapath hooks internally.

#![no_std]
#![no_main]

mod igb;
mod ring;
mod arp;
mod ip;
mod hook;
mod tcp;

use libsynthos::{process, ipc, memory, services, pci, print, irq};
use libsynthos::wait_events::{EventSource, WaitMode};
use ring::ClientRing;


const INTEL_VENDOR: u16 = 0x8086;
const IGB_82576_DEVICE: u16 = 0x10C9;

const NET_CMD_INFO: u8 = 1;
const NET_CMD_SEND: u8 = 2;
const NET_CMD_RECV: u8 = 3;
const NET_CMD_REGISTER: u8 = 4;
const NET_CMD_TX_READY: u8 = 5;
const NET_CMD_RX_POLL: u8 = 6;
const NET_CMD_IP_SEND: u8 = 7;
const NET_CMD_ARP_TABLE: u8 = 8;
const NET_CMD_UNREGISTER: u8 = 9;

// TCP commands (routed to smoltcp)
const NET_CMD_TCP_LISTEN: u8 = 0x10;
const NET_CMD_TCP_ACCEPT: u8 = 0x11;
const NET_CMD_TCP_READ: u8 = 0x12;
const NET_CMD_TCP_WRITE: u8 = 0x13;
const NET_CMD_TCP_CLOSE: u8 = 0x14;
const NET_CMD_TCP_STATUS: u8 = 0x15;
const NET_CMD_TCP_RELISTEN: u8 = 0x16;
const NET_CMD_TCP_REGISTER_NOTIFY: u8 = 0x17;
const TCP_NOTIFY_DATA: u8 = 0xA0;

static mut TCP_NOTIFY_PIDS: [u64; 4] = [0; 4];

const CLIENT_RING_BASE: u64 = 0x54_0000;
const MAX_CLIENTS: usize = 4;

const OUR_IP: [u8; 4] = [10, 0, 2, 15];

fn self_test(nic: &mut igb::IgbNic, arp_table: &mut arp::ArpTable) {
    print::str(b"[NET] Self-test: ARP for 10.0.2.2\n");

    let mac = *nic.mac();
    let mut frame = [0u8; 64];
    let gw_ip = [10, 0, 2, 2];
    let len = arp::ArpTable::build_request(&mac, &OUR_IP, &gw_ip, &mut frame);

    match nic.send(&frame[..len]) {
        Ok(()) => {}
        Err(()) => { print::str(b"[NET] FAIL: ARP send\n"); return; }
    }
    nic.wait_tx_done(0);

    let mut reply_buf = [0u8; 128];
    for _ in 0..500 {
        if let Some(pkt_len) = nic.recv(&mut reply_buf) {
            let mut arp_reply = [0u8; 64];
            if let Some(_) = arp_table.process_frame(
                &reply_buf[..pkt_len], &mac, &OUR_IP, &mut arp_reply,
            ) {
                // We wouldn't get a reply to our own request
            }
            if pkt_len >= 42 && reply_buf[12] == 0x08 && reply_buf[13] == 0x06
                && reply_buf[20] == 0x00 && reply_buf[21] == 0x02
            {
                print::str(b"[NET] Self-test PASSED\n");
                return;
            }
        }
        process::yield_now();
    }
    print::str(b"[NET] Self-test FAILED: no ARP reply\n");
}

fn find_client(clients: &[ClientRing; MAX_CLIENTS], pid: u64) -> Option<usize> {
    clients.iter().position(|c| c.active && c.pid == pid)
}

fn allocate_client(clients: &[ClientRing; MAX_CLIENTS]) -> Option<usize> {
    clients.iter().position(|c| !c.active)
}

/// Process a received frame: run RX hook, handle ARP/ICMP internally,
/// deliver other frames to clients.
fn process_rx_frame(
    frame: &mut [u8],
    frame_len: usize,
    nic: &mut igb::IgbNic,
    arp_table: &mut arp::ArpTable,
    clients: &[ClientRing; MAX_CLIENTS],
    pending_rx: &mut [u8],
    pending_rx_len: &mut usize,
    tcp_stack: &mut tcp::TcpStack,
) {
    // Run RX hook
    let verdict = hook::run_rx_hook(&mut frame[..frame_len]);
    let final_len = match verdict {
        hook::Verdict::Drop => return,
        hook::Verdict::Modified(n) => n as usize,
        hook::Verdict::Pass => frame_len,
    };

    if final_len < 14 { return; }

    let ethertype = ((frame[12] as u16) << 8) | frame[13] as u16;

    match ethertype {
        0x0806 => {
            // ARP — process locally AND feed to smoltcp (for TCP connections)
            let mut reply = [0u8; 64];
            if let Some(reply_len) = arp_table.process_frame(
                &frame[..final_len], nic.mac(), &OUR_IP, &mut reply,
            ) {
                nic.send(&reply[..reply_len]).ok();
            }
            tcp_stack.rx_frame(&frame[..final_len]);
            if let Some(tx_frame) = tcp_stack.poll(0) {
                nic.send(tx_frame).ok();
            }
            deliver_to_client(&frame[..final_len], clients, pending_rx, pending_rx_len);
        }
        0x0800 => {
            // IPv4
            if let Some((_, dst_ip, proto, payload_off, _)) = ip::parse_ipv4(&frame[..final_len]) {
                if dst_ip == OUR_IP && proto == 6 {
                    // TCP → route to smoltcp
                    tcp_stack.rx_frame(&frame[..final_len]);
                    for _ in 0..8 {
                        match tcp_stack.poll(0) {
                            Some(tx_frame) => { nic.send(tx_frame).ok(); }
                            None => break,
                        }
                    }
                    return;
                }
                if dst_ip == OUR_IP && proto == 1 && ip::is_icmp_echo_request(frame, payload_off) {
                    let mut reply = [0u8; 2048];
                    reply[..final_len].copy_from_slice(&frame[..final_len]);
                    let reply_len = ip::build_icmp_echo_reply(&mut reply, final_len);
                    if reply_len > 0 {
                        print::str(b"[NET] ICMP echo reply\n");
                        nic.send(&reply[..reply_len]).ok();
                    }
                    return;
                }
            }
            // Other IPv4 — deliver to client
            deliver_to_client(&frame[..final_len], clients, pending_rx, pending_rx_len);
        }
        _ => {
            deliver_to_client(&frame[..final_len], clients, pending_rx, pending_rx_len);
        }
    }
}

fn deliver_to_client(
    data: &[u8],
    clients: &[ClientRing; MAX_CLIENTS],
    pending_rx: &mut [u8],
    pending_rx_len: &mut usize,
) {
    // Deliver to all registered clients (broadcast)
    let mut delivered = false;
    for client in clients {
        if client.active {
            client.write_rx_data(data);
            client.header_mut().rx_ready = 1;
            delivered = true;
        }
    }
    if !delivered {
        let copy = data.len().min(pending_rx.len());
        pending_rx[..copy].copy_from_slice(&data[..copy]);
        *pending_rx_len = copy;
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[NET] Starting network driver\n");

    let (dev_idx, regs) = if let Some(idx) = pci::find_by_id(INTEL_VENDOR, IGB_82576_DEVICE) {
        print::str(b"[NET] Found igb (82576) at PCI index ");
        print::u64(idx as u64);
        print::str(b"\n");
        let regs = pci::map_bar_auto(idx, 0, 32).unwrap_or_else(|_| {
            print::str(b"[NET] FAIL: BAR0 map\n");
            process::exit(1);
        });
        (idx, regs)
    } else {
        print::str(b"[NET] No supported NIC found\n");
        process::exit(1);
    };

    let mut nic = igb::IgbNic::init(regs, dev_idx);
    let mut arp_table = arp::ArpTable::new();

    self_test(&mut nic, &mut arp_table);

    let mut clients = [
        ClientRing::empty(), ClientRing::empty(),
        ClientRing::empty(), ClientRing::empty(),
    ];
    let mut pending_rx = [0u8; 2048];
    let mut pending_rx_len: usize = 0;

    services::register(b"net0").unwrap_or_else(|_| {
        print::str(b"[NET] FAIL: register service\n");
        process::exit(1);
    });

    // Initialize TCP stack (smoltcp)
    let mut tcp_stack = tcp::TcpStack::new(nic.mac(), OUR_IP);
    print::str(b"[NET] TCP stack initialized (smoltcp)\n");

    print::str(b"[NET] Registered as 'net0', entering service loop\n");

    let msix = nic.msix_vector();
    let sources = if msix != 0 {
        [EventSource::irq(msix, 0), EventSource::ipc(1)]
    } else {
        [EventSource::ipc(0), EventSource::ipc(1)]
    };
    let source_count = if msix != 0 { 2 } else { 1 };

    let mut rx_buf = [0u8; 2048];
    loop {
        let event = match libsynthos::wait_events::wait(
            &sources[..source_count], WaitMode::Deterministic
        ) {
            Ok(e) => e,
            Err(_) => { process::yield_now(); continue; }
        };

        // Poll smoltcp on every wakeup for timers and retransmissions
        if let Some(tx_frame) = tcp_stack.poll(0) {
            nic.send(tx_frame).ok();
        }

        if event.is_irq() {
            while let Some(pkt_len) = nic.recv(&mut rx_buf) {
                process_rx_frame(
                    &mut rx_buf, pkt_len, &mut nic, &mut arp_table,
                    &clients, &mut pending_rx, &mut pending_rx_len,
                    &mut tcp_stack,
                );
            }
            // Notify TCP listeners after processing all IRQ frames
            for idx in 0..4u8 {
                let notify_pid = unsafe { TCP_NOTIFY_PIDS[idx as usize] };
                if notify_pid != 0 && tcp_stack.can_recv(idx) {
                    ipc::send(
                        libsynthos::ProcessId::new(notify_pid),
                        &[TCP_NOTIFY_DATA, idx],
                    ).ok();
                }
            }
            irq::ack(msix).ok();
            nic.enable_rx_irq();
            continue;
        }

        // IPC event
        let msg = match ipc::receive() {
            Ok(m) => m,
            Err(_) => continue,
        };

        let caller = libsynthos::ProcessId::new(msg.from);
        let cmd = msg.data[0];

        match cmd {
            NET_CMD_INFO => {
                let mac = nic.mac();
                let mut reply = [0u8; 12];
                reply[0..6].copy_from_slice(mac);
                reply[6] = if nic.link_up() { 1 } else { 0 };
                reply[7] = 0; // reserved
                reply[8..12].copy_from_slice(&OUR_IP);
                ipc::reply(caller, &reply).ok();
            }
            NET_CMD_REGISTER => {
                let cap_idx = u16::from_le_bytes([msg.data[1], msg.data[2]]) as u64;
                let phys_addr = u64::from_le_bytes([
                    msg.data[3], msg.data[4], msg.data[5], msg.data[6],
                    msg.data[7], msg.data[8], msg.data[9], msg.data[10],
                ]);

                if let Some(slot) = allocate_client(&clients) {
                    let vaddr = CLIENT_RING_BASE + (slot as u64) * 0x2000;
                    let frame_idx = phys_addr / 4096;
                    let flags: u64 = 0x8000000000000007;

                    let mut map_ok = true;
                    for p in 0..ring::RING_PAGES {
                        if memory::map_page(vaddr + p * 4096, frame_idx + p, flags, cap_idx).is_err() {
                            map_ok = false;
                            break;
                        }
                    }

                    if map_ok {
                        clients[slot] = ClientRing {
                            base_vaddr: vaddr as usize,
                            pid: msg.from,
                            active: true,
                        };
                        ipc::reply(caller, &[0]).ok();
                    } else {
                        ipc::reply(caller, &[1]).ok();
                    }
                } else {
                    ipc::reply(caller, &[1]).ok();
                }
            }
            NET_CMD_TX_READY => {
                if let Some(idx) = find_client(&clients, msg.from) {
                    let client = &clients[idx];
                    let mut frame_buf = [0u8; 2048];
                    let len = client.read_tx_data(&mut frame_buf);
                    client.header_mut().tx_ready = 0;

                    if len > 0 {
                        // Run TX hook
                        let verdict = hook::run_tx_hook(&mut frame_buf[..len]);
                        match verdict {
                            hook::Verdict::Drop => {
                                ipc::reply(caller, &[0]).ok();
                            }
                            hook::Verdict::Pass => {
                                match nic.send(&frame_buf[..len]) {
                                    Ok(()) => ipc::reply(caller, &[0]).ok(),
                                    Err(()) => ipc::reply(caller, &[1]).ok(),
                                };
                            }
                            hook::Verdict::Modified(new_len) => {
                                match nic.send(&frame_buf[..new_len as usize]) {
                                    Ok(()) => ipc::reply(caller, &[0]).ok(),
                                    Err(()) => ipc::reply(caller, &[1]).ok(),
                                };
                            }
                        }
                    } else {
                        ipc::reply(caller, &[1]).ok();
                    }
                } else {
                    ipc::reply(caller, &[2]).ok();
                }
            }
            NET_CMD_RX_POLL => {
                if let Some(idx) = find_client(&clients, msg.from) {
                    let client = &clients[idx];
                    if client.header().rx_ready != 0 {
                        ipc::reply(caller, &[0]).ok();
                    } else if pending_rx_len > 0 {
                        client.write_rx_data(&pending_rx[..pending_rx_len]);
                        pending_rx_len = 0;
                        ipc::reply(caller, &[0]).ok();
                    } else if let Some(pkt_len) = nic.recv(&mut rx_buf) {
                        let ethertype = ((rx_buf[12] as u16) << 8) | rx_buf[13] as u16;
                        if ethertype == 0x0806 {
                            let mut arp_reply = [0u8; 64];
                            if let Some(reply_len) = arp_table.process_frame(
                                &rx_buf[..pkt_len], nic.mac(), &OUR_IP, &mut arp_reply,
                            ) {
                                nic.send(&arp_reply[..reply_len]).ok();
                            }
                        }
                        client.write_rx_data(&rx_buf[..pkt_len]);
                        ipc::reply(caller, &[0]).ok();
                    } else {
                        ipc::reply(caller, &[1]).ok();
                    }
                } else {
                    ipc::reply(caller, &[2]).ok();
                }
            }
            NET_CMD_IP_SEND => {
                if let Some(idx) = find_client(&clients, msg.from) {
                    let client = &clients[idx];
                    let mut meta_buf = [0u8; 2048];
                    let total_len = client.read_tx_data(&mut meta_buf);
                    client.header_mut().tx_ready = 0;

                    if total_len < 5 {
                        ipc::reply(caller, &[1]).ok();
                    } else {
                        let mut dst_ip = [0u8; 4];
                        dst_ip.copy_from_slice(&meta_buf[0..4]);
                        let protocol = meta_buf[4];
                        let payload = &meta_buf[5..total_len];

                        let dst_mac = if dst_ip == [255, 255, 255, 255] {
                            [0xFF; 6]
                        } else {
                            match arp_table.lookup(&dst_ip) {
                                Some(mac) => mac,
                                None => {
                                    let mac = *nic.mac();
                                    let mut arp_frame = [0u8; 64];
                                    let arp_len = arp::ArpTable::build_request(
                                        &mac, &OUR_IP, &dst_ip, &mut arp_frame,
                                    );
                                    nic.send(&arp_frame[..arp_len]).ok();
                                    ipc::reply(caller, &[3]).ok();
                                    continue;
                                }
                            }
                        };

                        let payload_len = payload.len();
                        let frame_len = 14 + 20 + payload_len;
                        let mut frame = [0u8; 2048];

                        // Ethernet header
                        frame[0..6].copy_from_slice(&dst_mac);
                        frame[6..12].copy_from_slice(nic.mac());
                        frame[12] = 0x08; frame[13] = 0x00; // IPv4

                        // IPv4 header
                        ip::build_ipv4_header(
                            &mut frame, &OUR_IP, &dst_ip, protocol, payload_len,
                        );

                        // Payload
                        frame[34..34 + payload_len].copy_from_slice(payload);

                        // TX hook
                        let verdict = hook::run_tx_hook(&mut frame[..frame_len]);
                        match verdict {
                            hook::Verdict::Drop => {
                                ipc::reply(caller, &[0]).ok();
                            }
                            hook::Verdict::Pass => {
                                match nic.send(&frame[..frame_len]) {
                                    Ok(()) => ipc::reply(caller, &[0]).ok(),
                                    Err(()) => ipc::reply(caller, &[2]).ok(),
                                };
                            }
                            hook::Verdict::Modified(new_len) => {
                                match nic.send(&frame[..new_len as usize]) {
                                    Ok(()) => ipc::reply(caller, &[0]).ok(),
                                    Err(()) => ipc::reply(caller, &[2]).ok(),
                                };
                            }
                        }
                    }
                } else {
                    ipc::reply(caller, &[2]).ok();
                }
            }
            NET_CMD_ARP_TABLE => {
                // Return ARP table entries: each entry = [valid(1), ip(4), mac(6)] = 11 bytes
                let mut reply = [0u8; 64];
                let mut off = 0;
                for entry in arp_table.entries() {
                    if off + 11 > 64 { break; }
                    if entry.valid {
                        reply[off] = 1;
                        reply[off + 1..off + 5].copy_from_slice(&entry.ip);
                        reply[off + 5..off + 11].copy_from_slice(&entry.mac);
                        off += 11;
                    }
                }
                if off == 0 {
                    ipc::reply(caller, &[0]).ok();
                } else {
                    ipc::reply(caller, &reply[..off]).ok();
                }
            }
            NET_CMD_UNREGISTER => {
                if let Some(idx) = find_client(&clients, msg.from) {
                    clients[idx].active = false;
                    ipc::reply(caller, &[0]).ok();
                } else {
                    ipc::reply(caller, &[1]).ok();
                }
            }
            // TCP commands (smoltcp)
            NET_CMD_TCP_LISTEN => {
                let port = u16::from_le_bytes([msg.data[1], msg.data[2]]);
                match tcp_stack.listen(port) {
                    Some(idx) => {
                        print::str(b"[NET] TCP listening on port ");
                        print::u64(port as u64);
                        print::str(b"\n");
                        ipc::reply(caller, &[0, idx]).ok()
                    }
                    None => ipc::reply(caller, &[1]).ok(),
                };
            }
            NET_CMD_TCP_STATUS => {
                while let Some(pkt_len) = nic.recv(&mut rx_buf) {
                    process_rx_frame(
                        &mut rx_buf, pkt_len, &mut nic, &mut arp_table,
                        &clients, &mut pending_rx, &mut pending_rx_len,
                        &mut tcp_stack,
                    );
                }
                for _ in 0..8 {
                    match tcp_stack.poll(0) {
                        Some(tx_frame) => { nic.send(tx_frame).ok(); }
                        None => break,
                    }
                }
                let idx = msg.data[1];
                let active = tcp_stack.is_active(idx);
                ipc::reply(caller, &[0, if active { 1 } else { 0 }]).ok();
            }
            NET_CMD_TCP_READ => {
                // Drain NIC + flush all smoltcp output
                while let Some(pkt_len) = nic.recv(&mut rx_buf) {
                    process_rx_frame(
                        &mut rx_buf, pkt_len, &mut nic, &mut arp_table,
                        &clients, &mut pending_rx, &mut pending_rx_len,
                        &mut tcp_stack,
                    );
                }
                for _ in 0..8 {
                    match tcp_stack.poll(0) {
                        Some(tx_frame) => { nic.send(tx_frame).ok(); }
                        None => break,
                    }
                }
                let idx = msg.data[1];
                let mut buf = [0u8; 48];
                let n = tcp_stack.read(idx, &mut buf);
                if n > 0 {
                    let mut reply = [0u8; 50];
                    reply[0] = 0; // success
                    reply[1] = n as u8;
                    reply[2..2 + n].copy_from_slice(&buf[..n]);
                    ipc::reply(caller, &reply[..2 + n]).ok();
                } else {
                    ipc::reply(caller, &[1, 0]).ok(); // no data
                }
            }
            NET_CMD_TCP_WRITE => {
                let idx = msg.data[1];
                let data_len = msg.data[2] as usize;
                let data = &msg.data[3..3 + data_len.min(61)];
                let written = tcp_stack.write(idx, data);
                // Poll smoltcp until all pending frames are sent
                for _ in 0..8 {
                    match tcp_stack.poll(0) {
                        Some(tx_frame) => { nic.send(tx_frame).ok(); }
                        None => break,
                    }
                }
                ipc::reply(caller, &[0, written as u8]).ok();
            }
            NET_CMD_TCP_REGISTER_NOTIFY => {
                // [cmd(1), socket_idx(1)] — register caller for data notifications
                let idx = msg.data[1] as usize;
                if idx < 4 {
                    unsafe { TCP_NOTIFY_PIDS[idx] = msg.from; }
                    ipc::reply(caller, &[0]).ok();
                } else {
                    ipc::reply(caller, &[1]).ok();
                }
            }
            NET_CMD_TCP_CLOSE => {
                let idx = msg.data[1];
                tcp_stack.close(idx);
                if let Some(tx_frame) = tcp_stack.poll(0) {
                    nic.send(tx_frame).ok();
                }
                ipc::reply(caller, &[0]).ok();
            }
            NET_CMD_TCP_RELISTEN => {
                let idx = msg.data[1];
                let port = u16::from_le_bytes([msg.data[2], msg.data[3]]);
                if tcp_stack.relisten(idx, port) {
                    ipc::reply(caller, &[0]).ok();
                } else {
                    ipc::reply(caller, &[1]).ok();
                }
            }

            // Legacy inline commands
            NET_CMD_SEND => {
                let pkt_len = u16::from_le_bytes([msg.data[1], msg.data[2]]) as usize;
                let data_start = 3;
                let available = msg.len.min(64) as usize - data_start;
                let send_len = pkt_len.min(available);
                match nic.send(&msg.data[data_start..data_start + send_len]) {
                    Ok(()) => ipc::reply(caller, &[0]).ok(),
                    Err(()) => ipc::reply(caller, &[1]).ok(),
                };
            }
            NET_CMD_RECV => {
                if pending_rx_len > 0 {
                    let copy = pending_rx_len.min(62);
                    let mut reply = [0u8; 64];
                    reply[0] = 0;
                    reply[1] = copy as u8;
                    reply[2..2 + copy].copy_from_slice(&pending_rx[..copy]);
                    pending_rx_len = 0;
                    ipc::reply(caller, &reply[..2 + copy]).ok();
                } else {
                    let mut pkt = [0u8; 64];
                    match nic.recv(&mut pkt) {
                        Some(len) => {
                            let copy = len.min(62);
                            let mut reply = [0u8; 64];
                            reply[0] = 0;
                            reply[1] = copy as u8;
                            reply[2..2 + copy].copy_from_slice(&pkt[..copy]);
                            ipc::reply(caller, &reply[..2 + copy]).ok()
                        }
                        None => ipc::reply(caller, &[1, 0]).ok(),
                    };
                }
            }
            _ => {
                ipc::reply(caller, &[0xFF]).ok();
            }
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"[NET] PANIC!\n");
    loop { core::hint::spin_loop(); }
}
