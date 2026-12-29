//! IPv6 stateless 1:1 address translation (NAT66) — the counterpart
//! of the IPv4 `nat` module's static rules.
//!
//! A `Nat6Table` of address-pair rules rewrites the source or
//! destination IPv6 address of transit packets in place. IPv6 has no
//! header checksum, but the L4 checksums (TCP, UDP, ICMPv6) cover the
//! pseudo-header addresses, so every translation updates them
//! incrementally (RFC 1624) — O(1) per translated address, no
//! segment re-read.
//!
//! NAPT66 (port-based translation) is deliberately absent: it is
//! non-standard and RFC 5902 recommends against v6 translation
//! generally. Stateless 1:1 keeps the mapping invertible by
//! construction — the reverse rule is the same table entry read
//! backwards, which is how return traffic is restored.

use crate::ipv6::{parse, IPV6_FRAME_MIN, OFF_DST, OFF_SRC};

#[cfg(not(kani))]
const MAX_RULES: usize = 16;
#[cfg(kani)]
const MAX_RULES: usize = 4;

/// Direction of a translation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nat6Direction {
    /// Rewrite the source address.
    Src,
    /// Rewrite the destination address.
    Dst,
}

impl Nat6Direction {
    pub const fn as_u8(self) -> u8 {
        match self {
            Nat6Direction::Src => 0,
            Nat6Direction::Dst => 1,
        }
    }

    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Nat6Direction::Src),
            1 => Some(Nat6Direction::Dst),
            _ => None,
        }
    }
}

/// One static 1:1 rule: `old_ip6` becomes `new_ip6` in the chosen
/// direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Nat6Rule {
    pub old_ip6: [u8; 16],
    pub new_ip6: [u8; 16],
    pub direction: Nat6Direction,
}

pub struct Nat6Table {
    rules: [Option<Nat6Rule>; MAX_RULES],
}

impl Nat6Table {
    pub const fn new() -> Self {
        Nat6Table {
            rules: [None; MAX_RULES],
        }
    }

