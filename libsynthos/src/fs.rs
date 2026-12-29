use crate::syscall;
use crate::types::SyscallError;
use crate::{ipc, services, ProcessId};

pub const O_RDONLY: u32 = 1;
pub const O_WRONLY: u32 = 2;
pub const O_RDWR: u32 = 3;
pub const O_CREATE: u32 = 0x100;
pub const O_TRUNC: u32 = 0x200;

// FD ranges: 0-127 = kernel RamFS, 128+ = StorageServer
const STORAGE_FD_BASE: u32 = 128;

// StorageServer IPC commands
const FS_CMD_OPEN: u8 = 1;
const FS_CMD_READ: u8 = 2;
const FS_CMD_CLOSE: u8 = 4;
const FS_CMD_STAT: u8 = 5;
const FS_CMD_CREATE: u8 = 11;

const MAX_MOUNTS: usize = 8;
const MAX_PREFIX_LEN: usize = 32;
const MAX_SERVICE_LEN: usize = 16;

struct MountEntry {
    active: bool,
    prefix: [u8; MAX_PREFIX_LEN],
    prefix_len: u8,
    service: [u8; MAX_SERVICE_LEN],
    service_len: u8,
    is_kernel: bool,
    cached_pid: u64,
}

impl MountEntry {
    const fn empty() -> Self {
        MountEntry {
            active: false,
            prefix: [0; MAX_PREFIX_LEN],
            prefix_len: 0,
            service: [0; MAX_SERVICE_LEN],
            service_len: 0,
            is_kernel: false,
            cached_pid: 0,
        }
    }
}

static mut MOUNT_TABLE: [MountEntry; MAX_MOUNTS] = {
    const EMPTY: MountEntry = MountEntry::empty();
    [EMPTY; MAX_MOUNTS]
};
static mut MOUNT_COUNT: usize = 0;

/// Register a mount point. `prefix` is the path prefix (e.g., b"/data/").
/// `service` is the IPC service name (e.g., b"fs"), or b"ramfs" for the kernel RamFS.
pub fn mount(prefix: &[u8], service: &[u8]) -> Result<(), SyscallError> {
    unsafe {
        if MOUNT_COUNT >= MAX_MOUNTS {
            return Err(SyscallError::OutOfResources);
        }
        let entry = &mut MOUNT_TABLE[MOUNT_COUNT];
        entry.active = true;
        let plen = prefix.len().min(MAX_PREFIX_LEN);
        entry.prefix[..plen].copy_from_slice(&prefix[..plen]);
        entry.prefix_len = plen as u8;
        let slen = service.len().min(MAX_SERVICE_LEN);
        entry.service[..slen].copy_from_slice(&service[..slen]);
        entry.service_len = slen as u8;
        entry.is_kernel = service == b"ramfs";
        entry.cached_pid = 0;
        MOUNT_COUNT += 1;
        Ok(())
    }
}

/// Resolve a path to (is_kernel, service_pid, local_name).
/// Longest-prefix match, entries checked in registration order.
fn resolve_mount(name: &[u8]) -> Result<(bool, ProcessId, &[u8]), SyscallError> {
    unsafe {
        let mut best_idx: Option<usize> = None;
        let mut best_len: usize = 0;

        for i in 0..MOUNT_COUNT {
            let entry = &MOUNT_TABLE[i];
            if !entry.active {
                continue;
            }
            let plen = entry.prefix_len as usize;
            let prefix = &entry.prefix[..plen];

            if name.starts_with(prefix) && plen > best_len {
                best_len = plen;
                best_idx = Some(i);
            }
            // Match exact prefix without trailing slash (e.g., "/tmp" matches "/tmp/")
            if plen > 0
                && prefix[plen - 1] == b'/'
                && name.len() == plen - 1
                && &name[..] == &prefix[..plen - 1]
            {
                if plen - 1 >= best_len {
                    best_len = plen;
                    best_idx = Some(i);
                }
            }
        }

        match best_idx {
            Some(idx) => {
                let entry = &mut MOUNT_TABLE[idx];
                if entry.is_kernel {
                    let local = &name[best_len..];
                    return Ok((true, ProcessId::new(0), local));
                }
                // Lazy service lookup
                if entry.cached_pid == 0 {
                    let sname = &entry.service[..entry.service_len as usize];
                    entry.cached_pid = services::lookup(sname)?;
                }
                let local = &name[best_len..];
                Ok((false, ProcessId::new(entry.cached_pid), local))
            }
            None => Err(SyscallError::InvalidArgument),
        }
    }
}

