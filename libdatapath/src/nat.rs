//! Network address translation — 1:1 static IP mapping on the forwarding path.
//!
//! Purified from the original slot-registry design: the rule table is
//! explicit state owned by the router. MVP semantics are static 1:1
//! translation (grout's full NAPT with port translation and conntrack-
//! allocated ephemeral ports is a documented next phase — the conntrack
//! table already tracks flows alongside this table).

use crate::ipv4;
use crate::Verdict;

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
}
