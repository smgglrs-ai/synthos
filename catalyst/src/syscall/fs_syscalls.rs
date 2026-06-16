use super::numbers::*;

pub fn sys_open(name_ptr: u64, name_len: u64, flags: u64) -> u64 {
    let pid = match crate::scheduler::current() {
        Some(pid) => pid,
        None => return ERR_INVALID_ARGUMENT,
    };

    if name_ptr == 0 || name_len == 0 || name_len > 255 {
        return ERR_INVALID_ARGUMENT;
    }

    let name = unsafe {
        core::slice::from_raw_parts(name_ptr as *const u8, name_len as usize)
    };

    match crate::ramfs::open(pid, name, flags as u32) {
        Ok(fd) => fd as u64,
        Err(crate::ramfs::FsError::FileNotFound) => ERR_INVALID_ARGUMENT,
        Err(crate::ramfs::FsError::OutOfFiles) => ERR_OUT_OF_RESOURCES,
        Err(crate::ramfs::FsError::OutOfFds) => ERR_OUT_OF_RESOURCES,
        Err(_) => ERR_INVALID_ARGUMENT,
    }
}

pub fn sys_read(fd: u64, buf_ptr: u64, count: u64) -> u64 {
    let pid = match crate::scheduler::current() {
        Some(pid) => pid,
        None => return ERR_INVALID_ARGUMENT,
    };

    if buf_ptr == 0 || count == 0 {
        return ERR_INVALID_ARGUMENT;
    }

    const MAX_IO_SIZE: u64 = 64 * 1024;
    if count > MAX_IO_SIZE {
        return ERR_INVALID_ARGUMENT;
    }

    let buf = unsafe {
        core::slice::from_raw_parts_mut(buf_ptr as *mut u8, count as usize)
    };

    match crate::ramfs::read(pid, fd as u32, buf) {
        Ok(n) => n as u64,
        Err(crate::ramfs::FsError::InvalidFd) => ERR_INVALID_ARGUMENT,
        Err(crate::ramfs::FsError::PermissionDenied) => ERR_PERMISSION_DENIED,
        Err(_) => ERR_INVALID_ARGUMENT,
    }
}

pub fn sys_write(fd: u64, buf_ptr: u64, count: u64) -> u64 {
    let pid = match crate::scheduler::current() {
        Some(pid) => pid,
        None => return ERR_INVALID_ARGUMENT,
    };

    if buf_ptr == 0 || count == 0 {
        return ERR_INVALID_ARGUMENT;
    }

    const MAX_IO_SIZE: u64 = 64 * 1024;
    if count > MAX_IO_SIZE {
        return ERR_INVALID_ARGUMENT;
    }

    let data = unsafe {
        core::slice::from_raw_parts(buf_ptr as *const u8, count as usize)
    };

    match crate::ramfs::write(pid, fd as u32, data) {
        Ok(n) => n as u64,
        Err(crate::ramfs::FsError::InvalidFd) => ERR_INVALID_ARGUMENT,
        Err(crate::ramfs::FsError::PermissionDenied) => ERR_PERMISSION_DENIED,
        Err(crate::ramfs::FsError::FileTooLarge) => ERR_OUT_OF_RESOURCES,
        Err(crate::ramfs::FsError::OutOfMemory) => ERR_OUT_OF_RESOURCES,
        Err(_) => ERR_INVALID_ARGUMENT,
    }
}

pub fn sys_close(fd: u64) -> u64 {
    let pid = match crate::scheduler::current() {
        Some(pid) => pid,
        None => return ERR_INVALID_ARGUMENT,
    };

    match crate::ramfs::close(pid, fd as u32) {
        Ok(()) => 0,
        Err(_) => ERR_INVALID_ARGUMENT,
    }
}

pub fn sys_stat(name_ptr: u64, name_len: u64, stat_ptr: u64) -> u64 {
    if name_ptr == 0 || name_len == 0 || name_len > 255 || stat_ptr == 0 {
        return ERR_INVALID_ARGUMENT;
    }

    if !stat_ptr.is_multiple_of(8) {
        return ERR_INVALID_ARGUMENT;
    }

    let name = unsafe {
        core::slice::from_raw_parts(name_ptr as *const u8, name_len as usize)
    };

    match crate::ramfs::stat(name) {
        Ok((size, owner)) => {
            unsafe {
                let out = stat_ptr as *mut u64;
                core::ptr::write(out, size);
                core::ptr::write(out.add(1), owner);
            }
            0
        }
        Err(_) => ERR_INVALID_ARGUMENT,
    }
}
