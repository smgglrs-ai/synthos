//! Runtime-configurable redirect steering — the XDP-informed verdict
//! (SYNTHOS-079 slice 2).
//!
//! XDP's `REDIRECT` verdict steers a packet to a target resolved
//! through a table (`DEVMAP` for another port, `CPUMAP` for another
//! core's queue) rather than through a code path. This module is the
//! SynthOS analogue: rules classify packets by the NIC's receive-side
//! hash (`PacketMeta::rx_hash`, landed by the driver in slice 1 —
//! "metadata in, not parsing in") and cross-connect matching frames
//! out a configured port, toward a configured queue, without running
//! the L3 pipeline at all.
//!
//! The hash-class match is the software complement of the NIC's RETA:
//! hardware spreads flows across queues at reception; these rules
//! re-steer hash classes at the earliest graph node. A rule with
//! `mask == 0` matches every packet in its VRF (hardware steering
//! never saw the packet or classified it as non-IP, both of which
//! arrive with `rx_hash == 0`).
//!
//! This is the runtime-configurable generalization of SRv6 End.X
//! (SYNTHOS-042 slice 8): End.X cross-connects statically, bound to
//! local SIDs; redirect cross-connects by policy, table-mutable over
//! the control plane like every other dataplane feature.
//!
//! `queue` is carried for the multi-core fabric (SYNTHOS-079 slice 3:
//! one router instance per core): the driver currently transmits out
//! `port` and records the target, and the per-core propagation makes
//! `queue` select the destination instance.

use crate::fib::MAX_VRFS;

/// How many redirect rules the table holds. Kani checks a smaller
/// bound; the table logic is identical.
#[cfg(not(kani))]
const MAX_RULES: usize = 16;
#[cfg(kani)]
const MAX_RULES: usize = 2;

/// A redirect steering rule.
///
/// A packet with receive hash `h` in VRF `v` matches when
/// `(h & mask) == value` and `vrf == v`; the first matching rule
/// wins. The target is a cross-connect: out `port`, toward `queue`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RedirectRule {
    /// Hash bits that participate in the match.
    pub mask: u32,
    /// Required value of `hash & mask`. The control plane rejects
    /// values with bits outside the mask (they can never match).
    pub value: u32,
    /// Cross-connect output port.
    pub port: u8,
    /// Target queue (the multi-core fabric's destination; recorded
    /// but not yet acted on by the single-instance driver).
    pub queue: u8,
    /// VRF the rule is scoped to.
    pub vrf: u8,
}

/// The redirect table: first-match-wins over a fixed capacity, the
/// same shape as every other control-plane table.
pub struct RedirectTable {
    rules: [Option<RedirectRule>; MAX_RULES],
}

impl RedirectTable {
    pub const fn new() -> Self {
        Self {
            rules: [None; MAX_RULES],
        }
    }

    /// Install a rule. An existing rule with the same identity
    /// `(mask, value, vrf)` is replaced (the target is updated, not
    /// duplicated); otherwise the first free slot is used. Returns
    /// false when the table is full.
    pub fn add_rule(&mut self, rule: RedirectRule) -> bool {
        let mut i = 0;
        while i < MAX_RULES {
            match self.rules[i] {
                Some(existing)
                    if existing.mask == rule.mask
                        && existing.value == rule.value
                        && existing.vrf == rule.vrf =>
                {
                    self.rules[i] = Some(rule);
                    return true;
                }
                None => {
                    self.rules[i] = Some(rule);
                    return true;
                }
                _ => {}
            }
            i += 1;
        }
        false
    }

    /// Remove the rule with identity `(mask, value, vrf)`. The target
    /// fields are irrelevant to the delete, mirroring the VLAN
    /// discipline. Returns false when no such rule exists.
    pub fn remove_rule(&mut self, mask: u32, value: u32, vrf: u8) -> bool {
        let mut i = 0;
        while i < MAX_RULES {
            if let Some(existing) = self.rules[i] {
                if existing.mask == mask && existing.value == value && existing.vrf == vrf {
                    // Compact: shift the tail left so `add_rule`'s
                    // first-free-slot scan stays dense.
                    let mut j = i;
                    while j + 1 < MAX_RULES {
                        self.rules[j] = self.rules[j + 1];
                        j += 1;
                    }
                    self.rules[MAX_RULES - 1] = None;
                    return true;
                }
            }
            i += 1;
        }
        false
    }

    /// First matching rule for `(hash, vrf)`, or `None`.
    pub fn lookup(&self, hash: u32, vrf: u8) -> Option<RedirectRule> {
        let mut i = 0;
        while i < MAX_RULES {
            if let Some(rule) = self.rules[i] {
                if rule_matches(rule, hash, vrf) {
                    return Some(rule);
                }
            }
            i += 1;
        }
        None
    }

    /// Number of installed rules.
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
}

impl Default for RedirectTable {
    fn default() -> Self {
        Self::new()
    }
}

/// The match predicate, isolated so the harnesses can check it
/// directly.
pub fn rule_matches(rule: RedirectRule, hash: u32, vrf: u8) -> bool {
    (hash & rule.mask) == rule.value && rule.vrf == vrf
}

