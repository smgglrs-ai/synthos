//! 802.1Q VLAN ingress and egress handling.
//!
//! The pure equivalent of grout's VLAN port configuration: a fixed table
//! says which VLANs each port carries, and the router strips or inserts
//! the four-byte tag around the rest of the pipeline. Keeping the tag out
//! of the L3 path means every downstream node still sees a plain Ethernet
//! frame at offset 14, which is why the tag is removed on ingress and only
//! re-inserted at the very end of egress.
//!
//! Model:
//! - A rule `(port, vid, mode)` says "port carries VLAN `vid`".
//!   `mode = Access` means the port carries that VLAN untagged (one access
//!   VLAN per port); `mode = Trunk` means tagged frames are accepted and
//!   the tag is re-inserted on egress.
//! - Untagged ingress on an access port is assigned that port's access
//!   VLAN. Tagged ingress is accepted only for a trunk rule; the tag is
//!   stripped and the VID travels in `PacketMeta.vlan`.
//! - Egress re-tags on a trunk port and leaves the frame untagged on an
//!   access port. A VID with no rule on the output port is dropped rather
//!   than leaked untagged.
//! - With no rules at all the router is not VLAN-configured: untagged
//!   frames pass through exactly as before, and tagged frames are dropped
//!   (the router has no membership to validate them against).
//!
//! VID 0 (priority tag) and VID 4095 (reserved) are rejected. Priority
//! code points are not modelled: tags are written with PCP/DEI zero.

/// Ethertype carrying an 802.1Q tag.
pub const VLAN_ETHERTYPE: u16 = 0x8100;
/// Bytes added/removed by a VLAN tag.
pub const VLAN_TAG_LEN: usize = 4;
/// Highest usable VLAN id (4095 is reserved).
pub const VLAN_MAX_VID: u16 = 4094;

#[cfg(not(kani))]
pub(crate) const MAX_VLAN_RULES: usize = 16;
#[cfg(kani)]
pub(crate) const MAX_VLAN_RULES: usize = 2;

/// How a port carries a VLAN.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VlanMode {
    /// Untagged: frames in this VLAN cross the port without a tag.
    Access,
    /// Tagged: frames in this VLAN cross the port with an 802.1Q tag.
    Trunk,
}

impl VlanMode {
    pub const fn as_u8(self) -> u8 {
        match self {
            VlanMode::Access => 0,
            VlanMode::Trunk => 1,
        }
    }

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(VlanMode::Access),
            1 => Some(VlanMode::Trunk),
            _ => None,
        }
    }
}

/// One `(port, vid)` membership rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VlanRule {
    pub port: u8,
    pub vid: u16,
    pub mode: VlanMode,
}

/// Ingress classification of the L2 header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VlanTag {
    /// No tag.
    Untagged,
    /// Valid 802.1Q tag carrying this VID.
    Tagged(u16),
    /// Tag present but malformed: truncated, VID 0, or VID 4095.
    Malformed,
}

/// A fixed, allocation-free VLAN membership table.
pub struct VlanTable {
    rules: [Option<VlanRule>; MAX_VLAN_RULES],
}

impl VlanTable {
    pub const fn new() -> Self {
        VlanTable {
            rules: [None; MAX_VLAN_RULES],
        }
    }

    /// Add a membership rule.
    ///
    /// Re-adding the identical `(port, vid, mode)` is idempotent. Fails
    /// when the table is full, the VID is unusable, the same `(port, vid)`
    /// exists with a different mode, or an access rule is added to a port
    /// that already has an access VLAN (a port has at most one). A
    /// conflicting add is reported to the control plane as `TableFull`:
    /// v1 has no separate conflict status.
    pub fn add_rule(&mut self, rule: VlanRule) -> bool {
        if !valid_vid(rule.vid) {
            return false;
        }
        if let Some(existing) = self.find(rule.port, rule.vid) {
            // Idempotent retry of the same membership.
            return existing.mode == rule.mode;
        }
        if rule.mode == VlanMode::Access && self.access_vid(rule.port).is_some() {
            return false;
        }
        let mut i = 0;
        while i < MAX_VLAN_RULES {
            if self.rules[i].is_none() {
                self.rules[i] = Some(rule);
                return true;
            }
            i += 1;
        }
        false
    }

