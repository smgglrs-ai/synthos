//! Shared-memory packet ring between net-driver and clients
//!
//! Layout (2 pages = 8192 bytes):
//!   0x0000: RingHeader (64 bytes)
//!   0x0800: TxSlot (2048 bytes: 16-byte header + 2032-byte data)
//!   0x1000: RxSlot (2048 bytes: 16-byte header + 2032-byte data)
//!
//! All access via UntypedRegion — no &T to shared memory.

use libsynthos::untyped::UntypedRegion;

pub const RING_PAGES: u64 = 2;
pub const RING_SIZE: usize = 8192;

pub const HEADER_OFFSET: usize = 0x0000;
pub const TX_SLOT_OFFSET: usize = 0x0800;
pub const RX_SLOT_OFFSET: usize = 0x1000;

pub const SLOT_DATA_OFFSET: usize = 16;
pub const SLOT_MAX_DATA: usize = 2032;

pub struct ClientRing {
    region: UntypedRegion,
    pub pid: u64,
    pub active: bool,
}

impl ClientRing {
    pub fn new(base_vaddr: usize, pid: u64) -> Self {
        ClientRing {
            region: unsafe { UntypedRegion::new(base_vaddr, RING_SIZE) },
            pid,
            active: true,
        }
    }

    pub const fn empty() -> Self {
        ClientRing {
            region: unsafe { UntypedRegion::new(0, 0) },
            pid: 0,
            active: false,
        }
    }

    pub fn tx_ready(&self) -> u8 {
        self.region.read_val(HEADER_OFFSET)
    }

    pub fn set_tx_ready(&self, val: u8) {
        self.region.write_val(HEADER_OFFSET, val);
    }

    pub fn rx_ready(&self) -> u8 {
        self.region.read_val(HEADER_OFFSET + 1)
    }

    pub fn set_rx_ready(&self, val: u8) {
        self.region.write_val(HEADER_OFFSET + 1, val);
    }

    pub fn tx_len(&self) -> u16 {
        self.region.read_val(TX_SLOT_OFFSET)
    }

    pub fn read_tx_data(&self, buf: &mut [u8]) -> usize {
        let len = (self.tx_len() as usize).min(SLOT_MAX_DATA).min(buf.len());
        if len > 0 {
            self.region
                .read_bytes(TX_SLOT_OFFSET + SLOT_DATA_OFFSET, &mut buf[..len]);
        }
        len
    }

    pub fn write_rx_data(&self, data: &[u8]) {
        let len = data.len().min(SLOT_MAX_DATA);
        self.region.write_val::<u16>(RX_SLOT_OFFSET, len as u16);
        if len > 0 {
            self.region
                .write_bytes(RX_SLOT_OFFSET + SLOT_DATA_OFFSET, &data[..len]);
        }
    }
}
