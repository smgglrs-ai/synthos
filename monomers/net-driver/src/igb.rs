//! Intel igb (82576/I350) NIC hardware backend

use libsynthos::dma::DmaBuffer;
use libsynthos::mmio::MmioRegion;
use libsynthos::pci;
use libsynthos::print;
use libsynthos::process;
use libsynthos::untyped::Pod;

// Register offsets
const REG_CTRL: usize = 0x00000;
const REG_STATUS: usize = 0x00008;
const REG_RCTL: usize = 0x00100;
const REG_TCTL: usize = 0x00400;
const REG_RAL0: usize = 0x05400;
const REG_RAH0: usize = 0x05404;

// RX descriptor ring registers (queue 0)
const REG_RDBAL: usize = 0x02800;
const REG_RDBAH: usize = 0x02804;
const REG_RDLEN: usize = 0x02808;
const REG_RDH: usize = 0x02810;
const REG_RDT: usize = 0x02818;
const REG_RXDCTL: usize = 0x02828;
const REG_SRRCTL: usize = 0x0280C;

// TX descriptor ring registers (queue 0)
const REG_TDBAL: usize = 0x03800;
const REG_TDBAH: usize = 0x03804;
const REG_TDLEN: usize = 0x03808;
const REG_TDH: usize = 0x03810;
const REG_TDT: usize = 0x03818;
const REG_TXDCTL: usize = 0x03828;

// MDIC (PHY access) register
const REG_MDIC: usize = 0x00020;

// MDIC bits
const MDIC_OP_WRITE: u32 = 1 << 26;
const MDIC_OP_READ: u32 = 2 << 26;
const MDIC_READY: u32 = 1 << 28;

// PHY registers (MII)
const PHY_BMCR: u32 = 0; // Basic Mode Control Register
const PHY_ADDR: u32 = 1; // PHY address (QEMU igb expects 1)

// MII_BMCR bits
const BMCR_AUTOEN: u16 = 1 << 12;   // Auto-Negotiation Enable
const BMCR_ANRESTART: u16 = 1 << 9; // Restart Auto-Negotiation

// Interrupt registers (legacy)
const REG_ICR: usize = 0x000C0;
const REG_IMC: usize = 0x000D8;

// Extended interrupt registers (MSI-X)
const REG_EICR: usize = 0x01580;
const REG_EIMS: usize = 0x01524;
const REG_EIMC: usize = 0x01528;
// IVAR0: interrupt allocation for RX/TX queue 0
const REG_IVAR0: usize = 0x01700;

// CTRL bits
const CTRL_RST: u32 = 1 << 26;
const CTRL_SLU: u32 = 1 << 6;
const CTRL_ASDE: u32 = 1 << 5;

// STATUS bits
const STATUS_LU: u32 = 1 << 1;

// RCTL bits
const RCTL_EN: u32 = 1 << 1;
const RCTL_BAM: u32 = 1 << 15;
const RCTL_SECRC: u32 = 1 << 26;

// TCTL bits
const TCTL_EN: u32 = 1 << 1;
const TCTL_PSP: u32 = 1 << 3;
const TCTL_CT_SHIFT: u32 = 4;
const TCTL_COLD_SHIFT: u32 = 12;

// RAH bits
const RAH_AV: u32 = 1 << 31; // Address Valid

const NUM_RX_DESC: usize = 8;
const NUM_TX_DESC: usize = 8;
const DESC_SIZE: usize = 16;

static mut RX_RING_VADDR: u64 = 0;
static mut TX_RING_VADDR: u64 = 0;
static mut RX_BUF_VADDR: u64 = 0;
static mut TX_BUF_VADDR: u64 = 0;