    /// Remove the rule for `(port, vid)`. The mode is irrelevant to
    /// identity, matching the control-plane convention.
    pub fn remove_rule(&mut self, port: u8, vid: u16) -> bool {
        let mut i = 0;
        while i < MAX_VLAN_RULES {
            match self.rules[i] {
                Some(rule) if rule.port == port && rule.vid == vid => {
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
        while i < MAX_VLAN_RULES {
            if self.rules[i].is_some() {
                n += 1;
            }
            i += 1;
        }
        n
    }

    pub fn is_empty(&self) -> bool {
        self.rule_count() == 0
    }

    fn find(&self, port: u8, vid: u16) -> Option<VlanRule> {
        let mut i = 0;
        while i < MAX_VLAN_RULES {
            if let Some(rule) = self.rules[i] {
                if rule.port == port && rule.vid == vid {
                    return Some(rule);
                }
            }
            i += 1;
        }
        None
    }

    /// The port's untagged VLAN, if it has an access rule.
    pub fn access_vid(&self, port: u8) -> Option<u16> {
        let mut i = 0;
        while i < MAX_VLAN_RULES {
            if let Some(rule) = self.rules[i] {
                if rule.port == port && rule.mode == VlanMode::Access {
                    return Some(rule.vid);
                }
            }
            i += 1;
        }
        None
    }

    /// Decide the VLAN a frame belongs to on ingress.
    ///
    /// Returns `Some(vid)` when the frame is admitted (`0` = the router is
    /// not VLAN-configured and the frame is untagged) and `None` when the
    /// port has no membership for it.
    pub fn ingress(&self, port: u8, tag: VlanTag) -> Option<u16> {
        match tag {
            VlanTag::Malformed => None,
            VlanTag::Tagged(vid) => match self.find(port, vid) {
                Some(rule) if rule.mode == VlanMode::Trunk => Some(vid),
                _ => None,
            },
            VlanTag::Untagged => {
                if self.is_empty() {
                    // Compatibility: an unconfigured router forwards
                    // untagged traffic exactly as before VLAN support.
                    Some(0)
                } else {
                    self.access_vid(port)
                }
            }
        }
    }

    /// Egress decision: `Some(true)` insert a tag, `Some(false)` send the
    /// frame untagged, `None` drop because the output port does not carry
    /// the VLAN.
    pub fn egress(&self, port: u8, vid: u16) -> Option<bool> {
        if vid == 0 {
            return Some(false);
        }
        self.find(port, vid)
            .map(|rule| rule.mode == VlanMode::Trunk)
    }
}

impl Default for VlanTable {
    fn default() -> Self {
        Self::new()
    }
}

/// True for a usable VLAN id (1..=4094).
pub const fn valid_vid(vid: u16) -> bool {
    vid >= 1 && vid <= VLAN_MAX_VID
}

/// Classify the L2 header. `frame` is the logical frame, not the whole
/// receive buffer.
pub fn classify(frame: &[u8]) -> VlanTag {
    match crate::ipv4::ethertype(frame) {
        Some(VLAN_ETHERTYPE) => {
            if frame.len() < 18 {
                return VlanTag::Malformed;
            }
            let tci = ((frame[14] as u16) << 8) | frame[15] as u16;
            let vid = tci & 0x0FFF;
            if valid_vid(vid) {
                VlanTag::Tagged(vid)
            } else {
                VlanTag::Malformed
            }
        }
        _ => VlanTag::Untagged,
    }
}

/// Remove an 802.1Q tag in place.
///
/// On success returns `(vid, new_len)`: the payload moves left by four
/// bytes and the inner ethertype becomes the frame's ethertype. The
/// caller passes the logical frame length; bytes at and beyond it are
/// left untouched.
pub fn strip_tag(frame: &mut [u8], len: usize) -> Option<(u16, usize)> {
    if len < 18 || len > frame.len() {
        return None;
    }
    let VlanTag::Tagged(vid) = classify(&frame[..len]) else {
        return None;
    };
    let inner = ((frame[16] as u16) << 8) | frame[17] as u16;

    frame[12] = (inner >> 8) as u8;
    frame[13] = inner as u8;
    let mut i = 18;
    while i < len {
        frame[i - 4] = frame[i];
        i += 1;
    }
    Some((vid, len - VLAN_TAG_LEN))
}

/// Insert an 802.1Q tag in place, shifting the payload right by four
/// bytes. `frame` must have room for `len + 4` bytes.
///
/// Returns the new logical length. PCP and DEI are written as zero.
pub fn push_tag(frame: &mut [u8], len: usize, vid: u16) -> Option<usize> {
    if !valid_vid(vid) || len < crate::ipv4::ETH_HDR_LEN || len + VLAN_TAG_LEN > frame.len() {
        return None;
    }
    let inner = ((frame[12] as u16) << 8) | frame[13] as u16;

    let mut i = len;
    while i > crate::ipv4::ETH_HDR_LEN {
        frame[i + 3] = frame[i - 1];
        i -= 1;
    }

    frame[12] = (VLAN_ETHERTYPE >> 8) as u8;
    frame[13] = VLAN_ETHERTYPE as u8;
    frame[14] = (vid >> 8) as u8;
    frame[15] = vid as u8;
    frame[16] = (inner >> 8) as u8;
    frame[17] = inner as u8;
    Some(len + VLAN_TAG_LEN)
}

#[cfg(kani)]
mod verification {
    use super::*;

    fn rule(port: u8, vid: u16, mode: VlanMode) -> VlanRule {
        VlanRule { port, vid, mode }
    }

    /// A 64-byte untagged frame with an inner ethertype.
    ///
    /// Loop-free fill: a `while i < 64` fill loop here would need a
    /// 50-trip unwind in every caller — beyond the sweep's
    /// `--default-unwind 10` pin for unannotated harnesses. The
    /// `[payload; 64]` init produces the identical array (the
    /// header writes cover 0..14) with zero loops.
    fn frame(ethertype: u16, payload: u8) -> [u8; 64] {
        let mut f = [payload; 64];
        f[0..6].copy_from_slice(&[0xAA; 6]);
        f[6..12].copy_from_slice(&[0xBB; 6]);
        f[12] = (ethertype >> 8) as u8;
        f[13] = ethertype as u8;
        f
    }

    #[kani::proof]
    fn verify_classify_untagged() {
        let f = frame(0x0800, 0);
        assert!(classify(&f) == VlanTag::Untagged);
    }

    #[kani::proof]
    fn verify_classify_tagged_reports_vid() {
        let mut f = frame(0x0800, 0);
        f[12] = 0x81;
        f[13] = 0x00;
        f[14] = 0x00;
        f[15] = 42;
        f[16] = 0x08;
        f[17] = 0x00;
        assert!(classify(&f) == VlanTag::Tagged(42));
    }

    #[kani::proof]
    fn verify_classify_rejects_reserved_vids() {
        let mut f = frame(0x0800, 0);
        f[12] = 0x81;
        f[13] = 0x00;

        f[14] = 0;
        f[15] = 0;
        assert!(classify(&f) == VlanTag::Malformed);

        f[14] = 0x0F;
        f[15] = 0xFF;
        assert!(classify(&f) == VlanTag::Malformed);
    }

    #[kani::proof]
    fn verify_classify_short_tag_is_malformed() {
        let mut f = [0u8; 17];
        f[12] = 0x81;
        f[13] = 0x00;
        assert!(classify(&f) == VlanTag::Malformed);
    }

    /// Stripping removes exactly four bytes, moves the payload and
    /// restores the inner ethertype.
    #[kani::proof]
    #[kani::unwind(70)]
    fn verify_strip_tag_shifts_payload() {
        let original = frame(0x0800, 0x5A);
        // 80 bytes of storage: the logical frame is 64, the tag needs 68.
        let mut f = [0u8; 80];
        f[..64].copy_from_slice(&original);
        assert!(push_tag(&mut f, 64, 7) == Some(68));
        assert!(f[12] == 0x81 && f[13] == 0x00);
        assert!(f[14] == 0 && f[15] == 7);

        assert!(strip_tag(&mut f, 68) == Some((7, 64)));
        assert!(f[12] == 0x08 && f[13] == 0x00);
        // Everything from the inner ethertype on is back in place.
        assert!(f[14..64] == original[14..64]);
        assert!(f[64..68] == [0x5A, 0x5A, 0x5A, 0x5A]);
    }

    /// push then strip is the identity on the logical frame.
    #[kani::proof]
    #[kani::unwind(70)]
    fn verify_tag_roundtrip() {
        let original = frame(0x0806, 0xA5);
        let mut f = [0u8; 80];
        f[..64].copy_from_slice(&original);
        let new_len = push_tag(&mut f, 64, 100).unwrap();
        assert!(new_len == 68);
        let (vid, back) = strip_tag(&mut f, new_len).unwrap();
        assert!(vid == 100);
        assert!(back == 64);
        assert!(f[..64] == original[..64]);
    }

    #[kani::proof]
    #[kani::unwind(60)]
    fn verify_push_rejects_insufficient_room() {
        let mut f = frame(0x0800, 0);
        // Exactly 64 bytes of storage: a tag cannot fit.
        assert!(push_tag(&mut f, 64, 10).is_none());
        // One byte short.
        assert!(push_tag(&mut f, 61, 10).is_none());
    }

    #[kani::proof]
    #[kani::unwind(60)]
    fn verify_push_rejects_reserved_vid() {
        let mut f = [0u8; 80];
        assert!(push_tag(&mut f, 64, 0).is_none());
        assert!(push_tag(&mut f, 64, 4095).is_none());
        assert!(push_tag(&mut f, 64, 1).is_some());
    }

    #[kani::proof]
    fn verify_strip_rejects_untagged() {
        let mut f = frame(0x0800, 0);
        assert!(strip_tag(&mut f, 64).is_none());
        assert!(strip_tag(&mut f, 17).is_none());
    }

    /// An unconfigured table forwards untagged frames and drops tagged
    /// frames (no membership to validate them).
    #[kani::proof]
    fn verify_empty_table_passthrough() {
        let table = VlanTable::new();
        assert!(table.ingress(0, VlanTag::Untagged) == Some(0));
        assert!(table.ingress(0, VlanTag::Tagged(10)).is_none());
        assert!(table.egress(0, 0) == Some(false));
    }

    /// Untagged ingress on an access port is assigned the access VLAN;
    /// tagged ingress needs a trunk rule.
    #[kani::proof]
    #[kani::unwind(4)]
    fn verify_ingress_access_and_trunk() {
        let mut table = VlanTable::new();
        assert!(table.add_rule(rule(0, 10, VlanMode::Access)));
        assert!(table.add_rule(rule(1, 10, VlanMode::Trunk)));

        assert!(table.ingress(0, VlanTag::Untagged) == Some(10));
        assert!(table.ingress(0, VlanTag::Tagged(10)).is_none());
        assert!(table.ingress(1, VlanTag::Untagged).is_none());
        assert!(table.ingress(1, VlanTag::Tagged(10)) == Some(10));
        assert!(table.ingress(1, VlanTag::Tagged(11)).is_none());
        assert!(table.ingress(0, VlanTag::Malformed).is_none());
    }

    /// Tagging is decided per output port.
    #[kani::proof]
    #[kani::unwind(4)]
    fn verify_egress_is_port_scoped() {
        let mut table = VlanTable::new();
        assert!(table.add_rule(rule(0, 10, VlanMode::Access)));
        assert!(table.add_rule(rule(1, 10, VlanMode::Trunk)));

        assert!(table.egress(0, 10) == Some(false));
        assert!(table.egress(1, 10) == Some(true));
        // Unknown membership on an output port drops the frame instead
        // of leaking it untagged.
        assert!(table.egress(2, 10).is_none());
        assert!(table.egress(0, 11).is_none());
        // VID 0 is the unconfigured/untagged domain.
        assert!(table.egress(2, 0) == Some(false));
    }

    #[kani::proof]
    #[kani::unwind(4)]
    fn verify_rule_capacity() {
        let mut table = VlanTable::new();
        let mut i = 0;
        while i < MAX_VLAN_RULES {
            assert!(table.add_rule(rule(0, (i + 1) as u16, VlanMode::Trunk)));
            i += 1;
        }
        assert!(table.rule_count() == MAX_VLAN_RULES);
        assert!(!table.add_rule(rule(0, (MAX_VLAN_RULES + 1) as u16, VlanMode::Trunk)));
    }

    #[kani::proof]
    #[kani::unwind(4)]
    fn verify_identical_rule_is_idempotent() {
        let mut table = VlanTable::new();
        assert!(table.add_rule(rule(0, 10, VlanMode::Trunk)));
        assert!(table.add_rule(rule(0, 10, VlanMode::Trunk)));
        assert!(table.rule_count() == 1);
        // Same identity with a different mode is a conflict.
        assert!(!table.add_rule(rule(0, 10, VlanMode::Access)));
        assert!(table.rule_count() == 1);
    }

    #[kani::proof]
    #[kani::unwind(4)]
    fn verify_one_access_vlan_per_port() {
        let mut table = VlanTable::new();
        assert!(table.add_rule(rule(0, 10, VlanMode::Access)));
        // A second access VLAN on the same port is refused.
        assert!(!table.add_rule(rule(0, 11, VlanMode::Access)));
        assert!(table.access_vid(0) == Some(10));
        // The same VLAN may be carried tagged by another port while this
        // port keeps its single untagged VLAN.
        assert!(table.add_rule(rule(1, 11, VlanMode::Access)));
        assert!(table.access_vid(1) == Some(11));
    }

    #[kani::proof]
    #[kani::unwind(4)]
    fn verify_remove_rule_is_port_scoped() {
        let mut table = VlanTable::new();
        assert!(table.add_rule(rule(0, 10, VlanMode::Trunk)));
        assert!(table.add_rule(rule(1, 10, VlanMode::Trunk)));
        assert!(!table.remove_rule(0, 11));
        assert!(table.remove_rule(0, 10));
        assert!(table.rule_count() == 1);
        assert!(table.ingress(0, VlanTag::Tagged(10)).is_none());
        assert!(table.ingress(1, VlanTag::Tagged(10)) == Some(10));
    }

    #[kani::proof]
    #[kani::unwind(4)]
    fn verify_invalid_rule_rejected() {
        let mut table = VlanTable::new();
        assert!(!table.add_rule(rule(0, 0, VlanMode::Trunk)));
        assert!(!table.add_rule(rule(0, 4095, VlanMode::Trunk)));
        assert!(table.add_rule(rule(0, 1, VlanMode::Trunk)));
        assert!(table.add_rule(rule(0, 4094, VlanMode::Trunk)));
        assert!(table.rule_count() == 2);
    }

    /// Tag insertion on the longest generated frame — an ICMPv6 error
    /// (110 bytes, `icmpv6_error::ERROR_FRAME_MAX`). The router-level
    /// proof that generated frames are tagged on the ingress port is
    /// shared with ARP/ICMP/NDP (`verify_vlan_icmp_error_is_tagged`
    /// and the NDP reply harnesses); what is unique to the v6 error is
    /// only the length, proven here directly — the end-to-end variant
    /// is the most expensive formula in the suite and adds no new
    /// fact.
    #[kani::proof]
    #[kani::unwind(104)]
    fn verify_push_tag_on_error_sized_frame() {
        let mut frame = [0u8; 128];
        // Fill bytes 14..110 with a recognizable pattern.
        let mut i = 14;
        while i < 110 {
            frame[i] = (i % 251) as u8;
            i += 1;
        }
        frame[12] = 0x86;
        frame[13] = 0xDD;

        assert!(push_tag(&mut frame, 110, 10) == Some(114));
        // The tag sits between the addresses and the payload.
        assert!(frame[12] == 0x81 && frame[13] == 0x00);
        assert!(frame[14] == 0x00 && frame[15] == 10);
        assert!(frame[16] == 0x86 && frame[17] == 0xDD);
        // The payload moved right by four, verbatim.
        let mut i = 18;
        while i < 114 {
            assert!(frame[i] == ((i - 4) % 251) as u8);
            i += 1;
        }
        // The outer buffer beyond the new logical length is untouched.
        assert!(frame[114] == 0);
    }
}
