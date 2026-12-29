//! Bounded decoding of control-plane configuration commands.
//!
//! The control plane sends small fixed-layout payloads over IPC. This
//! module is the pure, allocation-free parser between those bytes and
//! the dataplane's configuration vocabulary. Keeping it in libdatapath
//! means the wire format, the canonical-address check, and the table
//! mutations are all covered by the same Kani harnesses as the router
//! itself; the net-driver only authenticates the sender and copies the
//! status byte back.
//!
//! Layouts (all integers big-endian, matching the IP fields):
//!
//! ```text
//! ROUTE_ADD/DEL  [network:4][prefix_len:1][next_hop:4][port:1][vrf:1]  (11 bytes)
//! ROUTE6_ADD/DEL [network:16][prefix_len:1][next_hop:16][port:1][vrf:1] (35 bytes)
//! NAPT_ADD/DEL   [internal_net:4][prefix_len:1][external_ip:4]          (9 bytes)
//! NAT_ADD/DEL    [old_ip:4][new_ip:4][direction:1]                     (9 bytes)
//! VLAN_ADD/DEL   [port:1][vid:2][mode:1]                               (4 bytes)
//! TUNNEL_ADD/DEL [network:4][prefix_len:1][endpoint:4][vrf:1]         (10 bytes)
//! VXLAN_ADD/DEL [vlan:2][vni:4][endpoint:4]                           (10 bytes)
//! NAT6_ADD/DEL  [old_ip6:16][new_ip6:16][direction:1]                (33 bytes)
//! SRV6_SID_ADD/DEL [sid:16]                                          (16 bytes)
//! ```
//!
//! `direction` is 0 for source NAT and 1 for destination NAT. `vrf` is
//! the routing domain (`0..MAX_VRFS`); it is part of route identity, so
//! add and delete agree only when both the prefix and the VRF match.
//! VLAN `mode` is 0 for an untagged access port and 1 for a tagged trunk
//! port; identity is `(port, vid)`, so delete ignores the mode.

use crate::fib::{Route, Route6, MAX_VRFS};
use crate::nat::{NaptRule, NatDirection, NatRule};
use crate::vlan::{VlanMode, VlanRule};

/// Control-plane command opcodes. The user-space client mirrors these
/// in `libsynthos::net`; keep the two definitions in sync.
pub const CMD_ROUTE_ADD: u8 = 0x20;
pub const CMD_ROUTE_DEL: u8 = 0x21;
pub const CMD_NAPT_ADD: u8 = 0x22;
pub const CMD_NAPT_DEL: u8 = 0x23;
pub const CMD_NAT_ADD: u8 = 0x24;
pub const CMD_NAT_DEL: u8 = 0x25;
pub const CMD_VLAN_ADD: u8 = 0x26;
pub const CMD_VLAN_DEL: u8 = 0x27;
pub const CMD_ROUTE6_ADD: u8 = 0x28;
pub const CMD_ROUTE6_DEL: u8 = 0x29;
pub const CMD_TUNNEL_ADD: u8 = 0x2A;
pub const CMD_TUNNEL_DEL: u8 = 0x2B;
pub const CMD_VXLAN_ADD: u8 = 0x2C;
pub const CMD_VXLAN_DEL: u8 = 0x2D;
pub const CMD_NAT6_ADD: u8 = 0x2E;
pub const CMD_NAT6_DEL: u8 = 0x2F;
pub const CMD_SRV6_SID_ADD: u8 = 0x30;
pub const CMD_SRV6_SID_DEL: u8 = 0x31;
pub const CMD_REDIRECT_ADD: u8 = 0x32;
pub const CMD_REDIRECT_DEL: u8 = 0x33;

/// Reply status bytes.
pub const STATUS_OK: u8 = 0;
pub const STATUS_DENIED: u8 = 1;
pub const STATUS_TABLE_FULL: u8 = 2;
pub const STATUS_NOT_FOUND: u8 = 3;
pub const STATUS_MALFORMED: u8 = 4;

/// A validated configuration intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigOp {
    RouteAdd(Route),
    RouteDel {
        network: [u8; 4],
        prefix_len: u8,
        vrf: u8,
    },
    Route6Add(Route6),
    Route6Del {
        network: [u8; 16],
        prefix_len: u8,
        vrf: u8,
    },
    NaptAdd(NaptRule),
    NaptDel(NaptRule),
    NatAdd(NatRule),
    NatDel(NatRule),
    VlanAdd(VlanRule),
    /// Identity is `(port, vid)`; the mode of the removed rule is
    /// irrelevant to the delete.
    VlanDel {
        port: u8,
        vid: u16,
    },
    TunnelAdd(crate::ipip::TunnelRule),
    TunnelDel {
        network: [u8; 4],
        prefix_len: u8,
        vrf: u8,
    },
    VxlanAdd(crate::vxlan::VxlanRule),
    /// Identity is `(vlan, vni)`; the endpoint of the removed rule is
    /// irrelevant to the delete.
    VxlanDel {
        vlan: u16,
        vni: u32,
    },
    Nat6Add(crate::nat6::Nat6Rule),
    Nat6Del(crate::nat6::Nat6Rule),
    Srv6SidAdd(crate::srv6::Srv6Sid),
    Srv6SidDel([u8; 16]),
    RedirectAdd(crate::redirect::RedirectRule),
    /// Identity is `(mask, value, vrf)`; the target fields of the
    /// removed rule are irrelevant to the delete.
    RedirectDel {
        mask: u32,
        value: u32,
        vrf: u8,
    },
}