// Per-fd server PID tracking for fd-based operations (read/write/close)
const MAX_OPEN_FDS: usize = 16;
static mut FD_SERVER: [u64; MAX_OPEN_FDS] = [0; MAX_OPEN_FDS];

fn set_fd_server(fd: u32, pid: u64) {
    let idx = (fd - STORAGE_FD_BASE) as usize;
    if idx < MAX_OPEN_FDS {
        unsafe {
            FD_SERVER[idx] = pid;
        }
    }
}

fn get_fd_server(fd: u32) -> Result<ProcessId, SyscallError> {
    let idx = (fd - STORAGE_FD_BASE) as usize;
    if idx >= MAX_OPEN_FDS {
        return Err(SyscallError::InvalidArgument);
    }
    let pid = unsafe { FD_SERVER[idx] };
    if pid == 0 {
        return Err(SyscallError::InvalidArgument);
    }
    Ok(ProcessId::new(pid))
}

pub fn open(name: &[u8], flags: u32) -> Result<u32, SyscallError> {
    let (is_kernel, server, local) = resolve_mount(name)?;
    if is_kernel {
        let ret = unsafe {
            syscall::invoke(
                syscall::SYS_OPEN,
                local.as_ptr() as u64,
                local.len() as u64,
                flags as u64,
                0,
                0,
                0,
            )
        };
        match SyscallError::from_raw(ret) {
            Some(e) => Err(e),
            None => Ok(ret as u32),
        }
    } else {
        let name_len = local.len().min(62);

        // If O_CREATE, try create first (StorageServer needs CREATE command)
        if flags & O_CREATE != 0 {
            let mut req = [0u8; 64];
            req[0] = FS_CMD_CREATE;
            req[1] = name_len as u8;
            req[2..2 + name_len].copy_from_slice(&local[..name_len]);
            let data_off = 2 + name_len;
            req[data_off] = 0; // data_len = 0 (empty file)
            req[data_off + 1] = 0;

            let reply = ipc::call(server, &req[..data_off + 2])?;
            // Ignore "already exists" (status 3)
            if reply.data[0] != 0 && reply.data[0] != 3 {
                return Err(SyscallError::OutOfResources);
            }
        }

        // OPEN
        let mut req = [0u8; 64];
        req[0] = FS_CMD_OPEN;
        req[1] = name_len as u8;
        req[2..2 + name_len].copy_from_slice(&local[..name_len]);

        let reply = ipc::call(server, &req[..2 + name_len])?;
        if reply.data[0] != 0 {
            return Err(SyscallError::InvalidArgument);
        }
        let remote_fd = reply.data[1] as u32;
        let vfs_fd = remote_fd + STORAGE_FD_BASE;
        set_fd_server(vfs_fd, server.as_u64());
        Ok(vfs_fd)
    }
}

