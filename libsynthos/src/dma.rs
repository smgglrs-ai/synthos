//! DMA buffer allocation for device drivers

use crate::memory;
use crate::types::SyscallError;

const PAGE_SIZE: usize = 4096;

/// A physically-contiguous DMA buffer allocated via shm_create.
/// Holds both virtual and physical addresses needed for device programming.
pub struct DmaBuffer {
    vaddr: usize,
    paddr: u64,
    num_pages: usize,
    cap_idx: usize,
}

impl DmaBuffer {
    /// Allocate a zeroed DMA-capable buffer at `vaddr`.
    pub fn allocate(vaddr: u64, num_pages: u64) -> Result<Self, SyscallError> {
        let (cap_idx, paddr) = memory::shm_create(vaddr, num_pages)?;
        unsafe {
            core::ptr::write_bytes(vaddr as *mut u8, 0, num_pages as usize * PAGE_SIZE);
        }
        Ok(DmaBuffer {
            vaddr: vaddr as usize,
            paddr,
            num_pages: num_pages as usize,
            cap_idx,
        })
    }

    pub fn vaddr(&self) -> usize {
        self.vaddr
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

    pub fn as_ptr<T>(&self) -> *const T {
        self.vaddr as *const T
    }

    pub fn as_mut_ptr<T>(&self) -> *mut T {
        self.vaddr as *mut T
    }

    pub fn zero(&self) {
        unsafe {
            core::ptr::write_bytes(self.vaddr as *mut u8, 0, self.size());
        }
    }
}