/// Control-plane validation of a decoded rule: the value must be
/// within the mask (a value with bits outside the mask can never
/// match anything) and the VRF must be a configured domain.
pub fn is_canonical_rule(rule: &RedirectRule) -> bool {
    rule.value & !rule.mask == 0 && rule.vrf < MAX_VRFS as u8
}

#[cfg(kani)]
mod verification {
    use super::*;

    fn concrete_rule() -> RedirectRule {
        RedirectRule {
            mask: 0xFF,
            value: 0x42,
            port: 1,
            queue: 3,
            vrf: 0,
        }
    }

    #[kani::proof]
    fn verify_add_lookup_remove() {
        let mut t = RedirectTable::new();
        let rule = concrete_rule();
        assert!(t.add_rule(rule));
        assert_eq!(t.rule_count(), 1);
        // 0x142 & 0xFF == 0x42 -> match; 0x143 does not.
        assert_eq!(t.lookup(0x142, 0), Some(rule));
        assert_eq!(t.lookup(0x143, 0), None);
        assert!(t.remove_rule(0xFF, 0x42, 0));
        assert_eq!(t.rule_count(), 0);
        assert_eq!(t.lookup(0x142, 0), None);
    }

    #[kani::proof]
    fn verify_first_match_wins() {
        let mut t = RedirectTable::new();
        let coarse = RedirectRule {
            mask: 0xF,
            value: 0x2,
            port: 1,
            queue: 0,
            vrf: 0,
        };
        let specific = RedirectRule {
            mask: 0xFF,
            value: 0x12,
            port: 2,
            queue: 1,
            vrf: 0,
        };
        assert!(t.add_rule(coarse));
        assert!(t.add_rule(specific));
        // 0x112 matches both rules' classes; the earlier one wins.
        assert_eq!(t.lookup(0x112, 0), Some(coarse));
    }

    #[kani::proof]
    fn verify_match_all_and_vrf_scope() {
        let mut t = RedirectTable::new();
        let catch_all = RedirectRule {
            mask: 0,
            value: 0,
            port: 1,
            queue: 0,
            vrf: 1,
        };
        assert!(t.add_rule(catch_all));
        // mask == 0 matches every hash in its VRF and none outside it.
        assert_eq!(t.lookup(0xDEAD_BEEF, 1), Some(catch_all));
        assert_eq!(t.lookup(0xDEAD_BEEF, 0), None);
    }

    #[kani::proof]
    fn verify_rule_matches_mask_semantics() {
        let mask: u32 = kani::any();
        let value: u32 = kani::any();
        let hash: u32 = kani::any();
        let vrf: u8 = kani::any();
        kani::assume(value & !mask == 0);
        let rule = RedirectRule {
            mask,
            value,
            port: 0,
            queue: 0,
            vrf,
        };
        // Membership in the class is exactly masked equality in the
        // same VRF.
        assert_eq!(rule_matches(rule, hash, vrf), (hash & mask) == value);
    }

    #[kani::proof]
    fn verify_canonical_rules() {
        assert!(is_canonical_rule(&RedirectRule {
            mask: 0xF0,
            value: 0x20,
            port: 0,
            queue: 0,
            vrf: 0
        }));
        assert!(!is_canonical_rule(&RedirectRule {
            mask: 0xF0,
            value: 0x02,
            port: 0,
            queue: 0,
            vrf: 0
        }));
        assert!(!is_canonical_rule(&RedirectRule {
            mask: 0,
            value: 0,
            port: 0,
            queue: 0,
            vrf: MAX_VRFS as u8
        }));
    }

    #[kani::proof]
    fn verify_add_replaces_same_identity() {
        let mut t = RedirectTable::new();
        let a = RedirectRule {
            mask: 0xF,
            value: 0x1,
            port: 0,
            queue: 0,
            vrf: 0,
        };
        let b = RedirectRule {
            mask: 0xF,
            value: 0x1,
            port: 2,
            queue: 7,
            vrf: 0,
        };
        assert!(t.add_rule(a));
        assert!(t.add_rule(b));
        // Same (mask, value, vrf): replaced, not duplicated.
        assert_eq!(t.rule_count(), 1);
        assert_eq!(t.lookup(0x11, 0), Some(b));
        // Deleting by identity removes it regardless of target.
        assert!(t.remove_rule(0xF, 0x1, 0));
        assert_eq!(t.rule_count(), 0);
    }

    #[kani::proof]
    fn verify_remove_missing_is_not_found() {
        let mut t = RedirectTable::new();
        assert!(!t.remove_rule(0, 0, 0));
        let rule = concrete_rule();
        assert!(t.add_rule(rule));
        // A different VRF is a different identity.
        assert!(!t.remove_rule(0xFF, 0x42, 1));
        assert_eq!(t.rule_count(), 1);
    }

    #[kani::proof]
    fn verify_table_full() {
        let mut t = RedirectTable::new();
        let mut i = 0;
        while i < MAX_RULES {
            assert!(t.add_rule(RedirectRule {
                mask: 0xFF,
                value: i as u32,
                port: 0,
                queue: 0,
                vrf: 0,
            }));
            i += 1;
        }
        assert!(!t.add_rule(RedirectRule {
            mask: 0xFF,
            value: 0xFFFF,
            port: 0,
            queue: 0,
            vrf: 0,
        }));
    }
}
