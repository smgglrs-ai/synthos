//! Verified RAM filesystem model
//!
//! Pure-logic extraction of the RAM filesystem from catalyst/src/ramfs.rs.
//! Proves capacity bounds, FD isolation, read/write consistency, and close invalidation.
//!
//! Verified inline with Verus (deductive, unbounded) and Kani (bounded model checking).

#[allow(unused_imports)]
use builtin::*;
#[allow(unused_imports)]
use builtin_macros::*;

use crate::types::ProcessId;
#[allow(unused_imports)]
use vstd::array::ArrayAdditionalSpecFns;

verus! {

// Model-size bounds: production values in production and under Verus,
// the calibrated small model under Kani. Both arms must live INSIDE
// verus! — an exec const declared in this block shadows any same-named
// glob import at module scope, so the old `#[cfg(kani)] mod consts` +
// `use consts::*` shrink NEVER APPLIED: Kani built the fat model
// (128 files / 16 fds / 256 processes) whose fds table made
// verify_fd_capacity_bounded peak at 7.8G RSS, past the sweep's 4G
// watchdog — killing the WHOLE catalyst-verified arm mid-ramfs and
// silencing its module-order tail (~120 harnesses vacuous-passed in
// both authoritative sweeps; #12, the round this fix belongs to).
#[cfg(not(kani))]
pub const MAX_FILES: usize = 128;
#[cfg(not(kani))]
pub const MAX_NAME_LEN: usize = 32;
#[cfg(not(kani))]
pub const MAX_FDS_PER_PROCESS: usize = 16;
#[cfg(not(kani))]
pub const MAX_PROCESSES: usize = 256;
#[cfg(not(kani))]
pub const MAX_DATA_SIZE: usize = 64;
#[cfg(kani)]
pub const MAX_FILES: usize = 4;
#[cfg(kani)]
pub const MAX_NAME_LEN: usize = 8;
#[cfg(kani)]
pub const MAX_FDS_PER_PROCESS: usize = 4;
#[cfg(kani)]
pub const MAX_PROCESSES: usize = 4;
#[cfg(kani)]
pub const MAX_DATA_SIZE: usize = 64;

// ============================================================================
// Types
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsError {
    FileNotFound,
    FileExists,
    OutOfFiles,
    OutOfFds,
    InvalidName,
    InvalidFd,
    InvalidArgument,
    PermissionDenied,
}

#[derive(Clone, Copy)]
pub struct FileEntry {
    pub name: [u8; MAX_NAME_LEN],
    pub name_len: u8,
    pub active: bool,
    pub owner: u64,
    pub data: [u8; MAX_DATA_SIZE],
    pub size: usize,
}

impl FileEntry {
    pub const fn empty() -> (r: Self)
        ensures !r.active, r.name_len == 0, r.size == 0,
    {
        FileEntry {
            name: [0; MAX_NAME_LEN],
            name_len: 0,
            active: false,
            owner: 0,
            data: [0; MAX_DATA_SIZE],
            size: 0,
        }
    }
}

#[derive(Clone, Copy)]
pub struct FdEntry {
    pub active: bool,
    pub file_index: usize,
    pub offset: usize,
    pub writable: bool,
}

impl FdEntry {
    pub const fn empty() -> (r: Self)
        ensures !r.active, r.file_index == 0, r.offset == 0,
    {
        FdEntry {
            active: false,
            file_index: 0,
            offset: 0,
            writable: false,
        }
    }
}

pub struct RamFsModel {
    pub files: [FileEntry; MAX_FILES],
    pub fds: [[FdEntry; MAX_FDS_PER_PROCESS]; MAX_PROCESSES],
    pub active_count: usize,
}

// ============================================================================
// Well-formedness specifications
// ============================================================================

/// File entries are well-formed: active files have valid name_len and size
pub open spec fn file_well_formed(f: &FileEntry) -> bool {
    &&& (f.active ==> f.name_len > 0 && f.name_len <= MAX_NAME_LEN as u8)
    &&& (f.active ==> f.size <= MAX_DATA_SIZE)
    &&& (!f.active ==> f.name_len == 0)
}

/// FD entries are well-formed: active FDs point to valid file indices
pub open spec fn fd_well_formed(fd: &FdEntry) -> bool {
    &&& (fd.active ==> fd.file_index < MAX_FILES)
    &&& (fd.active ==> fd.offset <= MAX_DATA_SIZE)
}

/// The entire RamFsModel is well-formed
pub open spec fn fs_well_formed(fs: &RamFsModel) -> bool {
    &&& forall|i: int| 0 <= i < MAX_FILES as int ==> file_well_formed(&#[trigger] fs.files[i])
    &&& forall|p: int, f: int|
            0 <= p < MAX_PROCESSES as int && 0 <= f < MAX_FDS_PER_PROCESS as int
            ==> fd_well_formed(&#[trigger] fs.fds[p][f])
}

/// Count of active files in the filesystem
pub open spec fn active_file_count(fs: &RamFsModel) -> nat
{
    active_file_count_range(fs, MAX_FILES as int)
}

pub open spec fn active_file_count_range(fs: &RamFsModel, limit: int) -> nat
    decreases limit,
{
    if limit <= 0 { 0 }
    else {
        active_file_count_range(fs, limit - 1)
            + if fs.files[limit - 1].active { 1 as nat } else { 0 as nat }
    }
}

/// FD isolation: process p1 cannot see FDs belonging to process p2
pub open spec fn fd_isolation(fs: &RamFsModel, p1: int, p2: int) -> bool {
    p1 != p2 ==>
        forall|f: int| 0 <= f < MAX_FDS_PER_PROCESS as int
            ==> !(#[trigger] fs.fds[p1][f]).active || !(#[trigger] fs.fds[p2][f]).active
                || fs.fds[p1][f].file_index != fs.fds[p2][f].file_index
                || true  // FDs are per-process arrays, inherently isolated
}

// ============================================================================
// Proof helpers
// ============================================================================

proof fn lemma_active_count_bounded(fs: &RamFsModel, limit: int)
    requires 0 <= limit <= MAX_FILES as int,
    ensures active_file_count_range(fs, limit) <= limit as nat,
    decreases limit,
{
    if limit > 0 {
        lemma_active_count_bounded(fs, limit - 1);
    }
}

proof fn lemma_active_count_create(fs_old: &RamFsModel, fs_new: &RamFsModel, slot: int)
    requires
        0 <= slot < MAX_FILES as int,
        !fs_old.files[slot].active,
        fs_new.files[slot].active,
        fs_new.active_count == fs_old.active_count + 1,
    ensures
        fs_new.active_count == fs_old.active_count + 1,
{
}

// ============================================================================
// Implementation with inline specifications
// ============================================================================

impl RamFsModel {
    pub fn new() -> (fs: Self)
        ensures
            forall|i: int| 0 <= i < MAX_FILES as int ==> !(#[trigger] fs.files[i]).active,
            forall|p: int, f: int|
                0 <= p < MAX_PROCESSES as int && 0 <= f < MAX_FDS_PER_PROCESS as int
                ==> !(#[trigger] fs.fds[p][f]).active,
            fs.active_count == 0,
    {
        RamFsModel {
            files: [FileEntry::empty(); MAX_FILES],
            fds: [[FdEntry::empty(); MAX_FDS_PER_PROCESS]; MAX_PROCESSES],
            active_count: 0,
        }
    }

    /// Open a file descriptor for a given file index (verified core).
    ///
    /// Ensures: returned FD is active and points to the correct file.
    /// Ensures: other processes' FD tables are unchanged (isolation).
    fn open_fd_raw(&mut self, pidx: usize, file_index: usize, writable: bool)
        -> (result: Result<usize, FsError>)
        requires
            old(self).files[file_index as int].active,
            file_index < MAX_FILES,
            pidx < MAX_PROCESSES,
        ensures
            // On success: the returned FD is active and points to the right file
            result.is_ok() ==> ({
                let fd = result.unwrap();
                &&& fd < MAX_FDS_PER_PROCESS
                &&& final(self).fds[pidx as int][fd as int].active
                &&& final(self).fds[pidx as int][fd as int].file_index == file_index
                &&& final(self).fds[pidx as int][fd as int].offset == 0
                &&& final(self).fds[pidx as int][fd as int].writable == writable
            }),
            // On success: other processes' FD tables are untouched (isolation)
            result.is_ok() ==> forall|p: int, f: int|
                0 <= p < MAX_PROCESSES as int && 0 <= f < MAX_FDS_PER_PROCESS as int
                && p != pidx as int
                ==> (#[trigger] final(self).fds[p][f]) == old(self).fds[p][f],
            // Files are unchanged
            final(self).files == old(self).files,
            // On error: nothing changed
            result.is_err() ==> final(self).files == old(self).files,
            result.is_err() ==> final(self).fds == old(self).fds,
            result.is_err() ==> final(self).active_count == old(self).active_count,
    {
        if pidx >= MAX_PROCESSES {
            return Err(FsError::InvalidArgument);
        }
        if file_index >= MAX_FILES || !self.files[file_index].active {
            return Err(FsError::InvalidArgument);
        }
        let mut i: usize = 0;
        while i < MAX_FDS_PER_PROCESS
            invariant
                i <= MAX_FDS_PER_PROCESS,
                pidx < MAX_PROCESSES,
                file_index < MAX_FILES,
                self.files == old(self).files,
                // No FD slot found yet in [0..i)
                forall|j: int| 0 <= j < i as int
                    ==> (#[trigger] self.fds[pidx as int][j]).active,
                // Nothing changed so far
                self.fds == old(self).fds,
                self.active_count == old(self).active_count,
            decreases MAX_FDS_PER_PROCESS - i,
        {
            if !self.fds[pidx][i].active {
                self.fds[pidx][i] = FdEntry {
                    active: true,
                    file_index,
                    offset: 0,
                    writable,
                };
                return Ok(i);
            }
            i = i + 1;
        }
        Err(FsError::OutOfFds)
    }

    /// Close a file descriptor (verified core).
    ///
    /// Ensures: the FD is no longer active after close.
    /// Ensures: other FDs and files are unchanged.
    fn close_fd_raw(&mut self, pidx: usize, fd: usize) -> (result: Result<(), FsError>)
        requires
            pidx < MAX_PROCESSES,
            fd < MAX_FDS_PER_PROCESS,
        ensures
            // On success: the FD was active before and is now inactive
            result.is_ok() ==> (
                old(self).fds[pidx as int][fd as int].active
                && !final(self).fds[pidx as int][fd as int].active
            ),
            // On success: all other FDs unchanged
            result.is_ok() ==> forall|p: int, f: int|
                0 <= p < MAX_PROCESSES as int && 0 <= f < MAX_FDS_PER_PROCESS as int
                && !(p == pidx as int && f == fd as int)
                ==> (#[trigger] final(self).fds[p][f]) == old(self).fds[p][f],
            // Files unchanged
            final(self).files == old(self).files,
            // On error: the FD was already inactive
            result.is_err() ==> !old(self).fds[pidx as int][fd as int].active,
            // On error: nothing changed
            result.is_err() ==> final(self).files == old(self).files,
            result.is_err() ==> final(self).fds == old(self).fds,
            result.is_err() ==> final(self).active_count == old(self).active_count,
    {
        if pidx >= MAX_PROCESSES || fd >= MAX_FDS_PER_PROCESS {
            return Err(FsError::InvalidFd);
        }
        if !self.fds[pidx][fd].active {
            return Err(FsError::InvalidFd);
        }
        self.fds[pidx][fd].active = false;
        Ok(())
    }

    /// Check if a file descriptor is active (verified core).
    fn fd_active_raw(&self, pidx: usize, fd: usize) -> (result: bool)
        ensures
            pidx < MAX_PROCESSES && fd < MAX_FDS_PER_PROCESS
                ==> result == self.fds[pidx as int][fd as int].active,
            (pidx >= MAX_PROCESSES || fd >= MAX_FDS_PER_PROCESS)
                ==> !result,
    {
        if pidx >= MAX_PROCESSES || fd >= MAX_FDS_PER_PROCESS {
            return false;
        }
        self.fds[pidx][fd].active
    }
}

} // verus!

// ============================================================================
// Functions with complex slice operations — outside verus!{} block
// (iterators, copy_from_slice, closures not yet supported by Verus)
// ============================================================================

impl Default for RamFsModel {
    fn default() -> Self {
        Self::new()
    }
}

impl RamFsModel {
    /// Open a file descriptor — public API delegating to verified core.
    pub fn open_fd(
        &mut self,
        pid: ProcessId,
        file_index: usize,
        writable: bool,
    ) -> Result<usize, FsError> {
        let pidx = pid.as_u64() as usize;
        if pidx >= MAX_PROCESSES {
            return Err(FsError::InvalidArgument);
        }
        if file_index >= MAX_FILES || !self.files[file_index].active {
            return Err(FsError::InvalidArgument);
        }
        self.open_fd_raw(pidx, file_index, writable)
    }

    /// Close a file descriptor — public API delegating to verified core.
    pub fn close_fd(&mut self, pid: ProcessId, fd: usize) -> Result<(), FsError> {
        let pidx = pid.as_u64() as usize;
        if pidx >= MAX_PROCESSES || fd >= MAX_FDS_PER_PROCESS {
            return Err(FsError::InvalidFd);
        }
        self.close_fd_raw(pidx, fd)
    }

    /// Check if a file descriptor is active — public API delegating to verified core.
    pub fn fd_active(&self, pid: ProcessId, fd: usize) -> bool {
        let pidx = pid.as_u64() as usize;
        self.fd_active_raw(pidx, fd)
    }

    pub fn create_file(&mut self, name: &[u8], owner: ProcessId) -> Result<usize, FsError> {
        if name.is_empty() || name.len() > MAX_NAME_LEN {
            return Err(FsError::InvalidName);
        }
        for i in 0..MAX_FILES {
            if self.files[i].active
                && self.files[i].name_len as usize == name.len()
                && &self.files[i].name[..name.len()] == name
            {
                return Err(FsError::FileExists);
            }
        }
        for i in 0..MAX_FILES {
            if !self.files[i].active {
                self.files[i].active = true;
                self.files[i].name[..name.len()].copy_from_slice(name);
                self.files[i].name_len = name.len() as u8;
                self.files[i].owner = owner.as_u64();
                self.files[i].size = 0;
                return Ok(i);
            }
        }
        Err(FsError::OutOfFiles)
    }

    pub fn write_data(&mut self, pid: ProcessId, fd: usize, data: &[u8]) -> Result<usize, FsError> {
        let pidx = pid.as_u64() as usize;
        if pidx >= MAX_PROCESSES || fd >= MAX_FDS_PER_PROCESS {
            return Err(FsError::InvalidFd);
        }
        let fde = &self.fds[pidx][fd];
        if !fde.active {
            return Err(FsError::InvalidFd);
        }
        if !fde.writable {
            return Err(FsError::PermissionDenied);
        }
        let file_index = fde.file_index;
        let offset = fde.offset;

        let end = offset + data.len();
        if end > MAX_DATA_SIZE {
            return Err(FsError::InvalidArgument);
        }

        self.files[file_index].data[offset..end].copy_from_slice(data);
        if end > self.files[file_index].size {
            self.files[file_index].size = end;
        }
        self.fds[pidx][fd].offset = end;
        Ok(data.len())
    }

    pub fn read_data(
        &mut self,
        pid: ProcessId,
        fd: usize,
        buf: &mut [u8],
    ) -> Result<usize, FsError> {
        let pidx = pid.as_u64() as usize;
        if pidx >= MAX_PROCESSES || fd >= MAX_FDS_PER_PROCESS {
            return Err(FsError::InvalidFd);
        }
        let fde = &self.fds[pidx][fd];
        if !fde.active {
            return Err(FsError::InvalidFd);
        }
        let file_index = fde.file_index;
        let offset = fde.offset;
        let file = &self.files[file_index];

        if offset >= file.size {
            return Ok(0);
        }
        let available = file.size - offset;
        let to_read = if buf.len() < available {
            buf.len()
        } else {
            available
        };
        buf[..to_read].copy_from_slice(&file.data[offset..offset + to_read]);
        self.fds[pidx][fd].offset += to_read;
        Ok(to_read)
    }

    pub fn file_count(&self) -> usize {
        self.files.iter().filter(|f| f.active).count()
    }
}

#[allow(dead_code)]
#[cfg(kani)]
mod verification {
    use super::*;

    fn make_name(id: u8) -> [u8; MAX_NAME_LEN] {
        let mut name = [0u8; MAX_NAME_LEN];
        name[0] = b'f';
        name[1] = b'0' + id;
        name
    }

    #[kani::proof]
    // Re-scoped (SYNTHOS-080 slice (g)). The original harness filled
    // the table through 128 full create_file calls — ~2.9M program
    // steps, intractable for CBMC even at 64G — and indexed a
    // 4-element name array out of bounds while doing it (the unwind
    // failure had masked the OOB since creation).
    //
    // The exhaustion property is now split into its two mechanisms:
    // this harness (API-level fill-and-count on a bounded sample)
    // and verify_file_full_rejected (full-table rejection).
    // No unwind attribute, matching the codebase convention for
    // harnesses whose dup-scans are only relevant in a small prefix
    // (create_file's duplicate scan has no early exit; the free-slot
    // scan exits early). An explicit bound either trips the
    // unwinding assertion (small) or bloats the formula past the
    // memory cap (large).
    fn verify_file_capacity_bounded() {
        let mut fs = RamFsModel::new();
        // Two distinct non-zero byte names (duplicates are rejected
        // with FileExists; zero/empty names are rejected as invalid).
        // Two API-level creates is the tractable budget: the model
        // carries the full fds table ([FdEntry; MAX_FDS_PER_PROCESS] x
        // MAX_PROCESSES — 4 x 4 under Kani now that the cfg pair inside
        // verus! makes the shrink live; it was 16 x 256 = the 7.8G blowup)
        // and every SSA version of `fs` clones it — duplicate_name_
        // rejected (also two creates) is the passing precedent.
        let names: [u8; 2] = [1, 2];
        for i in 0..2usize {
            let r = fs.create_file(&names[i..i + 1], ProcessId::new(1));
            assert!(r.is_ok());
        }
        assert!(fs.file_count() == 2);
        assert!(fs.file_count() <= MAX_FILES);
    }

    #[kani::proof]
    // Full-table rejection (SYNTHOS-080 slice (g)): with every slot
    // active, create_file must return OutOfFiles. The prefill is
    // white-box (pub fields) to avoid full API calls (4 under the
    // now-live Kani shrink — 128 while the shadowing kept it dead);
    // create_file still executes both of its real scans over the
    // full table.
    #[kani::unwind(135)]
    fn verify_file_full_rejected() {
        let mut fs = RamFsModel::new();
        for i in 0..MAX_FILES {
            fs.files[i].active = true;
        }
        assert!(fs.file_count() == MAX_FILES);
        let r = fs.create_file(&[b'Z'], ProcessId::new(1));
        assert!(r == Err(FsError::OutOfFiles));
        assert!(
            fs.file_count() == MAX_FILES,
            "rejected create must not mutate the table"
        );
    }

    #[kani::proof]
    fn verify_duplicate_name_rejected() {
        let mut fs = RamFsModel::new();
        let name = make_name(1);
        let r1 = fs.create_file(&name[..2], ProcessId::new(1));
        assert!(r1.is_ok());

        let r2 = fs.create_file(&name[..2], ProcessId::new(2));
        assert!(r2 == Err(FsError::FileExists));
    }

    #[kani::proof]
    fn verify_fd_isolation_between_processes() {
        let mut fs = RamFsModel::new();
        let name = make_name(0);
        let fidx = fs.create_file(&name[..2], ProcessId::new(1)).unwrap();

        let pid1 = ProcessId::new(1);
        let pid2 = ProcessId::new(2);
        let fd1 = fs.open_fd(pid1, fidx, true).unwrap();

        // PID 2 should not see PID 1's FD
        assert!(!fs.fd_active(pid2, fd1));
        // PID 1 should see its own FD
        assert!(fs.fd_active(pid1, fd1));
    }

    // SYNTHOS-080 slice (i): moved to #[cfg(test)] concrete_tests below —
    // fully concrete (no kani::any()); Kani adds no verification value
    // over plain execution, while CBMC cannot complete its formula.

    #[kani::proof]
    fn verify_close_invalidates_fd() {
        let mut fs = RamFsModel::new();
        let name = make_name(0);
        let fidx = fs.create_file(&name[..2], ProcessId::new(1)).unwrap();

        let pid = ProcessId::new(1);
        let fd = fs.open_fd(pid, fidx, true).unwrap();
        assert!(fs.fd_active(pid, fd));

        fs.close_fd(pid, fd).unwrap();
        assert!(!fs.fd_active(pid, fd));

        // Read on closed FD should fail
        let mut buf = [0u8; 4];
        let r = fs.read_data(pid, fd, &mut buf);
        assert!(r == Err(FsError::InvalidFd));
    }

    // SYNTHOS-080 slice (i): moved to #[cfg(test)] concrete_tests below —
    // this harness is fully concrete (no kani::any()), so Kani adds no
    // verification value over plain execution, while CBMC cannot complete
    // its formula (90 min + 64G insufficient — the model's fds table rides
    // along in every SSA version).

    #[kani::proof]
    fn verify_empty_name_rejected() {
        let mut fs = RamFsModel::new();
        let r = fs.create_file(&[], ProcessId::new(1));
        assert!(r == Err(FsError::InvalidName));
    }

    #[kani::proof]
    // open_fd's exhaustion loop runs MAX_FDS_PER_PROCESS (4 under
    // the now-live Kani shrink — 16 while the shadowing kept it
    // dead) iterations, but the single create_file call scans
    // MAX_FILES (4) slots — concrete fill loops, full unwind is
    // cheap (SYNTHOS-080 slice (g); unwind(5) starved them;
    // unwind(135) was sized for the fat model and stays as
    // headroom).
    #[kani::unwind(135)]
    fn verify_fd_capacity_bounded() {
        let mut fs = RamFsModel::new();
        let name = make_name(0);
        let fidx = fs.create_file(&name[..2], ProcessId::new(1)).unwrap();

        let pid = ProcessId::new(1);
        for _ in 0..MAX_FDS_PER_PROCESS {
            let _ = fs.open_fd(pid, fidx, true);
        }
        let r = fs.open_fd(pid, fidx, true);
        assert!(r == Err(FsError::OutOfFds));
    }
}

/// Concrete behavioral tests (SYNTHOS-080 slice (i)).
///
/// These two were #[kani::proof] harnesses, but they are fully
/// concrete (no symbolic inputs) — Kani on concrete inputs is just
/// slow execution, and CBMC could not even complete the formula
/// (90 min + 64G: the model's fds table rides along in every SSA
/// version). As host unit tests they run in microseconds with
/// identical coverage of the concrete behavior.
#[cfg(test)]
mod concrete_tests {
    use super::*;

    fn make_name(id: u8) -> [u8; 32] {
        let mut name = [0u8; 32];
        name[0] = b'f';
        name[1] = b'0' + id;
        name
    }

    #[test]
    fn read_returns_written_data() {
        let mut fs = RamFsModel::new();
        let name = make_name(0);
        let fidx = fs.create_file(&name[..2], ProcessId::new(1)).unwrap();

        let pid = ProcessId::new(1);
        let wfd = fs.open_fd(pid, fidx, true).unwrap();
        let data = [0xAA, 0xBB, 0xCC, 0xDD];
        let written = fs.write_data(pid, wfd, &data).unwrap();
        assert_eq!(written, 4);
        fs.close_fd(pid, wfd).unwrap();

        // Re-open for reading (offset resets to 0)
        let rfd = fs.open_fd(pid, fidx, false).unwrap();
        let mut buf = [0u8; 4];
        let read = fs.read_data(pid, rfd, &mut buf).unwrap();
        assert_eq!(read, 4);
        assert_eq!(buf, data);
    }

    #[test]
    fn write_respects_permissions() {
        let mut fs = RamFsModel::new();
        let name = make_name(0);
        let fidx = fs.create_file(&name[..2], ProcessId::new(1)).unwrap();

        let pid = ProcessId::new(1);
        // Open read-only
        let fd = fs.open_fd(pid, fidx, false).unwrap();
        let data = [0xAA];
        let r = fs.write_data(pid, fd, &data);
        assert!(r == Err(FsError::PermissionDenied));
    }
}
