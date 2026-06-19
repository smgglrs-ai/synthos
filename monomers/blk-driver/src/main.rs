//! Block device driver monomer
//!
//! Discovers a block storage device via PCI, initializes the appropriate
//! hardware backend (currently NVMe), and serves block I/O over IPC as "blk0".

#![no_std]
#![no_main]

mod nvme;

use libsynthos::{process, ipc, memory, services, pci, print};

const BAR0_VADDR: u64 = 0x50_0000;

// NVMe PCI class
const NVME_CLASS: u8 = 0x01;
const NVME_SUBCLASS: u8 = 0x08;

// IPC command codes
const BLK_CMD_READ: u8 = 1;
const BLK_CMD_WRITE: u8 = 2;
const BLK_CMD_CAPACITY: u8 = 3;
const BLK_CMD_WRITE_ZEROES: u8 = 4;
const BLK_CMD_TRIM: u8 = 5;
const BLK_CMD_DMA_READ: u8 = 6;
const BLK_CMD_DMA_WRITE: u8 = 7;
const BLK_CMD_GET_BUF: u8 = 8;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[BLK] Starting block driver\n");

    // Probe for supported block devices
    let (dev_idx, regs) = if let Some(idx) = pci::find_by_class(NVME_CLASS, NVME_SUBCLASS) {
        print::str(b"[BLK] Found NVMe at PCI index ");
        print::u64(idx as u64);
        print::str(b"\n");
        let regs = pci::map_bar(idx, 0, BAR0_VADDR, 4).unwrap_or_else(|_| {
            print::str(b"[BLK] FAIL: BAR0 map\n");
            process::exit(1);
        });
        (idx, regs)
    } else {
        print::str(b"[BLK] No supported block device found\n");
        process::exit(1);
    };

    let mut ctrl = nvme::NvmeController::init(regs, dev_idx);

    services::register(b"blk0").unwrap_or_else(|_| {
        print::str(b"[BLK] FAIL: register service\n");
        process::exit(1);
    });

    print::str(b"[BLK] Registered as 'blk0', entering service loop\n");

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
                            let d = ctrl.data_ptr::<u8>();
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
                    core::ptr::write_bytes(ctrl.data_mut_ptr::<u8>(), fill_byte, ctrl.block_size as usize);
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
                match memory::grant(caller_pid, ctrl.data_cap_idx() as u64) {
                    Ok(granted_cap) => {
                        let phys_lo = (ctrl.data_paddr() & 0xFFFFFFFF) as u32;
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
    print::str(b"[BLK] PANIC!\n");
    loop { core::hint::spin_loop(); }
}
