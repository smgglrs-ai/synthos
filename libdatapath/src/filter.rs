//! Packet filters — ethertype, IPv4 protocol, and destination IP rules.
//!
//! Purified from the original slot-registry design: rules are explicit
//! state in a `Filter` struct, checked with AND semantics (a packet
//! passes only if every rule passes).

use crate::ipv4;
use crate::Verdict;

const MAX_RULES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterRule {
    /// Exact ethertype match (e.g. 0x0800 for IPv4).
    Ethertype(u16),
    /// IPv4 frames whose protocol field matches (e.g. 6 for TCP).
    Ipv4Protocol(u8),
    /// IPv4 frames whose destination address matches.
    IpDst([u8; 4]),
}

pub struct Filter {
    rules: [Option<FilterRule>; MAX_RULES],
}

impl Filter {
    pub const fn new() -> Self {
        Filter {
            rules: [None; MAX_RULES],
        }
    }

    /// Add a rule. Fails when the filter is full.
    pub fn add(&mut self, rule: FilterRule) -> bool {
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

    /// Check a packet against all rules. The packet is never modified.
    pub fn check(&self, pkt: &mut [u8]) -> Verdict {
        let mut i = 0;
        while i < MAX_RULES {
            if let Some(rule) = self.rules[i] {
                if !rule_matches(rule, pkt) {
                    return Verdict::Drop;
                }
            }
            i += 1;
        }
        Verdict::Pass
    }
}

impl Default for Filter {
    fn default() -> Self {
        Self::new()
    }
}

/// Check a single rule against a packet. Short or malformed frames
/// match nothing (fail-closed).
pub fn rule_matches(rule: FilterRule, pkt: &[u8]) -> bool {
    match rule {
        FilterRule::Ethertype(expected) => ipv4::ethertype(pkt) == Some(expected),
        FilterRule::Ipv4Protocol(expected) => match ipv4::parse(pkt) {
            Some(info) => info.protocol == expected,
            None => false,
        },
        FilterRule::IpDst(expected) => match ipv4::parse(pkt) {
            Some(info) => info.dst_ip == expected,
            None => false,
        },
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_empty_filter_passes() {
        let mut pkt = [0u8; 64];
        let filter = Filter::new();
        assert!(filter.check(&mut pkt) == Verdict::Pass);
    }

    #[kani::proof]
    fn verify_ethertype_match() {
        let mut pkt = [0u8; 14];
        pkt[12] = 0x08;
        pkt[13] = 0x00;
        assert!(rule_matches(FilterRule::Ethertype(0x0800), &pkt));
        assert!(!rule_matches(FilterRule::Ethertype(0x86DD), &pkt));
    }

    #[kani::proof]
    fn verify_ethertype_short_packet_fails_closed() {
        let len: usize = kani::any();
        kani::assume(len < 14);
        let buf = [0u8; 14];
        assert!(!rule_matches(FilterRule::Ethertype(0x0800), &buf[..len]));
    }

    #[kani::proof]
    fn verify_ethertype_no_mutation() {
        let mut pkt = [0u8; 14];
        let b12: u8 = kani::any();
        let b13: u8 = kani::any();
        pkt[12] = b12;
        pkt[13] = b13;
        let mut filter = Filter::new();
        assert!(filter.add(FilterRule::Ethertype(0x0800)));
        let snapshot = pkt;
        let _ = filter.check(&mut pkt);
        assert!(pkt == snapshot);
    }

    fn make_ipv4_frame(protocol: u8, dst: [u8; 4]) -> [u8; 38] {
        let mut pkt = [0u8; 38];
        pkt[12] = 0x08;
        pkt[13] = 0x00;
        pkt[14] = 0x45;
        pkt[23] = protocol;
        pkt[30] = dst[0];
        pkt[31] = dst[1];
        pkt[32] = dst[2];
        pkt[33] = dst[3];
        pkt
    }

    #[kani::proof]
    fn verify_protocol_match() {
        let pkt = make_ipv4_frame(6, [10, 0, 0, 2]);
        assert!(rule_matches(FilterRule::Ipv4Protocol(6), &pkt));
        assert!(!rule_matches(FilterRule::Ipv4Protocol(17), &pkt));
    }

    #[kani::proof]
    fn verify_protocol_short_packet_fails_closed() {
        let buf = [0u8; 20];
        assert!(!rule_matches(FilterRule::Ipv4Protocol(6), &buf));
    }

    #[kani::proof]
    fn verify_ip_dst_match() {
        let pkt = make_ipv4_frame(6, [10, 0, 0, 2]);
        assert!(rule_matches(FilterRule::IpDst([10, 0, 0, 2]), &pkt));
        assert!(!rule_matches(FilterRule::IpDst([10, 0, 0, 3]), &pkt));
    }

    #[kani::proof]
    fn verify_and_semantics() {
        // Both rules must pass
        let mut pkt = make_ipv4_frame(6, [10, 0, 0, 2]);
        let mut filter = Filter::new();
        assert!(filter.add(FilterRule::Ipv4Protocol(6)));
        assert!(filter.add(FilterRule::IpDst([10, 0, 0, 2])));
        assert!(filter.check(&mut pkt) == Verdict::Pass);
        // Violating either rule drops
        pkt[23] = 17;
        assert!(filter.check(&mut pkt) == Verdict::Drop);
        pkt[23] = 6;
        pkt[33] = 3;
        assert!(filter.check(&mut pkt) == Verdict::Drop);
    }

    #[kani::proof]
    #[kani::unwind(10)]
    fn verify_capacity() {
        let mut filter = Filter::new();
        let mut i = 0;
        while i < MAX_RULES {
            assert!(filter.add(FilterRule::Ethertype(0x0800)));
            i += 1;
        }
        assert!(!filter.add(FilterRule::Ethertype(0x0806)));
        assert!(filter.rule_count() == MAX_RULES);
    }
}
