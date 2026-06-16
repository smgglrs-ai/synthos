//! virtio-blk driver monomer
//!
//! User-space block device driver using virtio legacy PCI transport.
//! Discovers the device via PCI enumeration, configures the virtqueue
//! via I/O port BAR0, and serves block I/O requests over IPC.

#![no_std]
#![no_main]

use libsynthos::{process, io, irq, ipc, memory, services, pci};

// virtio legacy PCI register offsets (I/O port BAR0)
const VIRTIO_PCI_HOST_FEATURES: u16 = 0x00;
const VIRTIO_PCI_GUEST_FEATURES: u16 = 0x04;
const VIRTIO_PCI_QUEUE_PFN: u16 = 0x08;
const VIRTIO_PCI_QUEUE_SIZE: u16 = 0x0C;
const VIRTIO_PCI_QUEUE_SEL: u16 = 0x0E;
const VIRTIO_PCI_QUEUE_NOTIFY: u16 = 0x10;
const VIRTIO_PCI_STATUS: u16 = 0x12;
const VIRTIO_PCI_ISR: u16 = 0x13;
// Block device config starts at offset 0x14
const VIRTIO_BLK_CAPACITY: u16 = 0x14;

// virtio status bits
const VIRTIO_STATUS_ACKNOWLEDGE: u8 = 1;
const VIRTIO_STATUS_DRIVER: u8 = 2;
const VIRTIO_STATUS_DRIVER_OK: u8 = 4;
const VIRTIO_STATUS_FAILED: u8 = 128;

// virtio PCI device IDs
const VIRTIO_VENDOR: u16 = 0x1AF4;
const VIRTIO_BLK_DEV_TRANSITIONAL: u16 = 0x1001;
const VIRTIO_BLK_DEV_MODERN: u16 = 0x1042;

// virtio-blk request types
const VIRTIO_BLK_T_IN: u32 = 0;   // Read
const VIRTIO_BLK_T_OUT: u32 = 1;  // Write

// Virtqueue constants
const QUEUE_SIZE: u16 = 16;
const PAGE_SIZE: usize = 4096;

// Descriptor flags
const VRING_DESC_F_NEXT: u16 = 1;
const VRING_DESC_F_WRITE: u16 = 2;

// IPC command codes from clients
const BLK_CMD_READ: u8 = 1;
const BLK_CMD_WRITE: u8 = 2;
const BLK_CMD_CAPACITY: u8 = 3;

// Virtual addresses for driver buffers (within the 0x400000-0x5FFFFF range
// where page tables already exist from the user program load)
const VQ_VADDR: u64 = 0x50_0000;       // Virtqueue memory (3+ pages for queue_size=256)
const REQ_BUF_VADDR: u64 = 0x50_4000;  // Request buffer (1 page for header + status)
const DATA_BUF_VADDR: u64 = 0x50_5000; // Data buffer (1 page = 8 sectors max)

#[repr(C)]
struct VirtqDesc {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
}

#[repr(C)]
struct VirtioBlkReqHeader {
    req_type: u32,
    reserved: u32,
    sector: u64,
}

struct VirtioBlk {
    bar0: u16,
    irq_vector: u8,
    capacity: u64,
    vq_phys: u64,
    req_phys: u64,
    data_phys: u64,
    queue_size: u16,
    last_used_idx: u16,
}

impl VirtioBlk {
    fn read_status(&self) -> u8 {
        io::port_in_u8(self.bar0 + VIRTIO_PCI_STATUS).unwrap_or(0)
    }

    fn write_status(&self, status: u8) {
        io::port_out_u8(self.bar0 + VIRTIO_PCI_STATUS, status).ok();
    }

    fn read_isr(&self) -> u8 {
        io::port_in_u8(self.bar0 + VIRTIO_PCI_ISR).unwrap_or(0)
    }

    fn notify_queue(&self, queue: u16) {
        io::port_out_u16(self.bar0 + VIRTIO_PCI_QUEUE_NOTIFY, queue).ok();
    }