/// RX descriptor — read format (what we write) and writeback format (what QEMU writes).
/// QEMU igb always uses the advanced writeback format in the second 8 bytes:
///   Read:      [addr(8)]       [hdr_addr(8)]
///   Writeback: [rss_hash(4) + filter_info(4)] [status_error(4) + length_vlan(4)]
/// Status/EOP are in byte 8 of writeback, length is in bytes 12-13.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RxDesc {
    pub addr: u64,     // Read: buffer phys addr; Writeback: RSS hash + filter
    pub wb_info: u64,  // Read: header addr;      Writeback: status(4) + length(4)
}

// Safety: RxDesc is #[repr(C)], two u64 fields, no padding
unsafe impl Pod for RxDesc {}

#[repr(C)]
#[derive(Clone, Copy)]
struct TxDesc {
    addr: u64,
    length: u16,
    cso: u8,
    cmd: u8,
    status: u8,
    css: u8,
    special: u16,
}

// Safety: TxDesc is #[repr(C)], all primitive fields, packed to 16 bytes
unsafe impl Pod for TxDesc {}

const RX_STATUS_DD: u8 = 1 << 0;
const RX_STATUS_EOP: u8 = 1 << 1;

const TX_CMD_EOP: u8 = 1 << 0;
const TX_CMD_IFCS: u8 = 1 << 1;
const TX_CMD_RS: u8 = 1 << 3;
/// Insert checksum: the NIC computes the one's-complement sum from
/// the byte offset in `css` (to the end of the packet for legacy
/// descriptors) and writes it at `cso`. Used with
/// `send_with_checksum` and the verified plans from
/// `libdatapath::checksum_offload`; the software path stays
/// authoritative and this is only an optimization path.
const TX_CMD_IC: u8 = 1 << 2;

const TX_STATUS_DD: u8 = 1 << 0;

pub struct IgbNic {
    regs: MmioRegion,
    mac: [u8; 6],
    rx_ring: DmaBuffer,
    tx_ring: DmaBuffer,
    rx_bufs: DmaBuffer,
    tx_bufs: DmaBuffer,
    rx_tail: u16,
    tx_tail: u16,
    link_up: bool,
    msix_vector: u8,
}

