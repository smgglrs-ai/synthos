//! VXLAN (RFC 7348) — the L2 counterpart of the IP-in-IP module.
//!
//! A VxlanTable maps the frame's (VLAN-classified) L2 domain to a
//! (VNI, endpoint) pair; encapsulation wraps the *entire Ethernet
//! frame* — inner header included — in an outer IPv4/UDP/VXLAN header
//! toward the endpoint, and the ordinary FIB routes the outer packet.
//! Decapsulation strips the 50-byte outer headers and hands the inner
//! Ethernet frame back to the pipeline's L2 ingress, so the inner
//! frame is re-classified (VLAN, ARP/IP) exactly as if received.
//!
//! Pure building blocks, no I/O; the router's TUNNEL node performs
//! the table lookup after IPIP and the IP input node detects
//! VXLAN-destined UDP on receive.

use crate::ipv4::{checksum, ethertype, is_fragment, ETHERTYPE_IPV4, ETH_HDR_LEN};

/// UDP destination port for VXLAN (RFC 7348 §5).
pub const VXLAN_PORT: u16 = 4789;

/// Outer header length beyond the (rewritten) Ethernet header:
/// IPv4(20) + UDP(8) + VXLAN(8).
pub const OUTER_LEN: usize = 20 + 8 + 8;
/// Total bytes prepended to the inner frame: the outer Ethernet
/// header is new, so the inner frame moves right by the full 50.
pub const ENCAP_SHIFT: usize = ETH_HDR_LEN + OUTER_LEN;

/// VXLAN header: flags(1) + reserved(3) + VNI(3) + reserved(1).
const VXLAN_FLAGS: u8 = 0x08; // VNI present

/// Fixed outer UDP source port. RFC 7348 recommends a hash for ECMP;
/// a constant is a documented simplification (no ECMP in this slice).
const OUTER_SRC_PORT: u16 = 4789;

#[cfg(not(kani))]
pub(crate) const MAX_VXLANS: usize = 16;
#[cfg(kani)]
pub(crate) const MAX_VXLANS: usize = 4;

/// One VXLAN rule: frames classified into `vlan` are tunneled with
/// `vni` toward `endpoint`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VxlanRule {
    /// VLAN the inner frame must carry (0 = the untagged domain).
    pub vlan: u16,
    /// 24-bit VXLAN network identifier.
    pub vni: u32,
    /// Remote VTEP (outer destination address).
    pub endpoint: [u8; 4],
}

/// Fixed table of VXLAN rules, first match wins.
pub struct VxlanTable {
    rules: [Option<VxlanRule>; MAX_VXLANS],
}

impl VxlanTable {
    pub const fn new() -> Self {
        VxlanTable {
            rules: [None; MAX_VXLANS],
        }
    }

    /// Add a rule. Fails when the table is full, the VNI exceeds 24
    /// bits, or the VLAN is not a usable id.
    pub fn add_rule(&mut self, rule: VxlanRule) -> bool {
        if rule.vni > 0xFF_FFFF {
            return false;
        }
        if rule.vlan != 0 && !crate::vlan::valid_vid(rule.vlan) {
            return false;
        }
        let mut i = 0;
        while i < MAX_VXLANS {
            if self.rules[i].is_none() {
                self.rules[i] = Some(rule);
                return true;
            }
            i += 1;
        }
        false
    }

