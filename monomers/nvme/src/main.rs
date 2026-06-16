//! NVMe driver monomer
//!
//! User-space NVMe block device driver using PCIe MMIO transport.
//! Discovers the NVMe controller via PCI, maps BAR0, configures
//! admin + I/O queue pairs with MSI-X, and serves block I/O over IPC.
//!
//! Implements: Read, Write, Write Zeroes, Dataset Management (TRIM).
//! Coded against NVMe command set (not PCIe transport) for future
//! NVMe-over-Fabrics readiness.

#![no_std]
#![no_main]

use libsynthos::{process, ipc, memory, services, pci};

const PAGE_SIZE: usize = 4096;

// NVMe PCI class: 01h (mass storage), 08h (NVM), 02h (NVMe)
const NVME_CLASS: u8 = 0x01;
const NVME_SUBCLASS: u8 = 0x08;

// NVMe controller registers (BAR0 MMIO offsets)
const REG_CAP: usize = 0x00;
const REG_VS: usize = 0x08;
const REG_CC: usize = 0x14;
const REG_CSTS: usize = 0x1C;
const REG_AQA: usize = 0x24;
const REG_ASQ: usize = 0x28;
const REG_ACQ: usize = 0x30;

// CC register bits
const CC_EN: u32 = 1 << 0;
const CC_CSS_NVM: u32 = 0 << 4;
const CC_MPS_4K: u32 = 0 << 7;
const CC_AMS_RR: u32 = 0 << 11;
const CC_SHN_NONE: u32 = 0 << 14;
const CC_IOSQES_6: u32 = 6 << 16;
const CC_IOCQES_4: u32 = 4 << 20;

// CSTS register bits
const CSTS_RDY: u32 = 1 << 0;

// Admin command opcodes
const ADM_IDENTIFY: u8 = 0x06;
const ADM_CREATE_IO_CQ: u8 = 0x05;
const ADM_CREATE_IO_SQ: u8 = 0x01;

// I/O command opcodes
const IO_READ: u8 = 0x02;
const IO_WRITE: u8 = 0x01;
const IO_WRITE_ZEROES: u8 = 0x08;
const IO_DATASET_MGMT: u8 = 0x09;

// Queue sizes (entries)
const ADMIN_QUEUE_SIZE: u16 = 16;
const IO_QUEUE_SIZE: u16 = 16;

// IPC command codes (compatible with blk client API)
const BLK_CMD_READ: u8 = 1;
const BLK_CMD_WRITE: u8 = 2;
const BLK_CMD_CAPACITY: u8 = 3;
const BLK_CMD_WRITE_ZEROES: u8 = 4;
const BLK_CMD_TRIM: u8 = 5;
// Full-block I/O using the driver's own DMA buffer
// Request: cmd(1) + lba(8) + count(2) = 11 bytes
// Caller must map the driver's data buffer first (via BLK_CMD_GET_BUF)
const BLK_CMD_DMA_READ: u8 = 6;
const BLK_CMD_DMA_WRITE: u8 = 7;
// Returns the physical address of the driver's data buffer
// Reply: phys_lo(4) + phys_hi(4) = 8 bytes
const BLK_CMD_GET_BUF: u8 = 8;

// Virtual addresses for driver buffers
// BAR0 needs 4 pages (16KB for registers + doorbells)
const BAR0_VADDR: u64 = 0x50_0000;
// Queue and data buffers start after BAR0 mapping
const ASQ_VADDR: u64 = 0x50_4000;
const ACQ_VADDR: u64 = 0x50_5000;
const IOSQ_VADDR: u64 = 0x50_6000;
const IOCQ_VADDR: u64 = 0x50_7000;
const DATA_VADDR: u64 = 0x50_8000;
const IDENTIFY_VADDR: u64 = 0x50_9000;

