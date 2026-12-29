//! NDP — IPv6 neighbor discovery (RFC 4861), the counterpart of ARP.
//!
//! Pure counterpart of the NDP handling in the router: a neighbor
//! cache keyed by 16-byte addresses, NS/NA message parsing with ICMPv6
//! checksum verification, and solicited NA reply / NS request builders
//! that write into caller-provided buffers.
//!
//! Scope of this slice: unicast NS→NA exchange for the router's own
//! address and next-hop resolution via the solicited-node multicast
//! group. Router/prefix advertisements and redirect are not handled.

use crate::ipv4::ETH_HDR_LEN;
use crate::ipv6::{
    icmpv6_checksum, IP6_HDR_LEN, NEXT_HEADER_ICMP6, OFF_DST, OFF_HOP_LIMIT, OFF_NEXT_HEADER,
    OFF_SRC,
};

/// Minimum NS/NA frame: Ethernet + IPv6 + ICMPv6 (4 header + 4
/// reserved/flags + 16 target + one 8-byte link-layer option = 32).
pub const NDP_FRAME_LEN: usize = ETH_HDR_LEN + IP6_HDR_LEN + 32;

/// ICMPv6 message types handled here.
pub const NDP_NEIGHBOR_SOLICITATION: u8 = 135;
pub const NDP_NEIGHBOR_ADVERTISEMENT: u8 = 136;

/// Hop limit for NDP messages (RFC 4861 §4.1).
pub const NDP_HOP_LIMIT: u8 = 255;

#[cfg(not(kani))]
const MAX_ENTRIES: usize = 16;
#[cfg(kani)]
const MAX_ENTRIES: usize = 4;

/// The unspecified address (::). A router configured with it performs
/// no IPv6 local delivery or NDP replies.
pub const UNSPECIFIED: [u8; 16] = [0; 16];

/// Parsed NS/NA message fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NdpPacket {
    pub msg_type: u8,
    /// Target address of the solicitation or advertisement.
    pub target: [u8; 16],
    /// Source link-layer address option (present in most NS).
    pub source_ll: Option<[u8; 6]>,
    /// Target link-layer address option (present in most NA).
    pub target_ll: Option<[u8; 6]>,
}

/// MAC/IPv6 neighbor cache. Explicit state, no globals — the router
/// owns it, exactly like the ARP cache.
pub struct NeighborCache {
    entries: [Option<([u8; 16], [u8; 6])>; MAX_ENTRIES],
}

impl NeighborCache {
    pub const fn new() -> Self {
        NeighborCache {
            entries: [None; MAX_ENTRIES],
        }
    }