    /// Remove the first rule with exactly this `(vlan, vni)`.
    pub fn remove_rule(&mut self, vlan: u16, vni: u32) -> bool {
        let mut i = 0;
        while i < MAX_VXLANS {
            match self.rules[i] {
                Some(rule) if rule.vlan == vlan && rule.vni == vni => {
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
        while i < MAX_VXLANS {
            if self.rules[i].is_some() {
                n += 1;
            }
            i += 1;
        }
        n
    }

    /// First rule for `vlan`.
    pub fn match_rule(&self, vlan: u16) -> Option<VxlanRule> {
        let mut i = 0;
        while i < MAX_VXLANS {
            if let Some(rule) = self.rules[i] {
                if rule.vlan == vlan {
                    return Some(rule);
                }
            }
            i += 1;
        }
        None
    }
}

impl Default for VxlanTable {
    fn default() -> Self {
        Self::new()
    }
}

/// Encapsulate an Ethernet frame in place: shift the whole frame right
/// by 50 bytes and write the outer Ethernet (rewritten later by
/// next-hop resolution), IPv4 (protocol 17, TTL 64, source `our_ip`,
/// destination `endpoint`, fresh checksum), UDP (destination port
/// 4789, checksum 0 — RFC 7348 permits zero for L2 tunnels), and
/// VXLAN headers carrying `vni`.
///
/// Returns the new logical length, or None if the buffer has no room
/// for the outer headers.
pub fn encapsulate(
    frame: &mut [u8],
    len: usize,
    vni: u32,
    endpoint: &[u8; 4],
    our_mac: &[u8; 6],
    our_ip: &[u8; 4],
) -> Option<usize> {
    if frame.len() < len + ENCAP_SHIFT {
        return None;
    }
    if len < ETH_HDR_LEN {
        return None;
    }

    // Shift the whole frame right, back to front.
    let mut i = len;
    while i > 0 {
        frame[i + ENCAP_SHIFT - 1] = frame[i - 1];
        i -= 1;
    }

    // Outer Ethernet: destination is rewritten by next-hop resolution;
    // the placeholder is the all-zeros address.
    let mut j = 0;
    while j < 6 {
        frame[j] = 0x00;
        frame[6 + j] = our_mac[j];
        j += 1;
    }
    frame[12] = 0x08;
    frame[13] = 0x00;

    // Outer IPv4 header.
    let udp_len = (OUTER_LEN + len) as u16;
    frame[14] = 0x45;
    frame[15] = 0x00;
    frame[16] = (udp_len >> 8) as u8;
    frame[17] = udp_len as u8;
    frame[18] = 0x00;
    frame[19] = 0x00;
    frame[20] = 0x00;
    frame[21] = 0x00;
    frame[22] = 64;
    frame[23] = 17; // UDP
    frame[24] = 0x00;
    frame[25] = 0x00;
    frame[26..30].copy_from_slice(our_ip);
    frame[30..34].copy_from_slice(endpoint);
    let c = checksum(&frame[14..34]);
    frame[24] = (c >> 8) as u8;
    frame[25] = c as u8;

    // Outer UDP header: fixed source port, VXLAN destination port,
    // length, zero checksum.
    frame[34] = (OUTER_SRC_PORT >> 8) as u8;
    frame[35] = OUTER_SRC_PORT as u8;
    frame[36] = (VXLAN_PORT >> 8) as u8;
    frame[37] = VXLAN_PORT as u8;
    frame[38] = (udp_len >> 8) as u8;
    frame[39] = udp_len as u8;
    frame[40] = 0x00;
    frame[41] = 0x00;

    // VXLAN header: flags, reserved, 24-bit VNI, reserved.
    frame[42] = VXLAN_FLAGS;
    frame[43] = 0x00;
    frame[44] = 0x00;
    frame[45] = 0x00;
    frame[46] = ((vni >> 16) & 0xFF) as u8;
    frame[47] = ((vni >> 8) & 0xFF) as u8;
    frame[48] = (vni & 0xFF) as u8;
    frame[49] = 0x00;

    Some(len + ENCAP_SHIFT)
}

/// True when an IPv4 frame is a VXLAN packet (UDP destination port
/// 4789). The caller separately checks that it is addressed to us.
pub fn is_vxlan(frame: &[u8]) -> bool {
    let info = match crate::ipv4::parse(frame) {
        Some(i) => i,
        None => return false,
    };
    if info.protocol != 17 {
        return false;
    }
    let l4 = ETH_HDR_LEN + info.header_len;
    if frame.len() < l4 + 8 {
        return false;
    }
    let dport = ((frame[l4 + 2] as u16) << 8) | frame[l4 + 3] as u16;
    dport == VXLAN_PORT
}

/// Decapsulate in place: strip the 50-byte outer headers and move the
/// inner Ethernet frame to the front.
///
/// Returns the new logical length, or None if the frame is not a
/// well-formed non-fragmented VXLAN packet with an option-free outer
/// IPv4 header.
pub fn decapsulate(frame: &mut [u8], len: usize) -> Option<usize> {
    if len < ETH_HDR_LEN + OUTER_LEN + ETH_HDR_LEN {
        return None;
    }
    if ethertype(&frame[..len]) != Some(ETHERTYPE_IPV4) {
        return None;
    }
    let info = crate::ipv4::parse(&frame[..len])?;
    if info.protocol != 17 || info.header_len != 20 {
        return None;
    }
    if is_fragment(&frame[..len]) {
        return None;
    }
    if !is_vxlan(&frame[..len]) {
        return None;
    }
    // The VXLAN flags must say the VNI is present.
    if frame[42] & VXLAN_FLAGS == 0 {
        return None;
    }

    let inner_len = len - ENCAP_SHIFT;
    let mut i = ENCAP_SHIFT;
    while i < len {
        frame[i - ENCAP_SHIFT] = frame[i];
        i += 1;
    }

    Some(inner_len)
}

/// The 24-bit VNI carried by a VXLAN frame (after is_vxlan).
pub fn vni_of(frame: &[u8]) -> u32 {
    ((frame[46] as u32) << 16) | ((frame[47] as u32) << 8) | frame[48] as u32
}

#[cfg(kani)]
mod verification {
    use super::*;

    const OUR_MAC: [u8; 6] = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];
    const OUR_IP: [u8; 4] = [10, 0, 2, 15];
    const ENDPOINT: [u8; 4] = [203, 0, 113, 9];

    /// A compact 42-byte Ethernet frame.
    fn make_inner() -> [u8; 42] {
        let mut frame = [0u8; 42];
        frame[0..6].copy_from_slice(&[0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);
        frame[6..12].copy_from_slice(&OUR_MAC);
        frame[12] = 0x08;
        frame[13] = 0x00;
        frame[14] = 0x45;
        frame[17] = 28;
        frame[23] = 6;
        let c = checksum(&frame[14..34]);
        frame[24] = (c >> 8) as u8;
        frame[25] = c as u8;
        frame
    }

    #[kani::proof]
    #[kani::unwind(56)]
    fn verify_encapsulate_wraps_whole_frame() {
        let inner = make_inner();
        let mut buf = [0u8; 128];
        buf[..42].copy_from_slice(&inner);

        let new_len = encapsulate(&mut buf, 42, 0x123456, &ENDPOINT, &OUR_MAC, &OUR_IP).unwrap();
        assert!(new_len == 42 + ENCAP_SHIFT);
        // Outer Ethernet: placeholder dst (rewritten by next-hop
        // resolution), our MAC, IPv4 ethertype.
        assert!(buf[0..6] == [0; 6]);
        assert!(buf[6..12] == OUR_MAC);
        assert!(buf[12] == 0x08 && buf[13] == 0x00);
        // Outer IPv4: UDP, valid checksum, addressed to the endpoint.
        assert!(buf[22] == 64 && buf[23] == 17);
        assert!(buf[26..30] == OUR_IP);
        assert!(buf[30..34] == ENDPOINT);
        assert!(crate::ipv4::verify_checksum(&buf[..new_len]));
        // Outer UDP: VXLAN destination port, zero checksum, length
        // covers VXLAN + inner frame.
        assert!(buf[34] == (OUTER_SRC_PORT >> 8) as u8 && buf[35] == OUTER_SRC_PORT as u8);
        assert!(buf[36] == 0x12 && buf[37] == 0xB5); // 4789
        assert!(buf[40] == 0 && buf[41] == 0);
        let udp_len = ((buf[38] as u16) << 8) | buf[39] as u16;
        assert!(udp_len as usize == OUTER_LEN + 42);
        // VXLAN header: VNI present, correct VNI.
        assert!(buf[42] == VXLAN_FLAGS);
        assert!(vni_of(&buf[..new_len]) == 0x123456);
        // The inner frame is verbatim after the outer headers.
        let mut i = 0;
        while i < 42 {
            assert!(buf[ENCAP_SHIFT + i] == inner[i]);
            i += 1;
        }
    }

    #[kani::proof]
    #[kani::unwind(56)]
    fn verify_encapsulate_needs_room() {
        let inner = make_inner();
        let mut buf = [0u8; 42 + ENCAP_SHIFT - 1];
        buf[..42].copy_from_slice(&inner);
        assert!(encapsulate(&mut buf, 42, 1, &ENDPOINT, &OUR_MAC, &OUR_IP).is_none());
    }

    /// Encapsulation followed by decapsulation is the identity on the
    /// inner frame.
    #[kani::proof]
    #[kani::unwind(56)]
    fn verify_encap_decap_roundtrip() {
        let inner = make_inner();
        let mut buf = [0u8; 128];
        buf[..42].copy_from_slice(&inner);

        let enc_len = encapsulate(&mut buf, 42, 7, &ENDPOINT, &OUR_MAC, &OUR_IP).unwrap();
        assert!(is_vxlan(&buf[..enc_len]));
        assert!(vni_of(&buf[..enc_len]) == 7);
        let dec_len = decapsulate(&mut buf, enc_len).unwrap();
        assert!(dec_len == 42);
        let mut i = 0;
        while i < 42 {
            assert!(buf[i] == inner[i]);
            i += 1;
        }
    }

    #[kani::proof]
    #[kani::unwind(16)]
    fn verify_is_vxlan_rejects_other_traffic() {
        let inner = make_inner();
        // A plain IPv4 frame is not VXLAN.
        assert!(!is_vxlan(&inner));
        // A UDP frame to another port is not VXLAN.
        let mut udp = [0u8; 64];
        udp[12] = 0x08;
        udp[13] = 0x00;
        udp[14] = 0x45;
        udp[23] = 17;
        udp[36] = 0x12;
        udp[37] = 0xB3; // 4787
        assert!(!is_vxlan(&udp));
    }

    #[kani::proof]
    #[kani::unwind(56)]
    fn verify_decapsulate_rejects_fragment() {
        let inner = make_inner();
        let mut buf = [0u8; 128];
        buf[..42].copy_from_slice(&inner);
        let enc_len = encapsulate(&mut buf, 42, 7, &ENDPOINT, &OUR_MAC, &OUR_IP).unwrap();
        buf[20] = 0x20; // more-fragments on the outer header
        assert!(decapsulate(&mut buf, enc_len).is_none());
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_table_match_and_delete() {
        let mut table = VxlanTable::new();
        assert!(table.add_rule(VxlanRule {
            vlan: 10,
            vni: 100,
            endpoint: ENDPOINT,
        }));
        assert!(table.add_rule(VxlanRule {
            vlan: 0,
            vni: 200,
            endpoint: [203, 0, 113, 8],
        }));
        assert!(table.rule_count() == 2);

        let hit = table.match_rule(10).unwrap();
        assert!(hit.vni == 100 && hit.endpoint == ENDPOINT);
        // The untagged domain is its own rule.
        let hit0 = table.match_rule(0).unwrap();
        assert!(hit0.vni == 200);
        assert!(table.match_rule(11).is_none());

        assert!(table.remove_rule(10, 100));
        assert!(table.match_rule(10).is_none());
        assert!(table.rule_count() == 1);
        assert!(!table.remove_rule(10, 100));
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_table_rejects_bad_rules() {
        let mut table = VxlanTable::new();
        // VNI above 24 bits.
        assert!(!table.add_rule(VxlanRule {
            vlan: 10,
            vni: 0x100_0000,
            endpoint: ENDPOINT,
        }));
        // Reserved VLAN ids.
        assert!(!table.add_rule(VxlanRule {
            vlan: 4095,
            vni: 1,
            endpoint: ENDPOINT,
        }));
        assert!(!table.add_rule(VxlanRule {
            vlan: 0x0FFF,
            vni: 1,
            endpoint: ENDPOINT,
        }));
        assert!(table.rule_count() == 0);
        // vlan 0 (untagged domain) and a valid VNI are accepted.
        assert!(table.add_rule(VxlanRule {
            vlan: 0,
            vni: 1,
            endpoint: ENDPOINT,
        }));
        assert!(table.rule_count() == 1);
    }
}
