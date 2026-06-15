//! Verified VMA model
//!
//! Pure-logic model of the VMA tracking from catalyst/src/vma.rs.


pub const MAX_VMAS_PER_PROCESS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmaType {
    Stack,
    Anonymous,
}

#[derive(Debug, Clone, Copy)]
pub struct Vma {
    pub start: u64,
    pub end: u64,
    pub vma_type: VmaType,
    pub mapped_pages: u16,
    pub max_pages: u16,
    pub active: bool,
}

impl Vma {
    pub const fn empty() -> Self {
        Vma {
            start: 0, end: 0, vma_type: VmaType::Anonymous,
            mapped_pages: 0, max_pages: 0, active: false,
        }
    }

    pub fn contains(&self, addr: u64) -> bool {
        self.active && addr >= self.start && addr < self.end
    }
}

pub struct VmaList {
    vmas: [Vma; MAX_VMAS_PER_PROCESS],
}

impl Default for VmaList {
    fn default() -> Self {
        Self::new()
    }
}

impl VmaList {
    pub const fn new() -> Self {
        const INIT: Vma = Vma::empty();
        VmaList { vmas: [INIT; MAX_VMAS_PER_PROCESS] }
    }

    pub fn add(&mut self, start: u64, end: u64, vma_type: VmaType, max_pages: u16) -> Result<(), &'static str> {
        for slot in &mut self.vmas {
            if !slot.active {
                slot.start = start;
                slot.end = end;
                slot.vma_type = vma_type;
                slot.mapped_pages = 0;
                slot.max_pages = max_pages;
                slot.active = true;
                return Ok(());
            }
        }
        Err("VMA table full")
    }

    pub fn find(&self, addr: u64) -> Option<&Vma> {
        self.vmas.iter().find(|v| v.contains(addr))
    }

    pub fn active_count(&self) -> usize {
        self.vmas.iter().filter(|v| v.active).count()
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_vma_contains_bounds() {
        let mut list = VmaList::new();
        let start: u64 = kani::any();
        let size: u64 = kani::any();
        kani::assume(start < 0x8000_0000);
        kani::assume(size > 0 && size <= 0x10000);
        let end = start + size;

        let _ = list.add(start, end, VmaType::Stack, 16);

        let addr: u64 = kani::any();
        kani::assume(addr >= start.saturating_sub(0x1000) && addr <= end + 0x1000);
        let found = list.find(addr).is_some();
        if addr >= start && addr < end {
            assert!(found, "address within VMA must be found");
        }
        if addr < start || addr >= end {
            assert!(!found, "address outside VMA must not be found");
        }
    }

    #[kani::proof]
    fn verify_vma_capacity() {
        let mut list = VmaList::new();
        for i in 0..MAX_VMAS_PER_PROCESS {
            let r = list.add(i as u64 * 0x10000, (i as u64 + 1) * 0x10000, VmaType::Anonymous, 4);
            assert!(r.is_ok());
        }
        assert!(list.active_count() == MAX_VMAS_PER_PROCESS);
        let r = list.add(0xF0000, 0x100000, VmaType::Anonymous, 4);
        assert!(r.is_err(), "must fail when full");
    }

    #[kani::proof]
    fn verify_demand_page_within_vma() {
        let mut list = VmaList::new();
        let _ = list.add(0x1000, 0x5000, VmaType::Stack, 4);

        let addr: u64 = kani::any();
        kani::assume(addr <= 0x6000);
        if let Some(vma) = list.find(addr) {
            assert!(addr >= vma.start && addr < vma.end);
        }
    }
}