/// Why a configuration request could not be applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    /// Payload too short, prefix out of range, non-canonical network,
    /// unknown direction, or unknown opcode.
    Malformed,
    /// The target table has no free slot.
    TableFull,
    /// The rule to delete is not present.
    NotFound,
}

impl ConfigError {
    /// Map to the status byte returned over IPC.
    pub const fn status(self) -> u8 {
        match self {
            ConfigError::Malformed => STATUS_MALFORMED,
            ConfigError::TableFull => STATUS_TABLE_FULL,
            ConfigError::NotFound => STATUS_NOT_FOUND,
        }
    }
}

/// True when every bit below `prefix_len` is zero.
///
/// A route whose network has host bits set is ambiguous: two spellings
/// (`10.0.0.1/8` and `10.0.0.0/8`) would address the same prefix but
/// compare unequal. The control plane therefore rejects them instead of
/// silently normalizing, so a client cannot install a rule that is
/// invisible to deletion.
pub fn is_canonical_network(network: &[u8; 4], prefix_len: u8) -> bool {
    if prefix_len > 32 {
        return false;
    }

    let mut i = 0;
    while i < 4 {
        let bit_base = (i as u8) * 8;
        if prefix_len < bit_base + 8 {
            let host_bits = if prefix_len <= bit_base {
                8
            } else {
                bit_base + 8 - prefix_len
            };
            let mask = (1u16 << host_bits) - 1;
            if (network[i] as u16) & mask != 0 {
                return false;
            }
        }
        i += 1;
    }
    true
}

/// Decode a route add/delete payload.
pub fn decode_route(data: &[u8]) -> Result<Route, ConfigError> {
    if data.len() < 11 {
        return Err(ConfigError::Malformed);
    }

    let prefix_len = data[4];
    if prefix_len > 32 {
        return Err(ConfigError::Malformed);
    }

    let vrf = data[10];
    if vrf as usize >= MAX_VRFS {
        return Err(ConfigError::Malformed);
    }

    let route = Route {
        network: [data[0], data[1], data[2], data[3]],
        prefix_len,
        next_hop: [data[5], data[6], data[7], data[8]],
        port: data[9],
        vrf,
    };

    if !is_canonical_network(&route.network, route.prefix_len) {
        return Err(ConfigError::Malformed);
    }

    Ok(route)
}

/// True when every bit below `prefix_len` is zero (IPv6, 0..=128).
///
/// Same rationale as [`is_canonical_network`]: a route whose network
/// has host bits set would be invisible to deletion.
pub fn is_canonical_network6(network: &[u8; 16], prefix_len: u8) -> bool {
    if prefix_len > 128 {
        return false;
    }

    let mut i = 0;
    while i < 16 {
        let bit_base = (i as u8) * 8;
        if prefix_len < bit_base + 8 {
            let host_bits = if prefix_len <= bit_base {
                8
            } else {
                bit_base + 8 - prefix_len
            };
            let mask = (1u16 << host_bits) - 1;
            if (network[i] as u16) & mask != 0 {
                return false;
            }
        }
        i += 1;
    }
    true
}

/// Decode an IPv6 route add/delete payload.
///
/// Layout: `[network:16][prefix_len:1][next_hop:16][port:1][vrf:1]`
/// (35 bytes).
pub fn decode_route6(data: &[u8]) -> Result<Route6, ConfigError> {
    if data.len() < 35 {
        return Err(ConfigError::Malformed);
    }

    let prefix_len = data[16];
    if prefix_len > 128 {
        return Err(ConfigError::Malformed);
    }

    let vrf = data[34];
    if vrf as usize >= MAX_VRFS {
        return Err(ConfigError::Malformed);
    }

    let mut network = [0u8; 16];
    let mut next_hop = [0u8; 16];
    let mut i = 0;
    while i < 16 {
        network[i] = data[i];
        next_hop[i] = data[17 + i];
        i += 1;
    }

    if !is_canonical_network6(&network, prefix_len) {
        return Err(ConfigError::Malformed);
    }

    Ok(Route6 {
        network,
        prefix_len,
        next_hop,
        port: data[33],
        vrf,
    })
}

/// Decode a NAPT add/delete payload.
pub fn decode_napt(data: &[u8]) -> Result<NaptRule, ConfigError> {
    if data.len() < 9 {
        return Err(ConfigError::Malformed);
    }

    let prefix_len = data[4];
    if prefix_len > 32 {
        return Err(ConfigError::Malformed);
    }

    let rule = NaptRule {
        internal_net: [data[0], data[1], data[2], data[3]],
        prefix_len,
        external_ip: [data[5], data[6], data[7], data[8]],
    };

    if !is_canonical_network(&rule.internal_net, rule.prefix_len) {
        return Err(ConfigError::Malformed);
    }

    Ok(rule)
}

