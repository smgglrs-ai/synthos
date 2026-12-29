//! Virtual Memory Area (VMA) tracking
//!
//! Tracks virtual memory regions per process for demand paging and lazy
//! stack growth. Stored in a separate Mutex from the scheduler to avoid
//! deadlocks when the page fault handler fires during scheduler operations.

use catalyst_verified::ProcessId;

/// The per-cell state this module owns (SYNTHOS-085 slice (a)).
#[inline]
fn cell() -> &'static crate::cells::Cell {
    crate::cells::current()
}

/// SYNTHOS-080 slice (b): runtime-length, sized at boot (init()).
#[cfg(not(kani))]
fn process_limit() -> usize {
    crate::system_limits::max_processes()
}
#[cfg(kani)]
fn process_limit() -> usize {
    4
}

#[cfg(not(kani))]
const MAX_VMAS_PER_PROCESS: usize = 16;
#[cfg(kani)]
const MAX_VMAS_PER_PROCESS: usize = 4;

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

pub(crate) struct VmaTableInner {
    pools: &'static mut [catalyst_verified::typed_pool::TypedPool],
    entries: &'static mut [Vma],
}

impl VmaTableInner {
    pub(crate) const fn new() -> Self {
        VmaTableInner {
            pools: &mut [],
            entries: &mut [],
        }
    }

    fn alloc_tables(&mut self, limit: usize) -> Result<(), &'static str> {
        const SLOT_SIZE: usize = core::mem::size_of::<Vma>();
        let pools: &'static mut [catalyst_verified::typed_pool::TypedPool] =
            crate::kernel_tables::alloc_slice(limit).ok_or("vma pool region exhausted")?;
        for pool in pools.iter_mut() {
            *pool = catalyst_verified::typed_pool::TypedPool::const_new(SLOT_SIZE);
        }
        let entries: &'static mut [Vma] =
            crate::kernel_tables::alloc_slice(limit * MAX_VMAS_PER_PROCESS)
                .ok_or("vma entry region exhausted")?;
        self.pools = pools;
        self.entries = entries;
        Ok(())
    }

    #[inline]
    fn row(&self, pidx: usize) -> core::ops::Range<usize> {
        pidx * MAX_VMAS_PER_PROCESS..(pidx + 1) * MAX_VMAS_PER_PROCESS
    }
}

/// Boot allocation of the runtime-length VMA tables.
pub fn init() {
    cell()
        .vma_table
        .lock()
        .alloc_tables(process_limit())
        .expect("vma: cannot allocate tables");
}

pub fn init_process_vmas(pid: ProcessId) -> Result<(), &'static str> {
    let idx = pid.as_u64() as usize;
    if idx >= process_limit() {
        return Err("PID out of range");
    }
    let frame = crate::memory::allocate_frame().map_err(|_| "VMA pool: out of memory")?;
    let mut table = cell().vma_table.lock();
    table.pools[idx].add_page(frame.as_usize() as u64);
    Ok(())
}

pub fn cleanup_vmas(pid: ProcessId) {
    let idx = pid.as_u64() as usize;
    if idx >= process_limit() {
        return;
    }

    let mut table = cell().vma_table.lock();
    let mut pages = [0u64; 4];
    let count = table.pools[idx].destroy(&mut pages);
    for page in pages.iter().take(count) {
        if *page != 0 {
            unsafe {
                crate::memory::free_frame(catalyst_verified::PhysAddr::new(*page as usize));
            }
        }
    }
    let row = table.row(idx);
    for entry in &mut table.entries[row] {
        *entry = Vma::empty();
    }
}

pub fn add_vma(
    pid: ProcessId,
    vma_type: VmaType,
    start: u64,
    end: u64,
    max_pages: u16,
) -> Result<(), &'static str> {
    let idx = pid.as_u64() as usize;
    if idx >= process_limit() {
        return Err("PID out of range");
    }

    let mut table = cell().vma_table.lock();
    let handle = table.pools[idx]
        .allocate()
        .ok_or("VMA table full for process")?;
    let slot = handle.index();
    if slot >= MAX_VMAS_PER_PROCESS {
        table.pools[idx].free(handle);
        return Err("VMA table full for process");
    }
    let row = table.row(idx);
    table.entries[row][slot] = Vma {
        start,
        end,
        vma_type,
        mapped_pages: 0,
        max_pages,
        active: true,
    };
    Ok(())
}

/// Find the VMA covering `addr` for `pid`.
///
/// Spins on the VMA table lock rather than giving up (SYNTHOS-078):
/// this is called from the page fault handler, where a failed lookup
/// terminates the faulting process. The table is only ever held for
/// short, non-blocking critical sections (add/cleanup/record), so
/// spinning on contention from another CPU is safe — the fault
/// handler holds no other lock while acquiring this one.
pub fn find_vma(pid: ProcessId, addr: u64) -> Option<Vma> {
    let idx = pid.as_u64() as usize;
    if idx >= process_limit() {
        return None;
    }

    let table = cell().vma_table.lock();
    let row = table.row(idx);
    for entry in &table.entries[row] {
        if entry.contains(addr) {
            return Some(*entry);
        }
    }
    None
}

/// Record that a page in a VMA has been mapped.
///
/// Spins on the VMA table lock rather than giving up (SYNTHOS-078):
/// returning false here makes the page fault handler kill the process
/// even though the mapping was successfully installed. Lock contention
/// with another CPU (e.g. add_vma during a concurrent spawn) must not
/// be reported as a failure.
pub fn record_mapped_page(pid: ProcessId, addr: u64) -> bool {
    let idx = pid.as_u64() as usize;
    if idx >= process_limit() {
        return false;
    }

    let mut table = cell().vma_table.lock();
    let row = table.row(idx);
    for entry in &mut table.entries[row] {
        if entry.contains(addr) {
            if entry.mapped_pages < entry.max_pages {
                entry.mapped_pages += 1;
                return true;
            }
            return false;
        }
    }
    false
}

#[allow(dead_code)]
pub fn remove_vmas_for_pid(pid: ProcessId) {
    cleanup_vmas(pid);
}
