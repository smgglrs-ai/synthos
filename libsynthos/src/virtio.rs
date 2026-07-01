//! Virtio PCI modern transport — reusable for any virtio device
//!
//! Walks PCI capabilities to find COMMON_CFG, NOTIFY_CFG, ISR_CFG,
//! DEVICE_CFG. Sets up split virtqueues with DMA-backed descriptor
//! tables, available rings, and used rings.

use crate::dma::DmaBuffer;
use crate::mmio::MmioRegion;
use crate::pci;
use crate::types::SyscallError;

const VIRTIO_PCI_CAP_COMMON_CFG: u8 = 1;
const VIRTIO_PCI_CAP_NOTIFY_CFG: u8 = 2;
const VIRTIO_PCI_CAP_ISR_CFG: u8 = 3;
const VIRTIO_PCI_CAP_DEVICE_CFG: u8 = 4;

const VIRTIO_PCI_CAP_ID: u8 = 0x09;

// Common configuration register offsets
const COMMON_DEVICE_FEATURE_SELECT: usize = 0x00;
const COMMON_DEVICE_FEATURE: usize = 0x04;
const COMMON_DRIVER_FEATURE_SELECT: usize = 0x08;
const COMMON_DRIVER_FEATURE: usize = 0x0C;
const COMMON_MSIX_CONFIG: usize = 0x10;
const COMMON_NUM_QUEUES: usize = 0x12;
const COMMON_DEVICE_STATUS: usize = 0x14;
const COMMON_QUEUE_SELECT: usize = 0x16;
const COMMON_QUEUE_SIZE: usize = 0x18;
const COMMON_QUEUE_MSIX_VECTOR: usize = 0x1A;
const COMMON_QUEUE_ENABLE: usize = 0x1C;
const COMMON_QUEUE_NOTIFY_OFF: usize = 0x1E;
const COMMON_QUEUE_DESC_LO: usize = 0x20;
const COMMON_QUEUE_DESC_HI: usize = 0x24;
const COMMON_QUEUE_AVAIL_LO: usize = 0x28;
const COMMON_QUEUE_AVAIL_HI: usize = 0x2C;
const COMMON_QUEUE_USED_LO: usize = 0x30;
const COMMON_QUEUE_USED_HI: usize = 0x34;

// Device status bits
pub const STATUS_ACKNOWLEDGE: u8 = 1;
pub const STATUS_DRIVER: u8 = 2;
pub const STATUS_FEATURES_OK: u8 = 8;
pub const STATUS_DRIVER_OK: u8 = 4;

// Descriptor flags
pub const VRING_DESC_F_NEXT: u16 = 1;
pub const VRING_DESC_F_WRITE: u16 = 2;

pub struct VirtioDevice {
    common: MmioRegion,
    notify: MmioRegion,
    isr: MmioRegion,
    notify_off_multiplier: u32,
    pub device_index: usize,
}

struct VirtioPciCap {
    bar: u8,
    offset: u32,
    length: u32,
}

