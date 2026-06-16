//! Free-space bitmap allocator
//!
//! Tracks which 4KB blocks in the data pool are free or used.
//! Bit = 1 means used, bit = 0 means free.

use crate::blkio::BlockIO;
use crate::format::BLOCK_SIZE;

const BITS_PER_BLOCK: u64 = (BLOCK_SIZE * 8) as u64;

pub struct BitmapAllocator {
    bitmap_start_lba: u64,
    data_pool_start: u64,
    total_blocks: u64,
}

impl BitmapAllocator {
    pub fn new(bitmap_start_lba: u64, data_pool_start: u64, total_blocks: u64) -> Self {
        BitmapAllocator {
            bitmap_start_lba,
            data_pool_start,
            total_blocks,
        }
    }

    fn data_pool_size(&self) -> u64 {
        self.total_blocks - self.data_pool_start
    }

    /// Allocate a single free block from the data pool.
    /// Returns the absolute LBA of the allocated block.
    pub fn alloc_block(&self, bio: &BlockIO) -> Result<u64, &'static str> {
        let pool_size = self.data_pool_size();
        let bitmap_blocks = (pool_size + BITS_PER_BLOCK - 1) / BITS_PER_BLOCK;

        for bmap_idx in 0..bitmap_blocks {
            let bmap_lba = self.bitmap_start_lba + bmap_idx;

            // Calculate which bitmap block covers data pool blocks
            // The first N bits of the bitmap are for metadata (already set by mkfs)
            // Data pool bits start at bit offset = data_pool_start
            let bit_base = bmap_idx * BITS_PER_BLOCK;

            bio.read_block(bmap_lba)?;

            for byte_off in 0..BLOCK_SIZE {
                let byte_val = unsafe {
                    core::ptr::read(bio.io_buf().add(byte_off))
                };

                if byte_val == 0xFF {
                    continue; // all used
                }

                for bit in 0..8u8 {
                    if byte_val & (1 << bit) == 0 {
                        let block_idx = bit_base + (byte_off as u64) * 8 + bit as u64;

                        if block_idx < self.data_pool_start {
                            continue; // metadata block, skip
                        }
                        if block_idx >= self.total_blocks {
                            return Err("no free blocks");
                        }

                        // Mark as used
                        let new_val = byte_val | (1 << bit);
                        unsafe {
                            core::ptr::write(bio.io_buf_mut().add(byte_off), new_val);
                        }
                        bio.write_block(bmap_lba)?;

                        return Ok(block_idx);
                    }
                }
            }
        }

        Err("no free blocks")
    }

    /// Free a block back to the data pool.
    pub fn free_block(&self, bio: &BlockIO, block_lba: u64) -> Result<(), &'static str> {
        if block_lba < self.data_pool_start || block_lba >= self.total_blocks {
            return Err("block out of range");
        }

        let bmap_idx = block_lba / BITS_PER_BLOCK;
        let bmap_lba = self.bitmap_start_lba + bmap_idx;
        let bit_within = block_lba % BITS_PER_BLOCK;
        let byte_off = (bit_within / 8) as usize;
        let bit = (bit_within % 8) as u8;

        bio.read_block(bmap_lba)?;

        let byte_val = unsafe { core::ptr::read(bio.io_buf().add(byte_off)) };
        let new_val = byte_val & !(1 << bit);
        unsafe { core::ptr::write(bio.io_buf_mut().add(byte_off), new_val); }

        bio.write_block(bmap_lba)?;
        Ok(())
    }
}
