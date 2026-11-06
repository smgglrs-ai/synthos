//! PCI Configuration Space Enumeration
//!
//! Discovers PCI devices at boot via Configuration Mechanism #1
//! (I/O ports 0xCF8 address, 0xCFC data). Results stored in a
//! static table accessed by syscall subcommands and kernel modules.

use x86_64::instructions::port::Port;

const CONFIG_ADDRESS: u16 = 0x0CF8;
const CONFIG_DATA: u16 = 0x0CFC;

pub const MAX_PCI_DEVICES: usize = 64;

/// Maximum bus-walk depth (root bus = 0). Guards against malformed
/// bridge configurations on real firmware (SYNTHOS-071).
const MAX_BUS_DEPTH: usize = 6;

#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct PciDevice {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub vendor_id: u16,
    pub device_id: u16,
    pub class_code: u8,
    pub subclass: u8,
    pub prog_if: u8,
    pub header_type: u8,
    pub bars: [u32; 6],
    pub irq_line: u8,
    pub irq_pin: u8,
}

impl PciDevice {
    const fn empty() -> Self {
        PciDevice {
            bus: 0,
            device: 0,
            function: 0,
            vendor_id: 0xFFFF,
            device_id: 0xFFFF,
            class_code: 0,
            subclass: 0,
            prog_if: 0,
            header_type: 0,
            bars: [0; 6],
            irq_line: 0,
            irq_pin: 0,
        }
    }

    #[allow(dead_code)]
    pub fn is_virtio_blk(&self) -> bool {
        self.vendor_id == 0x1AF4
            && (self.device_id == 0x1001 || self.device_id == 0x1042)
    }

    /// Decode a BAR value into (base_address, is_mmio, is_64bit).
    /// For MMIO BARs, base_address is the physical address (bits masked).
    /// For I/O BARs, base_address is the port number.
    pub fn bar_base(&self, index: usize) -> Option<(u64, bool, bool)> {
        if index >= 6 {
            return None;
        }
        let raw = self.bars[index];
        if raw == 0 {
            return None;
        }
        let is_io = (raw & 1) != 0;
        if is_io {
            Some(((raw & !0x3) as u64, false, false))
        } else {
            let is_64bit = ((raw >> 1) & 0x3) == 2;
            let base = (raw & !0xF) as u64;
            if is_64bit && index < 5 {
                let high = self.bars[index + 1] as u64;
                Some(((high << 32) | base, true, true))
            } else {
                Some((base, true, false))
            }
        }
    }
}

struct PciInfo {
    devices: [PciDevice; MAX_PCI_DEVICES],
    count: usize,
}

impl PciInfo {
    const fn new() -> Self {
        PciInfo {
            devices: [PciDevice::empty(); MAX_PCI_DEVICES],
            count: 0,
        }
    }
}

static mut PCI_INFO: PciInfo = PciInfo::new();

/// Read a 32-bit value from PCI configuration space.
pub unsafe fn pci_config_read(bus: u8, device: u8, function: u8, offset: u8) -> u32 {
    let address: u32 = (1u32 << 31)
        | ((bus as u32) << 16)
        | ((device as u32) << 11)
        | ((function as u32) << 8)
        | ((offset as u32) & 0xFC);

    let mut addr_port: Port<u32> = Port::new(CONFIG_ADDRESS);
    let mut data_port: Port<u32> = Port::new(CONFIG_DATA);

    addr_port.write(address);
    data_port.read()
}

/// Write a 32-bit value to PCI configuration space.
pub unsafe fn pci_config_write(bus: u8, device: u8, function: u8, offset: u8, value: u32) {
    let address: u32 = (1u32 << 31)
        | ((bus as u32) << 16)
        | ((device as u32) << 11)
        | ((function as u32) << 8)
        | ((offset as u32) & 0xFC);

    let mut addr_port: Port<u32> = Port::new(CONFIG_ADDRESS);
    let mut data_port: Port<u32> = Port::new(CONFIG_DATA);

    addr_port.write(address);
    data_port.write(value);
}

/// Enable PCI bus mastering for a device (Command register bit 2).
/// Required for devices that perform DMA.
pub unsafe fn enable_bus_master(bus: u8, device: u8, function: u8) {
    let cmd = pci_config_read(bus, device, function, 0x04);
    pci_config_write(bus, device, function, 0x04, cmd | (1 << 2));
}

/// Probe a single bus/device/function and add to the table if present.
unsafe fn probe_function(bus: u8, device: u8, function: u8) {
    let reg0 = pci_config_read(bus, device, function, 0x00);
    let vendor_id = (reg0 & 0xFFFF) as u16;
    if vendor_id == 0xFFFF {
        return;
    }

    let info = &raw mut PCI_INFO;
    if (*info).count >= MAX_PCI_DEVICES {
        return;
    }

    let device_id = ((reg0 >> 16) & 0xFFFF) as u16;
    let reg2 = pci_config_read(bus, device, function, 0x08);
    let class_code = ((reg2 >> 24) & 0xFF) as u8;
    let subclass = ((reg2 >> 16) & 0xFF) as u8;
    let prog_if = ((reg2 >> 8) & 0xFF) as u8;

    let reg3 = pci_config_read(bus, device, function, 0x0C);
    let header_type = ((reg3 >> 16) & 0xFF) as u8;

    let mut bars = [0u32; 6];
    // Only type 0 headers have 6 BARs
    if (header_type & 0x7F) == 0 {
        for i in 0..6 {
            bars[i] = pci_config_read(bus, device, function, 0x10 + (i as u8) * 4);
        }
    }

    let reg_int = pci_config_read(bus, device, function, 0x3C);
    let irq_line = (reg_int & 0xFF) as u8;
    let irq_pin = ((reg_int >> 8) & 0xFF) as u8;

    let idx = (*info).count;
    (*info).devices[idx] = PciDevice {
        bus,
        device,
        function,
        vendor_id,
        device_id,
        class_code,
        subclass,
        prog_if,
        header_type,
        bars,
        irq_line,
        irq_pin,
    };
    (*info).count += 1;
}

