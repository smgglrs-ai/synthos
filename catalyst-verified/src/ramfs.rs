//! Verified RAM filesystem model
//!
//! Pure-logic extraction of the RAM filesystem from catalyst/src/ramfs.rs.
//! Proves capacity bounds, FD isolation, read/write consistency, and close invalidation.

use crate::types::ProcessId;

#[cfg(not(kani))]
const MAX_FILES: usize = 128;
#[cfg(kani)]
const MAX_FILES: usize = 4;

#[cfg(not(kani))]
const MAX_NAME_LEN: usize = 32;
#[cfg(kani)]
const MAX_NAME_LEN: usize = 8;

#[cfg(not(kani))]
const MAX_FDS_PER_PROCESS: usize = 16;
#[cfg(kani)]
const MAX_FDS_PER_PROCESS: usize = 4;

#[cfg(not(kani))]
const MAX_PROCESSES: usize = 64;
#[cfg(kani)]
const MAX_PROCESSES: usize = 4;

const MAX_DATA_SIZE: usize = 64;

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
struct FileEntry {
    name: [u8; MAX_NAME_LEN],
    name_len: u8,
    active: bool,
    owner: u64,
    data: [u8; MAX_DATA_SIZE],
    size: usize,
}

impl FileEntry {
    const fn empty() -> Self {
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
struct FdEntry {
    active: bool,
    file_index: usize,
    offset: usize,
    writable: bool,
}

impl FdEntry {
    const fn empty() -> Self {
        FdEntry {
            active: false,
            file_index: 0,
            offset: 0,
            writable: false,
        }
    }
}

pub struct RamFsModel {
    files: [FileEntry; MAX_FILES],
    fds: [[FdEntry; MAX_FDS_PER_PROCESS]; MAX_PROCESSES],
}

impl Default for RamFsModel {
    fn default() -> Self {
        Self::new()
    }
}

impl RamFsModel {
    pub const fn new() -> Self {
        RamFsModel {
            files: [FileEntry::empty(); MAX_FILES],
            fds: [[FdEntry::empty(); MAX_FDS_PER_PROCESS]; MAX_PROCESSES],
        }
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

    pub fn open_fd(&mut self, pid: ProcessId, file_index: usize, writable: bool) -> Result<usize, FsError> {
        let pidx = pid.as_u64() as usize;
        if pidx >= MAX_PROCESSES {
            return Err(FsError::InvalidArgument);
        }
        if file_index >= MAX_FILES || !self.files[file_index].active {
            return Err(FsError::InvalidArgument);
        }
        for i in 0..MAX_FDS_PER_PROCESS {
            if !self.fds[pidx][i].active {
                self.fds[pidx][i] = FdEntry {
                    active: true,
                    file_index,
                    offset: 0,
                    writable,
                };
                return Ok(i);
            }
        }
        Err(FsError::OutOfFds)
    }

    pub fn close_fd(&mut self, pid: ProcessId, fd: usize) -> Result<(), FsError> {
        let pidx = pid.as_u64() as usize;
        if pidx >= MAX_PROCESSES || fd >= MAX_FDS_PER_PROCESS {
            return Err(FsError::InvalidFd);
        }
        if !self.fds[pidx][fd].active {
            return Err(FsError::InvalidFd);
        }
        self.fds[pidx][fd].active = false;
        Ok(())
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

    pub fn read_data(&mut self, pid: ProcessId, fd: usize, buf: &mut [u8]) -> Result<usize, FsError> {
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
        let to_read = if buf.len() < available { buf.len() } else { available };
        buf[..to_read].copy_from_slice(&file.data[offset..offset + to_read]);
        self.fds[pidx][fd].offset += to_read;
        Ok(to_read)
    }

    pub fn file_count(&self) -> usize {
        self.files.iter().filter(|f| f.active).count()
    }

    pub fn fd_active(&self, pid: ProcessId, fd: usize) -> bool {
        let pidx = pid.as_u64() as usize;
        if pidx >= MAX_PROCESSES || fd >= MAX_FDS_PER_PROCESS {
            return false;
        }
        self.fds[pidx][fd].active
    }
}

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
    #[kani::unwind(5)]
    fn verify_file_capacity_bounded() {
        let mut fs = RamFsModel::new();
        let names: [u8; 4] = [b'A', b'B', b'C', b'D'];
        for i in 0..MAX_FILES {
            let _ = fs.create_file(&names[i..i+1], ProcessId::new(1));
        }
        assert!(fs.file_count() <= MAX_FILES);

        let r = fs.create_file(&[b'Z'], ProcessId::new(1));
        assert!(r == Err(FsError::OutOfFiles));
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

    #[kani::proof]
    fn verify_read_returns_written_data() {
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

    #[kani::proof]
    fn verify_write_respects_permissions() {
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

    #[kani::proof]
    fn verify_empty_name_rejected() {
        let mut fs = RamFsModel::new();
        let r = fs.create_file(&[], ProcessId::new(1));
        assert!(r == Err(FsError::InvalidName));
    }

    #[kani::proof]
    #[kani::unwind(5)]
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
