//! MMIO register access for memory-mapped device registers

/// A mapped MMIO region providing typed volatile access at offsets from a base address.
pub struct MmioRegion {
    base: usize,
    size_pages: usize,
}

impl MmioRegion {
    /// # Safety
    /// Caller must ensure `base..base + size_pages * 4096` is validly mapped MMIO.
    pub unsafe fn new(base: usize, size_pages: usize) -> Self {
        MmioRegion { base, size_pages }
    }

    pub fn base(&self) -> usize {
        self.base
    }

    pub fn size_pages(&self) -> usize {
        self.size_pages
    }

    pub fn read8(&self, offset: usize) -> u8 {
        unsafe { core::ptr::read_volatile((self.base + offset) as *const u8) }
    }

    pub fn write8(&self, offset: usize, val: u8) {
        unsafe { core::ptr::write_volatile((self.base + offset) as *mut u8, val) }
    }

    pub fn read16(&self, offset: usize) -> u16 {
        unsafe { core::ptr::read_volatile((self.base + offset) as *const u16) }
    }

    pub fn write16(&self, offset: usize, val: u16) {
        unsafe { core::ptr::write_volatile((self.base + offset) as *mut u16, val) }
    }

    pub fn read32(&self, offset: usize) -> u32 {
        unsafe { core::ptr::read_volatile((self.base + offset) as *const u32) }
    }

    pub fn write32(&self, offset: usize, val: u32) {
        unsafe { core::ptr::write_volatile((self.base + offset) as *mut u32, val) }
    }

    pub fn read64(&self, offset: usize) -> u64 {
        unsafe { core::ptr::read_volatile((self.base + offset) as *const u64) }
    }

    pub fn write64(&self, offset: usize, val: u64) {
        unsafe { core::ptr::write_volatile((self.base + offset) as *mut u64, val) }
    }

    /// Spin-poll a 32-bit register until `(val & mask) == expected` or timeout.
    pub fn poll32(&self, offset: usize, mask: u32, expected: u32, max_iters: u32) -> Result<u32, ()> {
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