impl VirtioDevice {
    pub fn open(device_index: usize) -> Result<Self, SyscallError> {
        pci::enable_bus_master(device_index)?;

        let mut common_cap: Option<VirtioPciCap> = None;
        let mut notify_cap: Option<VirtioPciCap> = None;
        let mut isr_cap: Option<VirtioPciCap> = None;
        let mut notify_off_multiplier: u32 = 0;

        // Walk vendor capabilities (0x09) to find virtio config structures
        let mut caps = [(0u8, 0u32); 16];
        let count = pci::find_all_capabilities(device_index, VIRTIO_PCI_CAP_ID, &mut caps);

        for i in 0..count {
            let (cap_offset, _header) = caps[i];
            // virtio_pci_cap layout: [cap_vndr(1), cap_next(1), cap_len(1), cfg_type(1)]
            // at cap_offset+0, then [bar(1), pad(3)] at cap_offset+4
            let header = pci::config_read(device_index, cap_offset).ok()
                .unwrap_or(0);
            let cfg_type = ((header >> 24) & 0xFF) as u8; // byte 3 of the dword
            let bar_word = pci::config_read(device_index, cap_offset + 4).ok()
                .unwrap_or(0);
            let bar = (bar_word & 0xFF) as u8;
            let offset = pci::config_read(device_index, cap_offset + 8).ok()
                .unwrap_or(0);
            let length = pci::config_read(device_index, cap_offset + 12).ok()
                .unwrap_or(0);

            let cap = VirtioPciCap { bar, offset, length };

            match cfg_type {
                VIRTIO_PCI_CAP_COMMON_CFG => common_cap = Some(cap),
                VIRTIO_PCI_CAP_NOTIFY_CFG => {
                    notify_off_multiplier = pci::config_read(device_index, cap_offset + 16).ok()
                        .unwrap_or(4);
                    notify_cap = Some(cap);
                }
                VIRTIO_PCI_CAP_ISR_CFG => isr_cap = Some(cap),
                VIRTIO_PCI_CAP_DEVICE_CFG => {} // Not needed for basic input
                _ => {}
            }
        }

        // Debug: if no caps found, we can't proceed
        if common_cap.is_none() || notify_cap.is_none() || isr_cap.is_none() {
            return Err(SyscallError::InvalidArgument);
        }
        let common_cap = common_cap.ok_or(SyscallError::InvalidArgument)?;
        let notify_cap = notify_cap.ok_or(SyscallError::InvalidArgument)?;
        let isr_cap = isr_cap.ok_or(SyscallError::InvalidArgument)?;

        // Map the BAR that holds the capabilities. QEMU typically puts all
        // virtio structures in a single BAR. Map the entire BAR using bar_size.
        let bar_idx = common_cap.bar as usize;
        let bar_sz = pci::bar_size(device_index, bar_idx).unwrap_or(4096);
        let bar_pages = ((bar_sz + 4095) / 4096).max(1);
        let bar = pci::map_bar_auto(device_index, bar_idx, bar_pages)?;
        let bar_base = bar.base();

        // Map additional BARs if caps use different BARs
        let notify_base = if notify_cap.bar != common_cap.bar {
            let sz = pci::bar_size(device_index, notify_cap.bar as usize).unwrap_or(4096);
            let pages = ((sz + 4095) / 4096).max(1);
            pci::map_bar_auto(device_index, notify_cap.bar as usize, pages)?.base()
        } else {
            bar_base
        };

        let isr_base = if isr_cap.bar != common_cap.bar {
            let sz = pci::bar_size(device_index, isr_cap.bar as usize).unwrap_or(4096);
            let pages = ((sz + 4095) / 4096).max(1);
            pci::map_bar_auto(device_index, isr_cap.bar as usize, pages)?.base()
        } else {
            bar_base
        };

        Ok(VirtioDevice {
            common: unsafe { MmioRegion::new(bar_base + common_cap.offset as usize, 1) },
            notify: unsafe { MmioRegion::new(notify_base + notify_cap.offset as usize, 1) },
            isr: unsafe { MmioRegion::new(isr_base + isr_cap.offset as usize, 1) },
            notify_off_multiplier,
            device_index,
        })
    }

    pub fn common_base(&self) -> usize {
        self.common.base()
    }

    pub fn reset(&self) {
        self.common.write8(COMMON_DEVICE_STATUS, 0);
    }

    pub fn set_status(&self, status: u8) {
        self.common.write8(COMMON_DEVICE_STATUS, status);
    }

    pub fn status(&self) -> u8 {
        self.common.read8(COMMON_DEVICE_STATUS)
    }

    pub fn num_queues(&self) -> u16 {
        self.common.read16(COMMON_NUM_QUEUES)
    }

    pub fn select_queue(&self, idx: u16) {
        self.common.write16(COMMON_QUEUE_SELECT, idx);
    }

    pub fn queue_size(&self) -> u16 {
        self.common.read16(COMMON_QUEUE_SIZE)
    }

    pub fn set_queue_size(&self, size: u16) {
        self.common.write16(COMMON_QUEUE_SIZE, size);
    }

    pub fn set_queue_msix_vector(&self, vector: u16) {
        self.common.write16(COMMON_QUEUE_MSIX_VECTOR, vector);
    }

    pub fn set_queue_desc(&self, addr: u64) {
        self.common.write32(COMMON_QUEUE_DESC_LO, addr as u32);
        self.common.write32(COMMON_QUEUE_DESC_HI, (addr >> 32) as u32);
    }

    pub fn set_queue_avail(&self, addr: u64) {
        self.common.write32(COMMON_QUEUE_AVAIL_LO, addr as u32);
        self.common.write32(COMMON_QUEUE_AVAIL_HI, (addr >> 32) as u32);
    }

    pub fn set_queue_used(&self, addr: u64) {
        self.common.write32(COMMON_QUEUE_USED_LO, addr as u32);
        self.common.write32(COMMON_QUEUE_USED_HI, (addr >> 32) as u32);
    }

    pub fn read_queue_desc_lo(&self) -> u32 {
        self.common.read32(COMMON_QUEUE_DESC_LO)
    }

    pub fn read_queue_desc_hi(&self) -> u32 {
        self.common.read32(COMMON_QUEUE_DESC_HI)
    }

    pub fn enable_queue(&self) {
        self.common.write16(COMMON_QUEUE_ENABLE, 1);
    }

