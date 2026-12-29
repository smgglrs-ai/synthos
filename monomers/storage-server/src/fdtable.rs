//! File descriptor table
//!
//! Maps (process, fd_index) to open file state.
//! Each process gets up to MAX_FDS_PER_PROCESS open files.

use crate::catalog::CatalogEntry;

const MAX_PROCESSES: usize = 4;
const MAX_FDS_PER_PROCESS: usize = 4;

pub struct OpenFile {
    pub active: bool,
    pub owner_pid: u64,
    pub name_hash: u64,
    pub content_hash: [u8; 32],
    pub size: u64,
    pub offset: u64,
    pub flags: u16,
    pub disk_lba: u64,
    pub inline_data: [u8; 2048],
    pub inline_len: usize,
}

impl OpenFile {
    pub const fn empty() -> Self {
        OpenFile {
            active: false,
            owner_pid: 0,
            name_hash: 0,
            content_hash: [0; 32],
            size: 0,
            offset: 0,
            flags: 0,
            disk_lba: 0,
            inline_data: [0; 2048],
            inline_len: 0,
        }
    }
}

pub struct FdTable {
    fds: [OpenFile; MAX_PROCESSES * MAX_FDS_PER_PROCESS],
}

impl FdTable {
    pub const fn new() -> Self {
        const EMPTY: OpenFile = OpenFile::empty();
        FdTable {
            fds: [EMPTY; MAX_PROCESSES * MAX_FDS_PER_PROCESS],
        }
    }

    pub fn open(&mut self, pid: u64, entry: &CatalogEntry) -> Option<u8> {
        // Find a free slot for this process
        for i in 0..self.fds.len() {
            if !self.fds[i].active {
                let fd = &mut self.fds[i];
                fd.active = true;
                fd.owner_pid = pid;
                fd.name_hash = entry.name_hash;
                fd.content_hash = entry.content_hash;
                fd.size = entry.size;
                fd.offset = 0;
                fd.flags = entry.flags;
                fd.disk_lba = 0;
                if entry.is_inline() {
                    fd.inline_data[..entry.inline_len]
                        .copy_from_slice(&entry.inline_data[..entry.inline_len]);
                    fd.inline_len = entry.inline_len;
                } else {
                    fd.inline_len = 0;
                }
                return Some(i as u8);
            }
        }
        None
    }

    pub fn get(&self, fd_idx: u8) -> Option<&OpenFile> {
        let f = self.fds.get(fd_idx as usize)?;
        if f.active {
            Some(f)
        } else {
            None
        }
    }

    pub fn get_mut(&mut self, fd_idx: u8) -> Option<&mut OpenFile> {
        let f = self.fds.get_mut(fd_idx as usize)?;
        if f.active {
            Some(f)
        } else {
            None
        }
    }

    pub fn close(&mut self, fd_idx: u8) -> bool {
        if let Some(f) = self.fds.get_mut(fd_idx as usize) {
            if f.active {
                *f = OpenFile::empty();
                return true;
            }
        }
        false
    }
}