/// Decode a static NAT add/delete payload.
pub fn decode_nat(data: &[u8]) -> Result<NatRule, ConfigError> {
    if data.len() < 9 {
        return Err(ConfigError::Malformed);
    }

    let direction = match data[8] {
        0 => NatDirection::Src,
        1 => NatDirection::Dst,
        _ => return Err(ConfigError::Malformed),
    };

    Ok(NatRule {
        old_ip: [data[0], data[1], data[2], data[3]],
        new_ip: [data[4], data[5], data[6], data[7]],
        direction,
    })
}

/// Decode a VLAN add/delete payload.
///
/// Layout: `[port:1][vid:2][mode:1]` (4 bytes). `mode` is 0 for an
/// access port and 1 for a trunk port; reserved VIDs and unknown modes
/// are rejected rather than stored.
pub fn decode_vlan(data: &[u8]) -> Result<VlanRule, ConfigError> {
    if data.len() < 4 {
        return Err(ConfigError::Malformed);
    }

    let vid = ((data[1] as u16) << 8) | data[2] as u16;
    if !crate::vlan::valid_vid(vid) {
        return Err(ConfigError::Malformed);
    }

    let mode = match VlanMode::from_u8(data[3]) {
        Some(mode) => mode,
        None => return Err(ConfigError::Malformed),
    };

    Ok(VlanRule {
        port: data[0],
        vid,
        mode,
    })
}

/// Decode an IP-in-IP tunnel add/delete payload.
///
/// Layout: `[network:4][prefix_len:1][endpoint:4][vrf:1]` (10 bytes).
/// Delete carries the same layout; the endpoint is ignored because
/// identity is `(network, prefix_len, vrf)`.
pub fn decode_tunnel(data: &[u8]) -> Result<crate::ipip::TunnelRule, ConfigError> {
    if data.len() < 10 {
        return Err(ConfigError::Malformed);
    }

    let prefix_len = data[4];
    if prefix_len > 32 {
        return Err(ConfigError::Malformed);
    }

    let vrf = data[9];
    if vrf as usize >= MAX_VRFS {
        return Err(ConfigError::Malformed);
    }

    let rule = crate::ipip::TunnelRule {
        network: [data[0], data[1], data[2], data[3]],
        prefix_len,
        endpoint: [data[5], data[6], data[7], data[8]],
        vrf,
    };

    if !is_canonical_network(&rule.network, rule.prefix_len) {
        return Err(ConfigError::Malformed);
    }

    Ok(rule)
}

/// Decode a VXLAN add/delete payload.
///
/// Layout: `[vlan:2][vni:4][endpoint:4]` (10 bytes). `vlan` 0 names
/// the untagged domain; VIDs 1..=4094 are accepted. Delete carries the
/// same layout; the endpoint is ignored because identity is
/// `(vlan, vni)`.
pub fn decode_vxlan(data: &[u8]) -> Result<crate::vxlan::VxlanRule, ConfigError> {
    if data.len() < 10 {
        return Err(ConfigError::Malformed);
    }

    let vlan = ((data[0] as u16) << 8) | data[1] as u16;
    if vlan != 0 && !crate::vlan::valid_vid(vlan) {
        return Err(ConfigError::Malformed);
    }

    let vni = ((data[2] as u32) << 16) | ((data[3] as u32) << 8) | data[4] as u32;
    if vni > 0xFF_FFFF {
        return Err(ConfigError::Malformed);
    }

    Ok(crate::vxlan::VxlanRule {
        vlan,
        vni,
        endpoint: [data[6], data[7], data[8], data[9]],
    })
}

/// Decode an IPv6 NAT add/delete payload.
///
/// Layout: `[old_ip6:16][new_ip6:16][direction:1]` (33 bytes).
/// `direction` is 0 for source translation and 1 for destination
/// translation. Identity rules (old == new) are rejected — they would
/// only consume a table slot.
pub fn decode_nat6(data: &[u8]) -> Result<crate::nat6::Nat6Rule, ConfigError> {
    if data.len() < 33 {
        return Err(ConfigError::Malformed);
    }

    let direction = match crate::nat6::Nat6Direction::from_u8(data[32]) {
        Some(d) => d,
        None => return Err(ConfigError::Malformed),
    };

    let mut old_ip6 = [0u8; 16];
    let mut new_ip6 = [0u8; 16];
    let mut i = 0;
    while i < 16 {
        old_ip6[i] = data[i];
        new_ip6[i] = data[16 + i];
        i += 1;
    }
    if old_ip6 == new_ip6 {
        return Err(ConfigError::Malformed);
    }

    Ok(crate::nat6::Nat6Rule {
        old_ip6,
        new_ip6,
        direction,
    })
}