impl IgbNic {
    pub fn init(regs: MmioRegion, pci_dev_idx: usize) -> Self {
        // 1. Disable interrupts (skip device reset — QEMU sets link-up during
        // PCI realize, and a reset would clear it, requiring re-autoneg)
        regs.write32(REG_IMC, 0xFFFFFFFF);
        regs.read32(REG_ICR);

        // 3. Read MAC address and set Address Valid bit
        let ral = regs.read32(REG_RAL0);
        let rah = regs.read32(REG_RAH0);
        let mac = [
            (ral & 0xFF) as u8,
            ((ral >> 8) & 0xFF) as u8,
            ((ral >> 16) & 0xFF) as u8,
            ((ral >> 24) & 0xFF) as u8,
            (rah & 0xFF) as u8,
            ((rah >> 8) & 0xFF) as u8,
        ];
        // Set Address Valid bit so the MAC filter accepts frames
        regs.write32(REG_RAH0, (rah & 0xFFFF) | RAH_AV);

        print::str(b"[NET] MAC: ");
        for i in 0..6 {
            let hi = mac[i] >> 4;
            let lo = mac[i] & 0xF;
            process::debug_print(&[
                if hi < 10 { b'0' + hi } else { b'a' + hi - 10 },
                if lo < 10 { b'0' + lo } else { b'a' + lo - 10 },
            ]).ok();
            if i < 5 { process::debug_print(b":").ok(); }
        }
        print::str(b"\n");

        // 4. Set link up
        let ctrl = regs.read32(REG_CTRL);
        regs.write32(REG_CTRL, ctrl | CTRL_SLU | CTRL_ASDE);

        // Trigger PHY autonegotiation via MDIC to get STATUS.LU set
        // (QEMU igb requires autoneg completion for can_receive())
        // Read current BMCR
        regs.write32(REG_MDIC, MDIC_OP_READ | (PHY_ADDR << 21) | (PHY_BMCR << 16));
        regs.poll32(REG_MDIC, MDIC_READY, MDIC_READY, 100_000).ok();
        let bmcr = regs.read32(REG_MDIC) & 0xFFFF;
        // Write BMCR with ANRESTART
        regs.write32(REG_MDIC, MDIC_OP_WRITE | (PHY_ADDR << 21) | (PHY_BMCR << 16)
            | bmcr | BMCR_AUTOEN as u32 | BMCR_ANRESTART as u32);
        regs.poll32(REG_MDIC, MDIC_READY, MDIC_READY, 100_000).ok();

        // 5. Allocate DMA buffers
        unsafe {
            RX_RING_VADDR = pci::alloc_bar_vaddr(1);
            TX_RING_VADDR = pci::alloc_bar_vaddr(1);
            RX_BUF_VADDR = pci::alloc_bar_vaddr(4);
            TX_BUF_VADDR = pci::alloc_bar_vaddr(4);
        }

        let rx_ring = DmaBuffer::allocate(unsafe { RX_RING_VADDR }, 1).unwrap_or_else(|_| {
            print::str(b"[NET] FAIL: RX ring alloc\n"); process::exit(1);
        });
        let tx_ring = DmaBuffer::allocate(unsafe { TX_RING_VADDR }, 1).unwrap_or_else(|_| {
            print::str(b"[NET] FAIL: TX ring alloc\n"); process::exit(1);
        });
        let rx_bufs = DmaBuffer::allocate(unsafe { RX_BUF_VADDR }, 4).unwrap_or_else(|_| {
            print::str(b"[NET] FAIL: RX buf alloc\n"); process::exit(1);
        });
        let tx_bufs = DmaBuffer::allocate(unsafe { TX_BUF_VADDR }, 4).unwrap_or_else(|_| {
            print::str(b"[NET] FAIL: TX buf alloc\n"); process::exit(1);
        });

        // 6. Initialize RX descriptor ring
        for i in 0..NUM_RX_DESC {
            let desc = RxDesc {
                addr: rx_bufs.paddr() + (i as u64 * 2048),
                wb_info: 0,
            };
            rx_ring.write_val(i * DESC_SIZE, desc);
        }

        regs.write32(REG_RDBAL, rx_ring.paddr() as u32);
        regs.write32(REG_RDBAH, (rx_ring.paddr() >> 32) as u32);
        regs.write32(REG_RDLEN, (NUM_RX_DESC * DESC_SIZE) as u32);
        regs.write32(REG_RDH, 0);
        regs.write32(REG_SRRCTL, 2);

        // Enable RX queue via RXDCTL
        let rxdctl = regs.read32(REG_RXDCTL);
        regs.write32(REG_RXDCTL, rxdctl | (1 << 25));

        // Enable receiver globally
        regs.write32(REG_RCTL, RCTL_EN | RCTL_BAM | RCTL_SECRC);

        // Make all RX descriptors available to hardware
        regs.write32(REG_RDT, (NUM_RX_DESC - 1) as u32);

        // 7. Initialize TX descriptor ring
        for i in 0..NUM_TX_DESC {
            let desc = TxDesc {
                addr: tx_bufs.paddr() + (i as u64 * 2048),
                length: 0,
                cso: 0,
                cmd: 0,
                status: TX_STATUS_DD,
                css: 0,
                special: 0,
            };
            tx_ring.write_val(i * DESC_SIZE, desc);
        }

        regs.write32(REG_TDBAL, tx_ring.paddr() as u32);
        regs.write32(REG_TDBAH, (tx_ring.paddr() >> 32) as u32);
        regs.write32(REG_TDLEN, (NUM_TX_DESC * DESC_SIZE) as u32);
        regs.write32(REG_TDH, 0);
        regs.write32(REG_TDT, 0);

        // Enable TX queue via TXDCTL
        let txdctl = regs.read32(REG_TXDCTL);
        regs.write32(REG_TXDCTL, txdctl | (1 << 25));

        // Enable transmitter globally
        regs.write32(REG_TCTL, TCTL_EN | TCTL_PSP
            | (0x10 << TCTL_CT_SHIFT)
            | (0x40 << TCTL_COLD_SHIFT));

        // 8. Request MSI-X vector for RX queue 0
        let msix_vector = libsynthos::pci::request_msix(pci_dev_idx, 0).unwrap_or_else(|_| {
            print::str(b"[NET] WARN: MSI-X request failed\n");
            0
        });
        if msix_vector != 0 {
            print::str(b"[NET] MSI-X vector ");
            print::u64(msix_vector as u64);
            print::str(b"\n");
            libsynthos::irq::register(msix_vector).ok();

            // Map RX queue 0 interrupt to MSI-X vector 0 via IVAR0
            // IVAR0 bits 0-4: RX queue 0 vector, bit 7: valid
            regs.write32(REG_IVAR0, 0x80 | (msix_vector as u32 & 0x1F));

            // Enable the MSI-X vector in EIMS
            regs.write32(REG_EIMS, 1 << 0);
        }

        // 9. Wait for autoneg to complete (QEMU timer fires after 500ms virtual time)
        // Busy-spin to burn vCPU cycles and advance the virtual clock
        print::str(b"[NET] Waiting for link...\n");
        let mut link_up = false;
        for _ in 0..50_000_000u64 {
            if regs.read32(REG_STATUS) & STATUS_LU != 0 {
                link_up = true;
                break;
            }
            core::hint::spin_loop();
        }
        let status = regs.read32(REG_STATUS);
        let speed = (status >> 6) & 0x3;
        let speed_str = match speed {
            0 => b"10 Mbps" as &[u8],
            1 => b"100 Mbps",
            2 => b"1000 Mbps",
            _ => b"unknown",
        };
        if link_up {
            print::str(b"[NET] Link up: ");
        } else {
            // QEMU igb may not set STATUS.LU but TX/RX still work
            print::str(b"[NET] Speed detected: ");
        }
        print::str(speed_str);
        print::str(b"\n");

        print::str(b"[NET] NIC initialized\n");

        IgbNic {
            regs,
            mac,
            rx_ring,
            tx_ring,
            rx_bufs,
            tx_bufs,
            rx_tail: (NUM_RX_DESC - 1) as u16,
            tx_tail: 0,
            link_up,
            msix_vector,
        }
    }

