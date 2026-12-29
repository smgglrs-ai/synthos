//! ARP — cache, frame parsing, and request/reply construction.
//!
//! Pure counterpart of the ARP handling that previously lived in the
//! net-driver monomer: the cache is an explicit-state struct owned by
//! the router, and frame builders write into caller-provided buffers
//! instead of touching hardware.

use crate::ipv4;

/// Minimum valid ARP Ethernet frame: 14 eth + 28 ARP payload.
pub const ARP_FRAME_LEN: usize = 42;

pub const ARP_OPCODE_REQUEST: u16 = 1;
pub const ARP_OPCODE_REPLY: u16 = 2;

#[cfg(not(kani))]
const MAX_ENTRIES: usize = 16;
#[cfg(kani)]
const MAX_ENTRIES: usize = 4;

/// Parsed ARP payload fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArpPacket {
    pub opcode: u16,
    pub sender_mac: [u8; 6],
    pub sender_ip: [u8; 4],
    pub target_ip: [u8; 4],
}

/// MAC/IP cache. Explicit state, no globals — the router owns it.
pub struct ArpCache {
    entries: [Option<([u8; 4], [u8; 6])>; MAX_ENTRIES],
}

impl ArpCache {
    pub const fn new() -> Self {
        ArpCache {
            entries: [None; MAX_ENTRIES],
        }
    }

    /// Insert or update a mapping. When the table is full, the oldest
    /// entry (slot 0) is evicted.
    pub fn learn(&mut self, ip: [u8; 4], mac: [u8; 6]) {
        let mut i = 0;
        while i < MAX_ENTRIES {
            if let Some((eip, _)) = self.entries[i] {
                if eip == ip {
                    self.entries[i] = Some((ip, mac));
                    return;
                }
            }
            i += 1;
        }
        let mut i = 0;
        while i < MAX_ENTRIES {
            if self.entries[i].is_none() {
                self.entries[i] = Some((ip, mac));
                return;
            }
            i += 1;
        }
        // Full: evict slot 0
        self.entries[0] = Some((ip, mac));
    }

    pub fn lookup(&self, ip: &[u8; 4]) -> Option<[u8; 6]> {
        let mut i = 0;
        while i < MAX_ENTRIES {
            if let Some((eip, mac)) = self.entries[i] {
                if eip == *ip {
                    return Some(mac);
                }
            }
            i += 1;
        }
        None
    }

    pub fn entry_count(&self) -> usize {
        let mut n = 0;
        let mut i = 0;
        while i < MAX_ENTRIES {
            if self.entries[i].is_some() {
                n += 1;
            }
            i += 1;
        }
        n
    }

    /// All live entries, for control-plane inspection.
    pub fn entries(&self) -> impl Iterator<Item = ([u8; 4], [u8; 6])> + '_ {
        self.entries
            .iter()
            .filter_map(|e| e.map(|(ip, mac)| (ip, mac)))
    }
}

impl Default for ArpCache {
    fn default() -> Self {
        Self::new()
    }
}

/// Parse an Ethernet ARP frame. Returns None if too short, wrong
/// ethertype, or not Ethernet/IPv4 ARP hardware.
pub fn parse(frame: &[u8]) -> Option<ArpPacket> {
    if frame.len() < ARP_FRAME_LEN {
        return None;
    }
    if ipv4::ethertype(frame) != Some(ipv4::ETHERTYPE_ARP) {
        return None;
    }
    // Hardware type Ethernet, protocol type IPv4, HLEN 6, PLEN 4
    if frame[14] != 0x00
        || frame[15] != 0x01
        || frame[16] != 0x08
        || frame[17] != 0x00
        || frame[18] != 6
        || frame[19] != 4
    {
        return None;
    }
    Some(ArpPacket {
        opcode: ((frame[20] as u16) << 8) | frame[21] as u16,
        sender_mac: [
            frame[22], frame[23], frame[24], frame[25], frame[26], frame[27],
        ],
        sender_ip: [frame[28], frame[29], frame[30], frame[31]],
        target_ip: [frame[38], frame[39], frame[40], frame[41]],
    })
}

/// Write a complete ARP reply frame for `request` into `out`.
/// Returns the frame length, or None if `out` is too small.
pub fn build_reply(
    our_mac: &[u8; 6],
    our_ip: &[u8; 4],
    request: &ArpPacket,
    out: &mut [u8],
) -> Option<usize> {
    if out.len() < ARP_FRAME_LEN {
        return None;
    }
    out[0..6].copy_from_slice(&request.sender_mac);
    out[6..12].copy_from_slice(our_mac);
    out[12] = 0x08;
    out[13] = 0x06;
    out[14] = 0x00;
    out[15] = 0x01;
    out[16] = 0x08;
    out[17] = 0x00;
    out[18] = 6;
    out[19] = 4;
    out[20] = 0x00;
    out[21] = 0x02;
    out[22..28].copy_from_slice(our_mac);
    out[28..32].copy_from_slice(our_ip);
    out[32..38].copy_from_slice(&request.sender_mac);
    out[38..42].copy_from_slice(&request.sender_ip);
    Some(ARP_FRAME_LEN)
}

