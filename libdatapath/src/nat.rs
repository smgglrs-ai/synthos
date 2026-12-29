//! Network address translation — static 1:1 IP mapping and NAPT.
//!
//! Two mechanisms share this module:
//!
//! - **Static NAT**: a fixed `old_ip -> new_ip` rewrite applied to every
//!   matching frame. IP-only, so it is safe for fragments.
//! - **NAPT**: source translation to a shared external address with a
//!   conntrack-allocated port. Outbound flows are translated once and
//!   recorded in the flow table; return traffic is matched by the
//!   translated 5-tuple and restored. Both checksums are maintained
//!   incrementally (RFC 1624), so translation is O(1) regardless of
//!   payload size.
//!
//! Everything here is explicit state owned by the router: no slot
//! registries, no globals. NAPT translates TCP/UDP ports and ICMP echo
//! identifiers; ICMP error payloads are IP-only translated (they embed
//! another packet, so their identifiers are not rewritten).

use crate::conntrack::FlowTable;
use crate::fib::prefix_matches;
use crate::ipv4;
use crate::Verdict;

const PROTO_TCP: u8 = 6;
const PROTO_UDP: u8 = 17;
/// ICMP protocol number, used by the echo-identifier translation path.
pub const PROTO_ICMP: u8 = 1;

/// First port of the NAPT ephemeral range. The range is deliberately
/// the IANA dynamic range, so it never collides with service ports.
pub const EPHEMERAL_BASE: u16 = 32768;
/// Number of allocatable ephemeral ports (32768..=60998).
///
/// Kani uses a tiny range so the allocator search is exhaustively
/// checkable; the production range is 28231 ports.
#[cfg(not(kani))]
pub const EPHEMERAL_PORTS: u16 = 28231;
#[cfg(kani)]
pub const EPHEMERAL_PORTS: u16 = 4;