    pub fn notify_queue(&self, queue_idx: u16) {
        let offset = self.common.read16(COMMON_QUEUE_NOTIFY_OFF) as usize
            * self.notify_off_multiplier as usize;
        self.notify.write16(offset, queue_idx);
    }

    pub fn read_isr(&self) -> u8 {
        self.isr.read8(0)
    }

    pub fn negotiate_features(&self, wanted: u32) -> u32 {
        self.common.write32(COMMON_DEVICE_FEATURE_SELECT, 0);
        let offered = self.common.read32(COMMON_DEVICE_FEATURE);
        let accepted = offered & wanted;
        self.common.write32(COMMON_DRIVER_FEATURE_SELECT, 0);
        self.common.write32(COMMON_DRIVER_FEATURE, accepted);
        accepted
    }

    pub fn setup_queue(&self, queue_idx: u16, queue: &SplitQueue, msix_vector: u16) {
        self.select_queue(queue_idx);
        self.set_queue_size(queue.size);
        self.set_queue_msix_vector(msix_vector);
        self.set_queue_desc(queue.desc.paddr());
        self.set_queue_avail(queue.avail.paddr());
        self.set_queue_used(queue.used.paddr());
        self.enable_queue();
    }
}

// Split virtqueue

const MAX_QUEUE_SIZE: u16 = 32;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VirtqDesc {
    pub addr: u64,
    pub len: u32,
    pub flags: u16,
    pub next: u16,
}

pub struct SplitQueue {
    pub desc: DmaBuffer,
    pub avail: DmaBuffer,
    pub used: DmaBuffer,
    pub size: u16,
    pub free_head: u16,
    pub last_used: u16,
    pub num_free: u16,
}

impl SplitQueue {
    pub fn new(size: u16) -> Result<Self, SyscallError> {
        let size = size.min(MAX_QUEUE_SIZE);

        let desc_bytes = (size as u64) * 16; // VirtqDesc is 16 bytes
        let desc_pages = (desc_bytes + 4095) / 4096;
        let desc = DmaBuffer::allocate(pci::alloc_bar_vaddr(desc_pages), desc_pages)?;
        desc.zero();

        let avail_bytes = 6 + (size as u64) * 2; // flags(2) + idx(2) + ring(size*2) + used_event(2)
        let avail_pages = (avail_bytes + 4095) / 4096;
        let avail = DmaBuffer::allocate(pci::alloc_bar_vaddr(avail_pages), avail_pages)?;
        avail.zero();

        let used_bytes = 6 + (size as u64) * 8; // flags(2) + idx(2) + ring(size*8) + avail_event(2)
        let used_pages = (used_bytes + 4095) / 4096;
        let used = DmaBuffer::allocate(pci::alloc_bar_vaddr(used_pages), used_pages)?;
        used.zero();

        // Initialize free descriptor chain
        let desc_ptr = desc.as_mut_ptr::<VirtqDesc>();
        let mut i = 0u16;
        while i < size {
            unsafe {
                let d = &mut *desc_ptr.add(i as usize);
                d.next = if i + 1 < size { i + 1 } else { 0 };
                d.flags = 0;
                d.addr = 0;
                d.len = 0;
            }
            i += 1;
        }

        Ok(SplitQueue {
            desc, avail, used,
            size,
            free_head: 0,
            last_used: 0,
            num_free: size,
        })
    }

    pub fn add_buf(&mut self, buf_paddr: u64, len: u32, flags: u16) -> Option<u16> {
        if self.num_free == 0 { return None; }

        let idx = self.free_head;
        let desc_ptr = self.desc.as_mut_ptr::<VirtqDesc>();
        unsafe {
            let d = &mut *desc_ptr.add(idx as usize);
            self.free_head = d.next;
            d.addr = buf_paddr;
            d.len = len;
            d.flags = flags;
            d.next = 0;
        }
        self.num_free -= 1;

        // Add to available ring
        let avail_ptr = self.avail.as_mut_ptr::<u16>();
        unsafe {
            let avail_idx = core::ptr::read_volatile(avail_ptr.add(1));
            let ring_idx = (avail_idx % self.size) as usize;
            core::ptr::write_volatile(avail_ptr.add(2 + ring_idx), idx);
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            core::ptr::write_volatile(avail_ptr.add(1), avail_idx.wrapping_add(1));
        }

        Some(idx)
    }

