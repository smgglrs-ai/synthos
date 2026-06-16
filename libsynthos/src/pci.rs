//! PCI device discovery syscall wrappers
//!
//! Allows user-space drivers to enumerate PCI devices and request
//! MMIO capabilities for device BAR regions.

use crate::syscall;
use crate::types::SyscallError;

const SYS_GET_INFO: u64 = 0xF2;
const INFO_PCI_DEVICE_COUNT: u64 = 0x40;
const INFO_PCI_DEVICE_INFO: u64 = 0x41;
const INFO_PCI_BAR_INFO: u64 = 0x42;
const INFO_REQUEST_MMIO: u64 = 0x43;

#[derive(Debug, Clone, Copy)]
pub struct PciDeviceInfo {
    pub vendor_id: u16,
    pub device_id: u16,
    pub class_code: u8,
    pub subclass: u8,
    pub irq_line: u8,
    pub irq_pin: u8,
}

/// Return the number of PCI devices discovered at boot.
pub fn device_count() -> Result<usize, SyscallError> {
    let ret = unsafe {
        syscall::invoke(SYS_GET_INFO, INFO_PCI_DEVICE_COUNT, 0, 0, 0, 0, 0)
    };
    if ret >= 0xFFFF_FFFF_FFFF_FFF0 {
        Err(SyscallError::from_code(ret))
    } else {
        Ok(ret as usize)
    }
}

/// Query information about PCI device at `index`.
pub fn device_info(index: usize) -> Result<PciDeviceInfo, SyscallError> {
    let ret = unsafe {
        syscall::invoke(SYS_GET_INFO, INFO_PCI_DEVICE_INFO, index as u64, 0, 0, 0, 0)
    };
    if ret >= 0xFFFF_FFFF_FFFF_FFF0 {
        return Err(SyscallError::from_code(ret));
    }
    Ok(PciDeviceInfo {
        vendor_id: (ret & 0xFFFF) as u16,
        device_id: ((ret >> 16) & 0xFFFF) as u16,
        class_code: ((ret >> 32) & 0xFF) as u8,
        subclass: ((ret >> 40) & 0xFF) as u8,
        irq_line: ((ret >> 48) & 0xFF) as u8,
        irq_pin: ((ret >> 56) & 0xFF) as u8,
    })
}

/// Query the physical base address of a PCI device BAR.
pub fn bar_info(device_index: usize, bar_index: usize) -> Result<u64, SyscallError> {
    let ret = unsafe {
        syscall::invoke(SYS_GET_INFO, INFO_PCI_BAR_INFO, device_index as u64, bar_index as u64, 0, 0, 0)
    };
    if ret >= 0xFFFF_FFFF_FFFF_FFF0 {
        Err(SyscallError::from_code(ret))
    } else {
        Ok(ret)
    }
}

/// Request an MMIO memory capability for a PCI device BAR.
/// Returns the capability index to use with `memory::map_page()`.
pub fn request_mmio(device_index: usize, bar_index: usize) -> Result<usize, SyscallError> {
    let ret = unsafe {
        syscall::invoke(SYS_GET_INFO, INFO_REQUEST_MMIO, device_index as u64, bar_index as u64, 0, 0, 0)
    };
    if ret >= 0xFFFF_FFFF_FFFF_FFF0 {
        Err(SyscallError::from_code(ret))
    } else {
        Ok(ret as usize)
    }
}

const INFO_REQUEST_MSIX: u64 = 0x44;

/// Request an MSI-X interrupt vector for a PCI device.
///
/// Allocates a vector, programs the device's MSI-X table entry, and
/// registers the calling process for IRQ forwarding on that vector.
/// Returns the allocated vector number.
pub fn request_msix(device_index: usize, table_entry: u16) -> Result<u8, SyscallError> {
    let ret = unsafe {
        syscall::invoke(SYS_GET_INFO, INFO_REQUEST_MSIX, device_index as u64, table_entry as u64, 0, 0, 0)
    };
    if ret >= 0xFFFF_FFFF_FFFF_FFF0 {
        Err(SyscallError::from_code(ret))
    } else {
        Ok(ret as u8)
    }
}