    fn do_block_io(&mut self, req_type: u32, sector: u64, data_ptr: *mut u8, data_len: u32) -> u8 {
        let vq_base = VQ_VADDR as *mut u8;

        // Descriptor table is at the start of virtqueue memory
        let desc_table = vq_base as *mut VirtqDesc;

        // Available ring follows descriptors: offset = actual_queue_size * 16
        // Must use the device's queue size for layout, not our QUEUE_SIZE constant
        let actual_qsz = self.queue_size as usize;
        let avail_offset = actual_qsz * 16;
        let avail_base = unsafe { vq_base.add(avail_offset) };

        // Used ring: aligned to next page after avail ring
        let avail_ring_size = 6 + 2 * actual_qsz;
        let used_offset = align_up(avail_offset + avail_ring_size, PAGE_SIZE);
        let used_base = unsafe { vq_base.add(used_offset) };

        // Write request header into req buffer
        let header = REQ_BUF_VADDR as *mut VirtioBlkReqHeader;
        unsafe {
            (*header).req_type = req_type;
            (*header).reserved = 0;
            (*header).sector = sector;
        }

        // Status byte at end of req buffer page
        let status_ptr = (REQ_BUF_VADDR + 16) as *mut u8;
        unsafe { *status_ptr = 0xFF; }

        // Set up 3 descriptors:
        // [0] header (device-readable)
        // [1] data (device-readable for write, device-writable for read)
        // [2] status (device-writable)
        unsafe {
            let d0 = &mut *desc_table.add(0);
            d0.addr = self.req_phys;
            d0.len = 16;
            d0.flags = VRING_DESC_F_NEXT;
            d0.next = 1;

            let d1 = &mut *desc_table.add(1);
            d1.addr = self.data_phys;
            d1.len = data_len;
            d1.flags = VRING_DESC_F_NEXT
                | if req_type == VIRTIO_BLK_T_IN { VRING_DESC_F_WRITE } else { 0 };
            d1.next = 2;

            let d2 = &mut *desc_table.add(2);
            d2.addr = self.req_phys + 16;
            d2.len = 1;
            d2.flags = VRING_DESC_F_WRITE;
            d2.next = 0;
        }

        // If writing, copy data to data buffer first
        if req_type == VIRTIO_BLK_T_OUT {
            unsafe {
                core::ptr::copy_nonoverlapping(
                    data_ptr,
                    DATA_BUF_VADDR as *mut u8,
                    data_len as usize,
                );
            }
        }

        // Add descriptor chain to available ring
        unsafe {
            // avail_base layout: u16 flags, u16 idx, u16[QUEUE_SIZE] ring
            let avail_flags = avail_base as *mut u16;
            let avail_idx = avail_base.add(2) as *mut u16;
            let avail_ring = avail_base.add(4) as *mut u16;

            *avail_flags = 0;
            let idx = *avail_idx;
            *avail_ring.add((idx % QUEUE_SIZE) as usize) = 0; // descriptor chain head
            core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
            *avail_idx = idx.wrapping_add(1);
        }

        // Notify device
        self.notify_queue(0);

        // Poll for completion (check used ring index advancement)
        let mut completed = false;
        for _ in 0..1_000_000 {
            unsafe {
                let used_idx_ptr = used_base.add(2) as *const u16;
                let used_idx = core::ptr::read_volatile(used_idx_ptr);
                if used_idx != self.last_used_idx {
                    self.last_used_idx = used_idx;
                    completed = true;
                    break;
                }
            }
            core::hint::spin_loop();
        }

        // Read ISR to clear interrupt status
        let _isr = self.read_isr();

        if !completed {
            return 0xFF;
        }

        // If reading, copy data from data buffer to caller's buffer
        if req_type == VIRTIO_BLK_T_IN {
            unsafe {
                core::ptr::copy_nonoverlapping(
                    DATA_BUF_VADDR as *const u8,
                    data_ptr,
                    data_len as usize,
                );
            }
        }

        // Return status byte
        unsafe { *status_ptr }
    }
}

fn align_up(val: usize, align: usize) -> usize {
    (val + align - 1) & !(align - 1)
}