    /// Submit a 2-descriptor chain: device-readable command + device-writable response.
    /// Only the head descriptor is added to the available ring.
    pub fn add_buf_chain(
        &mut self,
        cmd_paddr: u64, cmd_len: u32,
        resp_paddr: u64, resp_len: u32,
    ) -> Option<u16> {
        if self.num_free < 2 { return None; }

        let desc_ptr = self.desc.as_mut_ptr::<VirtqDesc>();

        // Allocate two descriptors from the free list
        let head = self.free_head;
        let (next_free_after_head, resp_idx) = unsafe {
            let h = &mut *desc_ptr.add(head as usize);
            let resp = h.next;
            let r = &mut *desc_ptr.add(resp as usize);
            let tail = r.next;
            (tail, resp)
        };

        unsafe {
            // Command descriptor: readable, chained to response
            let h = &mut *desc_ptr.add(head as usize);
            h.addr = cmd_paddr;
            h.len = cmd_len;
            h.flags = VRING_DESC_F_NEXT;
            h.next = resp_idx;

            // Response descriptor: writable, end of chain
            let r = &mut *desc_ptr.add(resp_idx as usize);
            r.addr = resp_paddr;
            r.len = resp_len;
            r.flags = VRING_DESC_F_WRITE;
            r.next = 0;
        }

        self.free_head = next_free_after_head;
        self.num_free -= 2;

        // Add only the head to the available ring
        let avail_ptr = self.avail.as_mut_ptr::<u16>();
        unsafe {
            let avail_idx = core::ptr::read_volatile(avail_ptr.add(1));
            let ring_idx = (avail_idx % self.size) as usize;
            core::ptr::write_volatile(avail_ptr.add(2 + ring_idx), head);
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            core::ptr::write_volatile(avail_ptr.add(1), avail_idx.wrapping_add(1));
        }

        Some(head)
    }

    /// Submit a 3-descriptor chain: two device-readable buffers + one device-writable response.
    /// Used for SUBMIT_3D where the command header and command data are separate.
    pub fn add_buf_chain_3(
        &mut self,
        r1_paddr: u64, r1_len: u32,
        r2_paddr: u64, r2_len: u32,
        w_paddr: u64, w_len: u32,
    ) -> Option<u16> {
        if self.num_free < 3 { return None; }

        let desc_ptr = self.desc.as_mut_ptr::<VirtqDesc>();

        let head = self.free_head;
        let (mid, tail_idx, next_free) = unsafe {
            let h = &*desc_ptr.add(head as usize);
            let mid = h.next;
            let m = &*desc_ptr.add(mid as usize);
            let tail = m.next;
            let t = &*desc_ptr.add(tail as usize);
            (mid, tail, t.next)
        };

        unsafe {
            let h = &mut *desc_ptr.add(head as usize);
            h.addr = r1_paddr;
            h.len = r1_len;
            h.flags = VRING_DESC_F_NEXT;
            h.next = mid;

            let m = &mut *desc_ptr.add(mid as usize);
            m.addr = r2_paddr;
            m.len = r2_len;
            m.flags = VRING_DESC_F_NEXT;
            m.next = tail_idx;

            let t = &mut *desc_ptr.add(tail_idx as usize);
            t.addr = w_paddr;
            t.len = w_len;
            t.flags = VRING_DESC_F_WRITE;
            t.next = 0;
        }

        self.free_head = next_free;
        self.num_free -= 3;

        let avail_ptr = self.avail.as_mut_ptr::<u16>();
        unsafe {
            let avail_idx = core::ptr::read_volatile(avail_ptr.add(1));
            let ring_idx = (avail_idx % self.size) as usize;
            core::ptr::write_volatile(avail_ptr.add(2 + ring_idx), head);
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            core::ptr::write_volatile(avail_ptr.add(1), avail_idx.wrapping_add(1));
        }

        Some(head)
    }

    pub fn poll_used(&mut self) -> Option<(u16, u32)> {
        let used_ptr = self.used.as_ptr::<u8>();
        unsafe {
            let used_idx = core::ptr::read_volatile(used_ptr.add(2) as *const u16);
            if used_idx == self.last_used {
                return None;
            }
            let ring_idx = (self.last_used % self.size) as usize;
            let elem_ptr = used_ptr.add(4 + ring_idx * 8);
            let id = core::ptr::read_volatile(elem_ptr as *const u32);
            let len = core::ptr::read_volatile(elem_ptr.add(4) as *const u32);
            self.last_used = self.last_used.wrapping_add(1);

            // Return entire descriptor chain to the free list
            let desc_ptr = self.desc.as_mut_ptr::<VirtqDesc>();
            let mut cur = id as u16;
            loop {
                let d = &mut *desc_ptr.add(cur as usize);
                let has_next = d.flags & VRING_DESC_F_NEXT != 0;
                let next = d.next;
                d.flags = 0;
                d.next = self.free_head;
                self.free_head = cur;
                self.num_free += 1;
                if has_next { cur = next; } else { break; }
            }

            Some((id as u16, len))
        }
    }
}
