//! Network client API — send/receive Ethernet frames via the net0 service
//!
//! Uses a shared-memory packet ring for zero-copy frame transfer.
//!
//! Data-plane operations ([`NetClient`]) are available to any process
//! the kernel's manifest check permits to reach `net0`. Configuration
//! is capability-mediated: [`NetControl`] talks to the driver directly
//! and is only accepted from the kernel-registered PolicyServer, while
//! [`NetConfig`] is the mediated path ordinary session members use
//! (the policy server authenticates the caller and forwards).

use crate::ipc;
use crate::memory;
use crate::services;
use crate::types::{ProcessId, SyscallError};

/// NIC information returned by `NetClient::info()`
pub struct NetInfo {
    pub mac: [u8; 6],
    pub link_up: bool,
    pub ip: [u8; 4],
}

/// Result of an IP send operation
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendIpError {
    /// ARP resolution needed — driver sent a request, caller should retry
    ArpNeeded,
    /// Send failed at the NIC level
    SendFailed,
    /// Syscall-level error
    Syscall(SyscallError),
}

const NET_CMD_INFO: u8 = 1;
const NET_CMD_REGISTER: u8 = 4;
const NET_CMD_TX_READY: u8 = 5;
const NET_CMD_RX_POLL: u8 = 6;
const NET_CMD_IP_SEND: u8 = 7;
const NET_CMD_ARP_TABLE: u8 = 8;
const NET_CMD_UNREGISTER: u8 = 9;

// Ring layout constants (must match net-driver/src/ring.rs)
const RING_PAGES: u64 = 2;
const TX_SLOT_OFFSET: usize = 0x0800;
const RX_SLOT_OFFSET: usize = 0x1000;
const SLOT_DATA_OFFSET: usize = 16;
const SLOT_MAX_DATA: usize = 2032;

// Virtual address for the client-side ring mapping
const NET_RING_VADDR: u64 = 0x202_0000;

pub struct NetClient {
    server_pid: ProcessId,
    ring_vaddr: usize,
    cap_idx: usize,
}

impl NetClient {
    /// Connect to net0, allocate shared ring, register with driver.
    pub fn connect() -> Result<Self, SyscallError> {
        let server_raw = services::lookup(b"net0")?;
        let server_pid = ProcessId::new(server_raw);

        // Allocate 2-page shared memory region
        let (cap_idx, phys_addr) = memory::shm_create(NET_RING_VADDR, RING_PAGES)?;

        // Zero the ring
        unsafe {
            core::ptr::write_bytes(NET_RING_VADDR as *mut u8, 0, RING_PAGES as usize * 4096);
        }

        // Grant our SHM capability to the net-driver
        let granted_cap = memory::grant(server_raw, cap_idx as u64)?;

        // Register with net-driver: send granted_cap + phys_addr
        let mut req = [0u8; 16];
        req[0] = NET_CMD_REGISTER;
        req[1..3].copy_from_slice(&(granted_cap as u16).to_le_bytes());
        req[3..11].copy_from_slice(&phys_addr.to_le_bytes());

        let reply = ipc::call(server_pid, &req[..11])?;
        if reply.data[0] != 0 {
            return Err(SyscallError::InvalidArgument);
        }

        Ok(NetClient {
            server_pid,
            ring_vaddr: NET_RING_VADDR as usize,
            cap_idx,
        })
    }

    /// Send a raw Ethernet frame (up to 2032 bytes).
    pub fn send_frame(&self, frame: &[u8]) -> Result<(), SyscallError> {
        if frame.is_empty() || frame.len() > SLOT_MAX_DATA {
            return Err(SyscallError::InvalidArgument);
        }

        // Write frame to TX slot
        let slot_ptr = (self.ring_vaddr + TX_SLOT_OFFSET) as *mut u8;
        unsafe {
            // Write length
            core::ptr::copy_nonoverlapping(
                &(frame.len() as u16).to_le_bytes() as *const u8,
                slot_ptr,
                2,
            );
            // Write data
            core::ptr::copy_nonoverlapping(
                frame.as_ptr(),
                slot_ptr.add(SLOT_DATA_OFFSET),
                frame.len(),
            );
            // Set tx_ready flag in header
            core::ptr::write_volatile(self.ring_vaddr as *mut u8, 1);
        }

        // Notify driver
        let reply = ipc::call(self.server_pid, &[NET_CMD_TX_READY])?;
        if reply.data[0] != 0 {
            return Err(SyscallError::InvalidArgument);
        }

        Ok(())
    }

