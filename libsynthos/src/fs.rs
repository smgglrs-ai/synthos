use crate::syscall;
use crate::types::SyscallError;

pub const O_RDONLY: u32 = 1;
pub const O_WRONLY: u32 = 2;
pub const O_RDWR: u32 = 3;
pub const O_CREATE: u32 = 0x100;
pub const O_TRUNC: u32 = 0x200;

pub fn open(name: &[u8], flags: u32) -> Result<u32, SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            syscall::SYS_OPEN,
            name.as_ptr() as u64,
            name.len() as u64,
            flags as u64,
            0, 0, 0,
        )
    };
    match SyscallError::from_raw(ret) {
        Some(e) => Err(e),
        None => Ok(ret as u32),
    }
}

pub fn read(fd: u32, buf: &mut [u8]) -> Result<usize, SyscallError> {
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
}

pub fn write(fd: u32, buf: &[u8]) -> Result<usize, SyscallError> {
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
}

pub fn close(fd: u32) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            syscall::SYS_CLOSE,
            fd as u64,
            0, 0, 0, 0, 0,
        )
    };
    if ret == 0 { Ok(()) } else { Err(SyscallError::from_code(ret)) }
}

pub fn stat(name: &[u8]) -> Result<(u64, u64), SyscallError> {
    let mut buf = [0u64; 2];
    let ret = unsafe {
        syscall::invoke(
            syscall::SYS_STAT,
            name.as_ptr() as u64,
            name.len() as u64,
            buf.as_mut_ptr() as u64,
            0, 0, 0,
        )
    };
    if ret == 0 {
        Ok((buf[0], buf[1]))
    } else {
        Err(SyscallError::from_code(ret))
    }
}
