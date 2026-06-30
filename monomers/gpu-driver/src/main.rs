//! Virtio-GPU driver monomer — 2D mode
//!
//! Discovers a virtio-gpu PCI device, initializes the controlq virtqueue,
//! queries display info, creates a 2D resource, and serves GPU operations
//! over IPC as "gpu0".

#![no_std]
#![no_main]

use libsynthos::{process, ipc, services, pci, print, irq};
use libsynthos::virtio::{VirtioDevice, SplitQueue, VRING_DESC_F_WRITE,
    STATUS_ACKNOWLEDGE, STATUS_DRIVER, STATUS_FEATURES_OK, STATUS_DRIVER_OK};
use libsynthos::wait_events::{EventSource, WaitMode};
use libsynthos::dma::DmaBuffer;
use libsynthos::untyped::Pod;
use libsynthos::types::ProcessId;

const VIRTIO_VENDOR: u16 = 0x1AF4;
const VIRTIO_GPU_DEVICE: u16 = 0x1050;

const CONTROLQ_SIZE: u16 = 32;

// Virtio-GPU command types
const VIRTIO_GPU_CMD_GET_DISPLAY_INFO: u32 = 0x0100;
const VIRTIO_GPU_CMD_RESOURCE_CREATE_2D: u32 = 0x0101;
#[allow(dead_code)]
const VIRTIO_GPU_CMD_RESOURCE_UNREF: u32 = 0x0102;
#[allow(dead_code)]
const VIRTIO_GPU_CMD_SET_SCANOUT: u32 = 0x0103;
const VIRTIO_GPU_CMD_RESOURCE_FLUSH: u32 = 0x0104;
const VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D: u32 = 0x0105;
#[allow(dead_code)]
const VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING: u32 = 0x0106;

const VIRTIO_GPU_RESP_OK_NODATA: u32 = 0x1100;
const VIRTIO_GPU_RESP_OK_DISPLAY_INFO: u32 = 0x1101;

const VIRTIO_GPU_FORMAT_B8G8R8X8_UNORM: u32 = 2;

// IPC commands
const GPU_CMD_GET_DISPLAY_INFO: u8 = 1;
const GPU_CMD_CREATE_RESOURCE: u8 = 2;
const GPU_CMD_FLUSH: u8 = 3;
const GPU_CMD_TRANSFER: u8 = 4;

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuCtrlHdr {
    type_: u32,
    flags: u32,
    fence_id: u64,
    ctx_id: u32,
    _padding: u32,
}
unsafe impl Pod for VirtioGpuCtrlHdr {}

