//! Virtual Memory Area (VMA) tracking
//!
//! Tracks virtual memory regions per process for demand paging and lazy
//! stack growth. Stored in a separate Mutex from the scheduler to avoid
//! deadlocks when the page fault handler fires during scheduler operations.

use catalyst_verified::ProcessId;
use spin::Mutex;

const MAX_PROCESSES: usize = 16;
const MAX_VMAS_PER_PROCESS: usize = 8;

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
    const fn empty() -> Self {
        Vma {
            start: 0,
            end: 0,
            vma_type: VmaType::Anonymous,
            mapped_pages: 0,
            max_pages: 0,
            active: false,
        }
    }

    pub fn contains(&self, addr: u64) -> bool {
        self.active && addr >= self.start && addr < self.end
    }
}

struct VmaTableInner {
    vmas: [[Vma; MAX_VMAS_PER_PROCESS]; MAX_PROCESSES],
}

impl VmaTableInner {
    const fn new() -> Self {
        const INIT_VMA: Vma = Vma::empty();
        const INIT_ROW: [Vma; MAX_VMAS_PER_PROCESS] = [INIT_VMA; MAX_VMAS_PER_PROCESS];
        VmaTableInner {
            vmas: [INIT_ROW; MAX_PROCESSES],
        }
    }
}

static VMA_TABLE: Mutex<VmaTableInner> = Mutex::new(VmaTableInner::new());

pub fn add_vma(pid: ProcessId, vma_type: VmaType, start: u64, end: u64, max_pages: u16) -> Result<(), &'static str> {
    let idx = pid.as_u64() as usize;
    if idx >= MAX_PROCESSES {
        return Err("PID out of range");
    }

    let mut table = VMA_TABLE.lock();
    for slot in &mut table.vmas[idx] {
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
    Err("VMA table full for process")
}

/// Look up VMA containing the given address. Uses try_lock() to avoid
/// deadlocking if called from a page fault while the scheduler lock is held.
pub fn find_vma_try(pid: ProcessId, addr: u64) -> Option<Vma> {
    let idx = pid.as_u64() as usize;
    if idx >= MAX_PROCESSES {
        return None;
    }

    let table = VMA_TABLE.try_lock()?;
    for vma in &table.vmas[idx] {
        if vma.contains(addr) {
            return Some(*vma);
        }
    }
    None
}

/// Record that a page within a VMA has been mapped (demand-paged).
pub fn record_mapped_page(pid: ProcessId, addr: u64) -> bool {
    let idx = pid.as_u64() as usize;
    if idx >= MAX_PROCESSES {
        return false;
    }

    if let Some(mut table) = VMA_TABLE.try_lock() {
        for vma in &mut table.vmas[idx] {
            if vma.contains(addr) {
                if vma.mapped_pages < vma.max_pages {
                    vma.mapped_pages += 1;
                    return true;
                }
                return false;
            }
        }
    }
    false
}

pub fn remove_vmas_for_pid(pid: ProcessId) {
    let idx = pid.as_u64() as usize;
    if idx >= MAX_PROCESSES {
        return;
    }

    let mut table = VMA_TABLE.lock();
    for vma in &mut table.vmas[idx] {
        vma.active = false;
    }
}
