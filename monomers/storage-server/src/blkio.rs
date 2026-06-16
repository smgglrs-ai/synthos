//! Block I/O layer
//!
//! Reads and writes 4KB blocks via the NVMe driver monomer (blk0 service).
//! Uses DMA commands with caller-provided physical addresses from shm regions.

use libsynthos::{ipc, memory, services, ProcessId};
use crate::format::BLOCK_SIZE;

const BLK_CMD_CAPACITY: u8 = 3;
const BLK_CMD_WRITE_ZEROES: u8 = 4;
const BLK_CMD_TRIM: u8 = 5;
const BLK_CMD_DMA_READ: u8 = 6;
const BLK_CMD_DMA_WRITE: u8 = 7;

const IO_BUF_VADDR: u64 = 0x60_0000;
const IO_BUF_PAGES: u64 = 16; // 64KB

pub struct BlockIO {
    server: ProcessId,
    capacity_blocks: u64,
    buf_phys: u64,
}

impl BlockIO {
    pub fn init() -> Result<Self, &'static str> {
        let pid = services::lookup(b"blk0").map_err(|_| "blk0 not found")?;
        let server = ProcessId::new(pid);

        let (_cap_idx, phys) = memory::shm_create(IO_BUF_VADDR, IO_BUF_PAGES)
            .map_err(|_| "shm_create failed")?;

        let reply = ipc::call(server, &[BLK_CMD_CAPACITY])
            .map_err(|_| "capacity query failed")?;
        let cap_lo = u32::from_le_bytes([
            reply.data[0], reply.data[1], reply.data[2], reply.data[3],
        ]);
        let cap_hi = u32::from_le_bytes([
            reply.data[4], reply.data[5], reply.data[6], reply.data[7],
        ]);
        let capacity_blocks = (cap_hi as u64) << 32 | cap_lo as u64;

        Ok(BlockIO { server, capacity_blocks, buf_phys: phys })
    }

    pub fn capacity(&self) -> u64 {
        self.capacity_blocks
    }

    pub fn buf_phys(&self) -> u64 {
        self.buf_phys
    }

    fn dma_request(&self, cmd: u8, lba: u64, count: u16) -> Result<(), &'static str> {
        let mut req = [0u8; 19];
        req[0] = cmd;
        req[1..9].copy_from_slice(&lba.to_le_bytes());
        req[9..11].copy_from_slice(&count.to_le_bytes());
        req[11..19].copy_from_slice(&self.buf_phys.to_le_bytes());

        let reply = ipc::call(self.server, &req).map_err(|_| "dma ipc failed")?;
        if reply.data[0] != 0 {
            return Err("dma error status");
        }
        Ok(())
    }

    /// Read `count` 512-byte sectors at `lba` into the I/O buffer via DMA.
    pub fn read_sectors(&self, lba: u64, count: u16) -> Result<(), &'static str> {
        self.dma_request(BLK_CMD_DMA_READ, lba, count)
    }

    /// Write `count` 512-byte sectors from the I/O buffer to `lba` via DMA.
    pub fn write_sectors(&self, lba: u64, count: u16) -> Result<(), &'static str> {
        self.dma_request(BLK_CMD_DMA_WRITE, lba, count)
    }

    /// Read a single 4KB block (8 sectors) at the given block LBA.
    pub fn read_block(&self, block_lba: u64) -> Result<(), &'static str> {
        self.read_sectors(block_lba * 8, 8)
    }

    /// Write a single 4KB block (8 sectors) from the I/O buffer.
    pub fn write_block(&self, block_lba: u64) -> Result<(), &'static str> {
        self.write_sectors(block_lba * 8, 8)
    }

    /// Write zeroes to a range of 512-byte sectors.
    pub fn write_zeroes(&self, lba: u64, count: u16) -> Result<(), &'static str> {
        let mut req = [0u8; 11];
        req[0] = BLK_CMD_WRITE_ZEROES;
        req[1..9].copy_from_slice(&lba.to_le_bytes());
        req[9..11].copy_from_slice(&count.to_le_bytes());

        let reply = ipc::call(self.server, &req).map_err(|_| "write_zeroes failed")?;
        if reply.data[0] != 0 {
            return Err("write_zeroes error");
        }
        Ok(())
    }

    /// Write zeroes to a range of 4KB blocks.
    pub fn write_zeroes_blocks(&self, block_lba: u64, block_count: u16) -> Result<(), &'static str> {
        self.write_zeroes(block_lba * 8, block_count * 8)
    }

    pub fn io_buf_mut(&self) -> *mut u8 {
        IO_BUF_VADDR as *mut u8
    }

    pub fn io_buf(&self) -> *const u8 {
        IO_BUF_VADDR as *const u8
    }

    pub fn fill_io_buf(&self, data: &[u8]) {
        let len = data.len().min(IO_BUF_PAGES as usize * BLOCK_SIZE);
        unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr(), self.io_buf_mut(), len);
        }
    }

    pub fn read_io_buf(&self, dst: &mut [u8]) {
        let len = dst.len().min(IO_BUF_PAGES as usize * BLOCK_SIZE);
        unsafe {
            core::ptr::copy_nonoverlapping(self.io_buf(), dst.as_mut_ptr(), len);
        }
    }
}
