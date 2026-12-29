//! NVMe hardware backend for the block driver

use libsynthos::dma::DmaBuffer;
use libsynthos::mmio::MmioRegion;
use libsynthos::pci;
use libsynthos::print;
use libsynthos::process;
use libsynthos::untyped::Pod;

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

const ADMIN_QUEUE_SIZE: u16 = 16;
const IO_QUEUE_SIZE: u16 = 16;

const SQ_ENTRY_SIZE: usize = core::mem::size_of::<SqEntry>();
const CQ_ENTRY_SIZE: usize = core::mem::size_of::<CqEntry>();

// DMA buffer virtual addresses — allocated dynamically at init time
static mut ASQ_VADDR: u64 = 0;
static mut ACQ_VADDR: u64 = 0;
static mut IOSQ_VADDR: u64 = 0;
static mut IOCQ_VADDR: u64 = 0;
static mut DATA_VADDR: u64 = 0;
static mut IDENTIFY_VADDR: u64 = 0;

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

// Safety: SqEntry is #[repr(C)], all fields are primitive, no padding
unsafe impl Pod for SqEntry {}

impl SqEntry {
    const fn zeroed() -> Self {
        SqEntry {
            cdw0: 0,
            nsid: 0,
            cdw2: 0,
            cdw3: 0,
            mptr: 0,
            prp1: 0,
            prp2: 0,
            cdw10: 0,
            cdw11: 0,
            cdw12: 0,
            cdw13: 0,
            cdw14: 0,
            cdw15: 0,
        }
    }

    fn new(opcode: u8, cid: u16, nsid: u32) -> Self {
        let mut e = SqEntry::zeroed();
        e.cdw0 = (opcode as u32) | ((cid as u32) << 16);
        e.nsid = nsid;
        e
    }
}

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

// Safety: CqEntry is #[repr(C)], all fields are primitive, no padding
unsafe impl Pod for CqEntry {}

