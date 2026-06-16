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

static mut FS_SERVER_PID: u64 = 0;

fn get_storage_server() -> Result<ProcessId, SyscallError> {
    unsafe {
        if FS_SERVER_PID == 0 {
            FS_SERVER_PID = services::lookup(b"fs")?;
        }
        Ok(ProcessId::new(FS_SERVER_PID))
    }
}

fn is_ramfs_path(name: &[u8]) -> bool {
    name.starts_with(b"/tmp/") || name == b"/tmp"
}

fn strip_prefix(name: &[u8]) -> &[u8] {
    if name.starts_with(b"/tmp/") {
        &name[5..]
    } else if name.starts_with(b"/") {
        &name[1..]
    } else {
        name
    }
}

pub fn open(name: &[u8], flags: u32) -> Result<u32, SyscallError> {
    if is_ramfs_path(name) {
        let local = strip_prefix(name);
        let ret = unsafe {
            syscall::invoke(
                syscall::SYS_OPEN,
                local.as_ptr() as u64,
                local.len() as u64,
                flags as u64,
                0, 0, 0,
            )
        };
        match SyscallError::from_raw(ret) {
            Some(e) => Err(e),
            None => Ok(ret as u32),
        }
    } else {
        let server = get_storage_server()?;
        let local = strip_prefix(name);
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
        Ok(remote_fd + STORAGE_FD_BASE)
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
                0, 0, 0,
            )
        };
        match SyscallError::from_raw(ret) {
            Some(e) => Err(e),
            None => Ok(ret as usize),
        }
    } else {
        // StorageServer
        let server = get_storage_server()?;
        let remote_fd = (fd - STORAGE_FD_BASE) as u8;
        let max_len = buf.len().min(61) as u16; // max data in 64-byte reply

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
                0, 0, 0,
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
        let ret = unsafe {
            syscall::invoke(
                syscall::SYS_CLOSE,
                fd as u64,
                0, 0, 0, 0, 0,
            )
        };
        if ret == 0 { Ok(()) } else { Err(SyscallError::from_code(ret)) }
    } else {
        let server = get_storage_server()?;
        let remote_fd = (fd - STORAGE_FD_BASE) as u8;
        let req = [FS_CMD_CLOSE, remote_fd];
        let reply = ipc::call(server, &req)?;
        if reply.data[0] == 0 { Ok(()) } else { Err(SyscallError::InvalidArgument) }
    }
}

pub fn stat(name: &[u8]) -> Result<(u64, u64), SyscallError> {
    if is_ramfs_path(name) {
        let local = strip_prefix(name);
        let mut buf = [0u64; 2];
        let ret = unsafe {
            syscall::invoke(
                syscall::SYS_STAT,
                local.as_ptr() as u64,
                local.len() as u64,
                buf.as_mut_ptr() as u64,
                0, 0, 0,
            )
        };
        if ret == 0 { Ok((buf[0], buf[1])) } else { Err(SyscallError::from_code(ret)) }
    } else {
        // StorageServer stat: open, stat fd, close
        let fd = open(name, O_RDONLY)?;
        let server = get_storage_server()?;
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
    let server = get_storage_server()?;
    let local = strip_prefix(name);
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
    if reply.data[0] == 0 { Ok(()) } else { Err(SyscallError::InvalidArgument) }
}

/// List files matching a prefix on persistent storage.
/// Calls the callback for each matching name. Returns the count.
/// `skip` allows pagination (skip N matches before returning).
pub fn readdir(prefix: &[u8], skip: u8, names: &mut [[u8; 64]], name_lens: &mut [u8]) -> Result<u8, SyscallError> {
    let server = get_storage_server()?;
    let local = strip_prefix(prefix);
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
        if i >= names.len() { break; }
        let nlen = reply.data[off] as usize;
        off += 1;
        if off + nlen > 64 { break; }
        names[i][..nlen].copy_from_slice(&reply.data[off..off + nlen]);
        name_lens[i] = nlen as u8;
        off += nlen;
    }

    Ok(count)
}

/// Delete a file from persistent storage.
pub fn delete(name: &[u8]) -> Result<(), SyscallError> {
    let server = get_storage_server()?;
    let local = strip_prefix(name);
    let name_len = local.len().min(62);

    let mut req = [0u8; 64];
    req[0] = 12; // FS_CMD_DELETE
    req[1] = name_len as u8;
    req[2..2 + name_len].copy_from_slice(&local[..name_len]);

    let reply = ipc::call(server, &req[..2 + name_len])?;
    if reply.data[0] == 0 { Ok(()) } else { Err(SyscallError::InvalidArgument) }
}