/// Write a broadcast ARP request for `target_ip` into `out`.
/// Returns the frame length, or None if `out` is too small.
pub fn build_request(
    our_mac: &[u8; 6],
    our_ip: &[u8; 4],
    target_ip: &[u8; 4],
    out: &mut [u8],
) -> Option<usize> {
    if out.len() < ARP_FRAME_LEN {
        return None;
    }
    out[0..6].copy_from_slice(&[0xFF; 6]);
    out[6..12].copy_from_slice(our_mac);
    out[12] = 0x08;
    out[13] = 0x06;
    out[14] = 0x00;
    out[15] = 0x01;
    out[16] = 0x08;
    out[17] = 0x00;
    out[18] = 6;
    out[19] = 4;
    out[20] = 0x00;
    out[21] = 0x01;
    out[22..28].copy_from_slice(our_mac);
    out[28..32].copy_from_slice(our_ip);
    out[32..38].copy_from_slice(&[0; 6]);
    out[38..42].copy_from_slice(target_ip);
    Some(ARP_FRAME_LEN)
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_learn_lookup_roundtrip() {
        let mut cache = ArpCache::new();
        let mac = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
        cache.learn([10, 0, 0, 1], mac);
        assert!(cache.lookup(&[10, 0, 0, 1]) == Some(mac));
        assert!(cache.lookup(&[10, 0, 0, 2]).is_none());
    }

    #[kani::proof]
    fn verify_learn_updates_existing() {
        let mut cache = ArpCache::new();
        cache.learn([10, 0, 0, 1], [1, 1, 1, 1, 1, 1]);
        cache.learn([10, 0, 0, 1], [2, 2, 2, 2, 2, 2]);
        assert!(cache.lookup(&[10, 0, 0, 1]) == Some([2, 2, 2, 2, 2, 2]));
        assert!(cache.entry_count() == 1);
    }

    #[kani::proof]
    #[kani::unwind(12)]
    fn verify_cache_evicts_when_full() {
        let mut cache = ArpCache::new();
        let mut i = 0;
        while i < MAX_ENTRIES {
            cache.learn([10, 0, 0, i as u8], [i as u8, 0, 0, 0, 0, 0]);
            i += 1;
        }
        assert!(cache.entry_count() == MAX_ENTRIES);
        // Overflow evicts slot 0
        cache.learn([192, 168, 1, 1], [9, 9, 9, 9, 9, 9]);
        assert!(cache.entry_count() == MAX_ENTRIES);
        assert!(cache.lookup(&[192, 168, 1, 1]) == Some([9, 9, 9, 9, 9, 9]));
        assert!(cache.lookup(&[10, 0, 0, 0]).is_none());
    }

    /// Build a syntactically valid ARP request frame.
    fn make_request(target_ip: [u8; 4], sender_ip: [u8; 4]) -> [u8; ARP_FRAME_LEN] {
        let mut frame = [0u8; ARP_FRAME_LEN];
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
        let sender_mac = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
        frame[22..28].copy_from_slice(&sender_mac);
        frame[28..32].copy_from_slice(&sender_ip);
        frame[38..42].copy_from_slice(&target_ip);
        frame
    }

    #[kani::proof]
    fn verify_parse_request() {
        let frame = make_request([10, 0, 2, 15], [10, 0, 2, 2]);
        let pkt = parse(&frame).unwrap();
        assert!(pkt.opcode == ARP_OPCODE_REQUEST);
        assert!(pkt.sender_mac == [0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);
        assert!(pkt.sender_ip == [10, 0, 2, 2]);
        assert!(pkt.target_ip == [10, 0, 2, 15]);
    }

    #[kani::proof]
    fn verify_parse_rejects_short() {
        let frame = make_request([10, 0, 2, 15], [10, 0, 2, 2]);
        let len: usize = kani::any();
        kani::assume(len < ARP_FRAME_LEN);
        assert!(parse(&frame[..len]).is_none());
    }

    #[kani::proof]
    fn verify_parse_rejects_wrong_ethertype() {
        let mut frame = make_request([10, 0, 2, 15], [10, 0, 2, 2]);
        frame[13] = 0x00; // IPv4
        assert!(parse(&frame).is_none());
    }

    #[kani::proof]
    fn verify_reply_roundtrip() {
        let frame = make_request([10, 0, 2, 15], [10, 0, 2, 2]);
        let request = parse(&frame).unwrap();
        let our_mac = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];
        let our_ip = [10, 0, 2, 15];
        let mut out = [0u8; ARP_FRAME_LEN];
        let len = build_reply(&our_mac, &our_ip, &request, &mut out).unwrap();
        assert!(len == ARP_FRAME_LEN);
        // The reply is a well-formed ARP reply addressed back to the requester
        let reply = parse(&out).unwrap();
        assert!(reply.opcode == ARP_OPCODE_REPLY);
        assert!(reply.sender_mac == our_mac);
        assert!(reply.sender_ip == our_ip);
        assert!(reply.target_ip == request.sender_ip);
        // Ethernet dst is the requester's MAC
        assert!(out[0..6] == request.sender_mac);
    }

    #[kani::proof]
    fn verify_reply_buffer_too_small() {
        let frame = make_request([10, 0, 2, 15], [10, 0, 2, 2]);
        let request = parse(&frame).unwrap();
        let mut out = [0u8; ARP_FRAME_LEN - 1];
        assert!(build_reply(&[0; 6], &[0, 0, 0, 0], &request, &mut out).is_none());
    }

    #[kani::proof]
    fn verify_request_well_formed() {
        let our_mac = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];
        let our_ip = [10, 0, 2, 15];
        let target = [10, 0, 2, 2];
        let mut out = [0u8; ARP_FRAME_LEN];
        let len = build_request(&our_mac, &our_ip, &target, &mut out).unwrap();
        assert!(len == ARP_FRAME_LEN);
        let pkt = parse(&out).unwrap();
        assert!(pkt.opcode == ARP_OPCODE_REQUEST);
        assert!(pkt.sender_mac == our_mac);
        assert!(pkt.sender_ip == our_ip);
        assert!(pkt.target_ip == target);
        // Broadcast destination
        assert!(out[0..6] == [0xFF; 6]);
    }
}
