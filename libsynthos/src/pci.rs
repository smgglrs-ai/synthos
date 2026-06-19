//! PCI device discovery syscall wrappers
//!
//! Allows user-space drivers to enumerate PCI devices and request
//! MMIO capabilities for device BAR regions.

use crate::mmio::MmioRegion;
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

/// Find a PCI device by class and subclass.
pub fn find_by_class(class: u8, subclass: u8) -> Option<usize> {
    let count = device_count().ok()?;
    for i in 0..count {
        if let Ok(info) = device_info(i) {
            if info.class_code == class && info.subclass == subclass {
                return Some(i);
            }
        }
    }
    None
}

/// Find a PCI device by vendor and device ID.
pub fn find_by_id(vendor: u16, device: u16) -> Option<usize> {
    let count = device_count().ok()?;
    for i in 0..count {
        if let Ok(info) = device_info(i) {
            if info.vendor_id == vendor && info.device_id == device {
                return Some(i);
            }
        }
    }
    None
}

/// Map a PCI BAR and return an MmioRegion.
/// Chains bar_info -> request_mmio -> map_mmio -> MmioRegion.
pub fn map_bar(device_index: usize, bar_index: usize, vaddr: u64, num_pages: u64)
    -> Result<MmioRegion, SyscallError>
{
    let bar_phys = bar_info(device_index, bar_index)?;
    let mmio_cap = request_mmio(device_index, bar_index)?;
    crate::memory::map_mmio(vaddr, bar_phys, num_pages, mmio_cap)?;
    Ok(unsafe { MmioRegion::new(vaddr as usize, num_pages as usize) })
}

const INFO_ENABLE_BUS_MASTER: u64 = 0x45;

/// Enable PCI bus mastering for a device.
/// Must be called after any device reset that clears PCI config space.
pub fn enable_bus_master(device_index: usize) -> Result<(), SyscallError> {
    let ret = unsafe {
        syscall::invoke(SYS_GET_INFO, INFO_ENABLE_BUS_MASTER, device_index as u64, 0, 0, 0, 0)
    };
    if ret >= 0xFFFF_FFFF_FFFF_FFF0 {
        Err(SyscallError::from_code(ret))
    } else {
        Ok(())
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
