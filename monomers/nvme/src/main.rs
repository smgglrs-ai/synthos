//! NVMe driver monomer
//!
//! User-space NVMe block device driver using PCIe MMIO transport.
//! Discovers the NVMe controller via PCI, maps BAR0, configures
//! admin + I/O queue pairs with MSI-X, and serves block I/O over IPC.

#![no_std]
#![no_main]

use libsynthos::{process, ipc, memory, services, pci, print};
use libsynthos::dma::DmaBuffer;
use libsynthos::mmio::MmioRegion;

const PAGE_SIZE: usize = 4096;

// NVMe PCI class: 01h (mass storage), 08h (NVM)
const NVME_CLASS: u8 = 0x01;
const NVME_SUBCLASS: u8 = 0x08;

// NVMe controller registers (BAR0 MMIO offsets)
const REG_CAP: usize = 0x00;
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

// IPC command codes
const BLK_CMD_READ: u8 = 1;
const BLK_CMD_WRITE: u8 = 2;
const BLK_CMD_CAPACITY: u8 = 3;
const BLK_CMD_WRITE_ZEROES: u8 = 4;
const BLK_CMD_TRIM: u8 = 5;
const BLK_CMD_DMA_READ: u8 = 6;
const BLK_CMD_DMA_WRITE: u8 = 7;
const BLK_CMD_GET_BUF: u8 = 8;

// Virtual addresses for driver buffers
const BAR0_VADDR: u64 = 0x50_0000;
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
    cdw0: u32,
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
    status_phase: u16,
}

struct NvmeController {
    regs: MmioRegion,
    doorbell_stride: usize,
    nsid: u32,
    capacity_blocks: u64,
    block_size: u32,
    asq: DmaBuffer,
    acq: DmaBuffer,
    iosq: DmaBuffer,
    iocq: DmaBuffer,
    data: DmaBuffer,
    admin_sq_tail: u16,
    admin_cq_head: u16,
    admin_cq_phase: bool,
    io_sq_tail: u16,
    io_cq_head: u16,
    io_cq_phase: bool,
    next_cid: u16,
}

impl NvmeController {
    fn sq_doorbell_offset(&self, qid: u16) -> usize {
        0x1000 + (2 * qid as usize) * self.doorbell_stride
    }

    fn cq_doorbell_offset(&self, qid: u16) -> usize {
        0x1000 + (2 * qid as usize + 1) * self.doorbell_stride
    }

    fn submit_admin(&mut self, cmd: SqEntry) -> u16 {
        let cid = self.next_cid;
        self.next_cid = self.next_cid.wrapping_add(1);

        let mut cmd = cmd;
        cmd.cdw0 = (cmd.cdw0 & 0xFFFF) | ((cid as u32) << 16);

        let idx = self.admin_sq_tail as usize;
        unsafe {
            let sq = self.asq.as_mut_ptr::<SqEntry>();
            core::ptr::write_volatile(sq.add(idx), cmd);
        }
        self.admin_sq_tail = (self.admin_sq_tail + 1) % ADMIN_QUEUE_SIZE;
        self.regs.write32(self.sq_doorbell_offset(0), self.admin_sq_tail as u32);
        cid
    }