/// Decode an SRv6 local-SID add payload:
/// `[sid:16][flavor:1][port:1]` (18 bytes). `flavor` is 0 for the
/// plain End behavior and 1 for End.X (L3 cross-connect out `port`,
/// ignored for End). Delete carries the same layout with the flavor
/// and port ignored.
pub fn decode_srv6_sid(data: &[u8]) -> Result<crate::srv6::Srv6Sid, ConfigError> {
    if data.len() < 18 {
        return Err(ConfigError::Malformed);
    }
    let mut sid = [0u8; 16];
    let mut i = 0;
    while i < 16 {
        sid[i] = data[i];
        i += 1;
    }
    let flavor = match crate::srv6::Srv6Flavor::from_u8(data[16], data[17]) {
        Some(f) => f,
        None => return Err(ConfigError::Malformed),
    };
    Ok(crate::srv6::Srv6Sid { sid, flavor })
}

/// Decode a redirect rule: `[mask:4][value:4][port:1][queue:1][vrf:1]`
/// (11 bytes, little-endian). Non-canonical rules (value bits outside
/// the mask, or an out-of-range VRF) are rejected rather than
/// installed invisible.
pub fn decode_redirect(data: &[u8]) -> Result<crate::redirect::RedirectRule, ConfigError> {
    if data.len() < 11 {
        return Err(ConfigError::Malformed);
    }
    let rule = crate::redirect::RedirectRule {
        mask: u32::from_le_bytes([data[0], data[1], data[2], data[3]]),
        value: u32::from_le_bytes([data[4], data[5], data[6], data[7]]),
        port: data[8],
        queue: data[9],
        vrf: data[10],
    };
    if !crate::redirect::is_canonical_rule(&rule) {
        return Err(ConfigError::Malformed);
    }
    Ok(rule)
}

/// Decode a redirect delete: `[mask:4][value:4][vrf:1]` (9 bytes).
pub fn decode_redirect_del(data: &[u8]) -> Result<ConfigOp, ConfigError> {
    if data.len() < 9 {
        return Err(ConfigError::Malformed);
    }
    let mask = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
    let value = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
    let vrf = data[8];
    // The identity must itself be canonical, or the delete could name
    // a rule that can never have been installed.
    if value & !mask != 0 || vrf >= crate::fib::MAX_VRFS as u8 {
        return Err(ConfigError::Malformed);
    }
    Ok(ConfigOp::RedirectDel { mask, value, vrf })
}

