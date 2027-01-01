//! Verified VMA model
//!
//! Pure-logic model of the VMA tracking from catalyst/src/vma.rs.
//!
//! Verified inline with Verus (deductive, unbounded) and Kani (bounded model checking).

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;
#[allow(unused_imports)]
use vstd::array::ArrayAdditionalSpecFns;

verus! {

// VMA-table bound (mode-invariant): the outer `mod consts` carried no
// cfg pair at all — this module never had a shrink (the #12 census
// records it value-neutral; the dead outer const + glob import were
// deleted so the pattern class is gone).
pub const MAX_VMAS_PER_PROCESS: usize = 8;

#[derive(Clone, Copy)]
pub enum VmaType {
    Stack,
    Anonymous,
}

// ============================================================================
// Types
// ============================================================================

#[derive(Clone, Copy)]
pub struct Vma {
    pub start: u64,
    pub end: u64,
    pub vma_type: VmaType,
    pub mapped_pages: u16,
    pub max_pages: u16,
    pub active: bool,
}

pub struct VmaList {
    pub vmas: [Vma; MAX_VMAS_PER_PROCESS],
}

// ============================================================================
// Specifications
// ============================================================================

/// Well-formedness: active VMAs have start < end
pub open spec fn well_formed_vma_list(list: &VmaList) -> bool {
    forall |i: int| 0 <= i < MAX_VMAS_PER_PROCESS as int ==>
        (list.vmas[i].active ==> list.vmas[i].start < list.vmas[i].end)
}

/// Address containment spec
pub open spec fn vma_contains_addr(vma: &Vma, addr: u64) -> bool {
    vma.active && addr >= vma.start && addr < vma.end
}

/// A VMA with the given range exists in the list
pub open spec fn has_vma_at(list: &VmaList, start: u64, end: u64) -> bool {
    exists |i: int| 0 <= i < MAX_VMAS_PER_PROCESS as int
        && list.vmas[i].active
        && list.vmas[i].start == start
        && list.vmas[i].end == end
}

// ============================================================================
// Implementation with inline specifications
// ============================================================================

impl Vma {
    pub fn empty() -> (v: Self)
        ensures !v.active, v.mapped_pages == 0,
    {
        Vma {
            start: 0, end: 0, vma_type: VmaType::Anonymous,
            mapped_pages: 0, max_pages: 0, active: false,
        }
    }

    pub fn contains(&self, addr: u64) -> (result: bool)
        ensures result == vma_contains_addr(self, addr),
    {
        self.active && addr >= self.start && addr < self.end
    }
}

impl VmaList {
    pub fn new() -> (list: Self)
        ensures
            well_formed_vma_list(&list),
            forall |i: int| 0 <= i < MAX_VMAS_PER_PROCESS as int ==> !list.vmas[i].active,
    {
        let empty = Vma::empty();
        VmaList {
            vmas: [empty; MAX_VMAS_PER_PROCESS],
        }
    }

    pub fn add(
        &mut self, start: u64, end: u64, vma_type: VmaType, max_pages: u16,
    ) -> (success: bool)
        requires
            well_formed_vma_list(&*old(self)),
            start < end,
        ensures
            well_formed_vma_list(&*final(self)),
            success ==> has_vma_at(&*final(self), start, end),
    {
        let mut i: usize = 0;
        while i < MAX_VMAS_PER_PROCESS
            invariant
                i <= MAX_VMAS_PER_PROCESS,
                well_formed_vma_list(&*self),
                start < end,
            decreases MAX_VMAS_PER_PROCESS - i,
        {
            if !self.vmas[i].active {
                self.vmas[i].start = start;
                self.vmas[i].end = end;
                self.vmas[i].vma_type = vma_type;
                self.vmas[i].mapped_pages = 0;
                self.vmas[i].max_pages = max_pages;
                self.vmas[i].active = true;
                assert(self.vmas[i as int].start == start);
                assert(self.vmas[i as int].end == end);
                assert(self.vmas[i as int].active);
                return true;
            }
            i = i + 1;
        }
        false
    }

    pub fn find_index(&self, addr: u64) -> (result: Option<usize>)
        requires well_formed_vma_list(self),
        ensures
            result.is_some() ==> {
                let idx = result.unwrap() as int;
                &&& 0 <= idx < MAX_VMAS_PER_PROCESS as int
                &&& vma_contains_addr(&self.vmas[idx], addr)
            },
    {
        let mut i: usize = 0;
        while i < MAX_VMAS_PER_PROCESS
            invariant
                i <= MAX_VMAS_PER_PROCESS,
            decreases MAX_VMAS_PER_PROCESS - i,
        {
            if self.vmas[i].contains(addr) {
                return Some(i);
            }
            i = i + 1;
        }
        None
    }

    pub fn active_count(&self) -> (count: usize)
        requires well_formed_vma_list(self),
    {
        let mut count: usize = 0;
        let mut i: usize = 0;
        while i < MAX_VMAS_PER_PROCESS
            invariant
                i <= MAX_VMAS_PER_PROCESS,
                count <= i,
            decreases MAX_VMAS_PER_PROCESS - i,
        {
            if self.vmas[i].active {
                count = count + 1;
            }
            i = i + 1;
        }
        count
    }
}

// ============================================================================
// Proofs
// ============================================================================

proof fn lemma_contains_implies_in_range(vma: &Vma, addr: u64)
    requires vma_contains_addr(vma, addr),
    ensures addr >= vma.start && addr < vma.end,
{
}

} // verus!

// Wrapper that returns a reference (outside verus! for lifetime ergonomics)
impl VmaList {
    pub fn find(&self, addr: u64) -> Option<&Vma> {
        match self.find_index(addr) {
            Some(idx) => Some(&self.vmas[idx]),
            None => None,
        }
    }

    pub fn add_compat(
        &mut self,
        start: u64,
        end: u64,
        vma_type: VmaType,
        max_pages: u16,
    ) -> Result<(), &'static str> {
        if start >= end {
            return Err("invalid VMA range");
        }
        if self.add(start, end, vma_type, max_pages) {
            Ok(())
        } else {
            Err("VMA table full")
        }
    }
}

#[allow(dead_code)]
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
            let r = list.add(
                i as u64 * 0x10000,
                (i as u64 + 1) * 0x10000,
                VmaType::Anonymous,
                4,
            );
            assert!(r);
        }
        assert!(list.active_count() == MAX_VMAS_PER_PROCESS);
        let r = list.add(0xF0000, 0x100000, VmaType::Anonymous, 4);
        assert!(!r, "must fail when full");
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