/// Enumerate PCI devices, walking behind PCI-to-PCI bridges.
///
/// QEMU places every device on bus 0, but real machines hang devices
/// behind root ports and switches. The walk recurses into each bridge's
/// secondary bus (class 06:04, header type 1, secondary bus at 0x18).
/// Bus 0 is always scanned first; recursion is depth-limited and
/// skips self-referential bridge loops.
pub fn init() {
    log_info!("PCI: Enumerating (bridge walk from bus 0)...\n\r");

    unsafe {
        scan_bus(0, 0);

        log_info!("PCI: Found ");
        crate::kprint::print_u64(PCI_INFO.count as u64);
        log_info!(" devices\n\r");

        for i in 0..PCI_INFO.count {
            let d = &PCI_INFO.devices[i];
            log_info!("  ");
            crate::kprint::print_u64(d.bus as u64);
            log_info!(":");
            crate::kprint::print_u64(d.device as u64);
            log_info!(".");
            crate::kprint::print_u64(d.function as u64);
            log_info!(" vendor=");
            crate::kprint::print_hex(d.vendor_id as u64);
            log_info!(" device=");
            crate::kprint::print_hex(d.device_id as u64);
            log_info!(" class=");
            crate::kprint::print_hex(d.class_code as u64);
            log_info!(":");
            crate::kprint::print_hex(d.subclass as u64);
            log_info!(" irq=");
            crate::kprint::print_u64(d.irq_line as u64);
            log_info!("\n\r");
        }
    }
}

/// Scan one bus: probe every device/function, then recurse into
/// secondary buses of any PCI-to-PCI bridges found.
unsafe fn scan_bus(bus: u8, depth: usize) {
    if depth > MAX_BUS_DEPTH {
        log_info!("PCI: bus ");
        crate::kprint::print_u64(bus as u64);
        log_info!(" exceeds walk depth, skipping\n\r");
        return;
    }

    for dev in 0..32u8 {
        let reg0 = pci_config_read(bus, dev, 0, 0x00);
        let vendor = (reg0 & 0xFFFF) as u16;
        if vendor == 0xFFFF {
            continue;
        }

        let reg3 = pci_config_read(bus, dev, 0, 0x0C);
        let header_type = ((reg3 >> 16) & 0xFF) as u8;
        let multifunction = (header_type & 0x80) != 0;

        let func_count = if multifunction { 8 } else { 1 };
        for func in 0..func_count {
            probe_function(bus, dev, func);

            // PCI-to-PCI bridge (class 06:04)? Follow its secondary bus.
            let reg2 = pci_config_read(bus, dev, func, 0x08);
            let class_code = ((reg2 >> 24) & 0xFF) as u8;
            let subclass = ((reg2 >> 16) & 0xFF) as u8;
            if class_code == 0x06 && subclass == 0x04 {
                let secondary = ((pci_config_read(bus, dev, func, 0x18) >> 8) & 0xFF) as u8;
                if secondary != 0 && secondary != bus {
                    log_info!("PCI: bridge ");
                    crate::kprint::print_u64(bus as u64);
                    log_info!(":");
                    crate::kprint::print_u64(dev as u64);
                    log_info!(".");
                    crate::kprint::print_u64(func as u64);
                    log_info!(" -> bus ");
                    crate::kprint::print_u64(secondary as u64);
                    log_info!("\n\r");
                    scan_bus(secondary, depth + 1);
                }
            }
        }
    }
}

pub fn device_count() -> usize {
    unsafe { PCI_INFO.count }
}

pub fn get_device(index: usize) -> Option<PciDevice> {
    unsafe {
        if index < PCI_INFO.count {
            Some(PCI_INFO.devices[index])
        } else {
            None
        }
    }
}

/// Determine the size of a BAR by writing all-ones and reading back.
/// Must be called during init (before drivers use the device).
pub fn bar_size(bus: u8, device: u8, function: u8, bar_index: u8) -> u32 {
    if bar_index >= 6 {
        return 0;
    }
    let offset = 0x10 + bar_index * 4;
    unsafe {
        let original = pci_config_read(bus, device, function, offset);

        // Write all-ones to BAR
        let address: u32 = (1u32 << 31)
            | ((bus as u32) << 16)
            | ((device as u32) << 11)
            | ((function as u32) << 8)
            | ((offset as u32) & 0xFC);

        let mut addr_port: Port<u32> = Port::new(CONFIG_ADDRESS);
        let mut data_port: Port<u32> = Port::new(CONFIG_DATA);

        addr_port.write(address);
        data_port.write(0xFFFF_FFFF);

        addr_port.write(address);
        let sized = data_port.read();

        // Restore original value
        addr_port.write(address);
        data_port.write(original);

        if sized == 0 {
            return 0;
        }

        let is_io = (original & 1) != 0;
        let mask = if is_io { sized & !0x3 } else { sized & !0xF };
        (!mask).wrapping_add(1)
    }
}