    /// Insert or update a mapping. When the table is full, the oldest
    /// entry (slot 0) is evicted.
    pub fn learn(&mut self, ip: [u8; 16], mac: [u8; 6]) {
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

    pub fn lookup(&self, ip: &[u8; 16]) -> Option<[u8; 6]> {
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
}

impl Default for NeighborCache {
    fn default() -> Self {
        Self::new()
    }
}

/// Verify the ICMPv6 checksum of a complete NS/NA Ethernet frame.
///
/// The pseudo-header is taken from the frame's own IPv6 header, so a
/// message whose addresses were rewritten in transit is rejected.
pub fn checksum_valid(frame: &[u8]) -> bool {
    if frame.len() < NDP_FRAME_LEN {
        return false;
    }
    let info = match crate::ipv6::parse(frame) {
        Some(i) => i,
        None => return false,
    };
    if info.next_header != NEXT_HEADER_ICMP6 {
        return false;
    }
    let body = &frame[ETH_HDR_LEN + IP6_HDR_LEN..];
    // The checksum field (body bytes 2..4) is included as transmitted;
    // a correct message sums to zero.
    icmpv6_checksum(
        &info.src_ip,
        &info.dst_ip,
        body.len() as u32,
        NEXT_HEADER_ICMP6,
        body,
    ) == 0
}

/// Parse an NS or NA message from an Ethernet frame.
///
/// Returns None if the frame is not an ICMPv6 NS/NA, is too short, or
/// carries an invalid checksum. Frames with extension headers between
/// the IPv6 header and ICMPv6 are rejected (next header must be
/// ICMPv6 directly) — documented limitation.
pub fn parse_ns_na(frame: &[u8]) -> Option<NdpPacket> {
    if frame.len() < NDP_FRAME_LEN {
        return None;
    }
    let info = crate::ipv6::parse(frame)?;
    if info.next_header != NEXT_HEADER_ICMP6 {
        return None;
    }
    if !checksum_valid(frame) {
        return None;
    }

    let body = &frame[ETH_HDR_LEN + IP6_HDR_LEN..];
    let msg_type = body[0];
    if msg_type != NDP_NEIGHBOR_SOLICITATION && msg_type != NDP_NEIGHBOR_ADVERTISEMENT {
        return None;
    }

    // Both messages share the fixed part: type, code, checksum, then
    // 4 bytes (NS reserved / NA flags+reserved), then the target.
    let mut target = [0u8; 16];
    let mut i = 0;
    while i < 16 {
        target[i] = body[8 + i];
        i += 1;
    }

    // Options follow the 16-byte target.
    let opts_off = 8 + 16;
    let mut source_ll = None;
    let mut target_ll = None;
    let mut off = opts_off;
    while off + 8 <= body.len() {
        let opt_type = body[off];
        let opt_len = body[off + 1] as usize; // in 8-byte units
        if opt_len == 0 {
            return None; // malformed: zero-length option
        }
        let opt_end = off + opt_len * 8;
        if opt_end > body.len() {
            return None;
        }
        if opt_type == 1 && opt_len == 1 {
            // Source link-layer address
            source_ll = Some([
                body[off + 2],
                body[off + 3],
                body[off + 4],
                body[off + 5],
                body[off + 6],
                body[off + 7],
            ]);
        } else if opt_type == 2 && opt_len == 1 {
            // Target link-layer address
            target_ll = Some([
                body[off + 2],
                body[off + 3],
                body[off + 4],
                body[off + 5],
                body[off + 6],
                body[off + 7],
            ]);
        }
        off = opt_end;
    }

    Some(NdpPacket {
        msg_type,
        target,
        source_ll,
        target_ll,
    })
}

/// The solicited-node multicast address for `target` (RFC 4291):
/// ff02::1:ff + the low 24 bits of the target.
pub fn solicited_node_multicast(target: &[u8; 16]) -> [u8; 16] {
    let mut addr = [0u8; 16];
    addr[0] = 0xFF;
    addr[1] = 0x02;
    addr[11] = 0x01;
    addr[12] = 0xFF;
    addr[13] = target[13];
    addr[14] = target[14];
    addr[15] = target[15];
    addr
}

/// The multicast MAC for an IPv6 multicast address (RFC 2464):
/// 33:33 + the low 32 bits of the address.
pub fn multicast_mac(multicast: &[u8; 16]) -> [u8; 6] {
    [
        0x33,
        0x33,
        multicast[12],
        multicast[13],
        multicast[14],
        multicast[15],
    ]
}

/// Write the common Ethernet + IPv6 + ICMPv6 header of a generated NDP
/// message into `out`, returning the offset where the ICMPv6 body
/// starts. `dst_mac`/`dst_ip` are the (possibly multicast) recipients.
fn write_ndp_header(
    out: &mut [u8],
    our_mac: &[u8; 6],
    our_ip6: &[u8; 16],
    dst_mac: &[u8; 6],
    dst_ip: &[u8; 16],
    icmp_type: u8,
) -> Option<usize> {
    if out.len() < NDP_FRAME_LEN {
        return None;
    }
    out[0..6].copy_from_slice(dst_mac);
    out[6..12].copy_from_slice(our_mac);
    out[12] = 0x86;
    out[13] = 0xDD;
    out[14] = 0x60; // version 6
    out[18] = 0; // payload length
    out[19] = 32; // 4/8 fixed + 16 target + 8 option
    out[OFF_NEXT_HEADER] = NEXT_HEADER_ICMP6;
    out[OFF_HOP_LIMIT] = NDP_HOP_LIMIT;
    out[OFF_SRC..OFF_SRC + 16].copy_from_slice(our_ip6);
    out[OFF_DST..OFF_DST + 16].copy_from_slice(dst_ip);

    let body = ETH_HDR_LEN + IP6_HDR_LEN;
    out[body] = icmp_type;
    out[body + 1] = 0; // code
    out[body + 2] = 0; // checksum, filled by finish
    out[body + 3] = 0;
    Some(body)
}

/// Recompute and store the ICMPv6 checksum of the generated message.
fn finish_checksum(out: &mut [u8]) {
    let body = ETH_HDR_LEN + IP6_HDR_LEN;
    let mut s = [0u8; 16];
    let mut d = [0u8; 16];
    let mut i = 0;
    while i < 16 {
        s[i] = out[OFF_SRC + i];
        d[i] = out[OFF_DST + i];
        i += 1;
    }
    out[body + 2] = 0;
    out[body + 3] = 0;
    let c = icmpv6_checksum(
        &s,
        &d,
        (NDP_FRAME_LEN - body) as u32,
        NEXT_HEADER_ICMP6,
        &out[body..NDP_FRAME_LEN],
    );
    out[body + 2] = (c >> 8) as u8;
    out[body + 3] = c as u8;
}

/// Write a solicited Neighbor Advertisement answering `request` (an NS
/// for `our_ip6`) into `out`. Returns the frame length, or None if
/// `out` is too small.
pub fn build_na_reply(
    our_mac: &[u8; 6],
    our_ip6: &[u8; 16],
    request: &NdpPacket,
    out: &mut [u8],
) -> Option<usize> {
    let body = write_ndp_header(
        out,
        our_mac,
        our_ip6,
        &[0; 6], // patched below from the requester's SLL
        our_ip6,
        NDP_NEIGHBOR_ADVERTISEMENT,
    )?;
    // Answer the requester directly when it disclosed its link-layer
    // address; otherwise multicast the advertisement (RFC 4861 §7.2.4).
    let dst_mac = match request.source_ll {
        Some(mac) => mac,
        None => multicast_mac(&solicited_node_multicast(&request.target)),
    };
    out[0..6].copy_from_slice(&dst_mac);
    out[6..12].copy_from_slice(our_mac);

    // Flags: solicited (0x40) + override (0x20). The advertisement
    // confirms both the address and the mapping.
    out[body + 4] = 0x60;
    out[body + 5] = 0;
    out[body + 6] = 0;
    out[body + 7] = 0;
    out[body + 8..body + 24].copy_from_slice(&request.target);
    // Target link-layer address option.
    out[body + 24] = 2;
    out[body + 25] = 1;
    out[body + 26..body + 32].copy_from_slice(our_mac);
    finish_checksum(out);
    Some(NDP_FRAME_LEN)
}

/// Write a multicast Neighbor Solicitation for `target_ip` (the next
/// hop) into `out`. Returns the frame length, or None if `out` is too
/// small.
pub fn build_ns_request(
    our_mac: &[u8; 6],
    our_ip6: &[u8; 16],
    target_ip: &[u8; 16],
    out: &mut [u8],
) -> Option<usize> {
    let group = solicited_node_multicast(target_ip);
    let dst_mac = multicast_mac(&group);
    let body = write_ndp_header(
        out,
        our_mac,
        our_ip6,
        &dst_mac,
        &group,
        NDP_NEIGHBOR_SOLICITATION,
    )?;
    out[body + 4] = 0; // reserved
    out[body + 5] = 0;
    out[body + 6] = 0;
    out[body + 7] = 0;
    out[body + 8..body + 24].copy_from_slice(target_ip);
    // Source link-layer address option.
    out[body + 24] = 1;
    out[body + 25] = 1;
    out[body + 26..body + 32].copy_from_slice(our_mac);
    finish_checksum(out);
    Some(NDP_FRAME_LEN)
}

#[cfg(kani)]
mod verification {
    use super::*;

    fn any16() -> [u8; 16] {
        [
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
        ]
    }

    const OUR_MAC: [u8; 6] = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];
    const OUR_IP6: [u8; 16] = [0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
    const PEER_MAC: [u8; 6] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
    const PEER_IP6: [u8; 16] = [0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];

    #[kani::proof]
    fn verify_learn_lookup_roundtrip() {
        let mut cache = NeighborCache::new();
        cache.learn(PEER_IP6, PEER_MAC);
        assert!(cache.lookup(&PEER_IP6) == Some(PEER_MAC));
        assert!(cache.lookup(&OUR_IP6).is_none());
    }

    #[kani::proof]
    fn verify_learn_updates_existing() {
        let mut cache = NeighborCache::new();
        cache.learn(PEER_IP6, [1, 1, 1, 1, 1, 1]);
        cache.learn(PEER_IP6, [2, 2, 2, 2, 2, 2]);
        assert!(cache.lookup(&PEER_IP6) == Some([2, 2, 2, 2, 2, 2]));
        assert!(cache.entry_count() == 1);
    }

    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_cache_evicts_when_full() {
        let mut cache = NeighborCache::new();
        let mut i = 0;
        while i < MAX_ENTRIES {
            let mut ip = [0u8; 16];
            ip[15] = i as u8;
            cache.learn(ip, [i as u8, 0, 0, 0, 0, 0]);
            i += 1;
        }
        assert!(cache.entry_count() == MAX_ENTRIES);
        // Overflow evicts slot 0
        let mut newcomer = [0u8; 16];
        newcomer[0] = 0xFD;
        cache.learn(newcomer, [9, 9, 9, 9, 9, 9]);
        assert!(cache.entry_count() == MAX_ENTRIES);
        assert!(cache.lookup(&newcomer) == Some([9, 9, 9, 9, 9, 9]));
        assert!(cache.lookup(&[0; 16]).is_none());
    }

    /// Build an NS frame from a peer asking for our address.
    fn make_ns_frame(
        from_mac: &[u8; 6],
        from_ip: &[u8; 16],
        target: &[u8; 16],
    ) -> [u8; NDP_FRAME_LEN] {
        let group = solicited_node_multicast(target);
        let dst_mac = multicast_mac(&group);
        let mut frame = [0u8; NDP_FRAME_LEN];
        frame[0..6].copy_from_slice(&dst_mac);
        frame[6..12].copy_from_slice(from_mac);
        frame[12] = 0x86;
        frame[13] = 0xDD;
        frame[14] = 0x60;
        frame[18] = 0;
        frame[19] = 32;
        frame[OFF_NEXT_HEADER] = NEXT_HEADER_ICMP6;
        frame[OFF_HOP_LIMIT] = NDP_HOP_LIMIT;
        frame[OFF_SRC..OFF_SRC + 16].copy_from_slice(from_ip);
        frame[OFF_DST..OFF_DST + 16].copy_from_slice(&group);
        let body = ETH_HDR_LEN + IP6_HDR_LEN;
        frame[body] = NDP_NEIGHBOR_SOLICITATION;
        frame[body + 8..body + 24].copy_from_slice(target);
        frame[body + 24] = 1; // SLL option
        frame[body + 25] = 1;
        frame[body + 26..body + 32].copy_from_slice(from_mac);
        // The checksum field is still zero, so the whole body sums.
        let src = {
            let mut a = [0u8; 16];
            a.copy_from_slice(&frame[OFF_SRC..OFF_SRC + 16]);
            a
        };
        let dst = {
            let mut a = [0u8; 16];
            a.copy_from_slice(&frame[OFF_DST..OFF_DST + 16]);
            a
        };
        let c = icmpv6_checksum(
            &src,
            &dst,
            (NDP_FRAME_LEN - (ETH_HDR_LEN + IP6_HDR_LEN)) as u32,
            NEXT_HEADER_ICMP6,
            &frame[body..NDP_FRAME_LEN],
        );
        frame[body + 2] = (c >> 8) as u8;
        frame[body + 3] = c as u8;
        frame
    }

    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_parse_ns_roundtrip() {
        let frame = make_ns_frame(&PEER_MAC, &PEER_IP6, &OUR_IP6);
        assert!(checksum_valid(&frame));
        let pkt = parse_ns_na(&frame).unwrap();
        assert!(pkt.msg_type == NDP_NEIGHBOR_SOLICITATION);
        assert!(pkt.target == OUR_IP6);
        assert!(pkt.source_ll == Some(PEER_MAC));
        assert!(pkt.target_ll.is_none());
    }

    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_parse_rejects_short() {
        let frame = make_ns_frame(&PEER_MAC, &PEER_IP6, &OUR_IP6);
        let len: usize = kani::any();
        kani::assume(len < NDP_FRAME_LEN);
        assert!(parse_ns_na(&frame[..len]).is_none());
        assert!(!checksum_valid(&frame[..len]));
    }

    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_parse_rejects_bad_checksum() {
        let mut frame = make_ns_frame(&PEER_MAC, &PEER_IP6, &OUR_IP6);
        frame[ETH_HDR_LEN + IP6_HDR_LEN + 10] ^= 0x01; // corrupt target
        assert!(!checksum_valid(&frame));
        assert!(parse_ns_na(&frame).is_none());
    }

    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_parse_rejects_wrong_next_header() {
        let mut frame = make_ns_frame(&PEER_MAC, &PEER_IP6, &OUR_IP6);
        frame[OFF_NEXT_HEADER] = 17; // UDP
        assert!(parse_ns_na(&frame).is_none());
    }

    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_na_reply_is_well_formed() {
        let request = parse_ns_na(&make_ns_frame(&PEER_MAC, &PEER_IP6, &OUR_IP6)).unwrap();
        let mut out = [0u8; NDP_FRAME_LEN];
        let len = build_na_reply(&OUR_MAC, &OUR_IP6, &request, &mut out).unwrap();
        assert!(len == NDP_FRAME_LEN);

        // The reply is a checksum-valid NA back to the requester.
        assert!(checksum_valid(&out));
        let pkt = parse_ns_na(&out).unwrap();
        assert!(pkt.msg_type == NDP_NEIGHBOR_ADVERTISEMENT);
        assert!(pkt.target == OUR_IP6);
        assert!(pkt.target_ll == Some(OUR_MAC));
        assert!(out[0..6] == PEER_MAC);
        assert!(out[6..12] == OUR_MAC);
        // Solicited + override flags.
        assert!(out[ETH_HDR_LEN + IP6_HDR_LEN + 4] == 0x60);
        // Hop limit 255 as NDP requires.
        assert!(out[OFF_HOP_LIMIT] == 255);
    }

    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_na_reply_buffer_too_small() {
        let request = parse_ns_na(&make_ns_frame(&PEER_MAC, &PEER_IP6, &OUR_IP6)).unwrap();
        let mut out = [0u8; NDP_FRAME_LEN - 1];
        assert!(build_na_reply(&OUR_MAC, &OUR_IP6, &request, &mut out).is_none());
    }

    /// Without an SLL option the advertisement is multicast to the
    /// solicited-node group rather than unicast to an unknown MAC.
    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_na_reply_multicast_without_sll() {
        let mut frame = make_ns_frame(&PEER_MAC, &PEER_IP6, &OUR_IP6);
        let body = ETH_HDR_LEN + IP6_HDR_LEN;
        frame[body + 24] = 0xFF; // unknown option type: ignored
                                 // Recompute the checksum after the edit.
        let src = {
            let mut a = [0u8; 16];
            a.copy_from_slice(&frame[OFF_SRC..OFF_SRC + 16]);
            a
        };
        let dst = {
            let mut a = [0u8; 16];
            a.copy_from_slice(&frame[OFF_DST..OFF_DST + 16]);
            a
        };
        frame[body + 2] = 0;
        frame[body + 3] = 0;
        let c = icmpv6_checksum(
            &src,
            &dst,
            (NDP_FRAME_LEN - (ETH_HDR_LEN + IP6_HDR_LEN)) as u32,
            NEXT_HEADER_ICMP6,
            &frame[body..NDP_FRAME_LEN],
        );
        frame[body + 2] = (c >> 8) as u8;
        frame[body + 3] = c as u8;

        let request = parse_ns_na(&frame).unwrap();
        assert!(request.source_ll.is_none());
        let mut out = [0u8; NDP_FRAME_LEN];
        build_na_reply(&OUR_MAC, &OUR_IP6, &request, &mut out).unwrap();
        assert!(out[0..6] == multicast_mac(&solicited_node_multicast(&OUR_IP6)));
        assert!(checksum_valid(&out));
    }

    #[kani::proof]
    #[kani::unwind(25)]
    fn verify_ns_request_is_well_formed() {
        let mut out = [0u8; NDP_FRAME_LEN];
        let len = build_ns_request(&OUR_MAC, &OUR_IP6, &PEER_IP6, &mut out).unwrap();
        assert!(len == NDP_FRAME_LEN);

        // Destined to the solicited-node multicast group and its MAC.
        let group = solicited_node_multicast(&PEER_IP6);
        assert!(out[0..6] == multicast_mac(&group));
        assert!(out[OFF_DST..OFF_DST + 16] == group);
        // Checksum-valid NS for the target with our SLL.
        assert!(checksum_valid(&out));
        let pkt = parse_ns_na(&out).unwrap();
        assert!(pkt.msg_type == NDP_NEIGHBOR_SOLICITATION);
        assert!(pkt.target == PEER_IP6);
        assert!(pkt.source_ll == Some(OUR_MAC));
    }

    #[kani::proof]
    fn verify_ns_request_buffer_too_small() {
        let mut out = [0u8; NDP_FRAME_LEN - 1];
        assert!(build_ns_request(&OUR_MAC, &OUR_IP6, &PEER_IP6, &mut out).is_none());
    }

    #[kani::proof]
    fn verify_solicited_node_multicast_derivation() {
        let target: [u8; 16] = any16();
        let group = solicited_node_multicast(&target);
        // Prefix ff02::1:ff00:0/104 plus the target's low 24 bits.
        assert!(group[0] == 0xFF && group[1] == 0x02);
        assert!(group[2..11] == [0; 9]);
        assert!(group[11] == 0x01 && group[12] == 0xFF);
        assert!(group[13..16] == target[13..16]);
        // The multicast MAC is 33:33 plus the address's low 32 bits.
        let mac = multicast_mac(&group);
        assert!(mac[0] == 0x33 && mac[1] == 0x33);
        assert!(mac[2..6] == group[12..16]);
    }
}
