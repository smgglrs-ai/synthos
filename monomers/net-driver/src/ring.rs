//! Shared-memory packet ring between net-driver and clients
//!
//! Layout (2 pages = 8192 bytes):
//!   0x0000: RingHeader (64 bytes)
//!   0x0800: TxSlot (2048 bytes: 16-byte header + 2032-byte data)
//!   0x1000: RxSlot (2048 bytes: 16-byte header + 2032-byte data)
//!
//! 1 TX + 1 RX slot — sufficient under cooperative scheduling.

pub const RING_PAGES: u64 = 2;
pub const RING_SIZE: usize = 8192;

pub const HEADER_OFFSET: usize = 0x0000;
pub const TX_SLOT_OFFSET: usize = 0x0800;
pub const RX_SLOT_OFFSET: usize = 0x1000;

pub const SLOT_DATA_OFFSET: usize = 16;
pub const SLOT_MAX_DATA: usize = 2032;

/// Ring header at offset 0 (64 bytes)
#[repr(C)]
pub struct RingHeader {
    pub tx_ready: u8,   // Client sets to 1 when TX slot is filled
    pub rx_ready: u8,   // Driver sets to 1 when RX slot is filled
    pub _pad: [u8; 62],
}

/// Packet slot header (16 bytes) followed by data
#[repr(C)]
pub struct PacketSlot {
    pub len: u16,       // Packet length in bytes
    pub flags: u16,     // Reserved
    pub _pad: [u8; 12],
    // Followed by up to 2032 bytes of packet data
}

impl PacketSlot {
    /// Get a pointer to the data region (after the 16-byte header)
    pub fn data_ptr(&self) -> *const u8 {
        unsafe { (self as *const Self as *const u8).add(SLOT_DATA_OFFSET) }
    }

    pub fn data_mut_ptr(&mut self) -> *mut u8 {
        unsafe { (self as *mut Self as *mut u8).add(SLOT_DATA_OFFSET) }
    }
}

/// Per-client state in the net-driver
pub struct ClientRing {
    pub base_vaddr: usize,
    pub pid: u64,
    pub active: bool,
}

impl ClientRing {
    pub const fn empty() -> Self {
        ClientRing { base_vaddr: 0, pid: 0, active: false }
    }

    pub fn header(&self) -> &RingHeader {
        unsafe { &*(self.base_vaddr as *const RingHeader) }
    }

    pub fn header_mut(&self) -> &mut RingHeader {
        unsafe { &mut *(self.base_vaddr as *mut RingHeader) }
    }

    pub fn tx_slot(&self) -> &PacketSlot {
        unsafe { &*((self.base_vaddr + TX_SLOT_OFFSET) as *const PacketSlot) }
    }

    pub fn rx_slot_mut(&self) -> &mut PacketSlot {
        unsafe { &mut *((self.base_vaddr + RX_SLOT_OFFSET) as *mut PacketSlot) }
    }

    /// Read packet data from the TX slot
    pub fn read_tx_data(&self, buf: &mut [u8]) -> usize {
        let slot = self.tx_slot();
        let len = (slot.len as usize).min(SLOT_MAX_DATA).min(buf.len());
        if len > 0 {
            unsafe {
                core::ptr::copy_nonoverlapping(slot.data_ptr(), buf.as_mut_ptr(), len);
            }
        }
        len
    }

    /// Write packet data to the RX slot
    pub fn write_rx_data(&self, data: &[u8]) {
        let slot = self.rx_slot_mut();
        let len = data.len().min(SLOT_MAX_DATA);
        slot.len = len as u16;
        if len > 0 {
            unsafe {
                core::ptr::copy_nonoverlapping(data.as_ptr(), slot.data_mut_ptr(), len);
            }
        }
    }
}