    /// Try to receive a frame. Returns the number of bytes copied, or None.
    pub fn recv_frame(&self, buf: &mut [u8]) -> Result<Option<usize>, SyscallError> {
        let reply = ipc::call(self.server_pid, &[NET_CMD_RX_POLL])?;
        if reply.data[0] != 0 {
            return Ok(None); // No packet available
        }

        // Read from RX slot
        let slot_ptr = (self.ring_vaddr + RX_SLOT_OFFSET) as *const u8;
        let len = unsafe {
            let mut len_bytes = [0u8; 2];
            core::ptr::copy_nonoverlapping(slot_ptr, len_bytes.as_mut_ptr(), 2);
            u16::from_le_bytes(len_bytes) as usize
        };

        let copy_len = len.min(buf.len()).min(SLOT_MAX_DATA);
        if copy_len > 0 {
            unsafe {
                core::ptr::copy_nonoverlapping(
                    slot_ptr.add(SLOT_DATA_OFFSET),
                    buf.as_mut_ptr(),
                    copy_len,
                );
            }
        }

        // Clear rx_ready flag
        unsafe {
            core::ptr::write_volatile((self.ring_vaddr as *mut u8).add(1), 0);
        }

        Ok(Some(copy_len))
    }

    /// Send an IP packet — the driver prepends Ethernet + IPv4 headers.
    /// If the destination MAC is unknown, the driver sends an ARP request
    /// and returns `ArpNeeded`; the caller should retry after a short delay.
    pub fn send_ip(
        &self,
        dst_ip: [u8; 4],
        protocol: u8,
        payload: &[u8],
    ) -> Result<(), SendIpError> {
        let meta_len = 4 + 1 + payload.len();
        if meta_len > SLOT_MAX_DATA {
            return Err(SendIpError::Syscall(SyscallError::InvalidArgument));
        }

        let slot_ptr = (self.ring_vaddr + TX_SLOT_OFFSET) as *mut u8;
        unsafe {
            core::ptr::copy_nonoverlapping(
                &(meta_len as u16).to_le_bytes() as *const u8,
                slot_ptr,
                2,
            );
            core::ptr::copy_nonoverlapping(dst_ip.as_ptr(), slot_ptr.add(SLOT_DATA_OFFSET), 4);
            core::ptr::write(slot_ptr.add(SLOT_DATA_OFFSET + 4), protocol);
            if !payload.is_empty() {
                core::ptr::copy_nonoverlapping(
                    payload.as_ptr(),
                    slot_ptr.add(SLOT_DATA_OFFSET + 5),
                    payload.len(),
                );
            }
            core::ptr::write_volatile(self.ring_vaddr as *mut u8, 1);
        }

        let reply = ipc::call(self.server_pid, &[NET_CMD_IP_SEND]).map_err(SendIpError::Syscall)?;
        match reply.data[0] {
            0 => Ok(()),
            3 => Err(SendIpError::ArpNeeded),
            _ => Err(SendIpError::SendFailed),
        }
    }

    /// Query the driver's ARP table. Returns up to 5 entries as (ip, mac) pairs.
    pub fn arp_table(&self) -> Result<[([u8; 4], [u8; 6], bool); 5], SyscallError> {
        let reply = ipc::call(self.server_pid, &[NET_CMD_ARP_TABLE])?;
        let mut entries = [([0u8; 4], [0u8; 6], false); 5];
        let mut off = 0;
        let mut idx = 0;
        let reply_len = reply.len as usize;
        while off + 11 <= reply_len && idx < 5 {
            if reply.data[off] == 1 {
                entries[idx]
                    .0
                    .copy_from_slice(&reply.data[off + 1..off + 5]);
                entries[idx]
                    .1
                    .copy_from_slice(&reply.data[off + 5..off + 11]);
                entries[idx].2 = true;
                idx += 1;
            }
            off += 11;
        }
        Ok(entries)
    }

    /// Get NIC info (MAC address, link status, IP address).
    pub fn info(&self) -> Result<NetInfo, SyscallError> {
        let reply = ipc::call(self.server_pid, &[NET_CMD_INFO])?;
        let mut mac = [0u8; 6];
        mac.copy_from_slice(&reply.data[0..6]);
        let link_up = reply.data[6] != 0;
        let mut ip = [0u8; 4];
        if reply.len >= 12 {
            ip.copy_from_slice(&reply.data[8..12]);
        }
        Ok(NetInfo { mac, link_up, ip })
    }
}

// ---------------------------------------------------------------------------
// Control plane
// ---------------------------------------------------------------------------

/// Configuration opcodes (must match `libdatapath::config`).
const CMD_ROUTE_ADD: u8 = 0x20;
const CMD_ROUTE_DEL: u8 = 0x21;
const CMD_NAPT_ADD: u8 = 0x22;
const CMD_NAPT_DEL: u8 = 0x23;
const CMD_NAT_ADD: u8 = 0x24;
const CMD_NAT_DEL: u8 = 0x25;
const CMD_VLAN_ADD: u8 = 0x26;
const CMD_VLAN_DEL: u8 = 0x27;
const CMD_ROUTE6_ADD: u8 = 0x28;
const CMD_ROUTE6_DEL: u8 = 0x29;
const CMD_TUNNEL_ADD: u8 = 0x2A;
const CMD_TUNNEL_DEL: u8 = 0x2B;
const CMD_VXLAN_ADD: u8 = 0x2C;
const CMD_VXLAN_DEL: u8 = 0x2D;
const CMD_NAT6_ADD: u8 = 0x2E;
const CMD_NAT6_DEL: u8 = 0x2F;
const CMD_SRV6_SID_ADD: u8 = 0x30;
const CMD_SRV6_SID_DEL: u8 = 0x31;
const CMD_REDIRECT_ADD: u8 = 0x32;
const CMD_REDIRECT_DEL: u8 = 0x33;

