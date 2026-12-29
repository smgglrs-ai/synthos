//! Block I/O layer
//!
//! Reads and writes 4KB blocks via the NVMe driver monomer (blk0 service).
//! Maps the NVMe driver's DMA buffer into our address space for zero-copy access.

use crate::format::BLOCK_SIZE;
use libsynthos::untyped::UntypedRegion;
use libsynthos::{ipc, memory, services, ProcessId};

const BLK_CMD_CAPACITY: u8 = 3;
const BLK_CMD_WRITE_ZEROES: u8 = 4;
const BLK_CMD_DMA_READ: u8 = 6;
const BLK_CMD_DMA_WRITE: u8 = 7;
const BLK_CMD_GET_BUF: u8 = 8;

// Virtual address where we map the NVMe driver's DMA buffer
const SHARED_BUF_VADDR: u64 = 0x220_0000;

pub struct BlockIO {
    server: ProcessId,
    capacity_blocks: u64,
}

impl BlockIO {
    pub fn init() -> Result<Self, &'static str> {
        let pid = services::lookup(b"blk0").map_err(|_| "blk0 not found")?;
        let server = ProcessId::new(pid);

        // Get the NVMe driver's DMA buffer physical address
        let reply = ipc::call(server, &[BLK_CMD_GET_BUF]).map_err(|_| "get_buf failed")?;
        // Reply format: phys_lo(4) + cap_idx_u16(2) + reserved(2)
        let phys_lo =
            u32::from_le_bytes([reply.data[0], reply.data[1], reply.data[2], reply.data[3]]);
        let cap_idx = u16::from_le_bytes([reply.data[4], reply.data[5]]);
        let buf_phys = phys_lo as u64;

        // Map the driver's physical page using the granted capability
        let frame_idx = buf_phys / 4096;
        let flags: u64 = 0x8000000000000007; // PRESENT | WRITABLE | USER | NO_EXECUTE
        memory::map_page(SHARED_BUF_VADDR, frame_idx, flags, cap_idx as u64)
            .map_err(|_| "map shared buf failed")?;

        // Query capacity
        let reply = ipc::call(server, &[BLK_CMD_CAPACITY]).map_err(|_| "capacity query failed")?;
        let cap_lo =
            u32::from_le_bytes([reply.data[0], reply.data[1], reply.data[2], reply.data[3]]);
        let cap_hi =
            u32::from_le_bytes([reply.data[4], reply.data[5], reply.data[6], reply.data[7]]);
        let capacity_blocks = (cap_hi as u64) << 32 | cap_lo as u64;

        Ok(BlockIO {
            server,
            capacity_blocks,
        })
    }

    pub fn capacity(&self) -> u64 {
        self.capacity_blocks
    }

    fn dma_request(&self, cmd: u8, lba: u64, count: u16) -> Result<(), &'static str> {
        let mut req = [0u8; 11];
        req[0] = cmd;
        req[1..9].copy_from_slice(&lba.to_le_bytes());
        req[9..11].copy_from_slice(&count.to_le_bytes());

        let reply = ipc::call(self.server, &req).map_err(|_| "dma ipc failed")?;
        if reply.data[0] != 0 {
            return Err("dma error status");
        }
        Ok(())
    }

    /// Read `count` 512-byte sectors at `lba` into the shared DMA buffer.
    pub fn read_sectors(&self, lba: u64, count: u16) -> Result<(), &'static str> {
        self.dma_request(BLK_CMD_DMA_READ, lba, count)
    }

    /// Write `count` 512-byte sectors from the shared DMA buffer.
    pub fn write_sectors(&self, lba: u64, count: u16) -> Result<(), &'static str> {
        self.dma_request(BLK_CMD_DMA_WRITE, lba, count)
    }

    /// Read a single 4KB block (8 sectors).
    pub fn read_block(&self, block_lba: u64) -> Result<(), &'static str> {
        self.read_sectors(block_lba * 8, 8)
    }

    /// Write a single 4KB block (8 sectors).
    pub fn write_block(&self, block_lba: u64) -> Result<(), &'static str> {
        self.write_sectors(block_lba * 8, 8)
    }

    /// Write zeroes to a range of 512-byte sectors.
    pub fn write_zeroes(&self, lba: u64, count: u16) -> Result<(), &'static str> {
        let sector = lba as u32;
        let mut req = [0u8; 7];
        req[0] = BLK_CMD_WRITE_ZEROES;
        req[1..5].copy_from_slice(&sector.to_le_bytes());
        req[5..7].copy_from_slice(&count.to_le_bytes());

        let reply = ipc::call(self.server, &req).map_err(|_| "write_zeroes failed")?;
        if reply.data[0] != 0 {
            return Err("write_zeroes error");
        }
        Ok(())
    }

    /// Write zeroes to a range of 4KB blocks.
    pub fn write_zeroes_blocks(
        &self,
        block_lba: u64,
        block_count: u16,
    ) -> Result<(), &'static str> {
        self.write_zeroes(block_lba * 8, block_count * 8)
    }

    pub fn io_region(&self) -> UntypedRegion {
        unsafe { UntypedRegion::new(SHARED_BUF_VADDR as usize, BLOCK_SIZE) }
    }

    // Legacy accessors — filesystem code still uses raw pointers internally.
    // These will be migrated to io_region() in a follow-up.
    pub fn io_buf(&self) -> *const u8 {
        SHARED_BUF_VADDR as *const u8
    }

    pub fn io_buf_mut(&self) -> *mut u8 {
        SHARED_BUF_VADDR as *mut u8
    }

    pub fn fill_io_buf(&self, data: &[u8]) {
        let len = data.len().min(BLOCK_SIZE);
        self.io_region().write_bytes(0, &data[..len]);
    }

    pub fn read_io_buf(&self, dst: &mut [u8]) {
        let len = dst.len().min(BLOCK_SIZE);
        self.io_region().read_bytes(0, &mut dst[..len]);
    }
}
