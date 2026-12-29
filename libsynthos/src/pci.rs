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
    let ret = unsafe { syscall::invoke(SYS_GET_INFO, INFO_PCI_DEVICE_COUNT, 0, 0, 0, 0, 0) };
    if ret >= 0xFFFF_FFFF_FFFF_FFF0 {
        Err(SyscallError::from_code(ret))
    } else {
        Ok(ret as usize)
    }
}

/// Query information about PCI device at `index`.
pub fn device_info(index: usize) -> Result<PciDeviceInfo, SyscallError> {
    let ret =
        unsafe { syscall::invoke(SYS_GET_INFO, INFO_PCI_DEVICE_INFO, index as u64, 0, 0, 0, 0) };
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
        syscall::invoke(
            SYS_GET_INFO,
            INFO_PCI_BAR_INFO,
            device_index as u64,
            bar_index as u64,
            0,
            0,
            0,
        )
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
        syscall::invoke(
            SYS_GET_INFO,
            INFO_REQUEST_MMIO,
            device_index as u64,
            bar_index as u64,
            0,
            0,
            0,
        )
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
pub fn map_bar(
    device_index: usize,
    bar_index: usize,
    vaddr: u64,
    num_pages: u64,
) -> Result<MmioRegion, SyscallError> {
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
        syscall::invoke(
            SYS_GET_INFO,
            INFO_ENABLE_BUS_MASTER,
            device_index as u64,
            0,
            0,
            0,
            0,
        )
    };
    if ret >= 0xFFFF_FFFF_FFFF_FFF0 {
        Err(SyscallError::from_code(ret))
    } else {
        Ok(())
    }
}

const INFO_REQUEST_MSIX: u64 = 0x44;
const INFO_PCI_CONFIG_READ: u64 = 0x48;
const INFO_PCI_BAR_SIZE: u64 = 0x49;

/// Request an MSI-X interrupt vector for a PCI device.
///
/// Allocates a vector, programs the device's MSI-X table entry, and
/// registers the calling process for IRQ forwarding on that vector.
/// Returns the allocated vector number.
pub fn request_msix(device_index: usize, table_entry: u16) -> Result<u8, SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            SYS_GET_INFO,
            INFO_REQUEST_MSIX,
            device_index as u64,
            table_entry as u64,
            0,
            0,
            0,
        )
    };
    if ret >= 0xFFFF_FFFF_FFFF_FFF0 {
        Err(SyscallError::from_code(ret))
    } else {
        Ok(ret as u8)
    }
}

/// Read a 32-bit value from PCI configuration space.
/// Offset must be 4-byte aligned and ≤ 0xFC.
pub fn config_read(device_index: usize, offset: u8) -> Result<u32, SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            SYS_GET_INFO,
            INFO_PCI_CONFIG_READ,
            device_index as u64,
            offset as u64,
            0,
            0,
            0,
        )
    };
    if ret >= 0xFFFF_FFFF_FFFF_FFF0 {
        Err(SyscallError::from_code(ret))
    } else {
        Ok(ret as u32)
    }
}

/// Query the size of a PCI BAR in bytes.
pub fn bar_size(device_index: usize, bar_index: usize) -> Result<u64, SyscallError> {
    let ret = unsafe {
        syscall::invoke(
            SYS_GET_INFO,
            INFO_PCI_BAR_SIZE,
            device_index as u64,
            bar_index as u64,
            0,
            0,
            0,
        )
    };
    if ret >= 0xFFFF_FFFF_FFFF_FFF0 {
        Err(SyscallError::from_code(ret))
    } else {
        Ok(ret)
    }
}

/// Find the first PCI capability with the given ID.
/// Returns the config space offset of the capability header, or None.
pub fn find_capability(device_index: usize, cap_id: u8) -> Option<u8> {
    let status = config_read(device_index, 0x04).ok()? >> 16;
    if status & (1 << 4) == 0 {
        return None;
    }
    let mut offset = (config_read(device_index, 0x34).ok()? & 0xFF) as u8;
    offset &= 0xFC; // must be dword-aligned
    while offset != 0 {
        let cap_header = config_read(device_index, offset).ok()?;
        if (cap_header & 0xFF) as u8 == cap_id {
            return Some(offset);
        }
        offset = ((cap_header >> 8) & 0xFC) as u8;
    }
    None
}

/// Find all PCI capabilities with the given ID.
/// Returns the number found (up to buf.len()). Each entry is (offset, cap_header).
pub fn find_all_capabilities(device_index: usize, cap_id: u8, buf: &mut [(u8, u32)]) -> usize {
    let status = match config_read(device_index, 0x04) {
        Ok(v) => v >> 16,
        Err(_) => return 0,
    };
    if status & (1 << 4) == 0 {
        return 0;
    }
    let mut offset = match config_read(device_index, 0x34) {
        Ok(v) => (v & 0xFC) as u8,
        Err(_) => return 0,
    };
    let mut count = 0;
    while offset != 0 && count < buf.len() {
        let cap_header = match config_read(device_index, offset) {
            Ok(v) => v,
            Err(_) => break,
        };
        if (cap_header & 0xFF) as u8 == cap_id {
            buf[count] = (offset, cap_header);
            count += 1;
        }
        offset = ((cap_header >> 8) & 0xFC) as u8;
    }
    count
}

static mut NEXT_BAR_VADDR: u64 = 0x210_0000;

/// Allocate a virtual address range for BAR mapping.
/// Returns a page-aligned virtual address. Thread-unsafe (single-process use).
pub fn alloc_bar_vaddr(num_pages: u64) -> u64 {
    let vaddr = unsafe { NEXT_BAR_VADDR };
    unsafe {
        NEXT_BAR_VADDR += num_pages * 4096;
    }
    vaddr
}

/// Map a PCI BAR with auto-allocated virtual address.
/// Pass vaddr=0 to auto-allocate.
pub fn map_bar_auto(
    device_index: usize,
    bar_index: usize,
    num_pages: u64,
) -> Result<MmioRegion, SyscallError> {
    let vaddr = alloc_bar_vaddr(num_pages);
    map_bar(device_index, bar_index, vaddr, num_pages)
}