pub fn read(fd: u32, buf: &mut [u8]) -> Result<usize, SyscallError> {
    if fd < STORAGE_FD_BASE {
        // RamFS (kernel)
        let ret = unsafe {
            syscall::invoke(
                syscall::SYS_READ,
                fd as u64,
                buf.as_mut_ptr() as u64,
                buf.len() as u64,
                0,
                0,
                0,
            )
        };
        match SyscallError::from_raw(ret) {
            Some(e) => Err(e),
            None => Ok(ret as usize),
        }
    } else {
        let server = get_fd_server(fd)?;
        let remote_fd = (fd - STORAGE_FD_BASE) as u8;
        let max_len = buf.len().min(61) as u16;

        let mut req = [0u8; 4];
        req[0] = FS_CMD_READ;
        req[1] = remote_fd;
        req[2..4].copy_from_slice(&max_len.to_le_bytes());

        let reply = ipc::call(server, &req)?;
        if reply.data[0] != 0 {
            return Err(SyscallError::InvalidArgument);
        }
        let len = u16::from_le_bytes([reply.data[1], reply.data[2]]) as usize;
        if len > 0 {
            buf[..len].copy_from_slice(&reply.data[3..3 + len]);
        }
        Ok(len)
    }
}

pub fn write(fd: u32, buf: &[u8]) -> Result<usize, SyscallError> {
    if fd < STORAGE_FD_BASE {
        let ret = unsafe {
            syscall::invoke(
                syscall::SYS_WRITE,
                fd as u64,
                buf.as_ptr() as u64,
                buf.len() as u64,
                0,
                0,
                0,
            )
        };
        match SyscallError::from_raw(ret) {
            Some(e) => Err(e),
            None => Ok(ret as usize),
        }
    } else {
        // StorageServer write not yet implemented
        Err(SyscallError::InvalidArgument)
    }
}

pub fn close(fd: u32) -> Result<(), SyscallError> {
    if fd < STORAGE_FD_BASE {
        let ret = unsafe { syscall::invoke(syscall::SYS_CLOSE, fd as u64, 0, 0, 0, 0, 0) };
        if ret == 0 {
            Ok(())
        } else {
            Err(SyscallError::from_code(ret))
        }
    } else {
        let server = get_fd_server(fd)?;
        let remote_fd = (fd - STORAGE_FD_BASE) as u8;
        let req = [FS_CMD_CLOSE, remote_fd];
        let reply = ipc::call(server, &req)?;
        if reply.data[0] == 0 {
            Ok(())
        } else {
            Err(SyscallError::InvalidArgument)
        }
    }
}

pub fn stat(name: &[u8]) -> Result<(u64, u64), SyscallError> {
    let (is_kernel, _server, local) = resolve_mount(name)?;
    if is_kernel {
        let mut buf = [0u64; 2];
        let ret = unsafe {
            syscall::invoke(
                syscall::SYS_STAT,
                local.as_ptr() as u64,
                local.len() as u64,
                buf.as_mut_ptr() as u64,
                0,
                0,
                0,
            )
        };
        if ret == 0 {
            Ok((buf[0], buf[1]))
        } else {
            Err(SyscallError::from_code(ret))
        }
    } else {
        // StorageServer stat: open, stat fd, close
        let fd = open(name, O_RDONLY)?;
        let server = get_fd_server(fd)?;
        let remote_fd = (fd - STORAGE_FD_BASE) as u8;

        let req = [FS_CMD_STAT, remote_fd];
        let reply = ipc::call(server, &req)?;
        close(fd)?;

        if reply.data[0] != 0 {
            return Err(SyscallError::InvalidArgument);
        }
        let size = u64::from_le_bytes(reply.data[1..9].try_into().unwrap());
        Ok((size, 0))
    }
}

/// Create a file with initial data on persistent storage.
/// This is a StorageServer-specific operation (RamFS uses open+write).
pub fn create(name: &[u8], data: &[u8]) -> Result<(), SyscallError> {
    let (_, server, local) = resolve_mount(name)?;
    let name_len = local.len().min(48);
    let data_len = data.len().min(60 - name_len - 4);

    let mut req = [0u8; 64];
    req[0] = FS_CMD_CREATE;
    req[1] = name_len as u8;
    req[2..2 + name_len].copy_from_slice(&local[..name_len]);
    let data_off = 2 + name_len;
    req[data_off..data_off + 2].copy_from_slice(&(data_len as u16).to_le_bytes());
    req[data_off + 2..data_off + 2 + data_len].copy_from_slice(&data[..data_len]);

    let reply = ipc::call(server, &req[..data_off + 2 + data_len])?;
    if reply.data[0] == 0 {
        Ok(())
    } else {
        Err(SyscallError::InvalidArgument)
    }
}

