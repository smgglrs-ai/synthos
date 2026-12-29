//! IP-in-IP encapsulation (RFC 2003) — the SynthOS counterpart of
//! grout's `ipip` module.
//!
//! Pure building blocks: a rule table mapping inner destination
//! prefixes to tunnel endpoints, in-place encapsulation (prepend a
//! 20-byte outer IPv4 header, protocol 4), and in-place decapsulation
//! (strip the outer header). The router's TUNNEL node sits between
//! NAT and the FIB: encapsulation rewrites the destination the FIB
//! will see, exactly like NAT does, so a tunneled packet is routed to
//! the endpoint by the ordinary forwarding path.

use crate::ipv4::{
    checksum, ethertype, is_fragment, parse, ETHERTYPE_IPV4, ETH_HDR_LEN, IPV4_FRAME_MIN,
};

/// IPv4 protocol number for IP-in-IP encapsulation (RFC 2003).
pub const PROTO_IPIP: u8 = 4;

/// Outer header length (no options on generated outer headers).
pub const OUTER_HDR_LEN: usize = 20;

#[cfg(not(kani))]
pub(crate) const MAX_TUNNELS: usize = 16;
#[cfg(kani)]
pub(crate) const MAX_TUNNELS: usize = 4;

/// One tunnel rule: packets whose destination falls in
/// `network/prefix_len` (within `vrf`) are encapsulated toward
/// `endpoint`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TunnelRule {
    pub network: [u8; 4],
    pub prefix_len: u8,
    /// Remote tunnel endpoint (outer destination address).
    pub endpoint: [u8; 4],
    pub vrf: u8,
}

/// Fixed table of tunnel rules, first match wins.
pub struct TunnelTable {
    rules: [Option<TunnelRule>; MAX_TUNNELS],
}

impl TunnelTable {
    pub const fn new() -> Self {
        TunnelTable {
            rules: [None; MAX_TUNNELS],
        }
    }

    /// Add a rule. Fails when the table is full, the prefix is out of
    /// range, or the network is non-canonical.
    pub fn add_rule(&mut self, rule: TunnelRule) -> bool {
        if rule.prefix_len > 32 {
            return false;
        }
        if !crate::config::is_canonical_network(&rule.network, rule.prefix_len) {
            return false;
        }
        if rule.vrf as usize >= crate::fib::MAX_VRFS {
            return false;
        }
        let mut i = 0;
        while i < MAX_TUNNELS {
            if self.rules[i].is_none() {
                self.rules[i] = Some(rule);
                return true;
            }
            i += 1;
        }
        false
    }

    /// Remove the first rule with exactly this prefix and VRF.
    pub fn remove_rule(&mut self, network: &[u8; 4], prefix_len: u8, vrf: u8) -> bool {
        let mut i = 0;
        while i < MAX_TUNNELS {
            match self.rules[i] {
                Some(rule)
                    if rule.network == *network
                        && rule.prefix_len == prefix_len
                        && rule.vrf == vrf =>
                {
                    self.rules[i] = None;
                    return true;
                }
                _ => {}
            }
            i += 1;
        }
        false
    }

    pub fn rule_count(&self) -> usize {
        let mut n = 0;
        let mut i = 0;
        while i < MAX_TUNNELS {
            if self.rules[i].is_some() {
                n += 1;
            }
            i += 1;
        }
        n
    }

    /// First rule covering `ip` in `vrf`.
    pub fn match_rule(&self, ip: &[u8; 4], vrf: u8) -> Option<TunnelRule> {
        let mut i = 0;
        while i < MAX_TUNNELS {
            if let Some(rule) = self.rules[i] {
                if rule.vrf == vrf && crate::fib::prefix_matches(&rule.network, ip, rule.prefix_len)
                {
                    return Some(rule);
                }
            }
            i += 1;
        }
        None
    }
}

impl Default for TunnelTable {
    fn default() -> Self {
        Self::new()
    }
}