// Submission Queue Entry (64 bytes)
#[repr(C)]
#[derive(Clone, Copy)]
struct SqEntry {
    cdw0: u32,    // opcode(7:0), fuse(9:8), psdt(15:14), cid(31:16)
    nsid: u32,
    cdw2: u32,
    cdw3: u32,
    mptr: u64,
    prp1: u64,
    prp2: u64,
    cdw10: u32,
    cdw11: u32,
    cdw12: u32,
    cdw13: u32,
    cdw14: u32,
    cdw15: u32,
}

impl SqEntry {
    const fn zeroed() -> Self {
        SqEntry {
            cdw0: 0, nsid: 0, cdw2: 0, cdw3: 0,
            mptr: 0, prp1: 0, prp2: 0,
            cdw10: 0, cdw11: 0, cdw12: 0,
            cdw13: 0, cdw14: 0, cdw15: 0,
        }
    }

    fn new(opcode: u8, cid: u16, nsid: u32) -> Self {
        let mut e = SqEntry::zeroed();
        e.cdw0 = (opcode as u32) | ((cid as u32) << 16);
        e.nsid = nsid;
        e
    }
}

// Completion Queue Entry (16 bytes)
#[repr(C)]
#[derive(Clone, Copy)]
struct CqEntry {
    cdw0: u32,
    _rsvd: u32,
    sq_head: u16,
    sq_id: u16,
    cid: u16,
    status_phase: u16,  // status(15:1), phase(0)
}

struct NvmeController {
    bar0: usize,
    doorbell_stride: usize,
    nsid: u32,
    capacity_blocks: u64,
    block_size: u32,
    asq_phys: u64,
    acq_phys: u64,
    iosq_phys: u64,
    iocq_phys: u64,
    data_phys: u64,
    admin_sq_tail: u16,
    admin_cq_head: u16,
    admin_cq_phase: bool,
    io_sq_tail: u16,
    io_cq_head: u16,
    io_cq_phase: bool,
    next_cid: u16,
}

impl NvmeController {
    fn reg_read32(&self, offset: usize) -> u32 {
        unsafe { core::ptr::read_volatile((self.bar0 + offset) as *const u32) }
    }

    fn reg_write32(&self, offset: usize, val: u32) {
        unsafe { core::ptr::write_volatile((self.bar0 + offset) as *mut u32, val) }
    }

    fn reg_read64(&self, offset: usize) -> u64 {
        unsafe { core::ptr::read_volatile((self.bar0 + offset) as *const u64) }
    }

    fn reg_write64(&self, offset: usize, val: u64) {
        unsafe { core::ptr::write_volatile((self.bar0 + offset) as *mut u64, val) }
    }

    fn sq_doorbell_offset(&self, qid: u16) -> usize {
        0x1000 + (2 * qid as usize) * self.doorbell_stride
    }

    fn cq_doorbell_offset(&self, qid: u16) -> usize {
        0x1000 + (2 * qid as usize + 1) * self.doorbell_stride
    }

    fn ring_admin_sq(&self) {
        self.reg_write32(self.sq_doorbell_offset(0), self.admin_sq_tail as u32);
    }

    fn ring_io_sq(&self) {
        self.reg_write32(self.sq_doorbell_offset(1), self.io_sq_tail as u32);
    }

    fn submit_admin(&mut self, cmd: SqEntry) -> u16 {
        let cid = self.next_cid;
        self.next_cid = self.next_cid.wrapping_add(1);

        let mut cmd = cmd;
        cmd.cdw0 = (cmd.cdw0 & 0xFFFF) | ((cid as u32) << 16);

        let idx = self.admin_sq_tail as usize;
        unsafe {
            let sq = ASQ_VADDR as *mut SqEntry;
            core::ptr::write_volatile(sq.add(idx), cmd);
        }
        self.admin_sq_tail = (self.admin_sq_tail + 1) % ADMIN_QUEUE_SIZE;
        self.ring_admin_sq();
        cid
    }

