use catalyst_verified::ProcessId;
use crate::lock_order::{TrackedMutex as Mutex, LockId};

#[cfg(not(kani))]
const MAX_FILES: usize = 128;
#[cfg(kani)]
const MAX_FILES: usize = 4;

const MAX_NAME_LEN: usize = 32;
const MAX_PAGES_PER_FILE: usize = 16;

#[cfg(not(kani))]
const MAX_FDS_PER_PROCESS: usize = 16;
#[cfg(kani)]
const MAX_FDS_PER_PROCESS: usize = 4;

#[cfg(not(kani))]
const MAX_PROCESSES: usize = 256;
#[cfg(kani)]
const MAX_PROCESSES: usize = 4;
const PAGE_SIZE: usize = 4096;

pub const O_RDONLY: u32 = 1;
pub const O_WRONLY: u32 = 2;
pub const O_RDWR: u32 = 3;
pub const O_CREATE: u32 = 0x100;
pub const O_TRUNC: u32 = 0x200;

#[derive(Debug)]
pub enum FsError {
    FileNotFound,
    FileExists,
    OutOfFiles,
    OutOfFds,
    OutOfMemory,
    InvalidName,
    InvalidFd,
    InvalidArgument,
    PermissionDenied,
    FileTooLarge,
}

#[derive(Clone, Copy)]
struct FileEntry {
    name: [u8; MAX_NAME_LEN],
    name_len: u8,
    active: bool,
    owner: u64,
    size: u64,
    data_pages: [u64; MAX_PAGES_PER_FILE],
    page_count: usize,
}

impl FileEntry {
    const fn empty() -> Self {
        FileEntry {
            name: [0; MAX_NAME_LEN],
            name_len: 0,
            active: false,
            owner: 0,
            size: 0,
            data_pages: [0; MAX_PAGES_PER_FILE],
            page_count: 0,
        }
    }
}

struct RamFs {
    files: [FileEntry; MAX_FILES],
}

impl RamFs {
    const fn new() -> Self {
        RamFs {
            files: [FileEntry::empty(); MAX_FILES],
        }
    }

    fn find_file(&self, name: &[u8]) -> Option<usize> {
        for i in 0..MAX_FILES {
            if self.files[i].active
                && self.files[i].name_len as usize == name.len()
                && &self.files[i].name[..name.len()] == name
            {
                return Some(i);
            }
        }
        None
    }

    fn create_file(&mut self, name: &[u8], owner: ProcessId) -> Result<usize, FsError> {
        if name.is_empty() || name.len() > MAX_NAME_LEN {
            return Err(FsError::InvalidName);
        }
        if self.find_file(name).is_some() {
            return Err(FsError::FileExists);
        }
        for i in 0..MAX_FILES {
            if !self.files[i].active {
                self.files[i].active = true;
                self.files[i].name[..name.len()].copy_from_slice(name);
                self.files[i].name_len = name.len() as u8;
                self.files[i].owner = owner.as_u64();
                self.files[i].size = 0;
                self.files[i].page_count = 0;
                for p in 0..MAX_PAGES_PER_FILE {
                    self.files[i].data_pages[p] = 0;
                }
                return Ok(i);
            }
        }
        Err(FsError::OutOfFiles)
    }

    fn truncate_file(&mut self, file_idx: usize) {
        let file = &mut self.files[file_idx];
        for p in 0..file.page_count {
            if file.data_pages[p] != 0 {
                unsafe {
                    crate::memory::free_frame(catalyst_verified::PhysAddr::new(file.data_pages[p] as usize));
                }
                file.data_pages[p] = 0;
            }
        }
        file.size = 0;
        file.page_count = 0;
    }

    fn read_data(&self, file_idx: usize, offset: u64, buf: &mut [u8]) -> usize {
        let file = &self.files[file_idx];
        if offset >= file.size {
            return 0;
        }
        let available = (file.size - offset) as usize;
        let to_read = if buf.len() < available { buf.len() } else { available };
        let mut done = 0;
        let mut off = offset as usize;

        while done < to_read {
            let page_idx = off / PAGE_SIZE;
            let page_off = off % PAGE_SIZE;
            let chunk = {
                let remaining_in_page = PAGE_SIZE - page_off;
                let remaining_total = to_read - done;
                if remaining_in_page < remaining_total { remaining_in_page } else { remaining_total }
            };

            if page_idx >= MAX_PAGES_PER_FILE || file.data_pages[page_idx] == 0 {
                break;
            }

            let src = file.data_pages[page_idx] as *const u8;
            unsafe {
                let src_slice = core::slice::from_raw_parts(src.add(page_off), chunk);
                buf[done..done + chunk].copy_from_slice(src_slice);
            }

            done += chunk;
            off += chunk;
        }
        done
    }