pub struct NvmeController {
    regs: MmioRegion,
    doorbell_stride: usize,
    nsid: u32,
    pub capacity_blocks: u64,
    pub block_size: u32,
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
    /// Initialize an NVMe controller from a mapped BAR0 region.
    pub fn init(regs: MmioRegion, dev_idx: usize) -> Self {
        let cap = regs.read64(REG_CAP);
        let dstrd = ((cap >> 32) & 0xF) as usize;
        let doorbell_stride = 4 << dstrd;
        let mqes = (cap & 0xFFFF) as u16;

        print::str(b"[BLK] CAP: MQES=");
        print::u64(mqes as u64);
        print::str(b", DSTRD=");
        print::u64(dstrd as u64);
        print::str(b"\n");

        // Allocate DMA buffer virtual addresses dynamically
        unsafe {
            ASQ_VADDR = pci::alloc_bar_vaddr(1);
            ACQ_VADDR = pci::alloc_bar_vaddr(1);
            IOSQ_VADDR = pci::alloc_bar_vaddr(1);
            IOCQ_VADDR = pci::alloc_bar_vaddr(1);
            DATA_VADDR = pci::alloc_bar_vaddr(1);
            IDENTIFY_VADDR = pci::alloc_bar_vaddr(1);
        }

        let asq = DmaBuffer::allocate(unsafe { ASQ_VADDR }, 1).unwrap_or_else(|_| {
            print::str(b"[BLK] FAIL: ASQ alloc\n");
            process::exit(1);
        });
        let acq = DmaBuffer::allocate(unsafe { ACQ_VADDR }, 1).unwrap_or_else(|_| {
            print::str(b"[BLK] FAIL: ACQ alloc\n");
            process::exit(1);
        });
        let iosq = DmaBuffer::allocate(unsafe { IOSQ_VADDR }, 1).unwrap_or_else(|_| {
            print::str(b"[BLK] FAIL: IOSQ alloc\n");
            process::exit(1);
        });
        let iocq = DmaBuffer::allocate(unsafe { IOCQ_VADDR }, 1).unwrap_or_else(|_| {
            print::str(b"[BLK] FAIL: IOCQ alloc\n");
            process::exit(1);
        });
        let data = DmaBuffer::allocate(unsafe { DATA_VADDR }, 1).unwrap_or_else(|_| {
            print::str(b"[BLK] FAIL: data alloc\n");
            process::exit(1);
        });
        let identify = DmaBuffer::allocate(unsafe { IDENTIFY_VADDR }, 1).unwrap_or_else(|_| {
            print::str(b"[BLK] FAIL: identify alloc\n");
            process::exit(1);
        });

        // Disable controller
        regs.write32(REG_CC, 0);
        regs.poll32(REG_CSTS, CSTS_RDY, 0, 1_000_000).ok();

        // Configure admin queues
        let aqa = ((ADMIN_QUEUE_SIZE - 1) as u32) << 16 | (ADMIN_QUEUE_SIZE - 1) as u32;
        regs.write32(REG_AQA, aqa);
        regs.write64(REG_ASQ, asq.paddr());
        regs.write64(REG_ACQ, acq.paddr());

        // Enable controller
        let cc_val =
            CC_EN | CC_CSS_NVM | CC_MPS_4K | CC_AMS_RR | CC_SHN_NONE | CC_IOSQES_6 | CC_IOCQES_4;
        regs.write32(REG_CC, cc_val);

        if regs
            .poll32(REG_CSTS, CSTS_RDY, CSTS_RDY, 1_000_000)
            .is_err()
        {
            print::str(b"[BLK] FAIL: controller not ready\n");
            process::exit(1);
        }

        print::str(b"[BLK] Controller enabled\n");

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

        // Identify Controller
        let mut id_cmd = SqEntry::new(ADM_IDENTIFY, 0, 0);
        id_cmd.prp1 = identify.paddr();
        id_cmd.cdw10 = 1;
        let cid = ctrl.submit_admin(id_cmd);
        ctrl.wait_admin_completion(cid).unwrap_or_else(|e| {
            print::str(b"[BLK] FAIL: Identify Controller, status=");
            print::u64(e as u64);
            print::str(b"\n");
            process::exit(1);
        });

        print::str(b"[BLK] Controller identified: SN=");
        for i in 4..24 {
            let b: u8 = identify.read_val(i);
            if b == 0 || b == b' ' {
                break;
            }
            process::debug_print(&[b]).ok();
        }
        print::str(b"\n");

        // Identify Namespace 1
        identify.zero();
        let mut ns_cmd = SqEntry::new(ADM_IDENTIFY, 0, 1);
        ns_cmd.prp1 = identify.paddr();
        ns_cmd.cdw10 = 0;
        let cid = ctrl.submit_admin(ns_cmd);
        ctrl.wait_admin_completion(cid).unwrap_or_else(|e| {
            print::str(b"[BLK] FAIL: Identify Namespace, status=");
            print::u64(e as u64);
            print::str(b"\n");
            process::exit(1);
        });

        let nsze: u64 = identify.read_val(0);
        let flbas: u8 = identify.read_val(26);
        let lbaf_idx = (flbas & 0xF) as usize;
        let lbaf_offset = 128 + lbaf_idx * 4;
        let lbaf: u32 = identify.read_val(lbaf_offset);
        let lba_shift = ((lbaf >> 16) & 0xFF) as u32;
        let block_size = 1u32 << lba_shift;

        ctrl.capacity_blocks = nsze;
        ctrl.block_size = block_size;

        print::str(b"[BLK] NS1: ");
        print::u64(nsze);
        print::str(b" blocks, ");
        print::u64(block_size as u64);
        print::str(b" bytes/block (");
        print::u64(nsze * block_size as u64 / 1024);
        print::str(b" KB)\n");

        // MSI-X
        let msix_vector = libsynthos::pci::request_msix(dev_idx, 0).unwrap_or_else(|_| {
            print::str(b"[BLK] WARN: MSI-X request failed, using polled mode\n");
            0
        });
        if msix_vector != 0 {
            print::str(b"[BLK] MSI-X vector ");
            print::u64(msix_vector as u64);
            print::str(b" assigned\n");
            libsynthos::irq::register(msix_vector).ok();
        }

        // Create I/O Completion Queue
        let mut cq_cmd = SqEntry::new(ADM_CREATE_IO_CQ, 0, 0);
        cq_cmd.prp1 = ctrl.iocq.paddr();
        cq_cmd.cdw10 = ((IO_QUEUE_SIZE - 1) as u32) << 16 | 1;
        cq_cmd.cdw11 = 1 | (1 << 1);
        if msix_vector != 0 {
            cq_cmd.cdw11 |= (msix_vector as u32) << 16;
        }
        let cid = ctrl.submit_admin(cq_cmd);
        ctrl.wait_admin_completion(cid).unwrap_or_else(|e| {
            print::str(b"[BLK] FAIL: Create I/O CQ, status=");
            print::u64(e as u64);
            print::str(b"\n");
            process::exit(1);
        });

        // Create I/O Submission Queue
        let mut sq_cmd = SqEntry::new(ADM_CREATE_IO_SQ, 0, 0);
        sq_cmd.prp1 = ctrl.iosq.paddr();
        sq_cmd.cdw10 = ((IO_QUEUE_SIZE - 1) as u32) << 16 | 1;
        sq_cmd.cdw11 = 1 | (1 << 16);
        let cid = ctrl.submit_admin(sq_cmd);
        ctrl.wait_admin_completion(cid).unwrap_or_else(|e| {
            print::str(b"[BLK] FAIL: Create I/O SQ, status=");
            print::u64(e as u64);
            print::str(b"\n");
            process::exit(1);
        });

        print::str(b"[BLK] I/O queue pair created\n");

        ctrl
    }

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
        self.asq.write_val(idx * SQ_ENTRY_SIZE, cmd);
        self.admin_sq_tail = (self.admin_sq_tail + 1) % ADMIN_QUEUE_SIZE;
        self.regs
            .write32(self.sq_doorbell_offset(0), self.admin_sq_tail as u32);
        cid
    }

    fn wait_admin_completion(&mut self, _cid: u16) -> Result<CqEntry, u16> {
        for _ in 0..1_000_000 {
            let entry: CqEntry = self
                .acq
                .read_val(self.admin_cq_head as usize * CQ_ENTRY_SIZE);

            let phase = (entry.status_phase & 1) != 0;
            if phase == self.admin_cq_phase {
                let status = entry.status_phase >> 1;
                self.admin_cq_head = (self.admin_cq_head + 1) % ADMIN_QUEUE_SIZE;
                if self.admin_cq_head == 0 {
                    self.admin_cq_phase = !self.admin_cq_phase;
                }
                self.regs
                    .write32(self.cq_doorbell_offset(0), self.admin_cq_head as u32);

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
        self.iosq.write_val(idx * SQ_ENTRY_SIZE, cmd);
        self.io_sq_tail = (self.io_sq_tail + 1) % IO_QUEUE_SIZE;
        self.regs
            .write32(self.sq_doorbell_offset(1), self.io_sq_tail as u32);
        cid
    }

    fn wait_io_completion(&mut self, _cid: u16) -> Result<CqEntry, u16> {
        for _ in 0..1_000_000 {
            let entry: CqEntry = self.iocq.read_val(self.io_cq_head as usize * CQ_ENTRY_SIZE);

            let phase = (entry.status_phase & 1) != 0;
            if phase == self.io_cq_phase {
                let status = entry.status_phase >> 1;
                self.io_cq_head = (self.io_cq_head + 1) % IO_QUEUE_SIZE;
                if self.io_cq_head == 0 {
                    self.io_cq_phase = !self.io_cq_phase;
                }
                self.regs
                    .write32(self.cq_doorbell_offset(1), self.io_cq_head as u32);

                if status != 0 {
                    return Err(status);
                }
                return Ok(entry);
            }
            core::hint::spin_loop();
        }
        Err(0xFFFF)
    }

    pub fn read_blocks(&mut self, lba: u64, count: u16) -> Result<(), u16> {
        self.read_blocks_dma(lba, count, self.data.paddr())
    }

    pub fn read_blocks_dma(&mut self, lba: u64, count: u16, phys_addr: u64) -> Result<(), u16> {
        let mut cmd = SqEntry::new(IO_READ, 0, self.nsid);
        cmd.prp1 = phys_addr;
        cmd.cdw10 = lba as u32;
        cmd.cdw11 = (lba >> 32) as u32;
        cmd.cdw12 = (count - 1) as u32;
        let cid = self.submit_io(cmd);
        self.wait_io_completion(cid).map(|_| ())
    }

    pub fn write_blocks(&mut self, lba: u64, count: u16) -> Result<(), u16> {
        self.write_blocks_dma(lba, count, self.data.paddr())
    }

    pub fn write_blocks_dma(&mut self, lba: u64, count: u16, phys_addr: u64) -> Result<(), u16> {
        let mut cmd = SqEntry::new(IO_WRITE, 0, self.nsid);
        cmd.prp1 = phys_addr;
        cmd.cdw10 = lba as u32;
        cmd.cdw11 = (lba >> 32) as u32;
        cmd.cdw12 = (count - 1) as u32;
        let cid = self.submit_io(cmd);
        self.wait_io_completion(cid).map(|_| ())
    }

    pub fn write_zeroes_blocks(&mut self, lba: u64, count: u16) -> Result<(), u16> {
        let mut cmd = SqEntry::new(IO_WRITE_ZEROES, 0, self.nsid);
        cmd.cdw10 = lba as u32;
        cmd.cdw11 = (lba >> 32) as u32;
        cmd.cdw12 = (count - 1) as u32;
        let cid = self.submit_io(cmd);
        self.wait_io_completion(cid).map(|_| ())
    }

    pub fn trim_blocks(&mut self, lba: u64, count: u32) -> Result<(), u16> {
        self.data.write_val::<u32>(0, 0);
        self.data.write_val::<u32>(4, count);
        self.data.write_val::<u32>(8, lba as u32);
        self.data.write_val::<u32>(12, (lba >> 32) as u32);
        let mut cmd = SqEntry::new(IO_DATASET_MGMT, 0, self.nsid);
        cmd.prp1 = self.data.paddr();
        cmd.cdw10 = 0;
        cmd.cdw11 = 1 << 2;
        let cid = self.submit_io(cmd);
        self.wait_io_completion(cid).map(|_| ())
    }

    pub fn read_data_bytes(&self, offset: usize, buf: &mut [u8]) {
        self.data.read_bytes(offset, buf);
    }

    pub fn write_data_bytes(&self, offset: usize, buf: &[u8]) {
        self.data.write_bytes(offset, buf);
    }

    pub fn data_paddr(&self) -> u64 {
        self.data.paddr()
    }

    pub fn data_cap_idx(&self) -> usize {
        self.data.cap_idx()
    }
}
