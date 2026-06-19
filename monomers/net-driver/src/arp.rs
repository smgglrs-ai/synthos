//! ARP table — cache MAC/IP mappings, process ARP frames, send requests/replies

use libsynthos::print;

const MAX_ARP_ENTRIES: usize = 16;

#[derive(Clone, Copy)]
pub struct ArpEntry {
    pub ip: [u8; 4],
    pub mac: [u8; 6],
    pub valid: bool,
}

impl ArpEntry {
    const fn empty() -> Self {
        ArpEntry { ip: [0; 4], mac: [0; 6], valid: false }
    }
}

pub struct ArpTable {
    entries: [ArpEntry; MAX_ARP_ENTRIES],
}

impl ArpTable {
    pub const fn new() -> Self {
        ArpTable { entries: [ArpEntry::empty(); MAX_ARP_ENTRIES] }
    }

    pub fn entries(&self) -> &[ArpEntry; MAX_ARP_ENTRIES] {
        &self.entries
    }

    pub fn lookup(&self, ip: &[u8; 4]) -> Option<[u8; 6]> {
        for e in &self.entries {
            if e.valid && e.ip == *ip {
                return Some(e.mac);
            }
        }
        None
    }

    pub fn insert(&mut self, ip: [u8; 4], mac: [u8; 6]) {
        // Update existing
        for e in &mut self.entries {
            if e.valid && e.ip == ip {
                e.mac = mac;
                return;
            }
        }
        // Insert into first empty slot
        for e in &mut self.entries {
            if !e.valid {
                e.ip = ip;
                e.mac = mac;
                e.valid = true;
                return;
            }
        }
        // Table full — overwrite slot 0
        self.entries[0] = ArpEntry { ip, mac, valid: true };
    }

    /// Process an incoming ARP frame (14-byte Ethernet header already included).
    /// Returns Some(reply_frame, len) if we should send a reply.
    pub fn process_frame(
        &mut self,
        frame: &[u8],
        our_mac: &[u8; 6],
        our_ip: &[u8; 4],
        reply_buf: &mut [u8],
    ) -> Option<usize> {
        if frame.len() < 42 { return None; }
        if frame[12] != 0x08 || frame[13] != 0x06 { return None; }

        let opcode = ((frame[20] as u16) << 8) | frame[21] as u16;

        // Extract sender MAC + IP
        let mut sender_mac = [0u8; 6];
        let mut sender_ip = [0u8; 4];
        sender_mac.copy_from_slice(&frame[22..28]);
        sender_ip.copy_from_slice(&frame[28..32]);

        // Learn sender's MAC/IP
        self.insert(sender_ip, sender_mac);

        match opcode {
            1 => {
                // ARP Request — check if target IP is ours
                if frame[38..42] == *our_ip {
                    // Build ARP reply
                    reply_buf[0..6].copy_from_slice(&sender_mac); // dst
                    reply_buf[6..12].copy_from_slice(our_mac);    // src
                    reply_buf[12] = 0x08; reply_buf[13] = 0x06;   // ARP
                    reply_buf[14] = 0x00; reply_buf[15] = 0x01;   // HW: Ethernet
                    reply_buf[16] = 0x08; reply_buf[17] = 0x00;   // Proto: IPv4
                    reply_buf[18] = 6; reply_buf[19] = 4;
                    reply_buf[20] = 0x00; reply_buf[21] = 0x02;   // Reply
                    reply_buf[22..28].copy_from_slice(our_mac);
                    reply_buf[28..32].copy_from_slice(our_ip);
                    reply_buf[32..38].copy_from_slice(&sender_mac);
                    reply_buf[38..42].copy_from_slice(&sender_ip);
                    print::str(b"[NET] ARP: replied to request\n");
                    Some(42)
                } else {
                    None
                }
            }
            2 => {
                // ARP Reply — already learned above
                None
            }
            _ => None,
        }
    }

    /// Build and return an ARP request frame for the given IP.
    pub fn build_request(
        our_mac: &[u8; 6],
        our_ip: &[u8; 4],
        target_ip: &[u8; 4],
        buf: &mut [u8],
    ) -> usize {
        buf[0..6].copy_from_slice(&[0xFF; 6]);
        buf[6..12].copy_from_slice(our_mac);
        buf[12] = 0x08; buf[13] = 0x06;
        buf[14] = 0x00; buf[15] = 0x01;
        buf[16] = 0x08; buf[17] = 0x00;
        buf[18] = 6; buf[19] = 4;
        buf[20] = 0x00; buf[21] = 0x01;
        buf[22..28].copy_from_slice(our_mac);
        buf[28..32].copy_from_slice(our_ip);
        buf[32..38].copy_from_slice(&[0; 6]);
        buf[38..42].copy_from_slice(target_ip);
        42
    }
}