/// Policy-server forwarding command (policy endpoint, not net0).
const POLICY_CMD_NET_CONFIG: u8 = 0x30;

const STATUS_OK: u8 = 0;
const STATUS_DENIED: u8 = 1;
const STATUS_TABLE_FULL: u8 = 2;
const STATUS_NOT_FOUND: u8 = 3;
const STATUS_MALFORMED: u8 = 4;
/// Broker-local failure (policy server could not reach `net0`). Distinct
/// from the driver's status codes so a transport failure is never
/// reported as a full table.
const STATUS_UNAVAILABLE: u8 = 5;

/// One forwarding route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteConfig {
    pub network: [u8; 4],
    pub prefix_len: u8,
    pub next_hop: [u8; 4],
    pub port: u8,
    /// Routing domain (`0..libdatapath::fib::MAX_VRFS`).
    pub vrf: u8,
}

/// One IPv6 forwarding route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Route6Config {
    pub network: [u8; 16],
    pub prefix_len: u8,
    pub next_hop: [u8; 16],
    pub port: u8,
    /// Routing domain (`0..libdatapath::fib::MAX_VRFS`).
    pub vrf: u8,
}

/// One NAPT rule: translate `internal_net/prefix_len` to `external_ip`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NaptConfig {
    pub internal_net: [u8; 4],
    pub prefix_len: u8,
    pub external_ip: [u8; 4],
}

/// Direction of a static 1:1 NAT rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NatDirection {
    Src,
    Dst,
}

/// One static NAT rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NatConfig {
    pub old_ip: [u8; 4],
    pub new_ip: [u8; 4],
    pub direction: NatDirection,
}

/// One IP-in-IP tunnel rule: packets for `network/prefix_len` (in
/// `vrf`) are encapsulated toward `endpoint`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TunnelConfig {
    pub network: [u8; 4],
    pub prefix_len: u8,
    pub endpoint: [u8; 4],
    pub vrf: u8,
}

/// One IPv6 NAT rule: `old_ip6` becomes `new_ip6` in the chosen
/// direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Nat6Config {
    pub old_ip6: [u8; 16],
    pub new_ip6: [u8; 16],
    /// 0 for source translation, 1 for destination translation.
    pub direction: u8,
}

/// One VXLAN rule: frames of `vlan` are tunneled with `vni` toward
/// `endpoint`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VxlanConfig {
    /// 0 names the untagged domain.
    pub vlan: u16,
    /// 24-bit VXLAN network identifier.
    pub vni: u32,
    pub endpoint: [u8; 4],
}

/// How a port carries a VLAN.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VlanMode {
    /// Untagged: frames cross the port without a tag.
    Access,
    /// Tagged: frames cross the port with an 802.1Q tag.
    Trunk,
}

/// One `(port, vid)` VLAN membership rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VlanConfig {
    pub port: u8,
    pub vid: u16,
    pub mode: VlanMode,
}

/// Outcome of a configuration request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlError {
    /// Caller is not allowed to configure the router.
    Denied,
    /// The destination table has no free slot.
    TableFull,
    /// The rule to delete was not present.
    NotFound,
    /// Payload was rejected by the driver (bad prefix, non-canonical
    /// network, unknown direction, ...).
    Malformed,
    /// Service lookup or IPC failed.
    Unavailable,
    Syscall(SyscallError),
}

fn status_to_result(status: u8) -> Result<(), ControlError> {
    match status {
        STATUS_OK => Ok(()),
        STATUS_DENIED => Err(ControlError::Denied),
        STATUS_TABLE_FULL => Err(ControlError::TableFull),
        STATUS_NOT_FOUND => Err(ControlError::NotFound),
        STATUS_UNAVAILABLE => Err(ControlError::Unavailable),
        STATUS_MALFORMED => Err(ControlError::Malformed),
        _ => Err(ControlError::Malformed),
    }
}

fn encode_route(cmd: u8, route: &RouteConfig) -> [u8; 12] {
    let mut buf = [0u8; 12];
    buf[0] = cmd;
    buf[1..5].copy_from_slice(&route.network);
    buf[5] = route.prefix_len;
    buf[6..10].copy_from_slice(&route.next_hop);
    buf[10] = route.port;
    buf[11] = route.vrf;
    buf
}

