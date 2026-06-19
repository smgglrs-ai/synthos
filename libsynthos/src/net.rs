//! Network client API — send/receive Ethernet frames via the net0 service
//!
//! Uses a shared-memory packet ring for zero-copy frame transfer.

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
const NET_RING_VADDR: u64 = 0x42_0000;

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
            core::ptr::copy_nonoverlapping(
                dst_ip.as_ptr(),
                slot_ptr.add(SLOT_DATA_OFFSET),
                4,
            );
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

        let reply = ipc::call(self.server_pid, &[NET_CMD_IP_SEND])
            .map_err(SendIpError::Syscall)?;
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
                entries[idx].0.copy_from_slice(&reply.data[off + 1..off + 5]);
                entries[idx].1.copy_from_slice(&reply.data[off + 5..off + 11]);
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