fn print_u64(val: u64) {
    let mut buf = [b'0'; 10];
    let mut v = val;
    for i in (0..10).rev() {
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    let start = buf.iter().position(|&b| b != b'0').unwrap_or(9);
    process::debug_print(&buf[start..]).ok();
}

fn print_hex_u32(val: u32) {
    let mut buf = [b'0'; 8];
    for i in (0..8).rev() {
        let nibble = ((val >> (i * 4)) & 0xF) as u8;
        buf[7 - i] = if nibble < 10 { b'0' + nibble } else { b'a' + nibble - 10 };
    }
    process::debug_print(&buf).ok();
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[VBLK] Starting virtio-blk driver\n").ok();

    // Find virtio-blk device via PCI
    let count = match pci::device_count() {
        Ok(c) => c,
        Err(_) => {
            process::debug_print(b"[VBLK] FAIL: PCI query\n").ok();
            process::exit(1);
        }
    };

    let mut found_idx: Option<usize> = None;
    for i in 0..count {
        if let Ok(info) = pci::device_info(i) {
            if info.vendor_id == VIRTIO_VENDOR
                && (info.device_id == VIRTIO_BLK_DEV_TRANSITIONAL
                    || info.device_id == VIRTIO_BLK_DEV_MODERN)
            {
                found_idx = Some(i);
                break;
            }
        }
    }

    let dev_idx = match found_idx {
        Some(i) => i,
        None => {
            process::debug_print(b"[VBLK] No virtio-blk device found\n").ok();
            process::exit(1);
        }
    };

    let dev_info = pci::device_info(dev_idx).unwrap();
    process::debug_print(b"[VBLK] Found device at PCI index ").ok();
    print_u64(dev_idx as u64);
    process::debug_print(b", IRQ line ").ok();
    print_u64(dev_info.irq_line as u64);
    process::debug_print(b"\n").ok();

    // Get BAR0 (I/O port for legacy transport)
    let bar0_addr = match pci::bar_info(dev_idx, 0) {
        Ok(addr) if addr != 0 => addr as u16,
        _ => {
            process::debug_print(b"[VBLK] FAIL: BAR0 query\n").ok();
            process::exit(1);
        }
    };

    process::debug_print(b"[VBLK] BAR0 I/O port: 0x").ok();
    print_hex_u32(bar0_addr as u32);
    process::debug_print(b"\n").ok();

    // Request I/O port access for BAR0 range (32 ports covers legacy config)
    let port_end = bar0_addr + 31;
    match io::request_ports(bar0_addr, port_end) {
        Ok(()) => {}
        Err(_) => {
            process::debug_print(b"[VBLK] FAIL: request I/O ports\n").ok();
            process::exit(1);
        }
    }

    // Register for device IRQ
    let irq_vector = dev_info.irq_line + 32; // PIC offset
    match irq::register(irq_vector) {
        Ok(()) => {
            process::debug_print(b"[VBLK] Registered IRQ vector ").ok();
            print_u64(irq_vector as u64);
            process::debug_print(b"\n").ok();
        }
        Err(_) => {
            process::debug_print(b"[VBLK] FAIL: IRQ register\n").ok();
            process::exit(1);
        }
    }

    // === virtio device initialization (legacy PCI) ===

    // 1. Reset
    io::port_out_u8(bar0_addr + VIRTIO_PCI_STATUS, 0).ok();

    // 2. Acknowledge
    io::port_out_u8(bar0_addr + VIRTIO_PCI_STATUS, VIRTIO_STATUS_ACKNOWLEDGE).ok();

    // 3. Driver
    io::port_out_u8(
        bar0_addr + VIRTIO_PCI_STATUS,
        VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER,
    ).ok();

    // 4. Read and negotiate features (we accept all for simplicity)
    let _host_features = io::port_in_u32(bar0_addr + VIRTIO_PCI_HOST_FEATURES).unwrap_or(0);
    io::port_out_u32(bar0_addr + VIRTIO_PCI_GUEST_FEATURES, 0).ok();

    // 5. Read device capacity
    let cap_lo = io::port_in_u32(bar0_addr + VIRTIO_BLK_CAPACITY).unwrap_or(0);
    let cap_hi = io::port_in_u32(bar0_addr + VIRTIO_BLK_CAPACITY + 4).unwrap_or(0);
    let capacity = ((cap_hi as u64) << 32) | (cap_lo as u64);

    process::debug_print(b"[VBLK] Disk capacity: ").ok();
    print_u64(capacity);
    process::debug_print(b" sectors (").ok();
    print_u64(capacity * 512 / 1024);
    process::debug_print(b" KB)\n").ok();

    // 6. Select and configure queue 0
    io::port_out_u16(bar0_addr + VIRTIO_PCI_QUEUE_SEL, 0).ok();
    let queue_size = io::port_in_u16(bar0_addr + VIRTIO_PCI_QUEUE_SIZE).unwrap_or(0);
    if queue_size == 0 {
        process::debug_print(b"[VBLK] FAIL: queue size is 0\n").ok();
        io::port_out_u8(bar0_addr + VIRTIO_PCI_STATUS, VIRTIO_STATUS_FAILED).ok();
        process::exit(1);
    }

    process::debug_print(b"[VBLK] Queue size: ").ok();
    print_u64(queue_size as u64);
    process::debug_print(b"\n").ok();

    // 7. Allocate physically contiguous memory for virtqueue
    // queue_size=256: descriptors=4096, avail=518, used=2056 → need 3 pages
    let vq_pages = {
        let desc_bytes = queue_size as u64 * 16;
        let avail_bytes = 6 + 2 * queue_size as u64;
        let used_start = align_up((desc_bytes + avail_bytes) as usize, PAGE_SIZE) as u64;
        let used_bytes = 6 + 8 * queue_size as u64;
        ((used_start + used_bytes + PAGE_SIZE as u64 - 1) / PAGE_SIZE as u64).max(2)
    };
    let (vq_cap_idx, vq_phys) = match memory::shm_create(VQ_VADDR, vq_pages) {
        Ok(r) => r,
        Err(_) => {
            process::debug_print(b"[VBLK] FAIL: virtqueue alloc\n").ok();
            process::exit(1);
        }
    };

    // Allocate request header + status buffer (1 page)
    let (_req_cap_idx, req_phys) = match memory::shm_create(REQ_BUF_VADDR, 1) {
        Ok(r) => r,
        Err(_) => {
            process::debug_print(b"[VBLK] FAIL: req buffer alloc\n").ok();
            process::exit(1);
        }
    };

    // Allocate data buffer (1 page = 8 sectors)
    let (_data_cap_idx, data_phys) = match memory::shm_create(DATA_BUF_VADDR, 1) {
        Ok(r) => r,
        Err(_) => {
            process::debug_print(b"[VBLK] FAIL: data buffer alloc\n").ok();
            process::exit(1);
        }
    };

    // Zero virtqueue memory
    unsafe {
        core::ptr::write_bytes(VQ_VADDR as *mut u8, 0, vq_pages as usize * PAGE_SIZE);
    }

    // 8. Tell device where virtqueue lives (physical page frame number)
    let vq_pfn = (vq_phys / PAGE_SIZE as u64) as u32;
    io::port_out_u32(bar0_addr + VIRTIO_PCI_QUEUE_PFN, vq_pfn).ok();

    process::debug_print(b"[VBLK] Virtqueue at phys 0x").ok();
    print_hex_u32(vq_phys as u32);
    process::debug_print(b" (PFN ").ok();
    print_u64(vq_pfn as u64);
    process::debug_print(b")\n").ok();

    // 9. Set DRIVER_OK
    io::port_out_u8(
        bar0_addr + VIRTIO_PCI_STATUS,
        VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER | VIRTIO_STATUS_DRIVER_OK,
    ).ok();

    let final_status = io::port_in_u8(bar0_addr + VIRTIO_PCI_STATUS).unwrap_or(0);
    if (final_status & VIRTIO_STATUS_FAILED) != 0 {
        process::debug_print(b"[VBLK] FAIL: device rejected init\n").ok();
        process::exit(1);
    }

    process::debug_print(b"[VBLK] Device initialized (status=").ok();
    print_u64(final_status as u64);
    process::debug_print(b")\n").ok();

    // Register as block device service
    match services::register(b"blk0") {
        Ok(()) => process::debug_print(b"[VBLK] Registered as 'blk0'\n").ok(),
        Err(_) => {
            process::debug_print(b"[VBLK] FAIL: register service\n").ok();
            process::exit(1);
        }
    };

    let mut dev = VirtioBlk {
        bar0: bar0_addr,
        irq_vector,
        capacity,
        vq_phys,
        req_phys,
        data_phys,
        queue_size,
        last_used_idx: 0,
    };

    // Enter service loop
    process::debug_print(b"[VBLK] Ready, entering service loop\n").ok();

    loop {
        let msg = match ipc::receive() {
            Ok(m) => m,
            Err(_) => continue,
        };

        let caller = libsynthos::ProcessId::new(msg.from);
        let cmd = msg.data[0];

        match cmd {
            BLK_CMD_READ => {
                // IPC format: [0]=cmd, [1..5]=sector(u32 LE)
                // Reads 1 sector, returns [0..4]=first 4 data bytes, [4..8]=status
                let sector = u32::from_le_bytes([
                    msg.data[1], msg.data[2], msg.data[3], msg.data[4],
                ]) as u64;

                if sector >= dev.capacity {
                    ipc::reply(caller, &[0,0,0,0, 1,0,0,0]).ok();
                    continue;
                }

                let status = dev.do_block_io(
                    VIRTIO_BLK_T_IN,
                    sector,
                    DATA_BUF_VADDR as *mut u8,
                    512,
                );

                let mut reply_buf = [0u8; 8];
                unsafe {
                    reply_buf[0] = *(DATA_BUF_VADDR as *const u8);
                    reply_buf[1] = *(DATA_BUF_VADDR as *const u8).add(1);
                    reply_buf[2] = *(DATA_BUF_VADDR as *const u8).add(2);
                    reply_buf[3] = *(DATA_BUF_VADDR as *const u8).add(3);
                }
                reply_buf[4] = status;
                ipc::reply(caller, &reply_buf).ok();
            }
            BLK_CMD_WRITE => {
                // IPC format: [0]=cmd, [1..5]=sector(u32 LE), [5]=fill_byte
                // Fills entire 512-byte sector with fill_byte, writes to disk
                let sector = u32::from_le_bytes([
                    msg.data[1], msg.data[2], msg.data[3], msg.data[4],
                ]) as u64;
                let fill_byte = msg.data[5];

                if sector >= dev.capacity {
                    ipc::reply(caller, &[1]).ok();
                    continue;
                }

                unsafe {
                    core::ptr::write_bytes(DATA_BUF_VADDR as *mut u8, fill_byte, 512);
                }

                let status = dev.do_block_io(
                    VIRTIO_BLK_T_OUT,
                    sector,
                    DATA_BUF_VADDR as *mut u8,
                    512,
                );

                ipc::reply(caller, &[status]).ok();
            }
            BLK_CMD_CAPACITY => {
                // Pack capacity into 8 bytes: [0]=status, [1..5]=capacity_low as u32
                // (IPC only transfers 8 bytes via data_low/data_high)
                let cap_lo = (dev.capacity & 0xFFFFFFFF) as u32;
                let cap_hi = (dev.capacity >> 32) as u32;
                let mut reply_buf = [0u8; 8];
                reply_buf[0..4].copy_from_slice(&cap_lo.to_le_bytes());
                reply_buf[4..8].copy_from_slice(&cap_hi.to_le_bytes());
                ipc::reply(caller, &reply_buf).ok();
            }
            _ => {
                ipc::reply(caller, &[0xFF]).ok();
            }
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[VBLK] PANIC!\n").ok();
    loop { core::hint::spin_loop(); }
}