    fn wait_admin_completion(&mut self, _cid: u16) -> Result<CqEntry, u16> {
        for _ in 0..1_000_000 {
            let entry = unsafe {
                let acq = self.acq.as_ptr::<CqEntry>();
                core::ptr::read_volatile(acq.add(self.admin_cq_head as usize))
            };

            let phase = (entry.status_phase & 1) != 0;
            if phase == self.admin_cq_phase {
                let status = entry.status_phase >> 1;
                self.admin_cq_head = (self.admin_cq_head + 1) % ADMIN_QUEUE_SIZE;
                if self.admin_cq_head == 0 {
                    self.admin_cq_phase = !self.admin_cq_phase;
                }
                self.regs.write32(self.cq_doorbell_offset(0), self.admin_cq_head as u32);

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
            let sq = self.iosq.as_mut_ptr::<SqEntry>();
            core::ptr::write_volatile(sq.add(idx), cmd);
        }
        self.io_sq_tail = (self.io_sq_tail + 1) % IO_QUEUE_SIZE;
        self.regs.write32(self.sq_doorbell_offset(1), self.io_sq_tail as u32);
        cid
    }

    fn wait_io_completion(&mut self, _cid: u16) -> Result<CqEntry, u16> {
        for _ in 0..1_000_000 {
            let entry = unsafe {
                let cq = self.iocq.as_ptr::<CqEntry>();
                core::ptr::read_volatile(cq.add(self.io_cq_head as usize))
            };

            let phase = (entry.status_phase & 1) != 0;
            if phase == self.io_cq_phase {
                let status = entry.status_phase >> 1;
                self.io_cq_head = (self.io_cq_head + 1) % IO_QUEUE_SIZE;
                if self.io_cq_head == 0 {
                    self.io_cq_phase = !self.io_cq_phase;
                }
                self.regs.write32(self.cq_doorbell_offset(1), self.io_cq_head as u32);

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
        self.read_blocks_dma(lba, count, self.data.paddr())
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
        self.write_blocks_dma(lba, count, self.data.paddr())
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
        unsafe {
            let range = self.data.as_mut_ptr::<u32>();
            core::ptr::write_volatile(range, 0);
            core::ptr::write_volatile(range.add(1), count);
            core::ptr::write_volatile(range.add(2), lba as u32);
            core::ptr::write_volatile(range.add(3), (lba >> 32) as u32);
        }
        let mut cmd = SqEntry::new(IO_DATASET_MGMT, 0, self.nsid);
        cmd.prp1 = self.data.paddr();
        cmd.cdw10 = 0;
        cmd.cdw11 = 1 << 2;
        let cid = self.submit_io(cmd);
        self.wait_io_completion(cid).map(|_| ())
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[NVME] Starting NVMe driver\n");

    // Find NVMe device via PCI
    let dev_idx = pci::find_by_class(NVME_CLASS, NVME_SUBCLASS).unwrap_or_else(|| {
        print::str(b"[NVME] No NVMe device found\n");
        process::exit(1);
    });

    print::str(b"[NVME] Found NVMe at PCI index ");
    print::u64(dev_idx as u64);
    print::str(b"\n");

    // Map BAR0 (4 pages for registers + doorbells)
    let regs = pci::map_bar(dev_idx, 0, BAR0_VADDR, 4).unwrap_or_else(|_| {
        print::str(b"[NVME] FAIL: BAR0 map\n");
        process::exit(1);
    });

    // Read CAP register to get doorbell stride
    let cap = regs.read64(REG_CAP);
    let dstrd = ((cap >> 32) & 0xF) as usize;
    let doorbell_stride = 4 << dstrd;
    let mqes = (cap & 0xFFFF) as u16;

    print::str(b"[NVME] CAP: MQES=");
    print::u64(mqes as u64);
    print::str(b", DSTRD=");
    print::u64(dstrd as u64);
    print::str(b"\n");

    // Allocate queue and data buffers
    let asq = DmaBuffer::allocate(ASQ_VADDR, 1).unwrap_or_else(|_| {
        print::str(b"[NVME] FAIL: ASQ alloc\n");
        process::exit(1);
    });
    let acq = DmaBuffer::allocate(ACQ_VADDR, 1).unwrap_or_else(|_| {
        print::str(b"[NVME] FAIL: ACQ alloc\n");
        process::exit(1);
    });
    let iosq = DmaBuffer::allocate(IOSQ_VADDR, 1).unwrap_or_else(|_| {
        print::str(b"[NVME] FAIL: IOSQ alloc\n");
        process::exit(1);
    });
    let iocq = DmaBuffer::allocate(IOCQ_VADDR, 1).unwrap_or_else(|_| {
        print::str(b"[NVME] FAIL: IOCQ alloc\n");
        process::exit(1);
    });
    let data = DmaBuffer::allocate(DATA_VADDR, 1).unwrap_or_else(|_| {
        print::str(b"[NVME] FAIL: data alloc\n");
        process::exit(1);
    });
    let identify = DmaBuffer::allocate(IDENTIFY_VADDR, 1).unwrap_or_else(|_| {
        print::str(b"[NVME] FAIL: identify alloc\n");
        process::exit(1);
    });

    // === Controller initialization ===

    // 1. Disable controller (CC.EN = 0)
    regs.write32(REG_CC, 0);
    regs.poll32(REG_CSTS, CSTS_RDY, 0, 1_000_000).ok();

    // 2. Configure Admin Queues
    let aqa = ((ADMIN_QUEUE_SIZE - 1) as u32) << 16 | (ADMIN_QUEUE_SIZE - 1) as u32;
    regs.write32(REG_AQA, aqa);
    regs.write64(REG_ASQ, asq.paddr());
    regs.write64(REG_ACQ, acq.paddr());

    // 3. Enable controller
    let cc_val = CC_EN | CC_CSS_NVM | CC_MPS_4K | CC_AMS_RR | CC_SHN_NONE
        | CC_IOSQES_6 | CC_IOCQES_4;
    regs.write32(REG_CC, cc_val);

    if regs.poll32(REG_CSTS, CSTS_RDY, CSTS_RDY, 1_000_000).is_err() {
        print::str(b"[NVME] FAIL: controller not ready\n");
        process::exit(1);
    }

    print::str(b"[NVME] Controller enabled\n");

    let mut ctrl = NvmeController {
        regs,
        doorbell_stride,
        nsid: 1,
        capacity_blocks: 0,
        block_size: 512,
        asq,
        acq,
        iosq,
        iocq,
        data,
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
    id_cmd.prp1 = identify.paddr();
    id_cmd.cdw10 = 1;
    let cid = ctrl.submit_admin(id_cmd);
    ctrl.wait_admin_completion(cid).unwrap_or_else(|e| {
        print::str(b"[NVME] FAIL: Identify Controller, status=");
        print::u64(e as u64);
        print::str(b"\n");
        process::exit(1);
    });

    print::str(b"[NVME] Controller identified: SN=");
    let id_data = identify.as_ptr::<u8>();
    for i in 4..24 {
        let b = unsafe { core::ptr::read_volatile(id_data.add(i)) };
        if b == 0 || b == b' ' { break; }
        process::debug_print(&[b]).ok();
    }
    print::str(b"\n");

    // 5. Identify Namespace 1 (CNS=0)
    identify.zero();
    let mut ns_cmd = SqEntry::new(ADM_IDENTIFY, 0, 1);
    ns_cmd.prp1 = identify.paddr();
    ns_cmd.cdw10 = 0;
    let cid = ctrl.submit_admin(ns_cmd);
    ctrl.wait_admin_completion(cid).unwrap_or_else(|e| {
        print::str(b"[NVME] FAIL: Identify Namespace, status=");
        print::u64(e as u64);
        print::str(b"\n");
        process::exit(1);
    });

    let nsze = unsafe { core::ptr::read_volatile(identify.as_ptr::<u64>()) };
    let flbas = unsafe { core::ptr::read_volatile(identify.as_ptr::<u8>().add(26)) };
    let lbaf_idx = (flbas & 0xF) as usize;
    let lbaf_offset = 128 + lbaf_idx * 4;
    let lbaf = unsafe { core::ptr::read_volatile((identify.vaddr() + lbaf_offset) as *const u32) };
    let lba_shift = ((lbaf >> 16) & 0xFF) as u32;
    let block_size = 1u32 << lba_shift;

    ctrl.capacity_blocks = nsze;
    ctrl.block_size = block_size;

    print::str(b"[NVME] NS1: ");
    print::u64(nsze);
    print::str(b" blocks, ");
    print::u64(block_size as u64);
    print::str(b" bytes/block (");
    print::u64(nsze * block_size as u64 / 1024);
    print::str(b" KB)\n");

    // 6. Request MSI-X vector
    let msix_vector = pci::request_msix(dev_idx, 0).unwrap_or_else(|_| {
        print::str(b"[NVME] WARN: MSI-X request failed, using polled mode\n");
        0
    });
    if msix_vector != 0 {
        print::str(b"[NVME] MSI-X vector ");
        print::u64(msix_vector as u64);
        print::str(b" assigned\n");
        libsynthos::irq::register(msix_vector).ok();
    }

    // 7. Create I/O Completion Queue (QID=1)
    let mut cq_cmd = SqEntry::new(ADM_CREATE_IO_CQ, 0, 0);
    cq_cmd.prp1 = ctrl.iocq.paddr();
    cq_cmd.cdw10 = ((IO_QUEUE_SIZE - 1) as u32) << 16 | 1;
    cq_cmd.cdw11 = 1 | (1 << 1);
    if msix_vector != 0 {
        cq_cmd.cdw11 |= (msix_vector as u32) << 16;
    }
    let cid = ctrl.submit_admin(cq_cmd);
    ctrl.wait_admin_completion(cid).unwrap_or_else(|e| {
        print::str(b"[NVME] FAIL: Create I/O CQ, status=");
        print::u64(e as u64);
        print::str(b"\n");
        process::exit(1);
    });

    // 8. Create I/O Submission Queue (QID=1, linked to CQ 1)
    let mut sq_cmd = SqEntry::new(ADM_CREATE_IO_SQ, 0, 0);
    sq_cmd.prp1 = ctrl.iosq.paddr();
    sq_cmd.cdw10 = ((IO_QUEUE_SIZE - 1) as u32) << 16 | 1;
    sq_cmd.cdw11 = 1 | (1 << 16);
    let cid = ctrl.submit_admin(sq_cmd);
    ctrl.wait_admin_completion(cid).unwrap_or_else(|e| {
        print::str(b"[NVME] FAIL: Create I/O SQ, status=");
        print::u64(e as u64);
        print::str(b"\n");
        process::exit(1);
    });

    print::str(b"[NVME] I/O queue pair created\n");

    // Register as block device service
    services::register(b"blk0").unwrap_or_else(|_| {
        print::str(b"[NVME] FAIL: register service\n");
        process::exit(1);
    });

    print::str(b"[NVME] Registered as 'blk0', entering service loop\n");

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
                            let d = ctrl.data.as_ptr::<u8>();
                            reply_buf[0] = core::ptr::read_volatile(d);
                            reply_buf[1] = core::ptr::read_volatile(d.add(1));
                            reply_buf[2] = core::ptr::read_volatile(d.add(2));
                            reply_buf[3] = core::ptr::read_volatile(d.add(3));
                        }
                        reply_buf[4] = 0;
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
                    core::ptr::write_bytes(ctrl.data.as_mut_ptr::<u8>(), fill_byte, ctrl.block_size as usize);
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
                let caller_pid = msg.from;
                match memory::grant(caller_pid, 6) {
                    Ok(granted_cap) => {
                        let phys_lo = (ctrl.data.paddr() & 0xFFFFFFFF) as u32;
                        let cap_u16 = granted_cap as u16;
                        let mut reply_buf = [0u8; 8];
                        reply_buf[0..4].copy_from_slice(&phys_lo.to_le_bytes());
                        reply_buf[4..6].copy_from_slice(&cap_u16.to_le_bytes());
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
    print::str(b"[NVME] PANIC!\n");
    loop { core::hint::spin_loop(); }
}