    fn wait_admin_completion(&mut self, _cid: u16) -> Result<CqEntry, u16> {
        for _ in 0..1_000_000 {
            let entry = unsafe {
                let cq = IOCQ_VADDR as *const CqEntry;
                // Admin CQ is at ACQ_VADDR
                let acq = ACQ_VADDR as *const CqEntry;
                core::ptr::read_volatile(acq.add(self.admin_cq_head as usize))
            };

            let phase = (entry.status_phase & 1) != 0;
            if phase == self.admin_cq_phase {
                let status = entry.status_phase >> 1;
                self.admin_cq_head = (self.admin_cq_head + 1) % ADMIN_QUEUE_SIZE;
                if self.admin_cq_head == 0 {
                    self.admin_cq_phase = !self.admin_cq_phase;
                }
                self.reg_write32(self.cq_doorbell_offset(0), self.admin_cq_head as u32);

                if status != 0 {
                    return Err(status);
                }
                return Ok(entry);
            }
            core::hint::spin_loop();
        }
        Err(0xFFFF)
    }

    fn submit_io(&mut self, cmd: SqEntry) -> u16 {
        let cid = self.next_cid;
        self.next_cid = self.next_cid.wrapping_add(1);

        let mut cmd = cmd;
        cmd.cdw0 = (cmd.cdw0 & 0xFFFF) | ((cid as u32) << 16);

        let idx = self.io_sq_tail as usize;
        unsafe {
            let sq = IOSQ_VADDR as *mut SqEntry;
            core::ptr::write_volatile(sq.add(idx), cmd);
        }
        self.io_sq_tail = (self.io_sq_tail + 1) % IO_QUEUE_SIZE;
        self.ring_io_sq();
        cid
    }

    fn wait_io_completion(&mut self, _cid: u16) -> Result<CqEntry, u16> {
        for _ in 0..1_000_000 {
            let entry = unsafe {
                let cq = IOCQ_VADDR as *const CqEntry;
                core::ptr::read_volatile(cq.add(self.io_cq_head as usize))
            };

            let phase = (entry.status_phase & 1) != 0;
            if phase == self.io_cq_phase {
                let status = entry.status_phase >> 1;
                self.io_cq_head = (self.io_cq_head + 1) % IO_QUEUE_SIZE;
                if self.io_cq_head == 0 {
                    self.io_cq_phase = !self.io_cq_phase;
                }
                self.reg_write32(self.cq_doorbell_offset(1), self.io_cq_head as u32);

                if status != 0 {
                    return Err(status);
                }
                return Ok(entry);
            }
            core::hint::spin_loop();
        }
        Err(0xFFFF)
    }

    fn read_blocks(&mut self, lba: u64, count: u16) -> Result<(), u16> {
        self.read_blocks_dma(lba, count, self.data_phys)
    }

    fn read_blocks_dma(&mut self, lba: u64, count: u16, phys_addr: u64) -> Result<(), u16> {
        let mut cmd = SqEntry::new(IO_READ, 0, self.nsid);
        cmd.prp1 = phys_addr;
        cmd.cdw10 = lba as u32;
        cmd.cdw11 = (lba >> 32) as u32;
        cmd.cdw12 = (count - 1) as u32;
        let cid = self.submit_io(cmd);
        self.wait_io_completion(cid).map(|_| ())
    }

    fn write_blocks(&mut self, lba: u64, count: u16) -> Result<(), u16> {
        self.write_blocks_dma(lba, count, self.data_phys)
    }

    fn write_blocks_dma(&mut self, lba: u64, count: u16, phys_addr: u64) -> Result<(), u16> {
        let mut cmd = SqEntry::new(IO_WRITE, 0, self.nsid);
        cmd.prp1 = phys_addr;
        cmd.cdw10 = lba as u32;
        cmd.cdw11 = (lba >> 32) as u32;
        cmd.cdw12 = (count - 1) as u32;
        let cid = self.submit_io(cmd);
        self.wait_io_completion(cid).map(|_| ())
    }