/// List files matching a prefix on persistent storage.
/// Calls the callback for each matching name. Returns the count.
/// `skip` allows pagination (skip N matches before returning).
pub fn readdir(
    prefix: &[u8],
    skip: u8,
    names: &mut [[u8; 64]],
    name_lens: &mut [u8],
) -> Result<u8, SyscallError> {
    let (_, server, local) = resolve_mount(prefix)?;
    let prefix_len = local.len().min(60);

    let mut req = [0u8; 64];
    req[0] = 13; // FS_CMD_READDIR
    req[1] = prefix_len as u8;
    req[2..2 + prefix_len].copy_from_slice(&local[..prefix_len]);
    req[2 + prefix_len] = skip;

    let reply = ipc::call(server, &req[..3 + prefix_len])?;
    if reply.data[0] != 0 {
        return Err(SyscallError::InvalidArgument);
    }

    let count = reply.data[1];
    let mut off = 2usize;
    for i in 0..count as usize {
        if i >= names.len() {
            break;
        }
        let nlen = reply.data[off] as usize;
        off += 1;
        if off + nlen > 64 {
            break;
        }
        names[i][..nlen].copy_from_slice(&reply.data[off..off + nlen]);
        name_lens[i] = nlen as u8;
        off += nlen;
    }

    Ok(count)
}

/// Read file contents into a shared memory region (zero-copy bulk read).
/// `phys_addr` is the physical address of the target buffer (from shm_create).
/// Returns the number of bytes read.
/// Read file contents into a shared memory region (zero-copy bulk read).
/// `phys_addr` is the physical base of the target buffer.
/// `cap_idx` is the capability index covering the target pages (from shm_create).
/// The capability is granted to the StorageServer so it can map the pages.
pub fn read_into(
    fd: u32,
    phys_addr: u64,
    cap_idx: usize,
    max_len: u32,
) -> Result<usize, SyscallError> {
    if fd < STORAGE_FD_BASE {
        return Err(SyscallError::InvalidArgument);
    }
    let server = get_fd_server(fd)?;
    let server_pid = server.as_u64();

    // Grant our SHM capability to the StorageServer
    let granted_cap = crate::memory::grant(server_pid, cap_idx as u64)?;

    let remote_fd = (fd - STORAGE_FD_BASE) as u8;

    let mut req = [0u8; 16];
    req[0] = 14; // FS_CMD_READ_INTO
    req[1] = remote_fd;
    req[2..10].copy_from_slice(&phys_addr.to_le_bytes());
    req[10..14].copy_from_slice(&max_len.to_le_bytes());
    req[14..16].copy_from_slice(&(granted_cap as u16).to_le_bytes());

    let reply = ipc::call(server, &req)?;
    if reply.data[0] != 0 {
        return Err(SyscallError::InvalidArgument);
    }
    let bytes_read = u32::from_le_bytes(reply.data[1..5].try_into().unwrap()) as usize;
    Ok(bytes_read)
}

/// Delete a file from persistent storage.
pub fn delete(name: &[u8]) -> Result<(), SyscallError> {
    let (_, server, local) = resolve_mount(name)?;
    let name_len = local.len().min(62);

    let mut req = [0u8; 64];
    req[0] = 12; // FS_CMD_DELETE
    req[1] = name_len as u8;
    req[2..2 + name_len].copy_from_slice(&local[..name_len]);

    let reply = ipc::call(server, &req[..2 + name_len])?;
    if reply.data[0] == 0 {
        Ok(())
    } else {
        Err(SyscallError::InvalidArgument)
    }
}
