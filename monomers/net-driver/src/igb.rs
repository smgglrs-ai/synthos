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

// TX descriptor ring registers (queue 0)
const REG_TDBAL: usize = 0x03800;
const REG_TDBAH: usize = 0x03804;
const REG_TDLEN: usize = 0x03808;
const REG_TDH: usize = 0x03810;
const REG_TDT: usize = 0x03818;
const REG_TXDCTL: usize = 0x03828;

// TX descriptor ring registers (queue 0) — kept above; RX moved to the
// native 82576 layout: queue n registers live at 0x0C000 + 0x40*n
// (RDBAL/RDBAH/RDLEN/SRRCTL/RDH/RDT/RXDCTL at +0/+4/+8/+C/+10/+18/+28).
// QEMU's igb maps this layout directly and aliases the 0x2800-style
// addresses (queues 0-3) onto the same state.
const RX_Q_BASE: usize = 0x0C000;
const RX_Q_STRIDE: usize = 0x40;

#[inline]
fn reg_rdbal(q: usize) -> usize {
    RX_Q_BASE + RX_Q_STRIDE * q
}
#[inline]
fn reg_rdbah(q: usize) -> usize {
    reg_rdbal(q) + 0x04
}
#[inline]
fn reg_rdlen(q: usize) -> usize {
    reg_rdbal(q) + 0x08
}
#[inline]
fn reg_srrctl(q: usize) -> usize {
    reg_rdbal(q) + 0x0C
}
#[inline]
fn reg_rdh(q: usize) -> usize {
    reg_rdbal(q) + 0x10
}
#[inline]
fn reg_rdt(q: usize) -> usize {
    reg_rdbal(q) + 0x18
}
#[inline]
fn reg_rxdctl(q: usize) -> usize {
    reg_rdbal(q) + 0x28
}

/// Number of RX queues driven with RSS steering. Slice 1 uses 2 —
/// enough to validate spread and per-queue interrupts; the register
/// layout and RETA programming scale to 8 (82576) without other
/// changes. Non-IP traffic (ARP) always lands on queue 0: RSS only
/// classifies IP flows.
pub const NUM_RX_QUEUES: usize = 2;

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
const BMCR_AUTOEN: u16 = 1 << 12; // Auto-Negotiation Enable
const BMCR_ANRESTART: u16 = 1 << 9; // Restart Auto-Negotiation

// Interrupt registers (legacy)
const REG_ICR: usize = 0x000C0;
const REG_IMC: usize = 0x000D8;

// Extended interrupt registers (MSI-X)
const REG_EICR: usize = 0x01580;
const REG_EIMS: usize = 0x01524;
const REG_EIMC: usize = 0x01528;
const REG_EIAC: usize = 0x0152C;
// IVAR0: interrupt allocation for RX/TX queues 0-3 (one byte each:
// [RX q0][TX q0][RX q1][TX q1], byte n = queue n RX, byte n+1 = queue
// n TX; bit 7 valid, bits 0-4 = MSI-X table entry / EICR bit)
const REG_IVAR0: usize = 0x01700;
// General Purpose Interrupt Enable: MSI-X per-vector mode must be set
// for per-queue MSI-X delivery (without it the device funnels every
// cause to MSI-X entry 0)
const REG_GPIE: usize = 0x01514;

// RSS / receive-classification registers
const REG_MRQC: usize = 0x05818; // Multiple Receive Queues Command
const REG_RETA: usize = 0x05C00; // Redirection Table: 128 bytes, low nibble = queue
const REG_RSSRK: usize = 0x05C80; // RSS Random Key: 40 bytes (Toeplitz)
const REG_RXCSUM: usize = 0x05000; // RX Checksum Control

// GPIE bits
const GPIE_MSIX_MODE: u32 = 1 << 4;

// RXCSUM bits
/// Packet Checksum Disable — required for RSS: the hash replaces the
/// (coalesced) packet-checksum field in the writeback descriptor.
const RXCSUM_PCSD: u32 = 0x2000;