/// Encapsulate an IPv4 frame in place: prepend a 20-byte outer IPv4
/// header addressed to `endpoint` from `our_ip`, protocol 4, TTL 64,
/// with a freshly computed header checksum.
///
/// `frame` is the whole buffer; `len` the logical frame length. The
/// spare capacity beyond `len` is what makes room for the outer
/// header. The inner packet is untouched (RFC 2003 §3.1). Returns the
/// new logical length, or None if the frame is not IPv4 or the buffer
/// has no room for the outer header.
pub fn encapsulate(
    frame: &mut [u8],
    len: usize,
    endpoint: &[u8; 4],
    our_ip: &[u8; 4],
) -> Option<usize> {
    if len < IPV4_FRAME_MIN {
        return None;
    }
    if ethertype(&frame[..len]) != Some(ETHERTYPE_IPV4) {
        return None;
    }
    if frame.len() < len + OUTER_HDR_LEN {
        return None;
    }
    // Total length must stay a u16; the inner total length already is.
    let inner_total = ((frame[16] as u16) << 8) | frame[17] as u16;
    if inner_total > u16::MAX - OUTER_HDR_LEN as u16 {
        return None;
    }

    // Shift the whole packet right by 20 bytes, back to front so the
    // source bytes are not overwritten (same discipline as push_tag).
    let mut i = len;
    while i > ETH_HDR_LEN {
        frame[i + OUTER_HDR_LEN - 1] = frame[i - 1];
        i -= 1;
    }

    // Outer header at 14..34.
    frame[14] = 0x45;
    frame[15] = 0x00;
    frame[16] = ((inner_total + OUTER_HDR_LEN as u16) >> 8) as u8;
    frame[17] = (inner_total + OUTER_HDR_LEN as u16) as u8;
    frame[18] = 0x00;
    frame[19] = 0x00;
    frame[20] = 0x00;
    frame[21] = 0x00;
    frame[22] = 64;
    frame[23] = PROTO_IPIP;
    frame[24] = 0x00;
    frame[25] = 0x00;
    frame[26..30].copy_from_slice(our_ip);
    frame[30..34].copy_from_slice(endpoint);

    let c = checksum(&frame[14..34]);
    frame[24] = (c >> 8) as u8;
    frame[25] = c as u8;

    Some(len + OUTER_HDR_LEN)
}

/// Decapsulate in place: strip the 20-byte outer IPv4 header of a
/// protocol-4 frame, shifting the inner packet left.
///
/// Returns the new logical length, or None if the frame is not a
/// valid non-fragmented IPv4 packet with an option-free protocol-4
/// header. (Whether the outer destination is this router is the
/// caller's decision — it knows `our_ip`.)
pub fn decapsulate(frame: &mut [u8], len: usize) -> Option<usize> {
    if len < IPV4_FRAME_MIN + OUTER_HDR_LEN {
        return None;
    }
    let info = parse(&frame[..len])?;
    if info.protocol != PROTO_IPIP {
        return None;
    }
    if info.header_len != 20 {
        return None; // outer options are not supported
    }
    if is_fragment(&frame[..len]) {
        return None; // no reassembly: a fragmented tunnel packet is dropped
    }

    let mut i = ETH_HDR_LEN + OUTER_HDR_LEN;
    while i < len {
        frame[i - OUTER_HDR_LEN] = frame[i];
        i += 1;
    }

    Some(len - OUTER_HDR_LEN)
}

#[cfg(kani)]
mod verification {
    use super::*;

    const OUR_IP: [u8; 4] = [10, 0, 2, 15];
    const ENDPOINT: [u8; 4] = [203, 0, 113, 9];

    /// A compact 42-byte IPv4 frame with a valid header checksum.
    fn make_inner(ttl: u8) -> [u8; 42] {
        let mut frame = [0u8; 42];
        frame[12] = 0x08;
        frame[13] = 0x00;
        frame[14] = 0x45;
        frame[16] = 0x00;
        frame[17] = 28;
        frame[22] = ttl;
        frame[23] = 6;
        frame[26..30].copy_from_slice(&[192, 168, 1, 10]);
        frame[30..34].copy_from_slice(&[8, 8, 8, 8]);
        frame[34] = 0xC0;
        frame[35] = 0x01;
        frame[36] = 0x00;
        frame[37] = 0x50;
        let c = checksum(&frame[14..34]);
        frame[24] = (c >> 8) as u8;
        frame[25] = c as u8;
        frame
    }

    fn rule(network: [u8; 4], prefix_len: u8, endpoint: [u8; 4], vrf: u8) -> TunnelRule {
        TunnelRule {
            network,
            prefix_len,
            endpoint,
            vrf,
        }
    }

    #[kani::proof]
    #[kani::unwind(60)]
    fn verify_encapsulate_prepends_outer_header() {
        let inner = make_inner(64);
        let mut buf = [0u8; 64];
        buf[..42].copy_from_slice(&inner);

        let new_len = encapsulate(&mut buf, 42, &ENDPOINT, &OUR_IP).unwrap();
        assert!(new_len == 62);
        // Outer header: IPv4, protocol 4, TTL 64, valid checksum.
        assert!(buf[14] == 0x45);
        assert!(buf[22] == 64 && buf[23] == PROTO_IPIP);
        assert!(buf[26..30] == OUR_IP);
        assert!(buf[30..34] == ENDPOINT);
        assert!(crate::ipv4::verify_checksum(&buf[..62]));
        // Outer total length = inner total + 20.
        assert!(buf[16] == 0 && buf[17] == 48);
        // The inner packet is verbatim at offset 34.
        let mut i = 0;
        while i < 28 {
            assert!(buf[34 + i] == inner[14 + i]);
            i += 1;
        }
    }