#[cfg(not(kani))]
const MAX_RULES: usize = 8;
#[cfg(kani)]
const MAX_RULES: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NatDirection {
    Src,
    Dst,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NatRule {
    pub old_ip: [u8; 4],
    pub new_ip: [u8; 4],
    pub direction: NatDirection,
}

pub struct NatTable {
    rules: [Option<NatRule>; MAX_RULES],
}

impl NatTable {
    pub const fn new() -> Self {
        NatTable {
            rules: [None; MAX_RULES],
        }
    }

    /// Add a translation rule. Fails when the table is full.
    pub fn add_rule(&mut self, rule: NatRule) -> bool {
        let mut i = 0;
        while i < MAX_RULES {
            if self.rules[i].is_none() {
                self.rules[i] = Some(rule);
                return true;
            }
            i += 1;
        }
        false
    }

    pub fn rule_count(&self) -> usize {
        let mut n = 0;
        let mut i = 0;
        while i < MAX_RULES {
            if self.rules[i].is_some() {
                n += 1;
            }
            i += 1;
        }
        n
    }

    /// Remove the first rule with exactly this mapping. Returns false
    /// when no such rule is present.
    pub fn remove_rule(&mut self, rule: &NatRule) -> bool {
        let mut i = 0;
        while i < MAX_RULES {
            match self.rules[i] {
                Some(existing)
                    if existing.old_ip == rule.old_ip
                        && existing.new_ip == rule.new_ip
                        && existing.direction == rule.direction =>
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

    /// Apply every matching rule in order (pipeline semantics), fixing
    /// the IPv4 header checksum after each rewrite. Non-IPv4 frames and
    /// frames too short for an IPv4 header pass through untouched.
    pub fn apply(&self, pkt: &mut [u8]) -> Verdict {
        let mut modified = false;
        let mut i = 0;
        while i < MAX_RULES {
            if let Some(rule) = self.rules[i] {
                if apply_rule(rule, pkt) {
                    modified = true;
                }
            }
            i += 1;
        }
        if modified {
            Verdict::Modified(pkt.len() as u16)
        } else {
            Verdict::Pass
        }
    }
}

impl Default for NatTable {
    fn default() -> Self {
        Self::new()
    }
}

/// Apply a single rule in place. Returns true if the packet matched
/// and was rewritten (including checksum refresh).
pub fn apply_rule(rule: NatRule, pkt: &mut [u8]) -> bool {
    let info = match ipv4::parse(pkt) {
        Some(i) => i,
        None => return false,
    };
    let end = ipv4::ETH_HDR_LEN + info.header_len;
    if pkt.len() < end {
        return false;
    }

    let offset = match rule.direction {
        NatDirection::Src => 26,
        NatDirection::Dst => 30,
    };

    if pkt[offset] != rule.old_ip[0]
        || pkt[offset + 1] != rule.old_ip[1]
        || pkt[offset + 2] != rule.old_ip[2]
        || pkt[offset + 3] != rule.old_ip[3]
    {
        return false;
    }

    pkt[offset] = rule.new_ip[0];
    pkt[offset + 1] = rule.new_ip[1];
    pkt[offset + 2] = rule.new_ip[2];
    pkt[offset + 3] = rule.new_ip[3];

    // Zero checksum field, then recompute over the whole header
    pkt[24] = 0;
    pkt[25] = 0;
    let cksum = ipv4::checksum(&pkt[ipv4::ETH_HDR_LEN..end]);
    pkt[24] = (cksum >> 8) as u8;
    pkt[25] = (cksum & 0xFF) as u8;
    true
}

// ----------------------------- NAPT -----------------------------

#[cfg(not(kani))]
const MAX_NAPT_RULES: usize = 8;
#[cfg(kani)]
const MAX_NAPT_RULES: usize = 2;

/// A NAPT rule: translate sources inside `internal_net/prefix_len` to
/// `external_ip` with a port allocated from the ephemeral range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NaptRule {
    pub internal_net: [u8; 4],
    pub prefix_len: u8,
    pub external_ip: [u8; 4],
}

/// NAPT configuration and the rotating port allocator.
///
/// Rules are matched first-fit, in insertion order. The allocator is a
/// monotone cursor over the ephemeral range with wrap-around: the
/// common case is O(1), and an exhausted range makes the flow fail to
/// establish rather than collide.
pub struct NaptTable {
    rules: [Option<NaptRule>; MAX_NAPT_RULES],
    next_port: u16,
}

impl NaptTable {
    pub const fn new() -> Self {
        NaptTable {
            rules: [None; MAX_NAPT_RULES],
            next_port: 0,
        }
    }

    /// Add a rule. Fails when the table is full.
    pub fn add_rule(&mut self, rule: NaptRule) -> bool {
        let mut i = 0;
        while i < MAX_NAPT_RULES {
            if self.rules[i].is_none() {
                self.rules[i] = Some(rule);
                return true;
            }
            i += 1;
        }
        false
    }

    pub fn rule_count(&self) -> usize {
        let mut n = 0;
        let mut i = 0;
        while i < MAX_NAPT_RULES {
            if self.rules[i].is_some() {
                n += 1;
            }
            i += 1;
        }
        n
    }

    /// Remove the first rule with exactly this prefix and external
    /// address. Existing translated flows are left in the conntrack
    /// table (they expire normally); the rule only governs new flows.
    pub fn remove_rule(&mut self, rule: &NaptRule) -> bool {
        let mut i = 0;
        while i < MAX_NAPT_RULES {
            match self.rules[i] {
                Some(existing)
                    if existing.internal_net == rule.internal_net
                        && existing.prefix_len == rule.prefix_len
                        && existing.external_ip == rule.external_ip =>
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

    /// First rule whose internal prefix contains `src_ip`.
    pub fn match_outbound(&self, src_ip: &[u8; 4]) -> Option<NaptRule> {
        let mut i = 0;
        while i < MAX_NAPT_RULES {
            if let Some(rule) = self.rules[i] {
                if prefix_matches(&rule.internal_net, src_ip, rule.prefix_len) {
                    return Some(rule);
                }
            }
            i += 1;
        }
        None
    }

    /// Allocate an unused `(external_ip, port)` pair.
    ///
    /// The same range and reservation table serve ICMP echo identifiers:
    /// an ICMP identifier is a 16-bit demultiplexing key with the same
    /// uniqueness requirements as a port. Ports/identifiers already
    /// reserved by a live flow are skipped; when the range is exhausted
    /// this returns None and the flow is not translated.
    pub fn allocate_port(&mut self, flows: &FlowTable, external_ip: [u8; 4]) -> Option<u16> {
        let mut i: u16 = 0;
        while i < EPHEMERAL_PORTS {
            let offset = ((self.next_port as u32 + i as u32) % EPHEMERAL_PORTS as u32) as u16;
            let port = EPHEMERAL_BASE + offset;
            if !flows.translated_port_in_use(external_ip, port) {
                self.next_port = (offset + 1) % EPHEMERAL_PORTS;
                return Some(port);
            }
            i += 1;
        }
        None
    }
}

impl Default for NaptTable {
    fn default() -> Self {
        Self::new()
    }
}

/// Which endpoint a NAPT translation rewrites.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NaptDirection {
    /// Outbound: replace the source address and source port.
    Outbound,
    /// Inbound: replace the destination address and destination port.
    Inbound,
}

/// Rewrite one endpoint of a TCP/UDP frame and both checksums.
///
/// Returns false for non-TCP/UDP, fragments, truncated headers, and
/// frames whose total length disagrees with the buffer. On success the
/// IPv4 header and L4 checksums are consistent with the new fields.
pub fn translate(pkt: &mut [u8], direction: NaptDirection, new_ip: [u8; 4], new_port: u16) -> bool {
    let (l4, l4_len, protocol) = match l4_segment(pkt) {
        Some(v) => v,
        None => return false,
    };
    if protocol != PROTO_TCP && protocol != PROTO_UDP {
        return false;
    }
    let min_header = if protocol == PROTO_TCP { 20 } else { 8 };
    if l4_len < min_header {
        return false;
    }

    let (ip_off, port_off) = match direction {
        NaptDirection::Outbound => (26usize, l4),
        NaptDirection::Inbound => (30usize, l4 + 2),
    };
    let csum_off = if protocol == PROTO_TCP {
        l4 + 16
    } else {
        l4 + 6
    };
    if csum_off + 2 > l4 + l4_len || pkt.len() < csum_off + 2 {
        return false;
    }

    let old_ip = [
        pkt[ip_off],
        pkt[ip_off + 1],
        pkt[ip_off + 2],
        pkt[ip_off + 3],
    ];
    let old_port = ((pkt[port_off] as u16) << 8) | pkt[port_off + 1] as u16;

    // Update the L4 checksum before rewriting the fields it covers.
    // A zero UDP checksum means "not computed" and must stay zero.
    let csum = ((pkt[csum_off] as u16) << 8) | pkt[csum_off + 1] as u16;
    if !(protocol == PROTO_UDP && csum == 0) {
        let mut updated = update_checksum(csum, word(&old_ip, 0), word(&new_ip, 0));
        updated = update_checksum(updated, word(&old_ip, 1), word(&new_ip, 1));
        updated = update_checksum(updated, old_port, new_port);
        // A computed zero is transmitted as all-ones (RFC 768/793).
        if updated == 0 {
            updated = 0xFFFF;
        }
        pkt[csum_off] = (updated >> 8) as u8;
        pkt[csum_off + 1] = updated as u8;
    }

    // Rewrite the translated endpoint (byte-wise for CBMC tractability).
    pkt[ip_off] = new_ip[0];
    pkt[ip_off + 1] = new_ip[1];
    pkt[ip_off + 2] = new_ip[2];
    pkt[ip_off + 3] = new_ip[3];
    pkt[port_off] = (new_port >> 8) as u8;
    pkt[port_off + 1] = new_port as u8;

    ipv4::refresh_header_checksum(pkt)
}

/// Rewrite the IP address and echo identifier of an ICMP echo frame.
///
/// The ICMP checksum covers only the ICMP message, so only the
/// identifier changes in it; the IPv4 header checksum is refreshed
/// separately. Returns false for non-ICMP, non-echo, fragmented,
/// truncated, or inconsistent frames, leaving the buffer untouched.
pub fn translate_icmp(
    pkt: &mut [u8],
    direction: NaptDirection,
    new_ip: [u8; 4],
    new_id: u16,
) -> bool {
    let (l4, l4_len, protocol) = match l4_segment(pkt) {
        Some(v) => v,
        None => return false,
    };
    if protocol != PROTO_ICMP || l4_len < 8 {
        return false;
    }
    let icmp_type = pkt[l4];
    let code = pkt[l4 + 1];
    if code != 0 || (icmp_type != 8 && icmp_type != 0) {
        return false;
    }

    let ip_off = match direction {
        NaptDirection::Outbound => 26usize,
        NaptDirection::Inbound => 30usize,
    };
    let id_off = l4 + 4;
    let csum_off = l4 + 2;
    if pkt.len() < csum_off + 2 {
        return false;
    }

    let old_id = ((pkt[id_off] as u16) << 8) | pkt[id_off + 1] as u16;
    let csum = ((pkt[csum_off] as u16) << 8) | pkt[csum_off + 1] as u16;

    let mut updated = update_checksum(csum, old_id, new_id);
    // A computed zero is transmitted as all-ones (RFC 792).
    if updated == 0 {
        updated = 0xFFFF;
    }
    pkt[csum_off] = (updated >> 8) as u8;
    pkt[csum_off + 1] = updated as u8;

    pkt[ip_off] = new_ip[0];
    pkt[ip_off + 1] = new_ip[1];
    pkt[ip_off + 2] = new_ip[2];
    pkt[ip_off + 3] = new_ip[3];
    pkt[id_off] = (new_id >> 8) as u8;
    pkt[id_off + 1] = new_id as u8;

    ipv4::refresh_header_checksum(pkt)
}

/// L4 offset, length, and protocol of a non-fragmented IPv4 frame.
///
/// The length comes from the IPv4 total-length field, not the buffer
/// length, so trailing Ethernet padding is excluded from checksums.
fn l4_segment(pkt: &[u8]) -> Option<(usize, usize, u8)> {
    let info = ipv4::parse(pkt)?;
    if ipv4::is_fragment(pkt) {
        return None;
    }
    let total_len = ((pkt[16] as usize) << 8) | pkt[17] as usize;
    if total_len < info.header_len {
        return None;
    }
    let l4_len = total_len - info.header_len;
    let l4 = ipv4::ETH_HDR_LEN + info.header_len;
    if l4_len < 4 || pkt.len() < l4 + l4_len {
        return None;
    }
    Some((l4, l4_len, info.protocol))
}

fn word(ip: &[u8; 4], i: usize) -> u16 {
    ((ip[i * 2] as u16) << 8) | ip[i * 2 + 1] as u16
}

fn fold16(mut sum: u32) -> u16 {
    let mut i = 0;
    while i < 8 {
        sum = (sum & 0xFFFF) + (sum >> 16);
        i += 1;
    }
    sum as u16
}

/// RFC 1624 incremental checksum update: replace `old` with `new` in a
/// one's-complement sum without re-reading the segment.
pub fn update_checksum(csum: u16, old: u16, new: u16) -> u16 {
    !fold16(((!csum) as u32) + ((!old) as u32) + (new as u32))
}

#[cfg(kani)]
mod verification {
    use super::*;

    fn make_ipv4_frame(src: [u8; 4], dst: [u8; 4]) -> [u8; 34] {
        let mut frame = [0u8; 34];
        frame[12] = 0x08;
        frame[13] = 0x00;
        frame[14] = 0x45;
        frame[16] = 0x00;
        frame[17] = 20;
        frame[22] = 64;
        frame[23] = 6;
        frame[26] = src[0];
        frame[27] = src[1];
        frame[28] = src[2];
        frame[29] = src[3];
        frame[30] = dst[0];
        frame[31] = dst[1];
        frame[32] = dst[2];
        frame[33] = dst[3];
        let cksum = ipv4::checksum(&frame[14..34]);
        frame[24] = (cksum >> 8) as u8;
        frame[25] = (cksum & 0xFF) as u8;
        frame
    }

    #[kani::proof]
    fn verify_nat_non_ipv4_passes() {
        let mut frame = [0u8; 34];
        frame[12] = 0x08;
        frame[13] = 0x06; // ARP
        let saved = frame;
        let table = NatTable::new();
        let result = table.apply(&mut frame);
        assert!(result == Verdict::Pass);
        assert!(frame == saved);
    }

    #[kani::proof]
    fn verify_nat_short_packet_passes() {
        let mut frame = [0u8; 20];
        frame[12] = 0x08;
        frame[13] = 0x00;
        let saved = frame;
        let table = NatTable::new();
        let result = table.apply(&mut frame);
        assert!(result == Verdict::Pass);
        assert!(frame == saved);
    }

    #[kani::proof]
    fn verify_nat_src_replaces_ip() {
        let old_ip = [10, 0, 0, 1];
        let new_ip = [192, 168, 1, 1];
        let mut frame = make_ipv4_frame(old_ip, [10, 0, 0, 2]);
        let mut table = NatTable::new();
        assert!(table.add_rule(NatRule {
            old_ip,
            new_ip,
            direction: NatDirection::Src,
        }));
        let result = table.apply(&mut frame);
        assert!(matches!(result, Verdict::Modified(_)));
        assert!(frame[26] == new_ip[0]);
        assert!(frame[27] == new_ip[1]);
        assert!(frame[28] == new_ip[2]);
        assert!(frame[29] == new_ip[3]);
    }

    #[kani::proof]
    fn verify_nat_dst_replaces_ip() {
        let old_ip = [10, 0, 0, 2];
        let new_ip = [192, 168, 1, 2];
        let mut frame = make_ipv4_frame([10, 0, 0, 1], old_ip);
        let mut table = NatTable::new();
        assert!(table.add_rule(NatRule {
            old_ip,
            new_ip,
            direction: NatDirection::Dst,
        }));
        assert!(matches!(table.apply(&mut frame), Verdict::Modified(_)));
        assert!(frame[30] == new_ip[0]);
        assert!(frame[31] == new_ip[1]);
        assert!(frame[32] == new_ip[2]);
        assert!(frame[33] == new_ip[3]);
    }

    #[kani::proof]
    fn verify_nat_checksum_valid() {
        let mut frame = make_ipv4_frame([10, 0, 0, 1], [10, 0, 0, 2]);
        let mut table = NatTable::new();
        assert!(table.add_rule(NatRule {
            old_ip: [10, 0, 0, 1],
            new_ip: [192, 168, 1, 1],
            direction: NatDirection::Src,
        }));
        let result = table.apply(&mut frame);
        if matches!(result, Verdict::Modified(_)) {
            assert!(ipv4::verify_checksum(&frame));
        }
    }

    #[kani::proof]
    fn verify_nat_no_match_passes() {
        let mut frame = make_ipv4_frame([10, 0, 0, 1], [10, 0, 0, 2]);
        let saved = frame;
        let mut table = NatTable::new();
        assert!(table.add_rule(NatRule {
            old_ip: [172, 16, 0, 1],
            new_ip: [192, 168, 1, 1],
            direction: NatDirection::Src,
        }));
        let result = table.apply(&mut frame);
        assert!(result == Verdict::Pass);
        assert!(frame == saved);
    }

    #[kani::proof]
    // Runaway-audit annotation (2026-12-23): the Ethernet-header
    // unchanged loop below iterates data[0..14] — 14 trips, above
    // the sweep's --default-unwind 10 (the 14..24 loop is exactly
    // 10, the 30..34 loop is 4). Under 0.67 the loop silently
    // truncated at 10, so bytes 10..13 were never compared —
    // vacuous. 14 iterations + 1 = 15.
    #[kani::unwind(15)]
    fn verify_nat_only_ip_and_checksum_changed() {
        let mut frame = make_ipv4_frame([10, 0, 0, 1], [10, 0, 0, 2]);
        let saved = frame;
        let mut table = NatTable::new();
        assert!(table.add_rule(NatRule {
            old_ip: [10, 0, 0, 1],
            new_ip: [192, 168, 1, 1],
            direction: NatDirection::Src,
        }));
        table.apply(&mut frame);
        // Ethernet header unchanged
        let mut i = 0;
        while i < 14 {
            assert!(frame[i] == saved[i]);
            i += 1;
        }
        // IP header bytes outside checksum (24..26) and src IP (26..30) unchanged
        i = 14;
        while i < 24 {
            assert!(frame[i] == saved[i]);
            i += 1;
        }
        // Dst IP unchanged
        i = 30;
        while i < 34 {
            assert!(frame[i] == saved[i]);
            i += 1;
        }
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_table_capacity() {
        let mut table = NatTable::new();
        let mut i = 0;
        while i < MAX_RULES {
            assert!(table.add_rule(NatRule {
                old_ip: [10, 0, 0, i as u8],
                new_ip: [192, 168, 0, i as u8],
                direction: NatDirection::Src,
            }));
            i += 1;
        }
        assert!(!table.add_rule(NatRule {
            old_ip: [10, 9, 9, 9],
            new_ip: [192, 168, 9, 9],
            direction: NatDirection::Src,
        }));
        assert!(table.rule_count() == MAX_RULES);
    }

    #[kani::proof]
    fn verify_nat_remove_rule_stops_translation() {
        let mut frame = make_ipv4_frame([10, 0, 0, 1], [10, 0, 0, 2]);
        let saved = frame;
        let mut table = NatTable::new();
        let rule = NatRule {
            old_ip: [10, 0, 0, 1],
            new_ip: [192, 168, 1, 1],
            direction: NatDirection::Src,
        };
        assert!(table.add_rule(rule));
        assert!(table.remove_rule(&rule));
        assert!(table.rule_count() == 0);
        assert!(table.apply(&mut frame) == Verdict::Pass);
        assert!(frame == saved);
    }

    #[kani::proof]
    fn verify_nat_remove_rule_requires_full_match() {
        let mut table = NatTable::new();
        let rule = NatRule {
            old_ip: [10, 0, 0, 1],
            new_ip: [192, 168, 1, 1],
            direction: NatDirection::Src,
        };
        assert!(table.add_rule(rule));

        // Wrong direction, new IP, or old IP must not delete the rule.
        let mut wrong = rule;
        wrong.direction = NatDirection::Dst;
        assert!(!table.remove_rule(&wrong));
        wrong = rule;
        wrong.new_ip = [192, 168, 1, 2];
        assert!(!table.remove_rule(&wrong));
        wrong = rule;
        wrong.old_ip = [10, 0, 0, 2];
        assert!(!table.remove_rule(&wrong));
        assert!(table.rule_count() == 1);
    }

    // ------------------------- NAPT harnesses -------------------------

    use crate::conntrack::{reverse_flow_key, FlowKey};

    const INT_IP: [u8; 4] = [192, 168, 99, 10];
    const EXT_IP: [u8; 4] = [203, 0, 113, 5];
    const REMOTE_IP: [u8; 4] = [8, 8, 8, 8];

    /// TCP frame (20-byte header, no payload) with valid IP and TCP
    /// checksums.
    fn make_tcp_frame(src: [u8; 4], dst: [u8; 4], sport: u16, dport: u16) -> [u8; 54] {
        let mut frame = [0u8; 54];
        frame[12] = 0x08;
        frame[13] = 0x00;
        frame[14] = 0x45;
        frame[16] = 0x00;
        frame[17] = 40; // total length (20 IP + 20 TCP)
        frame[22] = 64;
        frame[23] = PROTO_TCP;
        frame[26] = src[0];
        frame[27] = src[1];
        frame[28] = src[2];
        frame[29] = src[3];
        frame[30] = dst[0];
        frame[31] = dst[1];
        frame[32] = dst[2];
        frame[33] = dst[3];
        frame[34] = (sport >> 8) as u8;
        frame[35] = sport as u8;
        frame[36] = (dport >> 8) as u8;
        frame[37] = dport as u8;
        frame[46] = 0x50; // data offset = 5 words
        frame[47] = 0x02; // SYN
        let c = ipv4::checksum(&frame[14..34]);
        frame[24] = (c >> 8) as u8;
        frame[25] = c as u8;
        let t = tcp_checksum(&frame);
        frame[50] = (t >> 8) as u8;
        frame[51] = t as u8;
        frame
    }

    /// UDP frame (8-byte header, no payload).
    fn make_udp_frame(src: [u8; 4], dst: [u8; 4], sport: u16, dport: u16) -> [u8; 42] {
        let mut frame = [0u8; 42];
        frame[12] = 0x08;
        frame[13] = 0x00;
        frame[14] = 0x45;
        frame[16] = 0x00;
        frame[17] = 28; // total length (20 IP + 8 UDP)
        frame[22] = 64;
        frame[23] = PROTO_UDP;
        frame[26] = src[0];
        frame[27] = src[1];
        frame[28] = src[2];
        frame[29] = src[3];
        frame[30] = dst[0];
        frame[31] = dst[1];
        frame[32] = dst[2];
        frame[33] = dst[3];
        frame[34] = (sport >> 8) as u8;
        frame[35] = sport as u8;
        frame[36] = (dport >> 8) as u8;
        frame[37] = dport as u8;
        frame[39] = 8; // UDP length
        let c = ipv4::checksum(&frame[14..34]);
        frame[24] = (c >> 8) as u8;
        frame[25] = c as u8;
        let u = udp_checksum(&frame);
        frame[40] = (u >> 8) as u8;
        frame[41] = u as u8;
        frame
    }

    /// Check the TCP checksum with a pseudo-header over the 20-byte
    /// TCP header (this harness frame carries no payload).
    fn tcp_checksum(frame: &[u8]) -> u16 {
        let mut buf = [0u8; 12 + 20];
        let mut i = 0;
        while i < 4 {
            buf[i] = frame[26 + i];
            buf[4 + i] = frame[30 + i];
            i += 1;
        }
        buf[8] = 0;
        buf[9] = PROTO_TCP;
        buf[10] = 0;
        buf[11] = 20;
        i = 0;
        while i < 20 {
            buf[12 + i] = frame[34 + i];
            i += 1;
        }
        // Zero the checksum field while computing it.
        buf[12 + 16] = 0;
        buf[12 + 17] = 0;
        ipv4::checksum(&buf)
    }

    fn tcp_checksum_valid(frame: &[u8]) -> bool {
        let want = tcp_checksum(frame);
        let have = ((frame[50] as u16) << 8) | frame[51] as u16;
        want == have
    }

    fn udp_checksum(frame: &[u8]) -> u16 {
        let mut buf = [0u8; 12 + 8];
        let mut i = 0;
        while i < 4 {
            buf[i] = frame[26 + i];
            buf[4 + i] = frame[30 + i];
            i += 1;
        }
        buf[8] = 0;
        buf[9] = PROTO_UDP;
        buf[10] = 0;
        buf[11] = 8;
        i = 0;
        while i < 8 {
            buf[12 + i] = frame[34 + i];
            i += 1;
        }
        buf[12 + 6] = 0;
        buf[12 + 7] = 0;
        ipv4::checksum(&buf)
    }

    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_napt_outbound_translates() {
        let mut frame = make_tcp_frame(INT_IP, REMOTE_IP, 40000, 80);
        assert!(tcp_checksum_valid(&frame));
        assert!(translate(
            &mut frame,
            NaptDirection::Outbound,
            EXT_IP,
            49152
        ));
        assert!(frame[26..30] == EXT_IP);
        // 49152 = 0xC000
        assert!(frame[34] == 0xC0 && frame[35] == 0x00);
        // Destination port unchanged
        assert!(frame[36] == 0x00 && frame[37] == 80);
        assert!(ipv4::verify_checksum(&frame));
        assert!(tcp_checksum_valid(&frame));
    }

    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_napt_inbound_restores() {
        // Reply from the remote host to the translated tuple.
        let mut frame = make_tcp_frame(REMOTE_IP, EXT_IP, 80, 49152);
        assert!(tcp_checksum_valid(&frame));
        assert!(translate(&mut frame, NaptDirection::Inbound, INT_IP, 40000));
        assert!(frame[30..34] == INT_IP);
        // 40000 = 0x9C40
        assert!(frame[36] == 0x9C && frame[37] == 0x40);
        assert!(ipv4::verify_checksum(&frame));
        assert!(tcp_checksum_valid(&frame));
    }

    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_napt_udp_translates() {
        let mut frame = make_udp_frame(INT_IP, REMOTE_IP, 40000, 53);
        let before = udp_checksum(&frame);
        assert!(before == ((frame[40] as u16) << 8 | frame[41] as u16));
        assert!(translate(
            &mut frame,
            NaptDirection::Outbound,
            EXT_IP,
            49152
        ));
        assert!(frame[26..30] == EXT_IP);
        assert!(frame[34] == 0xC0 && frame[35] == 0x00);
        assert!(ipv4::verify_checksum(&frame));
        let after = udp_checksum(&frame);
        assert!(after == ((frame[40] as u16) << 8 | frame[41] as u16));
    }

    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_napt_udp_zero_checksum_preserved() {
        let mut frame = make_udp_frame(INT_IP, REMOTE_IP, 40000, 53);
        frame[40] = 0;
        frame[41] = 0;
        assert!(translate(
            &mut frame,
            NaptDirection::Outbound,
            EXT_IP,
            49152
        ));
        // "No checksum" stays "no checksum".
        assert!(frame[40] == 0 && frame[41] == 0);
        assert!(ipv4::verify_checksum(&frame));
    }

    /// ICMP echo frame: 20-byte IP header plus an 8-byte echo header.
    fn make_icmp_echo_frame(
        src: [u8; 4],
        dst: [u8; 4],
        icmp_type: u8,
        id: u16,
        seq: u16,
    ) -> [u8; 42] {
        let mut frame = [0u8; 42];
        frame[12] = 0x08;
        frame[13] = 0x00;
        frame[14] = 0x45;
        frame[16] = 0x00;
        frame[17] = 28; // total length (20 IP + 8 ICMP)
        frame[22] = 64;
        frame[23] = PROTO_ICMP;
        frame[26..30].copy_from_slice(&src);
        frame[30..34].copy_from_slice(&dst);
        frame[34] = icmp_type;
        frame[35] = 0; // code
        frame[38] = (id >> 8) as u8;
        frame[39] = id as u8;
        frame[40] = (seq >> 8) as u8;
        frame[41] = seq as u8;
        let c = ipv4::checksum(&frame[14..34]);
        frame[24] = (c >> 8) as u8;
        frame[25] = c as u8;
        let i = icmp_checksum(&frame);
        frame[36] = (i >> 8) as u8;
        frame[37] = i as u8;
        frame
    }

    fn icmp_checksum(frame: &[u8]) -> u16 {
        let mut buf = [0u8; 8];
        let mut i = 0;
        while i < 8 {
            buf[i] = frame[34 + i];
            i += 1;
        }
        buf[2] = 0;
        buf[3] = 0;
        ipv4::checksum(&buf)
    }

    fn icmp_checksum_valid(frame: &[u8]) -> bool {
        let have = ((frame[36] as u16) << 8) | frame[37] as u16;
        icmp_checksum(frame) == have
    }

    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_napt_icmp_outbound_translates() {
        let mut frame = make_icmp_echo_frame(INT_IP, REMOTE_IP, 8, 0x1234, 7);
        assert!(icmp_checksum_valid(&frame));
        assert!(translate_icmp(
            &mut frame,
            NaptDirection::Outbound,
            EXT_IP,
            49152
        ));
        assert!(frame[26..30] == EXT_IP);
        // Identifier 49152 = 0xC000; type/code/sequence unchanged.
        assert!(frame[38] == 0xC0 && frame[39] == 0x00);
        assert!(frame[34] == 8 && frame[35] == 0);
        assert!(frame[40] == 0x00 && frame[41] == 7);
        assert!(ipv4::verify_checksum(&frame));
        assert!(icmp_checksum_valid(&frame));
    }

    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_napt_icmp_inbound_restores() {
        // Reply from the remote host to the translated identifier.
        let mut frame = make_icmp_echo_frame(REMOTE_IP, EXT_IP, 0, 49152, 7);
        assert!(icmp_checksum_valid(&frame));
        assert!(translate_icmp(
            &mut frame,
            NaptDirection::Inbound,
            INT_IP,
            0x1234
        ));
        assert!(frame[30..34] == INT_IP);
        assert!(frame[38] == 0x12 && frame[39] == 0x34);
        assert!(frame[34] == 0 && frame[35] == 0);
        assert!(ipv4::verify_checksum(&frame));
        assert!(icmp_checksum_valid(&frame));
    }

    #[kani::proof]
    fn verify_napt_icmp_rejects_non_echo() {
        let mut frame = make_icmp_echo_frame(INT_IP, REMOTE_IP, 8, 0x1234, 7);
        frame[34] = 3; // destination unreachable
        let saved = frame;
        assert!(!translate_icmp(
            &mut frame,
            NaptDirection::Outbound,
            EXT_IP,
            49152
        ));
        assert!(frame == saved);
    }

    #[kani::proof]
    fn verify_napt_skips_fragments() {
        let mut frame = make_tcp_frame(INT_IP, REMOTE_IP, 40000, 80);
        frame[20] = 0x20; // MF set
        let saved = frame;
        assert!(!translate(
            &mut frame,
            NaptDirection::Outbound,
            EXT_IP,
            49152
        ));
        assert!(frame == saved);
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_napt_rule_prefix_match() {
        let mut table = NaptTable::new();
        assert!(table.add_rule(NaptRule {
            internal_net: [192, 168, 99, 0],
            prefix_len: 24,
            external_ip: EXT_IP,
        }));
        assert!(table.match_outbound(&INT_IP).is_some());
        assert!(table.match_outbound(&[192, 168, 100, 10]).is_none());
        assert!(table.match_outbound(&[10, 0, 2, 15]).is_none());
    }

    #[kani::proof]
    #[kani::unwind(4)]
    fn verify_napt_rule_capacity() {
        let mut table = NaptTable::new();
        let mut i = 0;
        while i < MAX_NAPT_RULES {
            assert!(table.add_rule(NaptRule {
                internal_net: [192, 168, i as u8, 0],
                prefix_len: 24,
                external_ip: EXT_IP,
            }));
            i += 1;
        }
        assert!(!table.add_rule(NaptRule {
            internal_net: [10, 0, 0, 0],
            prefix_len: 8,
            external_ip: EXT_IP,
        }));
        assert!(table.rule_count() == MAX_NAPT_RULES);
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_napt_remove_rule_stops_matching() {
        let mut table = NaptTable::new();
        let rule = NaptRule {
            internal_net: [192, 168, 99, 0],
            prefix_len: 24,
            external_ip: EXT_IP,
        };
        assert!(table.add_rule(rule));
        assert!(table.match_outbound(&INT_IP).is_some());
        assert!(table.remove_rule(&rule));
        assert!(table.rule_count() == 0);
        assert!(table.match_outbound(&INT_IP).is_none());
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_napt_remove_rule_requires_full_match() {
        let mut table = NaptTable::new();
        let rule = NaptRule {
            internal_net: [192, 168, 99, 0],
            prefix_len: 24,
            external_ip: EXT_IP,
        };
        assert!(table.add_rule(rule));

        let mut wrong = rule;
        wrong.prefix_len = 16;
        assert!(!table.remove_rule(&wrong));
        wrong = rule;
        wrong.external_ip = [203, 0, 113, 6];
        assert!(!table.remove_rule(&wrong));
        wrong = rule;
        wrong.internal_net = [192, 168, 100, 0];
        assert!(!table.remove_rule(&wrong));
        assert!(table.rule_count() == 1);
    }

    fn flow(src_port: u16) -> FlowKey {
        FlowKey {
            src_ip: INT_IP,
            dst_ip: REMOTE_IP,
            src_port,
            dst_port: 80,
            protocol: PROTO_TCP,
        }
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_napt_ports_are_unique() {
        let mut table = NaptTable::new();
        let mut flows = FlowTable::new();
        let p1 = table.allocate_port(&flows, EXT_IP).unwrap();
        let idx = flows.insert(flow(1), reverse_flow_key(&flow(1))).unwrap();
        flows.set_nat(idx, EXT_IP, p1);
        let p2 = table.allocate_port(&flows, EXT_IP).unwrap();
        assert!(p1 != p2);
        assert!(p1 >= EPHEMERAL_BASE);
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn verify_napt_exhaustion() {
        let mut table = NaptTable::new();
        let mut flows = FlowTable::new();
        let mut i: u16 = 0;
        while i < EPHEMERAL_PORTS {
            let p = table.allocate_port(&flows, EXT_IP).unwrap();
            let key = flow(i);
            let idx = flows.insert(key, reverse_flow_key(&key)).unwrap();
            flows.set_nat(idx, EXT_IP, p);
            i += 1;
        }
        assert!(table.allocate_port(&flows, EXT_IP).is_none());
    }

    /// One's-complement has two zeros; normalize for comparison.
    fn norm(c: u16) -> u16 {
        if c == 0xFFFF {
            0
        } else {
            c
        }
    }

    #[kani::proof]
    fn verify_update_checksum_matches_full_recompute() {
        let mut data: [u8; 8] = kani::any();
        let old = ((data[2] as u16) << 8) | data[3] as u16;
        let new: u16 = kani::any();
        let incremental = update_checksum(ipv4::checksum(&data), old, new);
        data[2] = (new >> 8) as u8;
        data[3] = new as u8;
        assert!(norm(incremental) == norm(ipv4::checksum(&data)));
    }
}