    fn write_data(&mut self, file_idx: usize, offset: u64, data: &[u8]) -> Result<usize, FsError> {
        let end = offset as usize + data.len();
        let pages_needed = end.div_ceil(PAGE_SIZE);
        if pages_needed > MAX_PAGES_PER_FILE {
            return Err(FsError::FileTooLarge);
        }

        let file = &mut self.files[file_idx];

        // Allocate pages as needed
        while file.page_count < pages_needed {
            let frame = crate::memory::allocate_frame()
                .map_err(|_| FsError::OutOfMemory)?;
            // Zero the page
            unsafe {
                core::ptr::write_bytes(frame.as_usize() as *mut u8, 0, PAGE_SIZE);
            }
            file.data_pages[file.page_count] = frame.as_usize() as u64;
            file.page_count += 1;
        }

        let mut done = 0;
        let mut off = offset as usize;

        while done < data.len() {
            let page_idx = off / PAGE_SIZE;
            let page_off = off % PAGE_SIZE;
            let chunk = {
                let remaining_in_page = PAGE_SIZE - page_off;
                let remaining_total = data.len() - done;
                if remaining_in_page < remaining_total { remaining_in_page } else { remaining_total }
            };

            let dst = file.data_pages[page_idx] as *mut u8;
            unsafe {
                let dst_slice = core::slice::from_raw_parts_mut(dst.add(page_off), chunk);
                dst_slice.copy_from_slice(&data[done..done + chunk]);
            }

            done += chunk;
            off += chunk;
        }

        if end as u64 > file.size {
            file.size = end as u64;
        }

        Ok(done)
    }

    fn stat_file(&self, file_idx: usize) -> (u64, u64) {
        let file = &self.files[file_idx];
        (file.size, file.owner)
    }
}

#[derive(Clone, Copy)]
struct FdEntry {
    #[allow(dead_code)]
    active: bool,
    file_index: usize,
    offset: u64,
    flags: u32,
}

impl FdEntry {
    const fn empty() -> Self {
        FdEntry {
            active: false,
            file_index: 0,
            offset: 0,
            flags: 0,
        }
    }
}

struct FdTable {
    pools: [catalyst_verified::typed_pool::TypedPool; MAX_PROCESSES],
    entries: [[FdEntry; MAX_FDS_PER_PROCESS]; MAX_PROCESSES],
}

impl FdTable {
    const fn new() -> Self {
        const SLOT_SIZE: usize = core::mem::size_of::<FdEntry>();
        const EMPTY_POOL: catalyst_verified::typed_pool::TypedPool =
            catalyst_verified::typed_pool::TypedPool::const_new(SLOT_SIZE);
        FdTable {
            pools: [EMPTY_POOL; MAX_PROCESSES],
            entries: [[FdEntry::empty(); MAX_FDS_PER_PROCESS]; MAX_PROCESSES],
        }
    }

    fn pid_index(pid: ProcessId) -> Option<usize> {
        let idx = pid.as_u64() as usize;
        if idx >= MAX_PROCESSES { None } else { Some(idx) }
    }

    fn init_process(&mut self, pid: ProcessId) -> Result<(), FsError> {
        let pidx = Self::pid_index(pid).ok_or(FsError::InvalidArgument)?;
        let frame = crate::memory::allocate_frame()
            .map_err(|_| FsError::OutOfMemory)?;
        self.pools[pidx].add_page(frame.as_usize() as u64);
        Ok(())
    }

    fn cleanup_process(&mut self, pid: ProcessId) {
        let pidx = match Self::pid_index(pid) {
            Some(idx) => idx,
            None => return,
        };
        let mut pages = [0u64; 4];
        let count = self.pools[pidx].destroy(&mut pages);
        for page in pages.iter().take(count) {
            if *page != 0 {
                unsafe {
                    crate::memory::free_frame(
                        catalyst_verified::PhysAddr::new(*page as usize)
                    );
                }
            }
        }
        for i in 0..MAX_FDS_PER_PROCESS {
            self.entries[pidx][i] = FdEntry::empty();
        }
    }

    fn alloc_fd(&mut self, pid: ProcessId, file_index: usize, flags: u32) -> Result<u32, FsError> {
        let pidx = Self::pid_index(pid).ok_or(FsError::InvalidArgument)?;
        let handle = self.pools[pidx].allocate().ok_or(FsError::OutOfFds)?;
        let fdx = handle.index();
        if fdx >= MAX_FDS_PER_PROCESS {
            self.pools[pidx].free(handle);
            return Err(FsError::OutOfFds);
        }
        self.entries[pidx][fdx] = FdEntry {
            active: true,
            file_index,
            offset: 0,
            flags,
        };
        Ok(fdx as u32)
    }

    fn get_fd(&self, pid: ProcessId, fd: u32) -> Result<&FdEntry, FsError> {
        let pidx = Self::pid_index(pid).ok_or(FsError::InvalidArgument)?;
        let fdx = fd as usize;
        if fdx >= MAX_FDS_PER_PROCESS {
            return Err(FsError::InvalidFd);
        }
        let handle = catalyst_verified::typed_pool::SlotHandle::from_index(fdx);
        if !self.pools[pidx].is_allocated(handle) {
            return Err(FsError::InvalidFd);
        }
        Ok(&self.entries[pidx][fdx])
    }