fn encode_route6(cmd: u8, route: &Route6Config) -> [u8; 36] {
    let mut buf = [0u8; 36];
    buf[0] = cmd;
    buf[1..17].copy_from_slice(&route.network);
    buf[17] = route.prefix_len;
    buf[18..34].copy_from_slice(&route.next_hop);
    buf[34] = route.port;
    buf[35] = route.vrf;
    buf
}

fn encode_napt(cmd: u8, rule: &NaptConfig) -> [u8; 10] {
    let mut buf = [0u8; 10];
    buf[0] = cmd;
    buf[1..5].copy_from_slice(&rule.internal_net);
    buf[5] = rule.prefix_len;
    buf[6..10].copy_from_slice(&rule.external_ip);
    buf
}

fn encode_nat(cmd: u8, rule: &NatConfig) -> [u8; 10] {
    let mut buf = [0u8; 10];
    buf[0] = cmd;
    buf[1..5].copy_from_slice(&rule.old_ip);
    buf[5..9].copy_from_slice(&rule.new_ip);
    buf[9] = match rule.direction {
        NatDirection::Src => 0,
        NatDirection::Dst => 1,
    };
    buf
}

/// VLAN wire layout: `[port:1][vid:2][mode:1]`. Delete carries the same
/// layout; the driver ignores the mode because identity is `(port, vid)`.
fn encode_vlan(cmd: u8, rule: &VlanConfig) -> [u8; 5] {
    let mut buf = [0u8; 5];
    buf[0] = cmd;
    buf[1] = rule.port;
    buf[2] = (rule.vid >> 8) as u8;
    buf[3] = rule.vid as u8;
    buf[4] = match rule.mode {
        VlanMode::Access => 0,
        VlanMode::Trunk => 1,
    };
    buf
}

/// Tunnel wire layout: `[network:4][prefix_len:1][endpoint:4][vrf:1]`.
/// Delete carries the same layout; the driver ignores the endpoint
/// because identity is `(network, prefix_len, vrf)`.
fn encode_tunnel(cmd: u8, rule: &TunnelConfig) -> [u8; 11] {
    let mut buf = [0u8; 11];
    buf[0] = cmd;
    buf[1..5].copy_from_slice(&rule.network);
    buf[5] = rule.prefix_len;
    buf[6..10].copy_from_slice(&rule.endpoint);
    buf[10] = rule.vrf;
    buf
}

/// VXLAN wire layout: `[vlan:2][vni:4][endpoint:4]`. Delete carries
/// the same layout; the driver ignores the endpoint because identity
/// is `(vlan, vni)`.
fn encode_vxlan(cmd: u8, rule: &VxlanConfig) -> [u8; 11] {
    let mut buf = [0u8; 11];
    buf[0] = cmd;
    buf[1] = (rule.vlan >> 8) as u8;
    buf[2] = rule.vlan as u8;
    buf[3] = (rule.vni >> 16) as u8;
    buf[4] = (rule.vni >> 8) as u8;
    buf[5] = rule.vni as u8;
    buf[6..10].copy_from_slice(&rule.endpoint);
    buf
}

/// NAT6 wire layout: `[old_ip6:16][new_ip6:16][direction:1]`.
fn encode_nat6(cmd: u8, rule: &Nat6Config) -> [u8; 34] {
    let mut buf = [0u8; 34];
    buf[0] = cmd;
    buf[1..17].copy_from_slice(&rule.old_ip6);
    buf[17..33].copy_from_slice(&rule.new_ip6);
    buf[33] = rule.direction;
    buf
}

/// One SRv6 local SID: packets addressed to this segment are
/// End-processed. `flavor` is 0 for the plain End behavior and 1 for
/// End.X (L3 cross-connect out `port`, ignored for End).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Srv6SidConfig {
    pub sid: [u8; 16],
    pub flavor: u8,
    pub port: u8,
}

/// SRv6 SID wire layout: `[sid:16][flavor:1][port:1]`.
fn encode_srv6_sid(cmd: u8, rule: &Srv6SidConfig) -> [u8; 19] {
    let mut buf = [0u8; 19];
    buf[0] = cmd;
    buf[1..17].copy_from_slice(&rule.sid);
    buf[17] = rule.flavor;
    buf[18] = rule.port;
    buf
}

/// One redirect steering rule (SYNTHOS-079): frames whose receive
/// hash satisfies `(hash & mask) == value` in `vrf` are
/// cross-connected out `port` toward `queue` without traversing the
/// L3 pipeline. `mask == 0` matches every packet in the VRF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RedirectConfig {
    pub mask: u32,
    pub value: u32,
    pub port: u8,
    pub queue: u8,
    pub vrf: u8,
}