    /// Add a rule. Fails when the table is full or the rule maps an
    /// address to itself (a no-op rule would only consume a slot).
    pub fn add_rule(&mut self, rule: Nat6Rule) -> bool {
        if rule.old_ip6 == rule.new_ip6 {
            return false;
        }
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

    /// Remove the first rule with exactly this address pair and
    /// direction.
    pub fn remove_rule(&mut self, rule: &Nat6Rule) -> bool {
        let mut i = 0;
        while i < MAX_RULES {
            match self.rules[i] {
                Some(r)
                    if r.old_ip6 == rule.old_ip6
                        && r.new_ip6 == rule.new_ip6
                        && r.direction == rule.direction =>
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
        while i < MAX_RULES {
            if self.rules[i].is_some() {
                n += 1;
            }
            i += 1;
        }
        n
    }

    /// Apply every matching rule, first to last. Returns true when a
    /// rule rewrote the packet.
    pub fn apply(&self, pkt: &mut [u8]) -> bool {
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
        modified
    }
}

impl Default for Nat6Table {
    fn default() -> Self {
        Self::new()
    }
}

/// Apply one rule in place: rewrite the address and update the L4
/// checksums incrementally. Returns true when the rule matched.
pub fn apply_rule(rule: Nat6Rule, pkt: &mut [u8]) -> bool {
    let info = match parse(pkt) {
        Some(i) => i,
        None => return false,
    };
    if pkt.len() < IPV6_FRAME_MIN {
        return false;
    }

    let (offset, old) = match rule.direction {
        Nat6Direction::Src => (OFF_SRC, info.src_ip),
        Nat6Direction::Dst => (OFF_DST, info.dst_ip),
    };
    if old != rule.old_ip6 {
        return false;
    }

    // The true L4 position: with extension headers the segment
    // starts further in and the effective protocol is the chain's
    // final next header.
    let (next_header, l4) = match crate::ipv6::walk_ext_headers(pkt) {
        Some((nh, off)) => (nh, off),
        None => return false, // malformed chain: do not translate
    };
    let seg_len = pkt.len() - l4;

    // Rewrite the address.
    let mut i = 0;
    while i < 16 {
        pkt[offset + i] = rule.new_ip6[i];
        i += 1;
    }

    // Update the L4 checksums that cover the pseudo-header. A zero
    // UDP checksum means "not computed" and stays zero.
    match next_header {
        6 => {
            // TCP: checksum at l4+16.
            if seg_len >= 18 {
                adjust_l4_checksum(pkt, l4 + 16, &old, &rule.new_ip6);
            }
        }
        17 => {
            // UDP: checksum at l4+6.
            if seg_len >= 8 && (pkt[l4 + 6] != 0 || pkt[l4 + 7] != 0) {
                adjust_l4_checksum(pkt, l4 + 6, &old, &rule.new_ip6);
            }
        }
        58 => {
            // ICMPv6: checksum at l4+2, always computed.
            if seg_len >= 4 {
                adjust_l4_checksum(pkt, l4 + 2, &old, &rule.new_ip6);
            }
        }
        _ => {
            // No L4 checksum to update (e.g. no-next-header).
        }
    }

    true
}

/// Incrementally adjust the 16-bit checksum at `at` in `pkt` for the
/// replacement of `old` by `new` in the covered pseudo-header
/// (RFC 1624, applied word by word over the 16-byte address).
fn adjust_l4_checksum(pkt: &mut [u8], at: usize, old: &[u8; 16], new: &[u8; 16]) {
    let mut csum = ((pkt[at] as u16) << 8) | pkt[at + 1] as u16;
    let mut i = 0;
    while i < 16 {
        let o = ((old[i] as u16) << 8) | old[i + 1] as u16;
        let n = ((new[i] as u16) << 8) | new[i + 1] as u16;
        csum = crate::nat::update_checksum(csum, o, n);
        i += 2;
    }
    pkt[at] = (csum >> 8) as u8;
    pkt[at + 1] = csum as u8;
}

#[cfg(kani)]
mod verification {
    use super::*;
    use crate::ipv6::icmpv6_checksum;

    const OLD_IP: [u8; 16] = [0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
    const NEW_IP: [u8; 16] = [0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
    const PEER: [u8; 16] = [
        0x20, 0x01, 0x48, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x88,
    ];

    /// A 62-byte IPv6 frame (fixed header + 8-byte ICMPv6 echo)
    /// carrying a valid pseudo-header checksum.
    fn make_icmpv6_frame(src: [u8; 16], dst: [u8; 16]) -> [u8; 62] {
        let mut frame = [0u8; 62];
        frame[12] = 0x86;
        frame[13] = 0xDD;
        frame[14] = 0x60;
        frame[18] = 0;
        frame[19] = 8; // payload length
        frame[20] = 58; // ICMPv6
        frame[21] = 64;
        frame[OFF_SRC..OFF_SRC + 16].copy_from_slice(&src);
        frame[OFF_DST..OFF_DST + 16].copy_from_slice(&dst);
        // Echo request: type 128, code 0, checksum (zeroed for the
        // computation), identifier 0x1234, sequence 1.
        frame[54] = 128;
        frame[55] = 0;
        frame[56] = 0;
        frame[57] = 0;
        frame[58] = 0x12;
        frame[59] = 0x34;
        frame[60] = 0;
        frame[61] = 1;
        let c = icmpv6_checksum(&src, &dst, 8, 58, &frame[54..62]);
        frame[56] = (c >> 8) as u8;
        frame[57] = c as u8;
        frame
    }

    /// A 62-byte IPv6 frame (fixed header + 8-byte UDP header).
    fn make_udp_frame(src: [u8; 16], dst: [u8; 16]) -> [u8; 62] {
        let mut frame = [0u8; 62];
        frame[12] = 0x86;
        frame[13] = 0xDD;
        frame[14] = 0x60;
        frame[18] = 0;
        frame[19] = 8;
        frame[20] = 17; // UDP
        frame[21] = 64;
        frame[OFF_SRC..OFF_SRC + 16].copy_from_slice(&src);
        frame[OFF_DST..OFF_DST + 16].copy_from_slice(&dst);
        frame[54] = 0xC0;
        frame[55] = 0x01;
        frame[56] = 0x00;
        frame[57] = 0x50;
        frame[58] = 0;
        frame[59] = 8; // UDP length
        let c = icmpv6_checksum(&src, &dst, 8, 17, &frame[54..62]);
        frame[60] = (c >> 8) as u8;
        frame[61] = c as u8;
        frame
    }

    fn frame_checksum_valid(frame: &[u8], next_header: u8) -> bool {
        let info = parse(frame).unwrap();
        let l4 = 54;
        let at = match next_header {
            6 => l4 + 16,
            17 => l4 + 6,
            _ => l4 + 2,
        };
        let mut body = [0u8; 8];
        let mut i = 0;
        while i < 8 {
            body[i] = frame[l4 + i];
            i += 1;
        }
        let have = ((frame[at] as u16) << 8) | frame[at + 1] as u16;
        body[at - l4] = 0;
        body[at - l4 + 1] = 0;
        icmpv6_checksum(&info.src_ip, &info.dst_ip, 8, next_header, &body) == have
    }

    #[kani::proof]
    #[kani::unwind(56)]
    fn verify_src_translation_updates_icmpv6_checksum() {
        let mut frame = make_icmpv6_frame(OLD_IP, PEER);
        assert!(frame_checksum_valid(&frame, 58));

        let rule = Nat6Rule {
            old_ip6: OLD_IP,
            new_ip6: NEW_IP,
            direction: Nat6Direction::Src,
        };
        assert!(apply_rule(rule, &mut frame));
        assert!(frame[OFF_SRC..OFF_SRC + 16] == NEW_IP);
        assert!(frame[OFF_DST..OFF_DST + 16] == PEER);
        // The ICMPv6 checksum still verifies over the new addresses.
        assert!(frame_checksum_valid(&frame, 58));
    }

    #[kani::proof]
    #[kani::unwind(56)]
    fn verify_dst_translation_updates_udp_checksum() {
        let mut frame = make_udp_frame(PEER, OLD_IP);
        assert!(frame_checksum_valid(&frame, 17));

        let rule = Nat6Rule {
            old_ip6: OLD_IP,
            new_ip6: NEW_IP,
            direction: Nat6Direction::Dst,
        };
        assert!(apply_rule(rule, &mut frame));
        assert!(frame[OFF_DST..OFF_DST + 16] == NEW_IP);
        assert!(frame[OFF_SRC..OFF_SRC + 16] == PEER);
        assert!(frame_checksum_valid(&frame, 17));
    }

    /// A zero UDP checksum ("not computed") is preserved, not filled
    /// in.
    #[kani::proof]
    #[kani::unwind(56)]
    fn verify_zero_udp_checksum_preserved() {
        let mut frame = make_udp_frame(OLD_IP, PEER);
        frame[60] = 0;
        frame[61] = 0;

        let rule = Nat6Rule {
            old_ip6: OLD_IP,
            new_ip6: NEW_IP,
            direction: Nat6Direction::Src,
        };
        assert!(apply_rule(rule, &mut frame));
        assert!(frame[OFF_SRC..OFF_SRC + 16] == NEW_IP);
        assert!(frame[60] == 0 && frame[61] == 0);
    }

    /// A non-matching rule leaves the packet untouched.
    #[kani::proof]
    #[kani::unwind(66)]
    fn verify_no_match_is_untouched() {
        let frame = make_icmpv6_frame(PEER, PEER);
        let mut copy = frame;

        let rule = Nat6Rule {
            old_ip6: OLD_IP,
            new_ip6: NEW_IP,
            direction: Nat6Direction::Src,
        };
        assert!(!apply_rule(rule, &mut copy));
        assert!(copy == frame);
    }

    /// The stateless mapping is invertible by construction: applying
    /// the reversed rule restores the original packet bit for bit
    /// (the identity that makes return traffic work).
    #[kani::proof]
    #[kani::unwind(66)]
    fn verify_translation_roundtrip() {
        let frame = make_icmpv6_frame(OLD_IP, PEER);
        let mut copy = frame;

        let fwd = Nat6Rule {
            old_ip6: OLD_IP,
            new_ip6: NEW_IP,
            direction: Nat6Direction::Src,
        };
        assert!(apply_rule(fwd, &mut copy));

        let rev = Nat6Rule {
            old_ip6: NEW_IP,
            new_ip6: OLD_IP,
            direction: Nat6Direction::Src,
        };
        assert!(apply_rule(rev, &mut copy));
        assert!(copy == frame);
    }

    #[kani::proof]
    #[kani::unwind(24)]
    fn verify_table_semantics() {
        let mut table = Nat6Table::new();
        assert!(table.add_rule(Nat6Rule {
            old_ip6: OLD_IP,
            new_ip6: NEW_IP,
            direction: Nat6Direction::Src,
        }));
        // Identity rules are rejected.
        assert!(!table.add_rule(Nat6Rule {
            old_ip6: NEW_IP,
            new_ip6: NEW_IP,
            direction: Nat6Direction::Dst,
        }));
        assert!(table.rule_count() == 1);

        // Apply through the table.
        let mut frame = make_icmpv6_frame(OLD_IP, PEER);
        assert!(table.apply(&mut frame));
        assert!(frame[OFF_SRC..OFF_SRC + 16] == NEW_IP);

        // Delete by full identity.
        assert!(table.remove_rule(&Nat6Rule {
            old_ip6: OLD_IP,
            new_ip6: NEW_IP,
            direction: Nat6Direction::Src,
        }));
        assert!(table.rule_count() == 0);
        assert!(!table.remove_rule(&Nat6Rule {
            old_ip6: OLD_IP,
            new_ip6: NEW_IP,
            direction: Nat6Direction::Src,
        }));
    }

    #[kani::proof]
    fn verify_direction_encoding() {
        assert!(Nat6Direction::from_u8(0) == Some(Nat6Direction::Src));
        assert!(Nat6Direction::from_u8(1) == Some(Nat6Direction::Dst));
        let bad: u8 = kani::any();
        kani::assume(bad > 1);
        assert!(Nat6Direction::from_u8(bad).is_none());
    }
}
