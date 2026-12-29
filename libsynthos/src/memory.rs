//! Memory management syscall wrappers

use crate::syscall;
use crate::types::SyscallError;

pub fn map_page(
    virt_addr: u64,
    phys_frame_idx: u64,
    flags: u64,
    cap_idx: u64,
) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            syscall::SYS_MAP,
            virt_addr,
            phys_frame_idx,
            flags,
            cap_idx,
            0,
            0,
        )
    };
    if ret == 0 {
        Ok(())
    } else {
        Err(SyscallError::from_code(ret))
    }
}

/// Map a page with kernel-allocated physical frame.
///
/// The kernel allocates a fresh physical frame and maps it at `virt_addr`.
/// Returns the physical address of the allocated frame on success.
pub fn map_page_auto(virt_addr: u64, flags: u64, cap_idx: u64) -> Result<u64, SyscallError> {
    let ret =
        unsafe { syscall::invoke(syscall::SYS_MAP, virt_addr, u64::MAX, flags, cap_idx, 0, 0) };
    if ret < 0xFFFF_FFFF_FFFF_FFF0 {
        Ok(ret)
    } else {
        Err(SyscallError::from_code(ret))
    }
}

pub fn unmap_page(virt_addr: u64, cap_idx: u64) -> Result<(), SyscallError> {
    let ret = unsafe { syscall::invoke(syscall::SYS_UNMAP, virt_addr, cap_idx, 0, 0, 0, 0) };
    if ret == 0 {
        Ok(())
    } else {
        Err(SyscallError::from_code(ret))
    }
}

pub fn grant(target_pid: u64, cap_idx: u64) -> Result<u64, SyscallError> {
    let ret = unsafe { syscall::invoke(syscall::SYS_GRANT, target_pid, cap_idx, 0, 0, 0, 0) };
    if ret < 0xFFFF_FFFF_FFFF_FFF0 {
        Ok(ret)
    } else {
        Err(SyscallError::from_code(ret))
    }
}

pub fn revoke(cap_id: u64) -> Result<(), SyscallError> {
    let ret = unsafe { syscall::invoke(syscall::SYS_REVOKE, cap_id, 0, 0, 0, 0, 0) };
    if ret == 0 {
        Ok(())
    } else {
        Err(SyscallError::from_code(ret))
    }
}

/// Map MMIO physical pages into the process address space.
///
/// Uses SYS_MAP with explicit physical frame indices and MMIO-appropriate flags.
/// `cap_idx` must be the capability index returned by `pci::request_mmio()`.
fn map_mmio_page(vaddr: u64, frame_idx: u64, cap_idx: u64) -> Result<(), SyscallError> {
    let flags: u64 = 0x800000000000001F;
    let ret = unsafe { syscall::invoke(syscall::SYS_MAP, vaddr, frame_idx, flags, cap_idx, 0, 0) };
    if ret >= 0xFFFF_FFFF_FFFF_FFF0 {
        Err(SyscallError::from_code(ret))
    } else {
        Ok(())
    }
}

pub fn map_mmio(
    virt_base: u64,
    phys_base: u64,
    num_pages: u64,
    cap_idx: usize,
) -> Result<(), SyscallError> {
    for i in 0..num_pages {
        map_mmio_page(virt_base + i * 4096, (phys_base / 4096) + i, cap_idx as u64)?;
    }
    Ok(())
}

/// Create a shared memory region with contiguous physical frames and a capability.
///
/// Returns (cap_idx, phys_base_addr) on success.
pub fn shm_create(virt_addr: u64, num_pages: u64) -> Result<(usize, u64), SyscallError> {
    let ret = unsafe { syscall::invoke(syscall::SYS_SHM_CREATE, virt_addr, num_pages, 0, 0, 0, 0) };
    if ret >= 0xFFFF_FFFF_FFFF_FFF0 {
        Err(SyscallError::from_code(ret))
    } else {
        let cap_idx = (ret >> 48) as usize;
        let phys_base = ret & 0x0000_FFFF_FFFF_FFFF;
        Ok((cap_idx, phys_base))
    }
}