// MRQC bits: enable RSS (multiple queues, value 2) + hash fields.
const MRQC_ENABLE_RSS_MQ: u32 = 0x2;
const MRQC_EN_TCPIPV4: u32 = 1 << 16;
const MRQC_EN_IPV4: u32 = 1 << 17;
const MRQC_EN_TCPIPV6EX: u32 = 1 << 18;
const MRQC_EN_IPV6EX: u32 = 1 << 19;
const MRQC_EN_IPV6: u32 = 1 << 20;
const MRQC_RSS_FIELD_IPV4_UDP: u32 = 1 << 22;
const MRQC_RSS_FIELD_IPV6_UDP: u32 = 1 << 23;

// SRRCTL descriptor type: advanced single-buffer. Real 82576 silicon
// uses the legacy descriptor format when DESCTYPE=0 (QEMU ignores the
// distinction for writeback — a TODO in its model — but writes the
// same advanced writeback either way); selecting advanced descriptors
// explicitly keeps the ring layout correct on both.
const SRRCTL_DESCTYPE_ADV_ONEBUF: u32 = 0x0200_0000;

// IVAR entry: bit 7 = allocation valid, bits 0-4 = MSI-X entry index.
const IVAR_VALID: u32 = 0x80;

/// The standard Microsoft Toeplitz RSS key. Any non-zero key works;
/// the zero default would collapse every hash to zero (Toeplitz is
/// linear in the key), pinning all traffic to RETA bucket 0.
const RSS_KEY: [u8; 40] = [
    0x6d, 0x5a, 0x56, 0xda, 0x25, 0x5b, 0x0e, 0xc2, 0x41, 0x67, 0x25, 0x3d, 0x43, 0xa3, 0x8f, 0xb0,
    0xd0, 0xca, 0x2b, 0xcb, 0xae, 0x7b, 0x30, 0xb4, 0x77, 0xcb, 0x2d, 0xa3, 0x80, 0x30, 0xf2, 0x0c,
    0x6a, 0x42, 0xb7, 0x3b, 0xbe, 0xac, 0x01, 0xfa,
];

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