    pub fn mac(&self) -> &[u8; 6] {
        &self.mac
    }

    pub fn link_up(&self) -> bool {
        self.link_up
    }

    pub fn msix_vector(&self) -> u8 {
        self.msix_vector
    }

    pub fn enable_rx_irq(&self) {
        self.regs.write32(REG_EIMS, 1 << 0);
    }

    pub fn status(&self) -> u32 {
        self.regs.read32(REG_STATUS)
    }

    pub fn rx_buf_vaddr(&self) -> usize {
        self.rx_bufs.vaddr()
    }

    pub fn rdh(&self) -> u32 {
        self.regs.read32(REG_RDH)
    }

    pub fn tdh(&self) -> u32 {
        self.regs.read32(REG_TDH)
    }

    pub fn send(&mut self, data: &[u8]) -> Result<(), ()> {
        if data.len() > 1500 || data.is_empty() { return Err(()); }

        let idx = self.tx_tail as usize;
        let desc: TxDesc = self.tx_ring.read_val(idx * DESC_SIZE);
        if desc.status & TX_STATUS_DD == 0 {
            return Err(());
        }

        self.tx_bufs.write_bytes(idx * 2048, data);

        let new_desc = TxDesc {
            addr: desc.addr,
            length: data.len() as u16,
            cso: 0,
            cmd: TX_CMD_EOP | TX_CMD_IFCS | TX_CMD_RS,
            status: 0,
            css: 0,
            special: 0,
        };
        self.tx_ring.write_val(idx * DESC_SIZE, new_desc);

        self.tx_tail = ((self.tx_tail + 1) % NUM_TX_DESC as u16) as u16;
        self.regs.write32(REG_TDT, self.tx_tail as u32);

        Ok(())
    }