/// Redirect add wire layout: `[mask:4][value:4][port:1][queue:1][vrf:1]`.
fn encode_redirect_add(cmd: u8, rule: &RedirectConfig) -> [u8; 12] {
    let mut buf = [0u8; 12];
    buf[0] = cmd;
    buf[1..5].copy_from_slice(&rule.mask.to_le_bytes());
    buf[5..9].copy_from_slice(&rule.value.to_le_bytes());
    buf[9] = rule.port;
    buf[10] = rule.queue;
    buf[11] = rule.vrf;
    buf
}

/// Redirect delete wire layout: `[mask:4][value:4][vrf:1]` (the target
/// fields are irrelevant to the delete).
fn encode_redirect_del(cmd: u8, mask: u32, value: u32, vrf: u8) -> [u8; 10] {
    let mut buf = [0u8; 10];
    buf[0] = cmd;
    buf[1..5].copy_from_slice(&mask.to_le_bytes());
    buf[5..9].copy_from_slice(&value.to_le_bytes());
    buf[9] = vrf;
    buf
}

/// Direct control client for the `net0` driver.
///
/// The driver accepts these commands only from the kernel-registered
/// PolicyServer. Ordinary clients should use [`NetConfig`], which the
/// policy server authenticates and forwards.
pub struct NetControl {
    server_pid: ProcessId,
}

impl NetControl {
    pub fn connect() -> Result<Self, ControlError> {
        let pid = services::lookup(b"net0").map_err(|_| ControlError::Unavailable)?;
        Ok(NetControl {
            server_pid: ProcessId::new(pid),
        })
    }

    fn call(&self, request: &[u8]) -> Result<(), ControlError> {
        let reply = ipc::call(self.server_pid, request).map_err(ControlError::Syscall)?;
        if reply.len == 0 {
            return Err(ControlError::Malformed);
        }
        status_to_result(reply.data[0])
    }

    pub fn route_add(&self, route: &RouteConfig) -> Result<(), ControlError> {
        self.call(&encode_route(CMD_ROUTE_ADD, route))
    }

    pub fn route_del(&self, network: [u8; 4], prefix_len: u8, vrf: u8) -> Result<(), ControlError> {
        let route = RouteConfig {
            network,
            prefix_len,
            next_hop: [0; 4],
            port: 0,
            vrf,
        };
        self.call(&encode_route(CMD_ROUTE_DEL, &route))
    }

    pub fn route6_add(&self, route: &Route6Config) -> Result<(), ControlError> {
        self.call(&encode_route6(CMD_ROUTE6_ADD, route))
    }

    pub fn route6_del(
        &self,
        network: [u8; 16],
        prefix_len: u8,
        vrf: u8,
    ) -> Result<(), ControlError> {
        let route = Route6Config {
            network,
            prefix_len,
            next_hop: [0; 16],
            port: 0,
            vrf,
        };
        self.call(&encode_route6(CMD_ROUTE6_DEL, &route))
    }

    pub fn napt_add(&self, rule: &NaptConfig) -> Result<(), ControlError> {
        self.call(&encode_napt(CMD_NAPT_ADD, rule))
    }

    pub fn napt_del(&self, rule: &NaptConfig) -> Result<(), ControlError> {
        self.call(&encode_napt(CMD_NAPT_DEL, rule))
    }

    pub fn nat_add(&self, rule: &NatConfig) -> Result<(), ControlError> {
        self.call(&encode_nat(CMD_NAT_ADD, rule))
    }

    pub fn nat_del(&self, rule: &NatConfig) -> Result<(), ControlError> {
        self.call(&encode_nat(CMD_NAT_DEL, rule))
    }

    pub fn vlan_add(&self, rule: &VlanConfig) -> Result<(), ControlError> {
        self.call(&encode_vlan(CMD_VLAN_ADD, rule))
    }

    pub fn vlan_del(&self, port: u8, vid: u16) -> Result<(), ControlError> {
        self.call(&encode_vlan(
            CMD_VLAN_DEL,
            &VlanConfig {
                port,
                vid,
                mode: VlanMode::Access,
            },
        ))
    }

    pub fn tunnel_add(&self, rule: &TunnelConfig) -> Result<(), ControlError> {
        self.call(&encode_tunnel(CMD_TUNNEL_ADD, rule))
    }

    pub fn tunnel_del(
        &self,
        network: [u8; 4],
        prefix_len: u8,
        vrf: u8,
    ) -> Result<(), ControlError> {
        self.call(&encode_tunnel(
            CMD_TUNNEL_DEL,
            &TunnelConfig {
                network,
                prefix_len,
                endpoint: [0; 4],
                vrf,
            },
        ))
    }

    pub fn vxlan_add(&self, rule: &VxlanConfig) -> Result<(), ControlError> {
        self.call(&encode_vxlan(CMD_VXLAN_ADD, rule))
    }

    pub fn vxlan_del(&self, vlan: u16, vni: u32) -> Result<(), ControlError> {
        self.call(&encode_vxlan(
            CMD_VXLAN_DEL,
            &VxlanConfig {
                vlan,
                vni,
                endpoint: [0; 4],
            },
        ))
    }