impl VirtioGpuCtrlHdr {
    const fn new(type_: u32) -> Self {
        VirtioGpuCtrlHdr { type_, flags: 0, fence_id: 0, ctx_id: 0, _padding: 0 }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuRect { x: u32, y: u32, width: u32, height: u32 }
unsafe impl Pod for VirtioGpuRect {}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuDisplayOne { r: VirtioGpuRect, enabled: u32, flags: u32 }
unsafe impl Pod for VirtioGpuDisplayOne {}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuRespDisplayInfo { hdr: VirtioGpuCtrlHdr, pmodes: [VirtioGpuDisplayOne; 16] }
unsafe impl Pod for VirtioGpuRespDisplayInfo {}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuResourceCreate2d {
    hdr: VirtioGpuCtrlHdr, resource_id: u32, format: u32, width: u32, height: u32,
}
unsafe impl Pod for VirtioGpuResourceCreate2d {}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuTransferToHost2d {
    hdr: VirtioGpuCtrlHdr, r: VirtioGpuRect, offset: u64, resource_id: u32, _padding: u32,
}
unsafe impl Pod for VirtioGpuTransferToHost2d {}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuResourceFlush {
    hdr: VirtioGpuCtrlHdr, r: VirtioGpuRect, resource_id: u32, _padding: u32,
}
unsafe impl Pod for VirtioGpuResourceFlush {}

static mut DISPLAY_WIDTH: u32 = 0;
static mut DISPLAY_HEIGHT: u32 = 0;
static mut NEXT_RESOURCE_ID: u32 = 1;

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    print::str(b"[GPU] Starting virtio-gpu driver\n");

    let dev_idx = match pci::find_by_id(VIRTIO_VENDOR, VIRTIO_GPU_DEVICE) {
        Some(idx) => {
            print::str(b"[GPU] Found virtio-gpu at PCI index ");
            print::u64(idx as u64);
            print::str(b"\n");
            idx
        }
        None => {
            print::str(b"[GPU] No virtio-gpu device found\n");
            process::exit(1);
        }
    };

    let dev = VirtioDevice::open(dev_idx).unwrap_or_else(|_| {
        print::str(b"[GPU] Failed to open virtio device\n");
        process::exit(1);
    });

    dev.reset();
    dev.set_status(STATUS_ACKNOWLEDGE);
    dev.set_status(STATUS_ACKNOWLEDGE | STATUS_DRIVER);
    dev.negotiate_features(0);
    dev.set_status(STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK);

    if dev.status() & STATUS_FEATURES_OK == 0 {
        print::str(b"[GPU] Feature negotiation failed\n");
        process::exit(1);
    }

    let mut controlq = SplitQueue::new(CONTROLQ_SIZE).unwrap_or_else(|_| {
        print::str(b"[GPU] Failed to allocate controlq\n");
        process::exit(1);
    });

    let msix = pci::request_msix(dev_idx, 0).unwrap_or(0);
    if msix != 0 {
        irq::register(msix).ok();
    }

    dev.setup_queue(0, &controlq, msix as u16);
    dev.set_status(STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK);
    print::str(b"[GPU] Device initialized\n");

    let cmd_buf = DmaBuffer::allocate(pci::alloc_bar_vaddr(1), 1).unwrap_or_else(|_| {
        print::str(b"[GPU] Failed to allocate cmd buffer\n");
        process::exit(1);
    });
    let resp_buf = DmaBuffer::allocate(pci::alloc_bar_vaddr(1), 1).unwrap_or_else(|_| {
        print::str(b"[GPU] Failed to allocate resp buffer\n");
        process::exit(1);
    });

    get_display_info(&dev, &mut controlq, &cmd_buf, &resp_buf);

    let (w, h) = unsafe { (DISPLAY_WIDTH, DISPLAY_HEIGHT) };
    if w > 0 && h > 0 {
        print::str(b"[GPU] Display: ");
        print::u64(w as u64);
        print::str(b"x");
        print::u64(h as u64);
        print::str(b"\n");
    } else {
        print::str(b"[GPU] No display attached\n");
    }

    services::register(b"gpu0").unwrap_or_else(|_| {
        print::str(b"[GPU] Failed to register gpu0\n");
        process::exit(1);
    });
    print::str(b"[GPU] Registered as gpu0\n");

    let sources = if msix != 0 {
        [EventSource::irq(msix, 0), EventSource::ipc(1)]
    } else {
        [EventSource::ipc(0), EventSource::ipc(1)]
    };
    let source_count = if msix != 0 { 2 } else { 1 };

    loop {
        let event = match libsynthos::wait_events::wait(
            &sources[..source_count], WaitMode::Deterministic
        ) {
            Ok(e) => e,
            Err(_) => { process::yield_now(); continue; }
        };

        if event.is_irq() {
            irq::ack(msix).ok();
            continue;
        }

        if event.is_ipc() {
            handle_ipc(&dev, &mut controlq, &cmd_buf, &resp_buf);
        }
    }
}

fn send_cmd(
    dev: &VirtioDevice,
    controlq: &mut SplitQueue,
    cmd_buf: &DmaBuffer,
    resp_buf: &DmaBuffer,
    cmd_size: usize,
    resp_size: usize,
) {
    resp_buf.zero();
    controlq.add_buf(cmd_buf.paddr(), cmd_size as u32, 0);
    controlq.add_buf(resp_buf.paddr(), resp_size as u32, VRING_DESC_F_WRITE);
    dev.notify_queue(0);
    for _ in 0..1_000_000u32 {
        if controlq.poll_used().is_some() { break; }
        core::hint::spin_loop();
    }
}

fn get_display_info(
    dev: &VirtioDevice,
    controlq: &mut SplitQueue,
    cmd_buf: &DmaBuffer,
    resp_buf: &DmaBuffer,
) {
    let hdr = VirtioGpuCtrlHdr::new(VIRTIO_GPU_CMD_GET_DISPLAY_INFO);
    cmd_buf.write_val(0, hdr);
    send_cmd(dev, controlq, cmd_buf, resp_buf, 24, core::mem::size_of::<VirtioGpuRespDisplayInfo>());
    let resp: VirtioGpuRespDisplayInfo = resp_buf.read_val(0);
    if resp.hdr.type_ == VIRTIO_GPU_RESP_OK_DISPLAY_INFO && resp.pmodes[0].enabled != 0 {
        unsafe {
            DISPLAY_WIDTH = resp.pmodes[0].r.width;
            DISPLAY_HEIGHT = resp.pmodes[0].r.height;
        }
    }
}

fn handle_ipc(
    dev: &VirtioDevice,
    controlq: &mut SplitQueue,
    cmd_buf: &DmaBuffer,
    resp_buf: &DmaBuffer,
) {
    let msg = match ipc::receive() {
        Ok(m) => m,
        Err(_) => return,
    };

    let caller = ProcessId::new(msg.from);

    match msg.data[0] {
        GPU_CMD_GET_DISPLAY_INFO => {
            let (w, h) = unsafe { (DISPLAY_WIDTH, DISPLAY_HEIGHT) };
            let mut reply = [0u8; 9];
            reply[0] = 0;
            reply[1..5].copy_from_slice(&w.to_le_bytes());
            reply[5..9].copy_from_slice(&h.to_le_bytes());
            ipc::reply(caller, &reply).ok();
        }
        GPU_CMD_CREATE_RESOURCE => {
            let w = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
            let h = u32::from_le_bytes([msg.data[5], msg.data[6], msg.data[7], msg.data[8]]);
            let rid = unsafe { let id = NEXT_RESOURCE_ID; NEXT_RESOURCE_ID += 1; id };
            let create = VirtioGpuResourceCreate2d {
                hdr: VirtioGpuCtrlHdr::new(VIRTIO_GPU_CMD_RESOURCE_CREATE_2D),
                resource_id: rid, format: VIRTIO_GPU_FORMAT_B8G8R8X8_UNORM, width: w, height: h,
            };
            cmd_buf.write_val(0, create);
            send_cmd(dev, controlq, cmd_buf, resp_buf,
                core::mem::size_of::<VirtioGpuResourceCreate2d>(), 24);
            let resp_hdr: VirtioGpuCtrlHdr = resp_buf.read_val(0);
            if resp_hdr.type_ != VIRTIO_GPU_RESP_OK_NODATA {
                ipc::reply(caller, &[1]).ok();
            } else {
                let mut reply = [0u8; 5];
                reply[0] = 0;
                reply[1..5].copy_from_slice(&rid.to_le_bytes());
                ipc::reply(caller, &reply).ok();
            }
        }
        GPU_CMD_FLUSH => {
            let rid = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
            let w = u32::from_le_bytes([msg.data[5], msg.data[6], msg.data[7], msg.data[8]]);
            let h = u32::from_le_bytes([msg.data[9], msg.data[10], msg.data[11], msg.data[12]]);
            let flush = VirtioGpuResourceFlush {
                hdr: VirtioGpuCtrlHdr::new(VIRTIO_GPU_CMD_RESOURCE_FLUSH),
                r: VirtioGpuRect { x: 0, y: 0, width: w, height: h },
                resource_id: rid, _padding: 0,
            };
            cmd_buf.write_val(0, flush);
            send_cmd(dev, controlq, cmd_buf, resp_buf,
                core::mem::size_of::<VirtioGpuResourceFlush>(), 24);
            ipc::reply(caller, &[0]).ok();
        }
        GPU_CMD_TRANSFER => {
            let rid = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
            let w = u32::from_le_bytes([msg.data[5], msg.data[6], msg.data[7], msg.data[8]]);
            let h = u32::from_le_bytes([msg.data[9], msg.data[10], msg.data[11], msg.data[12]]);
            let transfer = VirtioGpuTransferToHost2d {
                hdr: VirtioGpuCtrlHdr::new(VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D),
                r: VirtioGpuRect { x: 0, y: 0, width: w, height: h },
                offset: 0, resource_id: rid, _padding: 0,
            };
            cmd_buf.write_val(0, transfer);
            send_cmd(dev, controlq, cmd_buf, resp_buf,
                core::mem::size_of::<VirtioGpuTransferToHost2d>(), 24);
            ipc::reply(caller, &[0]).ok();
        }
        _ => {
            ipc::reply(caller, &[0xFF]).ok();
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"[GPU] PANIC\n");
    process::exit(99);
}