    /// Send a frame with hardware checksum insertion, per a verified
    /// `ChecksumPlan`: the NIC sums from `css` (to the packet end, the
    /// legacy-descriptor discipline) and inserts at `cso`.
    ///
    /// The plan's equivalence to the software checksum is Kani-proven
    /// in `libdatapath::checksum_offload` — the plan is the contract,
    /// and a NIC implementing the documented discipline reproduces
    /// the verified software value bit for bit. Note the region bound:
    /// legacy descriptors always sum to the packet end, so the plan's
    /// region must extend there (true for tail checksums such as the
    /// ICMP message; the IPv4 header checksum needs a context
    /// descriptor, and transport checksums need the pseudo-header a
    /// context descriptor derives).
    ///
    /// Not yet wired into any transmit path: the software checksum
    /// stays authoritative until the descriptor semantics are
    /// validated on hardware.
    pub fn send_with_checksum(
        &mut self,
        data: &[u8],
        css: u8,
        cso: u8,
    ) -> Result<(), ()> {
        if data.len() > 1500 || data.is_empty() { return Err(()); }

        let idx = self.tx_tail as usize;
        let desc: TxDesc = self.tx_ring.read_val(idx * DESC_SIZE);
        if desc.status & TX_STATUS_DD == 0 {
            return Err(());
        }

        self.tx_bufs.write_bytes(idx * 2048, data);

        let new_desc = TxDesc {
            addr: desc.addr,
            length: data.len() as u16,
            cso,
            cmd: TX_CMD_EOP | TX_CMD_IFCS | TX_CMD_RS | TX_CMD_IC,
            status: 0,
            css,
            special: 0,
        };
        self.tx_ring.write_val(idx * DESC_SIZE, new_desc);

        self.tx_tail = ((self.tx_tail + 1) % NUM_TX_DESC as u16) as u16;
        self.regs.write32(REG_TDT, self.tx_tail as u32);

        Ok(())
    }

    /// The index the next transmit will use.
    pub fn tx_tail_index(&self) -> usize {
        self.tx_tail as usize
    }

    /// Wait for the last submitted TX descriptor to complete.
    pub fn wait_tx_done(&self, idx: usize) -> bool {
        for _ in 0..10_000 {
            let desc: TxDesc = self.tx_ring.read_val(idx * DESC_SIZE);
            if desc.status & TX_STATUS_DD != 0 {
                return true;
            }
            core::hint::spin_loop();
        }
        false
    }

    pub fn recv(&mut self, buf: &mut [u8]) -> Option<usize> {
        let idx = ((self.rx_tail + 1) % NUM_RX_DESC as u16) as usize;

        let desc: RxDesc = self.rx_ring.read_val(idx * DESC_SIZE);
        let status = (desc.wb_info & 0xFF) as u8;

        if status & RX_STATUS_DD == 0 {
            return None;
        }

        if status & RX_STATUS_EOP == 0 {
            let reset_desc = RxDesc {
                addr: self.rx_bufs.paddr() + (idx as u64 * 2048),
                wb_info: 0,
            };
            self.rx_ring.write_val(idx * DESC_SIZE, reset_desc);
            self.rx_tail = idx as u16;
            self.regs.write32(REG_RDT, self.rx_tail as u32);
            return None;
        }

        let len = ((desc.wb_info >> 32) & 0xFFFF) as usize;
        let copy_len = len.min(buf.len());

        self.rx_bufs.read_bytes(idx * 2048, &mut buf[..copy_len]);

        // Reset descriptor for reuse — restore buffer address
        let reset_desc = RxDesc {
            addr: self.rx_bufs.paddr() + (idx as u64 * 2048),
            wb_info: 0,
        };
        self.rx_ring.write_val(idx * DESC_SIZE, reset_desc);
        self.rx_tail = idx as u16;
        self.regs.write32(REG_RDT, self.rx_tail as u32);

        Some(copy_len)
    }
}
