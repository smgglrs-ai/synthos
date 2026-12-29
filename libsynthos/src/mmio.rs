//! MMIO register access for memory-mapped device registers

use crate::untyped::UntypedRegion;

/// A mapped MMIO region providing typed volatile access at offsets from a base address.
///
/// Backed by UntypedRegion — all access is bounds-checked and volatile.
pub struct MmioRegion {
    region: UntypedRegion,
}

impl MmioRegion {
    /// # Safety
    /// Caller must ensure `base..base + size_pages * 4096` is validly mapped MMIO.
    pub unsafe fn new(base: usize, size_pages: usize) -> Self {
        MmioRegion {
            region: UntypedRegion::new(base, size_pages * 4096),
        }
    }

    pub fn base(&self) -> usize {
        self.region.base()
    }

    pub fn size_pages(&self) -> usize {
        self.region.len() / 4096
    }

    pub fn read8(&self, offset: usize) -> u8 {
        self.region.read_val(offset)
    }

    pub fn write8(&self, offset: usize, val: u8) {
        self.region.write_val(offset, val)
    }

    pub fn read16(&self, offset: usize) -> u16 {
        self.region.read_val(offset)
    }

    pub fn write16(&self, offset: usize, val: u16) {
        self.region.write_val(offset, val)
    }

    pub fn read32(&self, offset: usize) -> u32 {
        self.region.read_val(offset)
    }

    pub fn write32(&self, offset: usize, val: u32) {
        self.region.write_val(offset, val)
    }

    pub fn read64(&self, offset: usize) -> u64 {
        self.region.read_val(offset)
    }

    pub fn write64(&self, offset: usize, val: u64) {
        self.region.write_val(offset, val)
    }

    /// Spin-poll a 32-bit register until `(val & mask) == expected` or timeout.
    pub fn poll32(
        &self,
        offset: usize,
        mask: u32,
        expected: u32,
        max_iters: u32,
    ) -> Result<u32, ()> {
        for _ in 0..max_iters {
            let val = self.read32(offset);
            if (val & mask) == expected {
                return Ok(val);
            }
            core::hint::spin_loop();
        }
        Err(())
    }
}