    pub fn nat6_add(&self, rule: &Nat6Config) -> Result<(), ControlError> {
        self.call(&encode_nat6(CMD_NAT6_ADD, rule))
    }

    pub fn nat6_del(&self, rule: &Nat6Config) -> Result<(), ControlError> {
        self.call(&encode_nat6(CMD_NAT6_DEL, rule))
    }

    pub fn srv6_sid_add(&self, sid: &Srv6SidConfig) -> Result<(), ControlError> {
        self.call(&encode_srv6_sid(CMD_SRV6_SID_ADD, sid))
    }

    pub fn srv6_sid_del(&self, sid: &[u8; 16]) -> Result<(), ControlError> {
        self.call(&encode_srv6_sid(
            CMD_SRV6_SID_DEL,
            &Srv6SidConfig {
                sid: *sid,
                flavor: 0,
                port: 0,
            },
        ))
    }

    /// Install a redirect steering rule (SYNTHOS-079).
    pub fn redirect_add(&self, rule: &RedirectConfig) -> Result<(), ControlError> {
        self.call(&encode_redirect_add(CMD_REDIRECT_ADD, rule))
    }

    /// Remove a redirect rule by its `(mask, value, vrf)` identity.
    pub fn redirect_del(&self, mask: u32, value: u32, vrf: u8) -> Result<(), ControlError> {
        self.call(&encode_redirect_del(CMD_REDIRECT_DEL, mask, value, vrf))
    }
}

/// Mediated control client.
///
/// Sends configuration requests to the policy server, which checks that
/// the caller belongs to an authenticated session and forwards to the
/// driver. This is the only path available to ordinary processes.
pub struct NetConfig {
    policy_pid: ProcessId,
}

impl NetConfig {
    pub fn connect() -> Result<Self, ControlError> {
        // Prefer the kernel-attested policy PID. The service name is
        // first-come and could be squatted; the kernel value is set by a
        // privileged registration and cleared on policy exit.
        match crate::policy::server_pid() {
            Some(pid) => Ok(NetConfig { policy_pid: pid }),
            None => {
                let pid = services::lookup(b"policy").map_err(|_| ControlError::Unavailable)?;
                Ok(NetConfig {
                    policy_pid: ProcessId::new(pid),
                })
            }
        }
    }

    fn call(&self, request: &[u8]) -> Result<(), ControlError> {
        if request.len() > 63 {
            return Err(ControlError::Malformed);
        }
        let mut buf = [0u8; 64];
        buf[0] = POLICY_CMD_NET_CONFIG;
        buf[1..1 + request.len()].copy_from_slice(request);
        let reply =
            ipc::call(self.policy_pid, &buf[..1 + request.len()]).map_err(ControlError::Syscall)?;
        if reply.len == 0 {
            return Err(ControlError::Malformed);
        }
        status_to_result(reply.data[0])
    }

    pub fn route_add(&self, route: &RouteConfig) -> Result<(), ControlError> {
        self.call(&encode_route(CMD_ROUTE_ADD, route))
    }

    pub fn route_del(&self, network: [u8; 4], prefix_len: u8, vrf: u8) -> Result<(), ControlError> {
        let route = RouteConfig {
            network,
            prefix_len,
            next_hop: [0; 4],
            port: 0,
            vrf,
        };
        self.call(&encode_route(CMD_ROUTE_DEL, &route))
    }

    pub fn route6_add(&self, route: &Route6Config) -> Result<(), ControlError> {
        self.call(&encode_route6(CMD_ROUTE6_ADD, route))
    }

    pub fn route6_del(
        &self,
        network: [u8; 16],
        prefix_len: u8,
        vrf: u8,
    ) -> Result<(), ControlError> {
        let route = Route6Config {
            network,
            prefix_len,
            next_hop: [0; 16],
            port: 0,
            vrf,
        };
        self.call(&encode_route6(CMD_ROUTE6_DEL, &route))
    }

    pub fn napt_add(&self, rule: &NaptConfig) -> Result<(), ControlError> {
        self.call(&encode_napt(CMD_NAPT_ADD, rule))
    }

    pub fn napt_del(&self, rule: &NaptConfig) -> Result<(), ControlError> {
        self.call(&encode_napt(CMD_NAPT_DEL, rule))
    }

    pub fn nat_add(&self, rule: &NatConfig) -> Result<(), ControlError> {
        self.call(&encode_nat(CMD_NAT_ADD, rule))
    }

    pub fn nat_del(&self, rule: &NatConfig) -> Result<(), ControlError> {
        self.call(&encode_nat(CMD_NAT_DEL, rule))
    }

    pub fn vlan_add(&self, rule: &VlanConfig) -> Result<(), ControlError> {
        self.call(&encode_vlan(CMD_VLAN_ADD, rule))
    }