    #[kani::proof]
    #[kani::unwind(60)]
    fn verify_encapsulate_needs_room() {
        let inner = make_inner(64);
        // Exact-length buffer: no room for the outer header.
        let mut buf = [0u8; 42];
        buf.copy_from_slice(&inner);
        assert!(encapsulate(&mut buf, 42, &ENDPOINT, &OUR_IP).is_none());
    }

    #[kani::proof]
    fn verify_encapsulate_rejects_non_ipv4() {
        let mut buf = [0u8; 64];
        buf[12] = 0x86;
        buf[13] = 0xDD;
        assert!(encapsulate(&mut buf, 54, &ENDPOINT, &OUR_IP).is_none());
    }

    /// Encapsulation followed by decapsulation is the identity on the
    /// inner packet.
    #[kani::proof]
    #[kani::unwind(60)]
    fn verify_encap_decap_roundtrip() {
        let inner = make_inner(64);
        let mut buf = [0u8; 64];
        buf[..42].copy_from_slice(&inner);

        let enc_len = encapsulate(&mut buf, 42, &ENDPOINT, &OUR_IP).unwrap();
        let dec_len = decapsulate(&mut buf, enc_len).unwrap();
        assert!(dec_len == 42);
        // The inner frame is byte-identical to the original.
        let mut i = 0;
        while i < 42 {
            assert!(buf[i] == inner[i]);
            i += 1;
        }
    }

    #[kani::proof]
    fn verify_decapsulate_rejects_non_ipip() {
        let mut buf = [0u8; 62];
        buf[12] = 0x08;
        buf[13] = 0x00;
        buf[14] = 0x45;
        buf[23] = 6; // TCP, not IPIP
        assert!(decapsulate(&mut buf, 62).is_none());
    }

    #[kani::proof]
    fn verify_decapsulate_rejects_fragment() {
        let mut buf = [0u8; 62];
        buf[12] = 0x08;
        buf[13] = 0x00;
        buf[14] = 0x45;
        buf[23] = PROTO_IPIP;
        buf[20] = 0x20; // more-fragments flag
        assert!(decapsulate(&mut buf, 62).is_none());
    }

    #[kani::proof]
    fn verify_decapsulate_rejects_short() {
        let mut buf = [0u8; 50];
        buf[12] = 0x08;
        buf[13] = 0x00;
        buf[14] = 0x45;
        buf[23] = PROTO_IPIP;
        assert!(decapsulate(&mut buf, 50).is_none());
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_table_match_and_delete() {
        let mut table = TunnelTable::new();
        assert!(table.add_rule(rule([8, 8, 8, 0], 24, ENDPOINT, 0)));
        assert!(table.add_rule(rule([8, 8, 0, 0], 16, [203, 0, 113, 8], 1)));
        assert!(table.rule_count() == 2);

        // First match wins; the VRF partitions.
        let hit = table.match_rule(&[8, 8, 8, 8], 0).unwrap();
        assert!(hit.endpoint == ENDPOINT);
        assert!(table.match_rule(&[8, 8, 8, 8], 1).is_none());
        let hit1 = table.match_rule(&[8, 8, 9, 9], 1).unwrap();
        assert!(hit1.endpoint == [203, 0, 113, 8]);

        // Delete by exact prefix + VRF.
        assert!(table.remove_rule(&[8, 8, 8, 0], 24, 0));
        assert!(table.match_rule(&[8, 8, 8, 8], 0).is_none());
        assert!(table.rule_count() == 1);
        assert!(!table.remove_rule(&[8, 8, 8, 0], 24, 0));
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_table_rejects_bad_rules() {
        let mut table = TunnelTable::new();
        // Prefix out of range.
        assert!(!table.add_rule(rule([8, 8, 8, 0], 33, ENDPOINT, 0)));
        // Non-canonical network (host bits set below /24).
        assert!(!table.add_rule(rule([8, 8, 8, 1], 24, ENDPOINT, 0)));
        // VRF out of range.
        assert!(!table.add_rule(rule([8, 8, 8, 0], 24, ENDPOINT, 255)));
        assert!(table.rule_count() == 0);
        // A canonical rule is accepted.
        assert!(table.add_rule(rule([8, 8, 8, 0], 24, ENDPOINT, 0)));
        assert!(table.rule_count() == 1);
    }
}