    fn get_fd_mut(&mut self, pid: ProcessId, fd: u32) -> Result<&mut FdEntry, FsError> {
        let pidx = Self::pid_index(pid).ok_or(FsError::InvalidArgument)?;
        let fdx = fd as usize;
        if fdx >= MAX_FDS_PER_PROCESS {
            return Err(FsError::InvalidFd);
        }
        let handle = catalyst_verified::typed_pool::SlotHandle::from_index(fdx);
        if !self.pools[pidx].is_allocated(handle) {
            return Err(FsError::InvalidFd);
        }
        Ok(&mut self.entries[pidx][fdx])
    }

    fn close_fd(&mut self, pid: ProcessId, fd: u32) -> Result<(), FsError> {
        let pidx = Self::pid_index(pid).ok_or(FsError::InvalidArgument)?;
        let fdx = fd as usize;
        if fdx >= MAX_FDS_PER_PROCESS {
            return Err(FsError::InvalidFd);
        }
        let handle = catalyst_verified::typed_pool::SlotHandle::from_index(fdx);
        if !self.pools[pidx].is_allocated(handle) {
            return Err(FsError::InvalidFd);
        }
        self.pools[pidx].free(handle);
        self.entries[pidx][fdx] = FdEntry::empty();
        Ok(())
    }
}

static RAMFS: Mutex<RamFs> = Mutex::new(RamFs::new(), LockId::Ramfs);
static FD_TABLE: Mutex<FdTable> = Mutex::new(FdTable::new(), LockId::FdTable);

pub fn init() {
    log_info!("RamFS: Initialized (max ");
    crate::kprint::print_u64(MAX_FILES as u64);
    log_info!(" files, ");
    crate::kprint::print_u64((MAX_PAGES_PER_FILE * PAGE_SIZE / 1024) as u64);
    log_info!("KB max per file)\n\r");
}

pub fn init_process_fds(pid: ProcessId) -> Result<(), FsError> {
    let mut fdt = FD_TABLE.lock();
    fdt.init_process(pid)
}

pub fn cleanup_fds(pid: ProcessId) {
    let mut fdt = FD_TABLE.lock();
    fdt.cleanup_process(pid);
}

pub fn open(pid: ProcessId, name: &[u8], flags: u32) -> Result<u32, FsError> {
    let mut fs = RAMFS.lock();
    let access = flags & 0xFF;
    if access == 0 || access > O_RDWR {
        return Err(FsError::InvalidArgument);
    }

    let file_idx = match fs.find_file(name) {
        Some(idx) => {
            if flags & O_TRUNC != 0 && (access == O_WRONLY || access == O_RDWR) {
                fs.truncate_file(idx);
            }
            idx
        }
        None => {
            if flags & O_CREATE == 0 {
                return Err(FsError::FileNotFound);
            }
            fs.create_file(name, pid)?
        }
    };

    drop(fs);

    let mut fdt = FD_TABLE.lock();
    fdt.alloc_fd(pid, file_idx, flags)
}

pub fn read(pid: ProcessId, fd: u32, buf: &mut [u8]) -> Result<usize, FsError> {
    let fdt = FD_TABLE.lock();
    let fde = fdt.get_fd(pid, fd)?;
    if fde.flags & 0xFF == O_WRONLY {
        return Err(FsError::PermissionDenied);
    }
    let file_index = fde.file_index;
    let offset = fde.offset;
    drop(fdt);

    let fs = RAMFS.lock();
    let bytes_read = fs.read_data(file_index, offset, buf);
    drop(fs);

    let mut fdt = FD_TABLE.lock();
    if let Ok(fde) = fdt.get_fd_mut(pid, fd) {
        fde.offset += bytes_read as u64;
    }

    Ok(bytes_read)
}

pub fn write(pid: ProcessId, fd: u32, data: &[u8]) -> Result<usize, FsError> {
    let fdt = FD_TABLE.lock();
    let fde = fdt.get_fd(pid, fd)?;
    if fde.flags & 0xFF == O_RDONLY {
        return Err(FsError::PermissionDenied);
    }
    let file_index = fde.file_index;
    let offset = fde.offset;
    drop(fdt);

    let mut fs = RAMFS.lock();
    let bytes_written = fs.write_data(file_index, offset, data)?;
    drop(fs);

    let mut fdt = FD_TABLE.lock();
    if let Ok(fde) = fdt.get_fd_mut(pid, fd) {
        fde.offset += bytes_written as u64;
    }

    Ok(bytes_written)
}

pub fn close(pid: ProcessId, fd: u32) -> Result<(), FsError> {
    let mut fdt = FD_TABLE.lock();
    fdt.close_fd(pid, fd)
}

pub fn stat(name: &[u8]) -> Result<(u64, u64), FsError> {
    let fs = RAMFS.lock();
    match fs.find_file(name) {
        Some(idx) => Ok(fs.stat_file(idx)),
        None => Err(FsError::FileNotFound),
    }
}