    fn write_zeroes_blocks(&mut self, lba: u64, count: u16) -> Result<(), u16> {
        let mut cmd = SqEntry::new(IO_WRITE_ZEROES, 0, self.nsid);
        cmd.cdw10 = lba as u32;
        cmd.cdw11 = (lba >> 32) as u32;
        cmd.cdw12 = (count - 1) as u32;
        let cid = self.submit_io(cmd);
        self.wait_io_completion(cid).map(|_| ())
    }

    fn trim_blocks(&mut self, lba: u64, count: u32) -> Result<(), u16> {
        // DSM range descriptor in data buffer
        unsafe {
            let range = DATA_VADDR as *mut u32;
            core::ptr::write_volatile(range, 0);                     // context attributes
            core::ptr::write_volatile(range.add(1), count);          // number of LBAs
            core::ptr::write_volatile(range.add(2), lba as u32);     // starting LBA low
            core::ptr::write_volatile(range.add(3), (lba >> 32) as u32); // starting LBA high
        }
        let mut cmd = SqEntry::new(IO_DATASET_MGMT, 0, self.nsid);
        cmd.prp1 = self.data_phys;
        cmd.cdw10 = 0; // 1 range (0-indexed)
        cmd.cdw11 = 1 << 2; // AD (Attribute Deallocate) bit
        let cid = self.submit_io(cmd);
        self.wait_io_completion(cid).map(|_| ())
    }
}