/// RX descriptor — read format (what we write) and writeback format (what QEMU writes).
/// QEMU igb always uses the advanced writeback format in the second 8 bytes:
///   Read:      [addr(8)]       [hdr_addr(8)]
///   Writeback: [rss_hash(4) + filter_info(4)] [status_error(4) + length_vlan(4)]
/// Status/EOP are in byte 8 of writeback, length is in bytes 12-13.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RxDesc {
    pub addr: u64,    // Read: buffer phys addr; Writeback: RSS hash + filter
    pub wb_info: u64, // Read: header addr;      Writeback: status(4) + length(4)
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
    rx_rings: [DmaBuffer; NUM_RX_QUEUES],
    tx_ring: DmaBuffer,
    rx_bufs: [DmaBuffer; NUM_RX_QUEUES],
    tx_bufs: DmaBuffer,
    rx_tails: [u16; NUM_RX_QUEUES],
    tx_tail: u16,
    link_up: bool,
    /// Kernel MSI-X vector per RX queue (queue index = table entry
    /// index; 0 means the request failed and the queue is polled).
    msix_vectors: [u8; NUM_RX_QUEUES],
    /// Round-robin cursor for `recv_any` (software fairness across
    /// queues when polling, mirroring what per-queue IRQ delivery
    /// does in hardware).
    rr_cursor: usize,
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
            ])
            .ok();
            if i < 5 {
                process::debug_print(b":").ok();
            }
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
        regs.write32(
            REG_MDIC,
            MDIC_OP_WRITE
                | (PHY_ADDR << 21)
                | (PHY_BMCR << 16)
                | bmcr
                | BMCR_AUTOEN as u32
                | BMCR_ANRESTART as u32,
        );
        regs.poll32(REG_MDIC, MDIC_READY, MDIC_READY, 100_000).ok();

        // 5. Allocate DMA buffers. Per-queue RX rings (1 page) and
        // buffer pools (4 pages = 8 x 2048-byte buffers each); TX
        // stays single-queue for now.
        let rx_rings: [DmaBuffer; NUM_RX_QUEUES] = core::array::from_fn(|_q| {
            let vaddr = pci::alloc_bar_vaddr(1);
            DmaBuffer::allocate(vaddr, 1).unwrap_or_else(|_| {
                print::str(b"[NET] FAIL: RX ring alloc\n");
                process::exit(1);
            })
        });
        let rx_bufs: [DmaBuffer; NUM_RX_QUEUES] = core::array::from_fn(|_q| {
            let vaddr = pci::alloc_bar_vaddr(4);
            DmaBuffer::allocate(vaddr, 4).unwrap_or_else(|_| {
                print::str(b"[NET] FAIL: RX buf alloc\n");
                process::exit(1);
            })
        });
        let tx_ring_vaddr = pci::alloc_bar_vaddr(1);
        let tx_buf_vaddr = pci::alloc_bar_vaddr(4);
        let tx_ring = DmaBuffer::allocate(tx_ring_vaddr, 1).unwrap_or_else(|_| {
            print::str(b"[NET] FAIL: TX ring alloc\n");
            process::exit(1);
        });
        let tx_bufs = DmaBuffer::allocate(tx_buf_vaddr, 4).unwrap_or_else(|_| {
            print::str(b"[NET] FAIL: TX buf alloc\n");
            process::exit(1);
        });

        // 6. Initialize the RX descriptor rings, one per queue, on the
        // native 82576 queue layout.
        let mut rx_tails = [0u16; NUM_RX_QUEUES];
        for q in 0..NUM_RX_QUEUES {
            for i in 0..NUM_RX_DESC {
                let desc = RxDesc {
                    addr: rx_bufs[q].paddr() + (i as u64 * 2048),
                    wb_info: 0,
                };
                rx_rings[q].write_val(i * DESC_SIZE, desc);
            }

            regs.write32(reg_rdbal(q), rx_rings[q].paddr() as u32);
            regs.write32(reg_rdbah(q), (rx_rings[q].paddr() >> 32) as u32);
            regs.write32(reg_rdlen(q), (NUM_RX_DESC * DESC_SIZE) as u32);
            regs.write32(reg_rdh(q), 0);
            // 2048-byte buffers (BSIZEPKT=2, in 1KB units) + advanced
            // single-buffer descriptors.
            regs.write32(reg_srrctl(q), 2 | SRRCTL_DESCTYPE_ADV_ONEBUF);

            // Enable the RX queue
            let rxdctl = regs.read32(reg_rxdctl(q));
            regs.write32(reg_rxdctl(q), rxdctl | (1 << 25));

            // Make all descriptors available to hardware
            rx_tails[q] = (NUM_RX_DESC - 1) as u16;
            regs.write32(reg_rdt(q), rx_tails[q] as u32);
        }

        // Enable RSS receive-side steering:
        // (a) RXCSUM.PCSD — the RSS hash replaces the packet-checksum
        //     writeback field;
        // (b) a non-zero Toeplitz key (the zero default is degenerate);
        // (c) RETA spread across the queues (bucket i -> queue i % N);
        // (d) MRQC: RSS multi-queue mode + IPv4/IPv6 (TCP, UDP, and
        //     IP-only) hash fields. Non-IP frames (ARP) are not
        //     classified and always land on queue 0.
        regs.write32(REG_RXCSUM, RXCSUM_PCSD);
        for i in 0..10 {
            let mut word = 0u32;
            for b in 0..4 {
                word |= (RSS_KEY[i * 4 + b] as u32) << (8 * b);
            }
            regs.write32(REG_RSSRK + i * 4, word);
        }
        for r in 0..32 {
            let mut word = 0u32;
            for b in 0..4 {
                let bucket = r * 4 + b;
                word |= ((bucket % NUM_RX_QUEUES) as u32) << (8 * b);
            }
            regs.write32(REG_RETA + r * 4, word);
        }
        regs.write32(
            REG_MRQC,
            MRQC_ENABLE_RSS_MQ
                | MRQC_EN_TCPIPV4
                | MRQC_EN_IPV4
                | MRQC_EN_TCPIPV6EX
                | MRQC_EN_IPV6EX
                | MRQC_EN_IPV6
                | MRQC_RSS_FIELD_IPV4_UDP
                | MRQC_RSS_FIELD_IPV6_UDP,
        );

        // Enable receiver globally
        regs.write32(REG_RCTL, RCTL_EN | RCTL_BAM | RCTL_SECRC);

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
        regs.write32(
            REG_TCTL,
            TCTL_EN | TCTL_PSP | (0x10 << TCTL_CT_SHIFT) | (0x40 << TCTL_COLD_SHIFT),
        );

        // 8. Request one MSI-X table entry per RX queue and wire the
        // per-queue interrupt path.
        //
        // The allocation discipline (matching QEMU's model and 82576
        // silicon): the IVAR entry for RX queue q carries the MSI-X
        // *table entry index* q (not the kernel vector number), the
        // device raises EICR bit q, and EICR bit n delivers on MSI-X
        // entry n — which the kernel configured with the vector
        // `request_msix` returned. GPIE.MSIX_MODE must be set for
        // per-cause delivery at all; without it every cause funnels
        // to entry 0. EIAC auto-clears the EICR cause on delivery so
        // the next packet on the same queue raises a fresh interrupt.
        //
        // Note: the previous single-queue wiring wrote the kernel
        // vector number into IVAR (bits 0-4) and never set
        // GPIE.MSIX_MODE, so device interrupts were never delivered —
        // the driver ran entirely on its polling paths. Fixed here.
        regs.write32(REG_EIMC, 0xFFFF_FFFF);
        regs.write32(REG_EICR, 0xFFFF_FFFF); // clear any stale causes (W1C)
        let mut msix_vectors = [0u8; NUM_RX_QUEUES];
        let mut ivar0: u32 = 0;
        let mut entry_bits: u32 = 0;
        for q in 0..NUM_RX_QUEUES {
            let vector =
                libsynthos::pci::request_msix(pci_dev_idx, q as u16).unwrap_or_else(|_| {
                    print::str(b"[NET] WARN: MSI-X request failed for queue\n");
                    0
                });
            if vector != 0 {
                libsynthos::irq::register(vector).ok();
                msix_vectors[q] = vector;
                // IVAR0 byte 2q = RX queue q -> entry q, valid.
                ivar0 |= (IVAR_VALID | q as u32) << (8 * (2 * q));
                entry_bits |= 1 << q;
            }
        }
        if entry_bits != 0 {
            regs.write32(REG_IVAR0, ivar0);
            regs.write32(REG_GPIE, GPIE_MSIX_MODE);
            regs.write32(REG_EIAC, entry_bits); // auto-clear on delivery
            regs.write32(REG_EIMS, entry_bits);
            print::str(b"[NET] MSI-X: ");
            print::u64(entry_bits.count_ones() as u64);
            print::str(b" RX queue vectors\n");
        } else {
            print::str(b"[NET] WARN: no MSI-X vectors, polling only\n");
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

        print::str(b"[NET] NIC initialized (");
        print::u64(NUM_RX_QUEUES as u64);
        print::str(b" RX queues, RSS steering)\n");

        IgbNic {
            regs,
            mac,
            rx_rings,
            tx_ring,
            rx_bufs,
            tx_bufs,
            rx_tails,
            tx_tail: 0,
            link_up,
            msix_vectors,
            rr_cursor: 0,
        }
    }

    pub fn mac(&self) -> &[u8; 6] {
        &self.mac
    }

    pub fn link_up(&self) -> bool {
        self.link_up
    }

    /// Kernel MSI-X vector per RX queue (0 = not delivered).
    pub fn msix_vectors(&self) -> &[u8; NUM_RX_QUEUES] {
        &self.msix_vectors
    }

    pub fn enable_rx_irq(&self) {
        let mut bits = 0u32;
        for q in 0..NUM_RX_QUEUES {
            if self.msix_vectors[q] != 0 {
                bits |= 1 << q;
            }
        }
        if bits != 0 {
            self.regs.write32(REG_EIMS, bits);
        }
    }

    pub fn status(&self) -> u32 {
        self.regs.read32(REG_STATUS)
    }

    pub fn rdh(&self) -> u32 {
        self.regs.read32(reg_rdh(0))
    }

    pub fn tdh(&self) -> u32 {
        self.regs.read32(REG_TDH)
    }

    pub fn send(&mut self, data: &[u8]) -> Result<(), ()> {
        if data.len() > 1500 || data.is_empty() {
            return Err(());
        }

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
    pub fn send_with_checksum(&mut self, data: &[u8], css: u8, cso: u8) -> Result<(), ()> {
        if data.len() > 1500 || data.is_empty() {
            return Err(());
        }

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

    /// Receive from a specific queue, returning the frame length and
    /// the NIC-computed RSS hash. The hash is the Toeplitz value the
    /// NIC wrote into the descriptor writeback (upper 32 bits of the
    /// first writeback qword); it is zero for unclassified traffic
    /// (non-IP frames, which always land on queue 0).
    pub fn recv_from(&mut self, queue: usize, buf: &mut [u8]) -> Option<(usize, u32)> {
        if queue >= NUM_RX_QUEUES {
            return None;
        }
        let idx = ((self.rx_tails[queue] + 1) % NUM_RX_DESC as u16) as usize;

        let desc: RxDesc = self.rx_rings[queue].read_val(idx * DESC_SIZE);
        let status = (desc.wb_info & 0xFF) as u8;

        if status & RX_STATUS_DD == 0 {
            return None;
        }

        if status & RX_STATUS_EOP == 0 {
            let reset_desc = RxDesc {
                addr: self.rx_bufs[queue].paddr() + (idx as u64 * 2048),
                wb_info: 0,
            };
            self.rx_rings[queue].write_val(idx * DESC_SIZE, reset_desc);
            self.rx_tails[queue] = idx as u16;
            self.regs
                .write32(reg_rdt(queue), self.rx_tails[queue] as u32);
            return None;
        }

        let len = ((desc.wb_info >> 32) & 0xFFFF) as usize;
        let copy_len = len.min(buf.len());
        let hash = (desc.addr >> 32) as u32;

        self.rx_bufs[queue].read_bytes(idx * 2048, &mut buf[..copy_len]);

        // Reset descriptor for reuse — restore buffer address
        let reset_desc = RxDesc {
            addr: self.rx_bufs[queue].paddr() + (idx as u64 * 2048),
            wb_info: 0,
        };
        self.rx_rings[queue].write_val(idx * DESC_SIZE, reset_desc);
        self.rx_tails[queue] = idx as u16;
        self.regs
            .write32(reg_rdt(queue), self.rx_tails[queue] as u32);

        Some((copy_len, hash))
    }

    /// Receive from any queue (round-robin): returns
    /// (length, rss hash, queue index).
    pub fn recv_any(&mut self, buf: &mut [u8]) -> Option<(usize, u32, usize)> {
        for _ in 0..NUM_RX_QUEUES {
            let q = self.rr_cursor;
            self.rr_cursor = (self.rr_cursor + 1) % NUM_RX_QUEUES;
            if let Some((len, hash)) = self.recv_from(q, buf) {
                return Some((len, hash, q));
            }
        }
        None
    }

    /// Backwards-compatible single-frame receive (queue-agnostic):
    /// legacy callers that only want a frame.
    pub fn recv(&mut self, buf: &mut [u8]) -> Option<usize> {
        self.recv_any(buf).map(|(len, _, _)| len)
    }
}