    pub fn vlan_del(&self, port: u8, vid: u16) -> Result<(), ControlError> {
        self.call(&encode_vlan(
            CMD_VLAN_DEL,
            &VlanConfig {
                port,
                vid,
                mode: VlanMode::Access,
            },
        ))
    }

    pub fn tunnel_add(&self, rule: &TunnelConfig) -> Result<(), ControlError> {
        self.call(&encode_tunnel(CMD_TUNNEL_ADD, rule))
    }

    pub fn tunnel_del(
        &self,
        network: [u8; 4],
        prefix_len: u8,
        vrf: u8,
    ) -> Result<(), ControlError> {
        self.call(&encode_tunnel(
            CMD_TUNNEL_DEL,
            &TunnelConfig {
                network,
                prefix_len,
                endpoint: [0; 4],
                vrf,
            },
        ))
    }

    pub fn vxlan_add(&self, rule: &VxlanConfig) -> Result<(), ControlError> {
        self.call(&encode_vxlan(CMD_VXLAN_ADD, rule))
    }

    pub fn vxlan_del(&self, vlan: u16, vni: u32) -> Result<(), ControlError> {
        self.call(&encode_vxlan(
            CMD_VXLAN_DEL,
            &VxlanConfig {
                vlan,
                vni,
                endpoint: [0; 4],
            },
        ))
    }

    pub fn nat6_add(&self, rule: &Nat6Config) -> Result<(), ControlError> {
        self.call(&encode_nat6(CMD_NAT6_ADD, rule))
    }

    pub fn nat6_del(&self, rule: &Nat6Config) -> Result<(), ControlError> {
        self.call(&encode_nat6(CMD_NAT6_DEL, rule))
    }

    pub fn srv6_sid_add(&self, sid: &Srv6SidConfig) -> Result<(), ControlError> {
        self.call(&encode_srv6_sid(CMD_SRV6_SID_ADD, sid))
    }

    pub fn srv6_sid_del(&self, sid: &[u8; 16]) -> Result<(), ControlError> {
        self.call(&encode_srv6_sid(
            CMD_SRV6_SID_DEL,
            &Srv6SidConfig {
                sid: *sid,
                flavor: 0,
                port: 0,
            },
        ))
    }

    /// Install a redirect steering rule (SYNTHOS-079).
    pub fn redirect_add(&self, rule: &RedirectConfig) -> Result<(), ControlError> {
        self.call(&encode_redirect_add(CMD_REDIRECT_ADD, rule))
    }