fn print_str(s: &[u8]) {
    process::debug_print(s).ok();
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

fn print_hex(val: u64) {
    let mut buf = [b'0'; 16];
    for i in (0..16).rev() {
        let nibble = ((val >> (i * 4)) & 0xF) as u8;
        buf[15 - i] = if nibble < 10 { b'0' + nibble } else { b'a' + nibble - 10 };
    }
    process::debug_print(b"0x").ok();
    let start = buf.iter().position(|&b| b != b'0').unwrap_or(15);
    process::debug_print(&buf[start..]).ok();
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print_str(b"[NVME] Starting NVMe driver\n");

    // Find NVMe device via PCI (class 01h, subclass 08h)
    let count = pci::device_count().unwrap_or_else(|_| {
        print_str(b"[NVME] FAIL: PCI query\n");
        process::exit(1);
    });

    let mut dev_idx = None;
    for i in 0..count {
        if let Ok(info) = pci::device_info(i) {
            if info.class_code == NVME_CLASS && info.subclass == NVME_SUBCLASS {
                dev_idx = Some(i);
                break;
            }
        }
    }

    let dev_idx = dev_idx.unwrap_or_else(|| {
        print_str(b"[NVME] No NVMe device found\n");
        process::exit(1);
    });

    print_str(b"[NVME] Found NVMe at PCI index ");
    print_u64(dev_idx as u64);
    print_str(b"\n");

    // Get BAR0 physical address BEFORE request_mmio (which does BAR size probe)
    let bar0_phys = pci::bar_info(dev_idx, 0).unwrap_or_else(|_| {
        print_str(b"[NVME] FAIL: BAR0 query\n");
        process::exit(1);
    });

    print_str(b"[NVME] BAR0 phys: ");
    print_hex(bar0_phys);
    print_str(b"\n");

    // Request MMIO capability for BAR0
    let mmio_cap = pci::request_mmio(dev_idx, 0).unwrap_or_else(|_| {
        print_str(b"[NVME] FAIL: MMIO request\n");
        process::exit(1);
    });

    print_str(b"[NVME] MMIO cap index: ");
    print_u64(mmio_cap as u64);
    print_str(b"\n");

    // Map BAR0 into our address space (4 pages for registers + doorbells)
    memory::map_mmio(BAR0_VADDR, bar0_phys, 4, mmio_cap).unwrap_or_else(|_| {
        print_str(b"[NVME] FAIL: BAR0 map\n");
        process::exit(1);
    });

    // Read CAP register to get doorbell stride
    let cap = unsafe { core::ptr::read_volatile((BAR0_VADDR as usize + REG_CAP) as *const u64) };
    let dstrd = ((cap >> 32) & 0xF) as usize;
    let doorbell_stride = 4 << dstrd;
    let mqes = (cap & 0xFFFF) as u16;

    print_str(b"[NVME] CAP: MQES=");
    print_u64(mqes as u64);
    print_str(b", DSTRD=");
    print_u64(dstrd as u64);
    print_str(b"\n");

    // Allocate queue memory via shm_create
    let (_, asq_phys) = memory::shm_create(ASQ_VADDR, 1).unwrap_or_else(|_| {
        print_str(b"[NVME] FAIL: ASQ alloc\n");
        process::exit(1);
    });
    let (_, acq_phys) = memory::shm_create(ACQ_VADDR, 1).unwrap_or_else(|_| {
        print_str(b"[NVME] FAIL: ACQ alloc\n");
        process::exit(1);
    });
    let (_, iosq_phys) = memory::shm_create(IOSQ_VADDR, 1).unwrap_or_else(|_| {
        print_str(b"[NVME] FAIL: IOSQ alloc\n");
        process::exit(1);
    });
    let (_, iocq_phys) = memory::shm_create(IOCQ_VADDR, 1).unwrap_or_else(|_| {
        print_str(b"[NVME] FAIL: IOCQ alloc\n");
        process::exit(1);
    });
    let (_, data_phys) = memory::shm_create(DATA_VADDR, 1).unwrap_or_else(|_| {
        print_str(b"[NVME] FAIL: data alloc\n");
        process::exit(1);
    });
    let (_, identify_phys) = memory::shm_create(IDENTIFY_VADDR, 1).unwrap_or_else(|_| {
        print_str(b"[NVME] FAIL: identify alloc\n");
        process::exit(1);
    });

    // Zero all queue memory
    unsafe {
        core::ptr::write_bytes(ASQ_VADDR as *mut u8, 0, PAGE_SIZE);
        core::ptr::write_bytes(ACQ_VADDR as *mut u8, 0, PAGE_SIZE);
        core::ptr::write_bytes(IOSQ_VADDR as *mut u8, 0, PAGE_SIZE);
        core::ptr::write_bytes(IOCQ_VADDR as *mut u8, 0, PAGE_SIZE);
        core::ptr::write_bytes(DATA_VADDR as *mut u8, 0, PAGE_SIZE);
        core::ptr::write_bytes(IDENTIFY_VADDR as *mut u8, 0, PAGE_SIZE);
    }

    let bar0 = BAR0_VADDR as usize;

    // === Controller initialization ===

    // 1. Disable controller (CC.EN = 0)
    unsafe { core::ptr::write_volatile((bar0 + REG_CC) as *mut u32, 0) };

    // Wait for CSTS.RDY = 0
    for _ in 0..1_000_000 {
        let csts = unsafe { core::ptr::read_volatile((bar0 + REG_CSTS) as *const u32) };
        if csts & CSTS_RDY == 0 {
            break;
        }
        core::hint::spin_loop();
    }

    // 2. Configure Admin Queues
    let aqa = ((ADMIN_QUEUE_SIZE - 1) as u32) << 16 | (ADMIN_QUEUE_SIZE - 1) as u32;
    unsafe {
        core::ptr::write_volatile((bar0 + REG_AQA) as *mut u32, aqa);
        core::ptr::write_volatile((bar0 + REG_ASQ) as *mut u64, asq_phys);
        core::ptr::write_volatile((bar0 + REG_ACQ) as *mut u64, acq_phys);
    }

    // 3. Enable controller
    let cc_val = CC_EN | CC_CSS_NVM | CC_MPS_4K | CC_AMS_RR | CC_SHN_NONE
        | CC_IOSQES_6 | CC_IOCQES_4;
    unsafe { core::ptr::write_volatile((bar0 + REG_CC) as *mut u32, cc_val) };

    // Wait for CSTS.RDY = 1
    let mut ready = false;
    for _ in 0..1_000_000 {
        let csts = unsafe { core::ptr::read_volatile((bar0 + REG_CSTS) as *const u32) };
        if csts & CSTS_RDY != 0 {
            ready = true;
            break;
        }
        core::hint::spin_loop();
    }
    if !ready {
        print_str(b"[NVME] FAIL: controller not ready\n");
        process::exit(1);
    }

    print_str(b"[NVME] Controller enabled\n");

    let mut ctrl = NvmeController {
        bar0,
        doorbell_stride,
        nsid: 1,
        capacity_blocks: 0,
        block_size: 512,
        asq_phys,
        acq_phys,
        iosq_phys,
        iocq_phys,
        data_phys,
        admin_sq_tail: 0,
        admin_cq_head: 0,
        admin_cq_phase: true,
        io_sq_tail: 0,
        io_cq_head: 0,
        io_cq_phase: true,
        next_cid: 1,
    };

    // 4. Identify Controller (CNS=1)
    let mut id_cmd = SqEntry::new(ADM_IDENTIFY, 0, 0);
    id_cmd.prp1 = identify_phys;
    id_cmd.cdw10 = 1; // CNS = Controller
    let cid = ctrl.submit_admin(id_cmd);
    ctrl.wait_admin_completion(cid).unwrap_or_else(|e| {
        print_str(b"[NVME] FAIL: Identify Controller, status=");
        print_u64(e as u64);
        print_str(b"\n");
        process::exit(1);
    });

    // Read serial number from identify data (offset 4, 20 bytes)
    print_str(b"[NVME] Controller identified: SN=");
    let id_data = IDENTIFY_VADDR as *const u8;
    for i in 4..24 {
        let b = unsafe { core::ptr::read_volatile(id_data.add(i)) };
        if b == 0 || b == b' ' { break; }
        process::debug_print(&[b]).ok();
    }
    print_str(b"\n");

    // 5. Identify Namespace 1 (CNS=0)
    unsafe { core::ptr::write_bytes(IDENTIFY_VADDR as *mut u8, 0, PAGE_SIZE); }
    let mut ns_cmd = SqEntry::new(ADM_IDENTIFY, 0, 1);
    ns_cmd.prp1 = identify_phys;
    ns_cmd.cdw10 = 0; // CNS = Namespace
    let cid = ctrl.submit_admin(ns_cmd);
    ctrl.wait_admin_completion(cid).unwrap_or_else(|e| {
        print_str(b"[NVME] FAIL: Identify Namespace, status=");
        print_u64(e as u64);
        print_str(b"\n");
        process::exit(1);
    });

    // Read namespace size (NSZE at offset 0, 8 bytes) and formatted LBA size
    let nsze = unsafe { core::ptr::read_volatile((IDENTIFY_VADDR + 0) as *const u64) };
    let flbas = unsafe { core::ptr::read_volatile((IDENTIFY_VADDR + 26) as *const u8) };
    let lbaf_idx = (flbas & 0xF) as usize;
    let lbaf_offset = 128 + lbaf_idx * 4;
    let lbaf = unsafe { core::ptr::read_volatile((IDENTIFY_VADDR as usize + lbaf_offset) as *const u32) };
    let lba_shift = ((lbaf >> 16) & 0xFF) as u32;
    let block_size = 1u32 << lba_shift;

    ctrl.capacity_blocks = nsze;
    ctrl.block_size = block_size;

    print_str(b"[NVME] NS1: ");
    print_u64(nsze);
    print_str(b" blocks, ");
    print_u64(block_size as u64);
    print_str(b" bytes/block (");
    print_u64(nsze * block_size as u64 / 1024);
    print_str(b" KB)\n");

    // 6. Request MSI-X vector for I/O completion queue
    let msix_vector = pci::request_msix(dev_idx, 0).unwrap_or_else(|_| {
        print_str(b"[NVME] WARN: MSI-X request failed, using polled mode\n");
        0
    });
    if msix_vector != 0 {
        print_str(b"[NVME] MSI-X vector ");
        print_u64(msix_vector as u64);
        print_str(b" assigned\n");
        // Register for IRQ forwarding
        libsynthos::irq::register(msix_vector).ok();
    }

    // 7. Create I/O Completion Queue (QID=1)
    let mut cq_cmd = SqEntry::new(ADM_CREATE_IO_CQ, 0, 0);
    cq_cmd.prp1 = iocq_phys;
    cq_cmd.cdw10 = ((IO_QUEUE_SIZE - 1) as u32) << 16 | 1; // size | QID=1
    cq_cmd.cdw11 = 1 | (1 << 1); // PC=1 (contiguous), IEN=1
    if msix_vector != 0 {
        cq_cmd.cdw11 |= (msix_vector as u32) << 16; // IV (interrupt vector)
    }
    let cid = ctrl.submit_admin(cq_cmd);
    ctrl.wait_admin_completion(cid).unwrap_or_else(|e| {
        print_str(b"[NVME] FAIL: Create I/O CQ, status=");
        print_u64(e as u64);
        print_str(b"\n");
        process::exit(1);
    });

    // 8. Create I/O Submission Queue (QID=1, linked to CQ 1)
    let mut sq_cmd = SqEntry::new(ADM_CREATE_IO_SQ, 0, 0);
    sq_cmd.prp1 = iosq_phys;
    sq_cmd.cdw10 = ((IO_QUEUE_SIZE - 1) as u32) << 16 | 1; // size | QID=1
    sq_cmd.cdw11 = 1 | (1 << 16); // PC=1, CQID=1
    let cid = ctrl.submit_admin(sq_cmd);
    ctrl.wait_admin_completion(cid).unwrap_or_else(|e| {
        print_str(b"[NVME] FAIL: Create I/O SQ, status=");
        print_u64(e as u64);
        print_str(b"\n");
        process::exit(1);
    });

    print_str(b"[NVME] I/O queue pair created\n");

    // Register as block device service
    services::register(b"blk0").unwrap_or_else(|_| {
        print_str(b"[NVME] FAIL: register service\n");
        process::exit(1);
    });

    print_str(b"[NVME] Registered as 'blk0', entering service loop\n");

    // Service loop
    loop {
        let msg = match ipc::receive() {
            Ok(m) => m,
            Err(_) => continue,
        };

        let caller = libsynthos::ProcessId::new(msg.from);
        let cmd = msg.data[0];

        match cmd {
            BLK_CMD_READ => {
                let sector = u32::from_le_bytes([
                    msg.data[1], msg.data[2], msg.data[3], msg.data[4],
                ]) as u64;

                if sector >= ctrl.capacity_blocks {
                    ipc::reply(caller, &[0,0,0,0, 1,0,0,0]).ok();
                    continue;
                }

                match ctrl.read_blocks(sector, 1) {
                    Ok(()) => {
                        let mut reply_buf = [0u8; 8];
                        unsafe {
                            let data = DATA_VADDR as *const u8;
                            reply_buf[0] = core::ptr::read_volatile(data);
                            reply_buf[1] = core::ptr::read_volatile(data.add(1));
                            reply_buf[2] = core::ptr::read_volatile(data.add(2));
                            reply_buf[3] = core::ptr::read_volatile(data.add(3));
                        }
                        reply_buf[4] = 0; // success
                        ipc::reply(caller, &reply_buf).ok();
                    }
                    Err(_) => {
                        ipc::reply(caller, &[0,0,0,0, 1,0,0,0]).ok();
                    }
                }
            }
            BLK_CMD_WRITE => {
                let sector = u32::from_le_bytes([
                    msg.data[1], msg.data[2], msg.data[3], msg.data[4],
                ]) as u64;
                let fill_byte = msg.data[5];

                if sector >= ctrl.capacity_blocks {
                    ipc::reply(caller, &[1]).ok();
                    continue;
                }

                unsafe {
                    core::ptr::write_bytes(DATA_VADDR as *mut u8, fill_byte, ctrl.block_size as usize);
                }

                match ctrl.write_blocks(sector, 1) {
                    Ok(()) => ipc::reply(caller, &[0]).ok(),
                    Err(_) => ipc::reply(caller, &[1]).ok(),
                };
            }
            BLK_CMD_CAPACITY => {
                let cap_lo = (ctrl.capacity_blocks & 0xFFFFFFFF) as u32;
                let cap_hi = (ctrl.capacity_blocks >> 32) as u32;
                let mut reply_buf = [0u8; 8];
                reply_buf[0..4].copy_from_slice(&cap_lo.to_le_bytes());
                reply_buf[4..8].copy_from_slice(&cap_hi.to_le_bytes());
                ipc::reply(caller, &reply_buf).ok();
            }
            BLK_CMD_WRITE_ZEROES => {
                let sector = u32::from_le_bytes([
                    msg.data[1], msg.data[2], msg.data[3], msg.data[4],
                ]) as u64;
                let count = u16::from_le_bytes([msg.data[5], msg.data[6]]);

                match ctrl.write_zeroes_blocks(sector, count.max(1)) {
                    Ok(()) => ipc::reply(caller, &[0]).ok(),
                    Err(_) => ipc::reply(caller, &[1]).ok(),
                };
            }
            BLK_CMD_TRIM => {
                let sector = u32::from_le_bytes([
                    msg.data[1], msg.data[2], msg.data[3], msg.data[4],
                ]) as u64;
                let count = u16::from_le_bytes([msg.data[5], msg.data[6]]) as u32;

                match ctrl.trim_blocks(sector, count.max(1)) {
                    Ok(()) => ipc::reply(caller, &[0]).ok(),
                    Err(_) => ipc::reply(caller, &[1]).ok(),
                };
            }
            BLK_CMD_DMA_READ => {
                let lba = u64::from_le_bytes([
                    msg.data[1], msg.data[2], msg.data[3], msg.data[4],
                    msg.data[5], msg.data[6], msg.data[7], msg.data[8],
                ]);
                let count = u16::from_le_bytes([msg.data[9], msg.data[10]]);

                match ctrl.read_blocks(lba, count.max(1)) {
                    Ok(()) => ipc::reply(caller, &[0]).ok(),
                    Err(_) => ipc::reply(caller, &[1]).ok(),
                };
            }
            BLK_CMD_DMA_WRITE => {
                let lba = u64::from_le_bytes([
                    msg.data[1], msg.data[2], msg.data[3], msg.data[4],
                    msg.data[5], msg.data[6], msg.data[7], msg.data[8],
                ]);
                let count = u16::from_le_bytes([msg.data[9], msg.data[10]]);

                match ctrl.write_blocks(lba, count.max(1)) {
                    Ok(()) => ipc::reply(caller, &[0]).ok(),
                    Err(_) => ipc::reply(caller, &[1]).ok(),
                };
            }
            BLK_CMD_GET_BUF => {
                // Grant the data buffer capability to the caller
                let caller_pid = msg.from;
                // data_cap_idx is the capability index for the data buffer shm
                match memory::grant(caller_pid, 6) {
                    Ok(granted_cap) => {
                        // Pack: phys_lo(4) + cap_idx_u16(2) + phys_hi_u16(2)
                        // Physical addresses < 4GB, so phys_hi is 0
                        let phys_lo = (ctrl.data_phys & 0xFFFFFFFF) as u32;
                        let cap_u16 = granted_cap as u16;
                        let mut reply_buf = [0u8; 8];
                        reply_buf[0..4].copy_from_slice(&phys_lo.to_le_bytes());
                        reply_buf[4..6].copy_from_slice(&cap_u16.to_le_bytes());
                        // bytes 6-7 reserved (zero)
                        ipc::reply(caller, &reply_buf).ok();
                    }
                    Err(_) => {
                        ipc::reply(caller, &[0xFF]).ok();
                    }
                };
            }
            _ => {
                ipc::reply(caller, &[0xFF]).ok();
            }
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print_str(b"[NVME] PANIC!\n");
    loop { core::hint::spin_loop(); }
}