/// Decode a complete control command from its opcode and payload.
pub fn decode(cmd: u8, payload: &[u8]) -> Result<ConfigOp, ConfigError> {
    match cmd {
        CMD_ROUTE_ADD => decode_route(payload).map(ConfigOp::RouteAdd),
        CMD_ROUTE_DEL => decode_route(payload).map(|route| ConfigOp::RouteDel {
            network: route.network,
            prefix_len: route.prefix_len,
            vrf: route.vrf,
        }),
        CMD_ROUTE6_ADD => decode_route6(payload).map(ConfigOp::Route6Add),
        CMD_ROUTE6_DEL => decode_route6(payload).map(|route| ConfigOp::Route6Del {
            network: route.network,
            prefix_len: route.prefix_len,
            vrf: route.vrf,
        }),
        CMD_NAPT_ADD => decode_napt(payload).map(ConfigOp::NaptAdd),
        CMD_NAPT_DEL => decode_napt(payload).map(ConfigOp::NaptDel),
        CMD_NAT_ADD => decode_nat(payload).map(ConfigOp::NatAdd),
        CMD_NAT_DEL => decode_nat(payload).map(ConfigOp::NatDel),
        CMD_VLAN_ADD => decode_vlan(payload).map(ConfigOp::VlanAdd),
        CMD_VLAN_DEL => decode_vlan(payload).map(|rule| ConfigOp::VlanDel {
            port: rule.port,
            vid: rule.vid,
        }),
        CMD_TUNNEL_ADD => decode_tunnel(payload).map(ConfigOp::TunnelAdd),
        CMD_TUNNEL_DEL => decode_tunnel(payload).map(|rule| ConfigOp::TunnelDel {
            network: rule.network,
            prefix_len: rule.prefix_len,
            vrf: rule.vrf,
        }),
        CMD_VXLAN_ADD => decode_vxlan(payload).map(ConfigOp::VxlanAdd),
        CMD_VXLAN_DEL => decode_vxlan(payload).map(|rule| ConfigOp::VxlanDel {
            vlan: rule.vlan,
            vni: rule.vni,
        }),
        CMD_NAT6_ADD => decode_nat6(payload).map(ConfigOp::Nat6Add),
        CMD_NAT6_DEL => decode_nat6(payload).map(ConfigOp::Nat6Del),
        CMD_SRV6_SID_ADD => decode_srv6_sid(payload).map(ConfigOp::Srv6SidAdd),
        CMD_SRV6_SID_DEL => decode_srv6_sid(payload).map(|sid| ConfigOp::Srv6SidDel(sid.sid)),
        CMD_REDIRECT_ADD => decode_redirect(payload).map(ConfigOp::RedirectAdd),
        CMD_REDIRECT_DEL => decode_redirect_del(payload),
        _ => Err(ConfigError::Malformed),
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_canonical_network_boundaries() {
        // /32 has no host bits: any address is canonical.
        let ip: [u8; 4] = kani::any();
        assert!(is_canonical_network(&ip, 32));
        // /0 has all 32 bits as host bits: only 0.0.0.0 is canonical.
        assert!(is_canonical_network(&[0, 0, 0, 0], 0));
        assert!(!is_canonical_network(&[0, 0, 0, 1], 0));
        // /8: first byte free, remaining three must be zero.
        assert!(is_canonical_network(&[10, 0, 0, 0], 8));
        assert!(!is_canonical_network(&[10, 0, 0, 1], 8));
        // /33 is out of range.
        assert!(!is_canonical_network(&[0, 0, 0, 0], 33));
    }

    #[kani::proof]
    fn verify_canonical_network_is_bit_exact() {
        let network: [u8; 4] = kani::any();
        let prefix_len: u8 = kani::any();
        kani::assume(prefix_len <= 32);

        if is_canonical_network(&network, prefix_len) && prefix_len < 32 {
            // Tightening the prefix removes host bits, so the address
            // remains canonical for every longer prefix.
            assert!(is_canonical_network(&network, prefix_len + 1));
        }
    }

    #[kani::proof]
    fn verify_decode_route_roundtrip() {
        let network: [u8; 4] = kani::any();
        let prefix_len: u8 = kani::any();
        kani::assume(prefix_len <= 32);
        kani::assume(is_canonical_network(&network, prefix_len));
        let next_hop: [u8; 4] = kani::any();
        let port: u8 = kani::any();
        let vrf: u8 = kani::any();
        kani::assume((vrf as usize) < MAX_VRFS);

        let mut data = [0u8; 11];
        data[0..4].copy_from_slice(&network);
        data[4] = prefix_len;
        data[5..9].copy_from_slice(&next_hop);
        data[9] = port;
        data[10] = vrf;

        let route = decode_route(&data).unwrap();
        assert!(route.network == network);
        assert!(route.prefix_len == prefix_len);
        assert!(route.next_hop == next_hop);
        assert!(route.port == port);
        assert!(route.vrf == vrf);
    }

    #[kani::proof]
    fn verify_decode_route_rejects_short_or_bad_prefix() {
        let short = [0u8; 10];
        assert!(decode_route(&short) == Err(ConfigError::Malformed));

        let mut bad = [0u8; 11];
        bad[4] = 33;
        assert!(decode_route(&bad) == Err(ConfigError::Malformed));
    }

    #[kani::proof]
    fn verify_decode_route_rejects_host_bits() {
        let mut data = [0u8; 11];
        data[0] = 10;
        data[4] = 8;
        data[1] = 0x01; // first byte below a /8 prefix must be zero
        assert!(decode_route(&data) == Err(ConfigError::Malformed));
    }

    #[kani::proof]
    fn verify_decode_route_rejects_vrf_out_of_range() {
        let vrf: u8 = kani::any();
        kani::assume((vrf as usize) >= MAX_VRFS);
        let mut data = [0u8; 11];
        data[4] = 0;
        data[10] = vrf;
        assert!(decode_route(&data) == Err(ConfigError::Malformed));
    }

    #[kani::proof]
    fn verify_decode_napt_roundtrip() {
        let internal_net: [u8; 4] = kani::any();
        let prefix_len: u8 = kani::any();
        kani::assume(prefix_len <= 32);
        kani::assume(is_canonical_network(&internal_net, prefix_len));
        let external_ip: [u8; 4] = kani::any();

        let mut data = [0u8; 9];
        data[0..4].copy_from_slice(&internal_net);
        data[4] = prefix_len;
        data[5..9].copy_from_slice(&external_ip);

        let rule = decode_napt(&data).unwrap();
        assert!(rule.internal_net == internal_net);
        assert!(rule.prefix_len == prefix_len);
        assert!(rule.external_ip == external_ip);
    }

    #[kani::proof]
    fn verify_decode_nat_roundtrip_and_direction() {
        let old_ip: [u8; 4] = kani::any();
        let new_ip: [u8; 4] = kani::any();
        let direction_byte: u8 = kani::any();
        kani::assume(direction_byte <= 1);

        let mut data = [0u8; 9];
        data[0..4].copy_from_slice(&old_ip);
        data[4..8].copy_from_slice(&new_ip);
        data[8] = direction_byte;

        let rule = decode_nat(&data).unwrap();
        assert!(rule.old_ip == old_ip);
        assert!(rule.new_ip == new_ip);
        let expected = if direction_byte == 0 {
            NatDirection::Src
        } else {
            NatDirection::Dst
        };
        assert!(rule.direction == expected);

        data[8] = 2;
        assert!(decode_nat(&data) == Err(ConfigError::Malformed));
    }

    #[kani::proof]
    fn verify_error_status_mapping() {
        // The status byte is part of the IPC contract; pin each variant.
        assert!(ConfigError::Malformed.status() == STATUS_MALFORMED);
        assert!(ConfigError::TableFull.status() == STATUS_TABLE_FULL);
        assert!(ConfigError::NotFound.status() == STATUS_NOT_FOUND);
        assert!(STATUS_OK != STATUS_MALFORMED);
        assert!(STATUS_MALFORMED != STATUS_TABLE_FULL);
        assert!(STATUS_TABLE_FULL != STATUS_NOT_FOUND);
    }

    #[kani::proof]
    fn verify_decode_rejects_unknown_opcode() {
        let cmd: u8 = kani::any();
        kani::assume(
            cmd != CMD_ROUTE_ADD
                && cmd != CMD_ROUTE_DEL
                && cmd != CMD_NAPT_ADD
                && cmd != CMD_NAPT_DEL
                && cmd != CMD_NAT_ADD
                && cmd != CMD_NAT_DEL
                && cmd != CMD_VLAN_ADD
                && cmd != CMD_VLAN_DEL
                && cmd != CMD_ROUTE6_ADD
                && cmd != CMD_ROUTE6_DEL
                && cmd != CMD_TUNNEL_ADD
                && cmd != CMD_TUNNEL_DEL
                && cmd != CMD_VXLAN_ADD
                && cmd != CMD_VXLAN_DEL
                && cmd != CMD_NAT6_ADD
                && cmd != CMD_NAT6_DEL
                && cmd != CMD_SRV6_SID_ADD
                && cmd != CMD_SRV6_SID_DEL,
        );
        let payload = [0u8; 16];
        assert!(decode(cmd, &payload) == Err(ConfigError::Malformed));
    }

    #[kani::proof]
    fn verify_decode_route_del_ignores_next_hop() {
        let mut add = [0u8; 11];
        add[0] = 10;
        add[4] = 8;
        add[9] = 1;
        add[10] = 1;

        let mut del = add;
        del[5..9].copy_from_slice(&[1, 2, 3, 4]);
        del[9] = 9;

        match (decode(CMD_ROUTE_ADD, &add), decode(CMD_ROUTE_DEL, &del)) {
            (
                Ok(ConfigOp::RouteAdd(a)),
                Ok(ConfigOp::RouteDel {
                    network,
                    prefix_len,
                    vrf,
                }),
            ) => {
                assert!(a.network == network);
                assert!(a.prefix_len == prefix_len);
                // The VRF is part of identity, so delete must carry it.
                assert!(a.vrf == vrf);
                assert!(vrf == 1);
            }
            _ => panic!("decode failed"),
        }
    }

    /// The same prefix in two VRFs decodes to two distinct intents; a
    /// delete in one VRF must not be accepted as a delete in the other.
    #[kani::proof]
    fn verify_decode_route_vrf_partitions_identity() {
        let mut data = [0u8; 11];
        data[0] = 10;
        data[4] = 8;
        data[10] = 0;
        let zero = decode_route(&data).unwrap();

        data[10] = 1;
        let one = decode_route(&data).unwrap();

        assert!(zero.network == one.network);
        assert!(zero.prefix_len == one.prefix_len);
        assert!(zero.vrf != one.vrf);
    }

    #[kani::proof]
    // Runaway-audit annotation (2026-12-23): the encode loop below
    // copies the two /128 addresses 16 bytes each — 16 trips,
    // above the sweep's --default-unwind 10. Under 0.67 it
    // silently truncated at 10, so the roundtrip only ever
    // covered the first 10 bytes of each address — vacuous.
    // 16 iterations + 1 = 17.
    #[kani::unwind(17)]
    fn verify_decode_route6_roundtrip() {
        let network: [u8; 16] = [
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
        ];
        let prefix_len: u8 = kani::any();
        kani::assume(prefix_len <= 128);
        kani::assume(is_canonical_network6(&network, prefix_len));
        let next_hop: [u8; 16] = [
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
        ];
        let port: u8 = kani::any();
        let vrf: u8 = kani::any();
        kani::assume((vrf as usize) < MAX_VRFS);

        let mut data = [0u8; 35];
        let mut i = 0;
        while i < 16 {
            data[i] = network[i];
            data[17 + i] = next_hop[i];
            i += 1;
        }
        data[16] = prefix_len;
        data[33] = port;
        data[34] = vrf;

        let route = decode_route6(&data).unwrap();
        assert!(route.network == network);
        assert!(route.prefix_len == prefix_len);
        assert!(route.next_hop == next_hop);
        assert!(route.port == port);
        assert!(route.vrf == vrf);
    }

    #[kani::proof]
    fn verify_decode_route6_rejects_short_or_bad_prefix() {
        let short = [0u8; 34];
        assert!(decode_route6(&short) == Err(ConfigError::Malformed));

        let mut bad = [0u8; 35];
        bad[16] = 129;
        assert!(decode_route6(&bad) == Err(ConfigError::Malformed));
    }

    #[kani::proof]
    fn verify_decode_route6_rejects_host_bits() {
        let mut data = [0u8; 35];
        data[0] = 0x20;
        data[16] = 16; // /16: bytes 2..16 are host bits and must be zero
        data[2] = 0x01;
        assert!(decode_route6(&data) == Err(ConfigError::Malformed));
    }

    #[kani::proof]
    fn verify_decode_route6_rejects_vrf_out_of_range() {
        let vrf: u8 = kani::any();
        kani::assume((vrf as usize) >= MAX_VRFS);
        let mut data = [0u8; 35];
        data[16] = 0;
        data[34] = vrf;
        assert!(decode_route6(&data) == Err(ConfigError::Malformed));
    }

    #[kani::proof]
    fn verify_decode_tunnel_roundtrip() {
        let network: [u8; 4] = [kani::any(), kani::any(), kani::any(), kani::any()];
        let prefix_len: u8 = kani::any();
        kani::assume(prefix_len <= 32);
        kani::assume(is_canonical_network(&network, prefix_len));
        let endpoint: [u8; 4] = [kani::any(), kani::any(), kani::any(), kani::any()];
        let vrf: u8 = kani::any();
        kani::assume((vrf as usize) < MAX_VRFS);

        let data = [
            network[0],
            network[1],
            network[2],
            network[3],
            prefix_len,
            endpoint[0],
            endpoint[1],
            endpoint[2],
            endpoint[3],
            vrf,
        ];
        let rule = decode_tunnel(&data).unwrap();
        assert!(rule.network == network);
        assert!(rule.prefix_len == prefix_len);
        assert!(rule.endpoint == endpoint);
        assert!(rule.vrf == vrf);
    }

    #[kani::proof]
    fn verify_decode_tunnel_rejects_bad_input() {
        let short = [0u8; 9];
        assert!(decode_tunnel(&short) == Err(ConfigError::Malformed));

        let mut bad_prefix = [0u8; 10];
        bad_prefix[4] = 33;
        assert!(decode_tunnel(&bad_prefix) == Err(ConfigError::Malformed));

        let mut host_bits = [0u8; 10];
        host_bits[0] = 8;
        host_bits[4] = 24;
        host_bits[3] = 1; // host bit below a /24 prefix
        assert!(decode_tunnel(&host_bits) == Err(ConfigError::Malformed));

        let mut bad_vrf = [0u8; 10];
        bad_vrf[4] = 0;
        bad_vrf[9] = 255;
        assert!(decode_tunnel(&bad_vrf) == Err(ConfigError::Malformed));
    }

    #[kani::proof]
    fn verify_decode_nat6_roundtrip() {
        let old_ip6: [u8; 16] = [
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
        ];
        let new_ip6: [u8; 16] = [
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
        ];
        kani::assume(old_ip6 != new_ip6);
        let direction_byte: u8 = kani::any();
        kani::assume(direction_byte <= 1);

        let mut data = [0u8; 33];
        data[..16].copy_from_slice(&old_ip6);
        data[16..32].copy_from_slice(&new_ip6);
        data[32] = direction_byte;

        let rule = decode_nat6(&data).unwrap();
        assert!(rule.old_ip6 == old_ip6);
        assert!(rule.new_ip6 == new_ip6);
        assert!(rule.direction.as_u8() == direction_byte);
    }

    #[kani::proof]
    fn verify_decode_nat6_rejects_bad_input() {
        let short = [0u8; 32];
        assert!(decode_nat6(&short) == Err(ConfigError::Malformed));

        // Unknown direction.
        let mut bad_dir = [0u8; 33];
        bad_dir[0] = 1;
        bad_dir[16] = 2;
        bad_dir[32] = 2;
        assert!(decode_nat6(&bad_dir) == Err(ConfigError::Malformed));

        // Identity rule.
        let mut identity = [0u8; 33];
        identity[0] = 1;
        identity[16] = 1;
        identity[32] = 0;
        assert!(decode_nat6(&identity) == Err(ConfigError::Malformed));
    }

    #[kani::proof]
    fn verify_decode_srv6_sid_roundtrip() {
        let sid: [u8; 16] = [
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
        ];
        let flavor: u8 = kani::any();
        let port: u8 = kani::any();
        kani::assume(flavor <= 1);

        let mut data = [0u8; 18];
        data[..16].copy_from_slice(&sid);
        data[16] = flavor;
        data[17] = port;
        let decoded = decode_srv6_sid(&data).unwrap();
        assert!(decoded.sid == sid);
        let expected = if flavor == 0 {
            crate::srv6::Srv6Flavor::End
        } else {
            crate::srv6::Srv6Flavor::EndX { port }
        };
        assert!(decoded.flavor == expected);

        let short = [0u8; 17];
        assert!(decode_srv6_sid(&short) == Err(ConfigError::Malformed));
        let mut bad = [0u8; 18];
        bad[16] = 2;
        assert!(decode_srv6_sid(&bad) == Err(ConfigError::Malformed));
    }

    #[kani::proof]
    fn verify_decode_vxlan_roundtrip() {
        let vlan: u16 = kani::any();
        kani::assume(vlan == 0 || crate::vlan::valid_vid(vlan));
        let vni: u32 = kani::any();
        kani::assume(vni <= 0xFF_FFFF);
        let endpoint: [u8; 4] = [kani::any(), kani::any(), kani::any(), kani::any()];

        let data = [
            (vlan >> 8) as u8,
            vlan as u8,
            (vni >> 16) as u8,
            (vni >> 8) as u8,
            vni as u8,
            0,
            endpoint[0],
            endpoint[1],
            endpoint[2],
            endpoint[3],
        ];
        let rule = decode_vxlan(&data).unwrap();
        assert!(rule.vlan == vlan);
        assert!(rule.vni == vni);
        assert!(rule.endpoint == endpoint);
    }

    #[kani::proof]
    fn verify_decode_vxlan_rejects_bad_input() {
        let short = [0u8; 9];
        assert!(decode_vxlan(&short) == Err(ConfigError::Malformed));

        // Reserved VLAN id.
        let mut bad_vlan = [0u8; 10];
        bad_vlan[0] = 0x0F;
        bad_vlan[1] = 0xFF; // 4095
        assert!(decode_vxlan(&bad_vlan) == Err(ConfigError::Malformed));

        // (The VNI bound is structural: three wire bytes cannot
        // express more than 24 bits, so no payload can exceed it.
        // The decoder's check is defense in depth for the struct API.)
    }

    #[kani::proof]
    fn verify_decode_vlan_roundtrip() {
        let vid: u16 = kani::any();
        kani::assume(crate::vlan::valid_vid(vid));
        let port: u8 = kani::any();
        let mode: u8 = kani::any();
        kani::assume(mode <= 1);

        let data = [port, (vid >> 8) as u8, vid as u8, mode];
        let rule = decode_vlan(&data).unwrap();
        assert!(rule.port == port);
        assert!(rule.vid == vid);
        assert!(rule.mode.as_u8() == mode);
    }

    #[kani::proof]
    fn verify_decode_vlan_rejects_bad_vid_or_mode() {
        let short = [0u8; 3];
        assert!(decode_vlan(&short) == Err(ConfigError::Malformed));

        // VID 0 and 4095 are reserved.
        assert!(decode_vlan(&[0, 0, 0, 1]) == Err(ConfigError::Malformed));
        assert!(decode_vlan(&[0, 0x0F, 0xFF, 1]) == Err(ConfigError::Malformed));

        // Unknown mode.
        assert!(decode_vlan(&[0, 0, 10, 2]) == Err(ConfigError::Malformed));

        // Valid boundary values.
        assert!(decode_vlan(&[0, 0, 1, 1]).is_ok());
        assert!(decode_vlan(&[0, 0x0F, 0xFE, 0]).is_ok());
    }

    /// Add and delete decode the same `(port, vid)` identity even when
    /// the delete names a different mode.
    #[kani::proof]
    fn verify_decode_vlan_del_identity_ignores_mode() {
        let add = [2u8, 0, 42, 1];
        let del = [2u8, 0, 42, 0];
        match (decode(CMD_VLAN_ADD, &add), decode(CMD_VLAN_DEL, &del)) {
            (Ok(ConfigOp::VlanAdd(a)), Ok(ConfigOp::VlanDel { port, vid })) => {
                assert!(a.port == port);
                assert!(a.vid == vid);
                assert!(a.vid == 42);
            }
            _ => panic!("decode failed"),
        }
    }

    #[kani::proof]
    fn verify_decode_redirect_roundtrip() {
        // mask=0x0000000F, value=0x00000002, port=1, queue=3, vrf=0
        let payload = [0x0F, 0, 0, 0, 0x02, 0, 0, 0, 1, 3, 0];
        match decode(CMD_REDIRECT_ADD, &payload) {
            Ok(ConfigOp::RedirectAdd(rule)) => {
                assert!(rule.mask == 0x0F);
                assert!(rule.value == 0x02);
                assert!(rule.port == 1);
                assert!(rule.queue == 3);
                assert!(rule.vrf == 0);
            }
            _ => panic!("decode failed"),
        }
        // Delete by identity: [mask:4][value:4][vrf:1].
        let del = [0x0F, 0, 0, 0, 0x02, 0, 0, 0, 0];
        match decode(CMD_REDIRECT_DEL, &del) {
            Ok(ConfigOp::RedirectDel { mask, value, vrf }) => {
                assert!(mask == 0x0F && value == 0x02 && vrf == 0);
            }
            _ => panic!("decode failed"),
        }
    }

    #[kani::proof]
    fn verify_decode_redirect_rejects_malformed() {
        // Short payload.
        assert!(decode(CMD_REDIRECT_ADD, &[0; 10]) == Err(ConfigError::Malformed));
        assert!(decode(CMD_REDIRECT_DEL, &[0; 8]) == Err(ConfigError::Malformed));
        // Value with bits outside the mask can never match.
        let bad_value = [0x0F, 0, 0, 0, 0x20, 0, 0, 0, 0, 0, 0];
        assert!(decode(CMD_REDIRECT_ADD, &bad_value) == Err(ConfigError::Malformed));
        // Out-of-range VRF.
        let bad_vrf = [0x0F, 0, 0, 0, 0x02, 0, 0, 0, 0, 0, 16];
        assert!(decode(CMD_REDIRECT_ADD, &bad_vrf) == Err(ConfigError::Malformed));
        // Non-canonical delete identity.
        let bad_del = [0x0F, 0, 0, 0, 0x20, 0, 0, 0, 0];
        assert!(decode(CMD_REDIRECT_DEL, &bad_del) == Err(ConfigError::Malformed));
    }
}