    /// Remove a redirect rule by its `(mask, value, vrf)` identity.
    pub fn redirect_del(&self, mask: u32, value: u32, vrf: u8) -> Result<(), ControlError> {
        self.call(&encode_redirect_del(CMD_REDIRECT_DEL, mask, value, vrf))
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_status_to_result_maps_every_code() {
        assert!(status_to_result(STATUS_OK) == Ok(()));
        assert!(status_to_result(STATUS_DENIED) == Err(ControlError::Denied));
        assert!(status_to_result(STATUS_TABLE_FULL) == Err(ControlError::TableFull));
        assert!(status_to_result(STATUS_NOT_FOUND) == Err(ControlError::NotFound));
        assert!(status_to_result(STATUS_MALFORMED) == Err(ControlError::Malformed));
        // Broker-side transport failure must not be reported as a
        // table-full condition.
        assert!(status_to_result(STATUS_UNAVAILABLE) == Err(ControlError::Unavailable));
        assert!(STATUS_UNAVAILABLE != STATUS_TABLE_FULL);
    }

    #[kani::proof]
    fn verify_unknown_status_is_malformed() {
        let status: u8 = kani::any();
        kani::assume(
            status != STATUS_OK
                && status != STATUS_DENIED
                && status != STATUS_TABLE_FULL
                && status != STATUS_NOT_FOUND
                && status != STATUS_MALFORMED
                && status != STATUS_UNAVAILABLE,
        );
        assert!(status_to_result(status) == Err(ControlError::Malformed));
    }

    #[kani::proof]
    fn verify_encode_route_layout_includes_vrf() {
        let route = RouteConfig {
            network: [kani::any(), kani::any(), kani::any(), kani::any()],
            prefix_len: kani::any(),
            next_hop: [kani::any(), kani::any(), kani::any(), kani::any()],
            port: kani::any(),
            vrf: kani::any(),
        };

        let buf = encode_route(CMD_ROUTE_ADD, &route);
        assert!(buf[0] == CMD_ROUTE_ADD);
        assert!(buf[1..5] == route.network);
        assert!(buf[5] == route.prefix_len);
        assert!(buf[6..10] == route.next_hop);
        assert!(buf[10] == route.port);
        // The VRF is its own trailing byte: it cannot be confused with
        // the output port, and both survive the encode independently.
        assert!(buf[11] == route.vrf);
    }

    #[kani::proof]
    fn verify_encode_route6_layout() {
        let route = Route6Config {
            network: [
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
            ],
            prefix_len: kani::any(),
            next_hop: [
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
            ],
            port: kani::any(),
            vrf: kani::any(),
        };

        let buf = encode_route6(CMD_ROUTE6_ADD, &route);
        assert!(buf[0] == CMD_ROUTE6_ADD);
        assert!(buf[1..17] == route.network);
        assert!(buf[17] == route.prefix_len);
        assert!(buf[18..34] == route.next_hop);
        assert!(buf[34] == route.port);
        assert!(buf[35] == route.vrf);
        // Fits the 64-byte mediated request buffer with room for the
        // policy opcode prefix.
        assert!(1 + 36 <= 63);
    }

    /// Delete uses the same encoder, so the `(network, prefix, vrf)`
    /// identity is byte-identical between add and delete regardless of
    /// the next hop the delete was constructed with.
    #[kani::proof]
    fn verify_encode_route6_del_identity_ignores_next_hop() {
        let network = [0x20u8, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let next_hop = [0xFDu8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
        let add = encode_route6(
            CMD_ROUTE6_ADD,
            &Route6Config {
                network,
                prefix_len: 16,
                next_hop,
                port: 3,
                vrf: 0,
            },
        );
        let del = encode_route6(
            CMD_ROUTE6_DEL,
            &Route6Config {
                network,
                prefix_len: 16,
                next_hop: [0; 16],
                port: 0,
                vrf: 0,
            },
        );
        assert!(add[0] == CMD_ROUTE6_ADD && del[0] == CMD_ROUTE6_DEL);
        assert!(add[1..17] == del[1..17]);
        assert!(add[17] == del[17]);
        assert!(add[35] == del[35]);
    }

    #[kani::proof]
    fn verify_encode_vxlan_layout() {
        let rule = VxlanConfig {
            vlan: kani::any(),
            vni: kani::any(),
            endpoint: [kani::any(), kani::any(), kani::any(), kani::any()],
        };
        let buf = encode_vxlan(CMD_VXLAN_ADD, &rule);
        assert!(buf[0] == CMD_VXLAN_ADD);
        assert!(buf[1] == (rule.vlan >> 8) as u8);
        assert!(buf[2] == rule.vlan as u8);
        assert!(buf[3] == (rule.vni >> 16) as u8);
        assert!(buf[4] == (rule.vni >> 8) as u8);
        assert!(buf[5] == rule.vni as u8);
        assert!(buf[6..10] == rule.endpoint);
    }

    #[kani::proof]
    fn verify_encode_tunnel_layout() {
        let rule = TunnelConfig {
            network: [kani::any(), kani::any(), kani::any(), kani::any()],
            prefix_len: kani::any(),
            endpoint: [kani::any(), kani::any(), kani::any(), kani::any()],
            vrf: kani::any(),
        };
        let buf = encode_tunnel(CMD_TUNNEL_ADD, &rule);
        assert!(buf[0] == CMD_TUNNEL_ADD);
        assert!(buf[1..5] == rule.network);
        assert!(buf[5] == rule.prefix_len);
        assert!(buf[6..10] == rule.endpoint);
        assert!(buf[10] == rule.vrf);
    }

    #[kani::proof]
    fn verify_encode_vlan_layout() {
        let port: u8 = kani::any();
        let vid: u16 = kani::any();
        let mode = if kani::any() {
            VlanMode::Access
        } else {
            VlanMode::Trunk
        };
        let rule = VlanConfig { port, vid, mode };

        let buf = encode_vlan(CMD_VLAN_ADD, &rule);
        assert!(buf[0] == CMD_VLAN_ADD);
        assert!(buf[1] == port);
        assert!(buf[2] == (vid >> 8) as u8);
        assert!(buf[3] == vid as u8);
        let expected = match mode {
            VlanMode::Access => 0,
            VlanMode::Trunk => 1,
        };
        assert!(buf[4] == expected);
    }

    /// Delete uses the same encoder, so the `(port, vid)` identity is
    /// byte-identical between add and delete regardless of the mode the
    /// delete was constructed with.
    #[kani::proof]
    fn verify_encode_vlan_del_identity_ignores_mode() {
        let port: u8 = kani::any();
        let vid: u16 = kani::any();
        let add = encode_vlan(
            CMD_VLAN_ADD,
            &VlanConfig {
                port,
                vid,
                mode: VlanMode::Trunk,
            },
        );
        let del = encode_vlan(
            CMD_VLAN_DEL,
            &VlanConfig {
                port,
                vid,
                mode: VlanMode::Access,
            },
        );
        assert!(add[0] == CMD_VLAN_ADD && del[0] == CMD_VLAN_DEL);
        assert!(add[1] == del[1]);
        assert!(add[2] == del[2]);
        assert!(add[3] == del[3]);
    }
}
