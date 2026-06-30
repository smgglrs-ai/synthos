//! DMA buffer allocation for device drivers

use crate::memory;
use crate::types::SyscallError;
use crate::untyped::{UntypedRegion, Pod};

const PAGE_SIZE: usize = 4096;

/// A physically-contiguous DMA buffer allocated via shm_create.
/// Holds both virtual and physical addresses needed for device programming.
///
/// All access is volatile via UntypedRegion — no &T or &mut T to DMA memory.
pub struct DmaBuffer {
    region: UntypedRegion,
    paddr: u64,
    num_pages: usize,
    cap_idx: usize,
}

impl DmaBuffer {
    /// Allocate a zeroed DMA-capable buffer at `vaddr`.
    pub fn allocate(vaddr: u64, num_pages: u64) -> Result<Self, SyscallError> {
        let (cap_idx, paddr) = memory::shm_create(vaddr, num_pages)?;
        let len = num_pages as usize * PAGE_SIZE;
        let region = unsafe { UntypedRegion::new(vaddr as usize, len) };
        region.zero();
        Ok(DmaBuffer {
            region,
            paddr,
            num_pages: num_pages as usize,
            cap_idx,
        })
    }

    pub fn vaddr(&self) -> usize {
        self.region.base()
    }

    pub fn paddr(&self) -> u64 {
        self.paddr
    }

    pub fn cap_idx(&self) -> usize {
        self.cap_idx
    }

    pub fn size(&self) -> usize {
        self.num_pages * PAGE_SIZE
    }

    /// Read a Pod value at byte offset (volatile, bounds-checked).
    pub fn read_val<T: Pod>(&self, offset: usize) -> T {
        self.region.read_val(offset)
    }

    /// Write a Pod value at byte offset (volatile, bounds-checked).
    pub fn write_val<T: Pod>(&self, offset: usize, val: T) {
        self.region.write_val(offset, val)
    }

    /// Read bytes from the buffer (volatile, bounds-checked).
    pub fn read_bytes(&self, offset: usize, buf: &mut [u8]) {
        self.region.read_bytes(offset, buf)
    }

    /// Write bytes into the buffer (volatile, bounds-checked).
    pub fn write_bytes(&self, offset: usize, buf: &[u8]) {
        self.region.write_bytes(offset, buf)
    }

    /// Raw pointer access for legacy code migration.
    /// Prefer read_val/write_val for new code.
    pub fn as_ptr<T>(&self) -> *const T {
        self.region.base() as *const T
    }

    /// Raw pointer access for legacy code migration.
    /// Prefer read_val/write_val for new code.
    pub fn as_mut_ptr<T>(&self) -> *mut T {
        self.region.base() as *mut T
    }

    /// Zero-fill the buffer using volatile writes.
    pub fn zero(&self) {
        self.region.zero();
    }
}
