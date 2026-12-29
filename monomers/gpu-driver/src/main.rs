//! Virtio-GPU driver monomer — 2D + 3D (virgl) mode
//!
//! Discovers a virtio-gpu PCI device, initializes the controlq virtqueue,
//! negotiates VIRGL if available, queries display info and capsets, creates
//! a 2D scanout resource, and serves GPU operations over IPC as "gpu0".

#![no_std]
#![no_main]

use libsynthos::dma::DmaBuffer;
use libsynthos::types::ProcessId;
use libsynthos::untyped::Pod;
use libsynthos::virtio::{
    SplitQueue, VirtioDevice, STATUS_ACKNOWLEDGE, STATUS_DRIVER, STATUS_DRIVER_OK,
    STATUS_FEATURES_OK,
};
use libsynthos::wait_events::{EventSource, WaitMode};
use libsynthos::{capabilities, ipc, irq, pci, print, process, services};

const VIRTIO_VENDOR: u16 = 0x1AF4;
const VIRTIO_GPU_DEVICE: u16 = 0x1050;

const CONTROLQ_SIZE: u16 = 32;

// Virtio-GPU feature bits
const VIRTIO_GPU_F_VIRGL: u32 = 1; // bit 0

// Virtio-GPU 2D command types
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

// Virtio-GPU capset query commands
const VIRTIO_GPU_CMD_GET_CAPSET_INFO: u32 = 0x0108;
#[allow(dead_code)]
const VIRTIO_GPU_CMD_GET_CAPSET: u32 = 0x0109;

// Virtio-GPU 3D command types
const VIRTIO_GPU_CMD_CTX_CREATE: u32 = 0x0200;
const VIRTIO_GPU_CMD_CTX_DESTROY: u32 = 0x0201;
const VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE: u32 = 0x0202;
const VIRTIO_GPU_CMD_CTX_DETACH_RESOURCE: u32 = 0x0203;
const VIRTIO_GPU_CMD_RESOURCE_CREATE_3D: u32 = 0x0204;
const VIRTIO_GPU_CMD_TRANSFER_TO_HOST_3D: u32 = 0x0205;
const VIRTIO_GPU_CMD_TRANSFER_FROM_HOST_3D: u32 = 0x0206;
const VIRTIO_GPU_CMD_SUBMIT_3D: u32 = 0x0207;

// Response types
const VIRTIO_GPU_RESP_OK_NODATA: u32 = 0x1100;
const VIRTIO_GPU_RESP_OK_DISPLAY_INFO: u32 = 0x1101;
const VIRTIO_GPU_RESP_OK_CAPSET_INFO: u32 = 0x1104;
#[allow(dead_code)]
const VIRTIO_GPU_RESP_OK_CAPSET: u32 = 0x1105;

// Pixel formats (gallium pipe_format values used by virtio-gpu)
const VIRTIO_GPU_FORMAT_B8G8R8A8_UNORM: u32 = 1;
const VIRTIO_GPU_FORMAT_B8G8R8X8_UNORM: u32 = 2;
#[allow(dead_code)]
const VIRTIO_GPU_FORMAT_R8G8B8A8_UNORM: u32 = 67;
#[allow(dead_code)]
const VIRTIO_GPU_FORMAT_R8G8B8X8_UNORM: u32 = 68;
#[allow(dead_code)]
const VIRTIO_GPU_FORMAT_R10G10B10A2_UNORM: u32 = 71;
#[allow(dead_code)]
const VIRTIO_GPU_FORMAT_R16G16B16A16_FLOAT: u32 = 97;

// Capset types
#[allow(dead_code)]
const VIRTIO_GPU_CAPSET_VIRGL: u32 = 1;
#[allow(dead_code)]
const VIRTIO_GPU_CAPSET_VIRGL2: u32 = 2;

// IPC commands — 2D (existing)
const GPU_CMD_GET_DISPLAY_INFO: u8 = 1;
const GPU_CMD_CREATE_RESOURCE: u8 = 2;
const GPU_CMD_FLUSH: u8 = 3;
const GPU_CMD_TRANSFER: u8 = 4;
const GPU_CMD_MAP_FRAMEBUFFER: u8 = 5;
const GPU_CMD_QUERY_3D: u8 = 6;

// IPC commands — capset
const GPU_CMD_GET_CAPSET_INFO: u8 = 10;
const GPU_CMD_GET_CAPSET: u8 = 11;

// IPC commands — 3D context
const GPU_CMD_CTX_CREATE: u8 = 20;
const GPU_CMD_CTX_DESTROY: u8 = 21;
const GPU_CMD_CTX_ATTACH_RESOURCE: u8 = 22;
const GPU_CMD_CTX_DETACH_RESOURCE: u8 = 23;

// IPC commands — 3D resources/submit/transfer
const GPU_CMD_CREATE_RESOURCE_3D: u8 = 30;
const GPU_CMD_SUBMIT_3D: u8 = 31;
const GPU_CMD_TRANSFER_TO_HOST_3D: u8 = 32;
const GPU_CMD_TRANSFER_FROM_HOST_3D: u8 = 33;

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
        VirtioGpuCtrlHdr {
            type_,
            flags: 0,
            fence_id: 0,
            ctx_id: 0,
            _padding: 0,
        }
    }
    const fn with_ctx(type_: u32, ctx_id: u32) -> Self {
        VirtioGpuCtrlHdr {
            type_,
            flags: 0,
            fence_id: 0,
            ctx_id,
            _padding: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuRect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}
unsafe impl Pod for VirtioGpuRect {}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuDisplayOne {
    r: VirtioGpuRect,
    enabled: u32,
    flags: u32,
}
unsafe impl Pod for VirtioGpuDisplayOne {}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuRespDisplayInfo {
    hdr: VirtioGpuCtrlHdr,
    pmodes: [VirtioGpuDisplayOne; 16],
}
unsafe impl Pod for VirtioGpuRespDisplayInfo {}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuResourceCreate2d {
    hdr: VirtioGpuCtrlHdr,
    resource_id: u32,
    format: u32,
    width: u32,
    height: u32,
}
unsafe impl Pod for VirtioGpuResourceCreate2d {}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuTransferToHost2d {
    hdr: VirtioGpuCtrlHdr,
    r: VirtioGpuRect,
    offset: u64,
    resource_id: u32,
    _padding: u32,
}
unsafe impl Pod for VirtioGpuTransferToHost2d {}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuSetScanout {
    hdr: VirtioGpuCtrlHdr,
    r: VirtioGpuRect,
    scanout_id: u32,
    resource_id: u32,
}
unsafe impl Pod for VirtioGpuSetScanout {}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuMemEntry {
    addr: u64,
    length: u32,
    _padding: u32,
}
unsafe impl Pod for VirtioGpuMemEntry {}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuResourceAttachBacking {
    hdr: VirtioGpuCtrlHdr,
    resource_id: u32,
    nr_entries: u32,
}
unsafe impl Pod for VirtioGpuResourceAttachBacking {}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuResourceFlush {
    hdr: VirtioGpuCtrlHdr,
    r: VirtioGpuRect,
    resource_id: u32,
    _padding: u32,
}
unsafe impl Pod for VirtioGpuResourceFlush {}

// --- Capset query structs ---

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuGetCapsetInfo {
    hdr: VirtioGpuCtrlHdr,
    capset_index: u32,
    _padding: u32,
}
unsafe impl Pod for VirtioGpuGetCapsetInfo {}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuRespCapsetInfo {
    hdr: VirtioGpuCtrlHdr,
    capset_id: u32,
    capset_max_version: u32,
    capset_max_size: u32,
    _padding: u32,
}
unsafe impl Pod for VirtioGpuRespCapsetInfo {}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuGetCapset {
    hdr: VirtioGpuCtrlHdr,
    capset_id: u32,
    capset_version: u32,
}
unsafe impl Pod for VirtioGpuGetCapset {}

// --- 3D context structs ---

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuCtxCreate {
    hdr: VirtioGpuCtrlHdr,
    nlen: u32,
    context_init: u32,
    debug_name: [u8; 64],
}
unsafe impl Pod for VirtioGpuCtxCreate {}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuCtxResource {
    hdr: VirtioGpuCtrlHdr,
    resource_id: u32,
    _padding: u32,
}
unsafe impl Pod for VirtioGpuCtxResource {}

// --- 3D resource structs ---

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuResourceCreate3d {
    hdr: VirtioGpuCtrlHdr,
    resource_id: u32,
    target: u32,
    format: u32,
    bind: u32,
    width: u32,
    height: u32,
    depth: u32,
    array_size: u32,
    last_level: u32,
    nr_samples: u32,
    flags: u32,
    _padding: u32,
}
unsafe impl Pod for VirtioGpuResourceCreate3d {}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuBox {
    x: u32,
    y: u32,
    z: u32,
    w: u32,
    h: u32,
    d: u32,
}
unsafe impl Pod for VirtioGpuBox {}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuTransfer3d {
    hdr: VirtioGpuCtrlHdr,
    box_: VirtioGpuBox,
    offset: u64,
    resource_id: u32,
    level: u32,
    stride: u32,
    layer_stride: u32,
}
unsafe impl Pod for VirtioGpuTransfer3d {}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioGpuCmdSubmit {
    hdr: VirtioGpuCtrlHdr,
    size: u32,
    _padding: u32,
}
unsafe impl Pod for VirtioGpuCmdSubmit {}

static mut DISPLAY_WIDTH: u32 = 0;
static mut DISPLAY_HEIGHT: u32 = 0;
static mut NEXT_RESOURCE_ID: u32 = 1;
static mut FB_CAP_IDX: usize = 0;
static mut FB_PADDR: u64 = 0;
static mut FB_PAGES: u64 = 0;
static mut FB_RESOURCE_ID: u32 = 0;

// --- 3D state ---

static mut VIRGL_ENABLED: bool = false;

const MAX_CAPSETS: usize = 4;
const MAX_CAPSET_DATA: usize = 1024;

static mut CAPSET_COUNT: usize = 0;
static mut CAPSET_IDS: [u32; MAX_CAPSETS] = [0; MAX_CAPSETS];
static mut CAPSET_MAX_VERSIONS: [u32; MAX_CAPSETS] = [0; MAX_CAPSETS];
static mut CAPSET_MAX_SIZES: [u32; MAX_CAPSETS] = [0; MAX_CAPSETS];
static mut CAPSET_DATA: [[u8; MAX_CAPSET_DATA]; MAX_CAPSETS] = [[0; MAX_CAPSET_DATA]; MAX_CAPSETS];
static mut CAPSET_DATA_SIZES: [usize; MAX_CAPSETS] = [0; MAX_CAPSETS];

const MAX_CONTEXTS: usize = 8;

#[derive(Clone, Copy)]
struct GpuContext {
    in_use: bool,
    ctx_id: u32,
    owner_pid: u64,
}

impl GpuContext {
    const fn empty() -> Self {
        GpuContext {
            in_use: false,
            ctx_id: 0,
            owner_pid: 0,
        }
    }
}

static mut CONTEXTS: [GpuContext; MAX_CONTEXTS] = [GpuContext::empty(); MAX_CONTEXTS];
static mut NEXT_CTX_ID: u32 = 1;

const MAX_RESOURCES: usize = 32;

#[derive(Clone, Copy)]
struct GpuResource {
    in_use: bool,
    resource_id: u32,
    owner_pid: u64,
    is_3d: bool,
    format: u32,
}

impl GpuResource {
    const fn empty() -> Self {
        GpuResource {
            in_use: false,
            resource_id: 0,
            owner_pid: 0,
            is_3d: false,
            format: 0,
        }
    }
}

static mut RESOURCES: [GpuResource; MAX_RESOURCES] = [GpuResource::empty(); MAX_RESOURCES];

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
    let accepted = dev.negotiate_features(VIRTIO_GPU_F_VIRGL);
    unsafe {
        VIRGL_ENABLED = (accepted & VIRTIO_GPU_F_VIRGL) != 0;
    }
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

    dev.setup_queue(0, &controlq, 0);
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

    if unsafe { VIRGL_ENABLED } {
        print::str(b"[GPU] VIRGL supported, querying capsets\n");
        query_capsets(&dev, &mut controlq, &cmd_buf, &resp_buf);
    } else {
        print::str(b"[GPU] VIRGL not available, 2D only\n");
    }

    get_display_info(&dev, &mut controlq, &cmd_buf, &resp_buf);

    // The guest drives the resolution via SET_SCANOUT — the host window
    // resizes to match. GET_DISPLAY_INFO only tells us if a display is
    // connected. Default to 1920x1080; future: read from boot config.
    unsafe {
        DISPLAY_WIDTH = 1920;
        DISPLAY_HEIGHT = 1080;
    }
    print::str(b"[GPU] Display: 1920x1080\n");

    // Set up scanout: create resource, attach backing, set scanout
    let (dw, dh) = unsafe { (DISPLAY_WIDTH, DISPLAY_HEIGHT) };
    if dw > 0 && dh > 0 {
        let rid = unsafe {
            let id = NEXT_RESOURCE_ID;
            NEXT_RESOURCE_ID += 1;
            id
        };

        // 1. CREATE_RESOURCE_2D
        let create = VirtioGpuResourceCreate2d {
            hdr: VirtioGpuCtrlHdr::new(VIRTIO_GPU_CMD_RESOURCE_CREATE_2D),
            resource_id: rid,
            format: VIRTIO_GPU_FORMAT_B8G8R8X8_UNORM,
            width: dw,
            height: dh,
        };
        cmd_buf.write_val(0, create);
        send_cmd(
            &dev,
            &mut controlq,
            &cmd_buf,
            &resp_buf,
            core::mem::size_of::<VirtioGpuResourceCreate2d>(),
            24,
        );
        let r: VirtioGpuCtrlHdr = resp_buf.read_val(0);
        if r.type_ == VIRTIO_GPU_RESP_OK_NODATA {
            print::str(b"[GPU] Resource created (id=");
            print::u64(rid as u64);
            print::str(b")\n");
        }

        // 2. ATTACH_BACKING — allocate framebuffer DMA pages
        let fb_size = dw as u64 * dh as u64 * 4;
        let fb_pages = ((fb_size + 4095) / 4096) as u64;
        let fb_vaddr: u64 = 0x240_0000;
        let fb_buf = DmaBuffer::allocate(fb_vaddr, fb_pages).unwrap_or_else(|_| {
            print::str(b"[GPU] FAIL: fb alloc\n");
            process::exit(1);
        });
        fb_buf.zero();

        unsafe {
            FB_CAP_IDX = fb_buf.cap_idx();
            FB_PADDR = fb_buf.paddr();
            FB_PAGES = fb_pages;
            FB_RESOURCE_ID = rid;
        }

        // Write attach_backing header + mem entry into cmd buffer
        let attach = VirtioGpuResourceAttachBacking {
            hdr: VirtioGpuCtrlHdr::new(VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING),
            resource_id: rid,
            nr_entries: 1,
        };
        cmd_buf.write_val(0, attach);
        let entry = VirtioGpuMemEntry {
            addr: fb_buf.paddr(),
            length: fb_size as u32,
            _padding: 0,
        };
        cmd_buf.write_val(
            core::mem::size_of::<VirtioGpuResourceAttachBacking>(),
            entry,
        );
        send_cmd(
            &dev,
            &mut controlq,
            &cmd_buf,
            &resp_buf,
            core::mem::size_of::<VirtioGpuResourceAttachBacking>()
                + core::mem::size_of::<VirtioGpuMemEntry>(),
            24,
        );
        let r2: VirtioGpuCtrlHdr = resp_buf.read_val(0);
        if r2.type_ == VIRTIO_GPU_RESP_OK_NODATA {
            print::str(b"[GPU] Backing attached\n");
        }

        // 3. SET_SCANOUT
        let scanout = VirtioGpuSetScanout {
            hdr: VirtioGpuCtrlHdr::new(VIRTIO_GPU_CMD_SET_SCANOUT),
            r: VirtioGpuRect {
                x: 0,
                y: 0,
                width: dw,
                height: dh,
            },
            scanout_id: 0,
            resource_id: rid,
        };
        cmd_buf.write_val(0, scanout);
        send_cmd(
            &dev,
            &mut controlq,
            &cmd_buf,
            &resp_buf,
            core::mem::size_of::<VirtioGpuSetScanout>(),
            24,
        );
        let r3: VirtioGpuCtrlHdr = resp_buf.read_val(0);
        if r3.type_ == VIRTIO_GPU_RESP_OK_NODATA {
            print::str(b"[GPU] Scanout set\n");
        }

        // 4. Initial TRANSFER + FLUSH (black screen)
        let transfer = VirtioGpuTransferToHost2d {
            hdr: VirtioGpuCtrlHdr::new(VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D),
            r: VirtioGpuRect {
                x: 0,
                y: 0,
                width: dw,
                height: dh,
            },
            offset: 0,
            resource_id: rid,
            _padding: 0,
        };
        cmd_buf.write_val(0, transfer);
        send_cmd(
            &dev,
            &mut controlq,
            &cmd_buf,
            &resp_buf,
            core::mem::size_of::<VirtioGpuTransferToHost2d>(),
            24,
        );

        let flush = VirtioGpuResourceFlush {
            hdr: VirtioGpuCtrlHdr::new(VIRTIO_GPU_CMD_RESOURCE_FLUSH),
            r: VirtioGpuRect {
                x: 0,
                y: 0,
                width: dw,
                height: dh,
            },
            resource_id: rid,
            _padding: 0,
        };
        cmd_buf.write_val(0, flush);
        send_cmd(
            &dev,
            &mut controlq,
            &cmd_buf,
            &resp_buf,
            core::mem::size_of::<VirtioGpuResourceFlush>(),
            24,
        );

        print::str(b"[GPU] Scanout active\n");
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
            &sources[..source_count],
            WaitMode::Deterministic,
        ) {
            Ok(e) => e,
            Err(_) => {
                process::yield_now();
                continue;
            }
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
    controlq.add_buf_chain(
        cmd_buf.paddr(),
        cmd_size as u32,
        resp_buf.paddr(),
        resp_size as u32,
    );
    dev.notify_queue(0);
    for _ in 0..1_000_000u32 {
        if controlq.poll_used().is_some() {
            break;
        }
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
    send_cmd(
        dev,
        controlq,
        cmd_buf,
        resp_buf,
        24,
        core::mem::size_of::<VirtioGpuRespDisplayInfo>(),
    );
    let resp: VirtioGpuRespDisplayInfo = resp_buf.read_val(0);
    if resp.hdr.type_ == VIRTIO_GPU_RESP_OK_DISPLAY_INFO && resp.pmodes[0].enabled != 0 {
        unsafe {
            DISPLAY_WIDTH = resp.pmodes[0].r.width;
            DISPLAY_HEIGHT = resp.pmodes[0].r.height;
        }
    }
}

fn query_capsets(
    dev: &VirtioDevice,
    controlq: &mut SplitQueue,
    cmd_buf: &DmaBuffer,
    resp_buf: &DmaBuffer,
) {
    for index in 0..MAX_CAPSETS as u32 {
        let info_cmd = VirtioGpuGetCapsetInfo {
            hdr: VirtioGpuCtrlHdr::new(VIRTIO_GPU_CMD_GET_CAPSET_INFO),
            capset_index: index,
            _padding: 0,
        };
        cmd_buf.write_val(0, info_cmd);
        send_cmd(
            dev,
            controlq,
            cmd_buf,
            resp_buf,
            core::mem::size_of::<VirtioGpuGetCapsetInfo>(),
            core::mem::size_of::<VirtioGpuRespCapsetInfo>(),
        );
        let resp: VirtioGpuRespCapsetInfo = resp_buf.read_val(0);
        if resp.hdr.type_ != VIRTIO_GPU_RESP_OK_CAPSET_INFO || resp.capset_id == 0 {
            break;
        }
        let i = index as usize;
        unsafe {
            CAPSET_IDS[i] = resp.capset_id;
            CAPSET_MAX_VERSIONS[i] = resp.capset_max_version;
            CAPSET_MAX_SIZES[i] = resp.capset_max_size;
            CAPSET_COUNT = i + 1;
        }
        print::str(b"[GPU] Capset ");
        print::u64(resp.capset_id as u64);
        print::str(b" v");
        print::u64(resp.capset_max_version as u64);
        print::str(b" (");
        print::u64(resp.capset_max_size as u64);
        print::str(b" bytes)\n");

        // Fetch capset data
        let fetch_size = (resp.capset_max_size as usize).min(MAX_CAPSET_DATA);
        if fetch_size > 0 {
            let get_cmd = VirtioGpuGetCapset {
                hdr: VirtioGpuCtrlHdr::new(VIRTIO_GPU_CMD_GET_CAPSET),
                capset_id: resp.capset_id,
                capset_version: resp.capset_max_version,
            };
            cmd_buf.write_val(0, get_cmd);
            send_cmd(
                dev,
                controlq,
                cmd_buf,
                resp_buf,
                core::mem::size_of::<VirtioGpuGetCapset>(),
                24 + fetch_size,
            ); // hdr + capset data
            let resp_hdr: VirtioGpuCtrlHdr = resp_buf.read_val(0);
            if resp_hdr.type_ == VIRTIO_GPU_RESP_OK_CAPSET {
                let mut data = [0u8; MAX_CAPSET_DATA];
                resp_buf.read_bytes(24, &mut data[..fetch_size]);
                unsafe {
                    CAPSET_DATA[i] = data;
                    CAPSET_DATA_SIZES[i] = fetch_size;
                }
            }
        }
    }
    let count = unsafe { CAPSET_COUNT };
    print::str(b"[GPU] ");
    print::u64(count as u64);
    print::str(b" capset(s) cached\n");
}

fn send_cmd_submit(
    dev: &VirtioDevice,
    controlq: &mut SplitQueue,
    cmd_buf: &DmaBuffer,
    data_paddr: u64,
    data_size: u32,
    resp_buf: &DmaBuffer,
) {
    resp_buf.zero();
    controlq.add_buf_chain_3(
        cmd_buf.paddr(),
        core::mem::size_of::<VirtioGpuCmdSubmit>() as u32,
        data_paddr,
        data_size,
        resp_buf.paddr(),
        24,
    );
    dev.notify_queue(0);
    for _ in 0..1_000_000u32 {
        if controlq.poll_used().is_some() {
            break;
        }
        core::hint::spin_loop();
    }
}

fn find_context(ctx_id: u32, owner: u64) -> Option<usize> {
    unsafe {
        for i in 0..MAX_CONTEXTS {
            if CONTEXTS[i].in_use && CONTEXTS[i].ctx_id == ctx_id && CONTEXTS[i].owner_pid == owner
            {
                return Some(i);
            }
        }
    }
    None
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
            let rid = unsafe {
                let id = NEXT_RESOURCE_ID;
                NEXT_RESOURCE_ID += 1;
                id
            };
            let create = VirtioGpuResourceCreate2d {
                hdr: VirtioGpuCtrlHdr::new(VIRTIO_GPU_CMD_RESOURCE_CREATE_2D),
                resource_id: rid,
                format: VIRTIO_GPU_FORMAT_B8G8R8X8_UNORM,
                width: w,
                height: h,
            };
            cmd_buf.write_val(0, create);
            send_cmd(
                dev,
                controlq,
                cmd_buf,
                resp_buf,
                core::mem::size_of::<VirtioGpuResourceCreate2d>(),
                24,
            );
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
                r: VirtioGpuRect {
                    x: 0,
                    y: 0,
                    width: w,
                    height: h,
                },
                resource_id: rid,
                _padding: 0,
            };
            cmd_buf.write_val(0, flush);
            send_cmd(
                dev,
                controlq,
                cmd_buf,
                resp_buf,
                core::mem::size_of::<VirtioGpuResourceFlush>(),
                24,
            );
            ipc::reply(caller, &[0]).ok();
        }
        GPU_CMD_MAP_FRAMEBUFFER => {
            let (cap_idx, paddr, pages, rid, w, h) = unsafe {
                (
                    FB_CAP_IDX,
                    FB_PADDR,
                    FB_PAGES,
                    FB_RESOURCE_ID,
                    DISPLAY_WIDTH,
                    DISPLAY_HEIGHT,
                )
            };
            if rid == 0 {
                ipc::reply(caller, &[1]).ok();
            } else {
                match capabilities::grant(cap_idx as u64, msg.from) {
                    Ok(target_cap) => {
                        let stride = w * 4;
                        let mut reply = [0u8; 30];
                        reply[0] = 0; // success
                        reply[1] = target_cap as u8;
                        reply[2..10].copy_from_slice(&paddr.to_le_bytes());
                        reply[10..14].copy_from_slice(&w.to_le_bytes());
                        reply[14..18].copy_from_slice(&h.to_le_bytes());
                        reply[18..22].copy_from_slice(&stride.to_le_bytes());
                        reply[22..26].copy_from_slice(&rid.to_le_bytes());
                        reply[26..30].copy_from_slice(&(pages as u32).to_le_bytes());
                        ipc::reply(caller, &reply[..30]).ok();
                        print::str(b"[GPU] Framebuffer granted to pid ");
                        print::u64(msg.from);
                        print::str(b"\n");
                    }
                    Err(_) => {
                        print::str(b"[GPU] FAIL: cap grant\n");
                        ipc::reply(caller, &[2]).ok();
                    }
                }
            }
        }
        GPU_CMD_TRANSFER => {
            let rid = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
            let w = u32::from_le_bytes([msg.data[5], msg.data[6], msg.data[7], msg.data[8]]);
            let h = u32::from_le_bytes([msg.data[9], msg.data[10], msg.data[11], msg.data[12]]);
            let transfer = VirtioGpuTransferToHost2d {
                hdr: VirtioGpuCtrlHdr::new(VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D),
                r: VirtioGpuRect {
                    x: 0,
                    y: 0,
                    width: w,
                    height: h,
                },
                offset: 0,
                resource_id: rid,
                _padding: 0,
            };
            cmd_buf.write_val(0, transfer);
            send_cmd(
                dev,
                controlq,
                cmd_buf,
                resp_buf,
                core::mem::size_of::<VirtioGpuTransferToHost2d>(),
                24,
            );
            ipc::reply(caller, &[0]).ok();
        }
        GPU_CMD_QUERY_3D => {
            let supported = unsafe { VIRGL_ENABLED } as u8;
            ipc::reply(caller, &[0, supported]).ok();
        }

        // --- Capset queries ---
        GPU_CMD_GET_CAPSET_INFO => {
            let index = msg.data[1] as usize;
            let count = unsafe { CAPSET_COUNT };
            if index >= count {
                ipc::reply(caller, &[1]).ok();
            } else {
                let mut reply = [0u8; 13];
                reply[0] = 0;
                reply[1..5].copy_from_slice(&unsafe { CAPSET_IDS[index] }.to_le_bytes());
                reply[5..9].copy_from_slice(&unsafe { CAPSET_MAX_VERSIONS[index] }.to_le_bytes());
                reply[9..13].copy_from_slice(&unsafe { CAPSET_MAX_SIZES[index] }.to_le_bytes());
                ipc::reply(caller, &reply).ok();
            }
        }
        GPU_CMD_GET_CAPSET => {
            // [11, capset_id:u32, version:u32, offset:u32]
            // Returns up to 56 bytes of capset data per call (reply = [0, total:u16, chunk_size:u16, data...])
            let capset_id =
                u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
            let _version = u32::from_le_bytes([msg.data[5], msg.data[6], msg.data[7], msg.data[8]]);
            let offset = u32::from_le_bytes([msg.data[9], msg.data[10], msg.data[11], msg.data[12]])
                as usize;

            let mut found_idx = None;
            let count = unsafe { CAPSET_COUNT };
            for i in 0..count {
                if unsafe { CAPSET_IDS[i] } == capset_id {
                    found_idx = Some(i);
                    break;
                }
            }
            match found_idx {
                None => {
                    ipc::reply(caller, &[1]).ok();
                }
                Some(idx) => {
                    let total = unsafe { CAPSET_DATA_SIZES[idx] };
                    if offset >= total {
                        // Past end — return zero chunk
                        let mut reply = [0u8; 5];
                        reply[0] = 0;
                        reply[1..3].copy_from_slice(&(total as u16).to_le_bytes());
                        reply[3..5].copy_from_slice(&0u16.to_le_bytes());
                        ipc::reply(caller, &reply).ok();
                    } else {
                        let remaining = total - offset;
                        let chunk = remaining.min(56); // 64 - 1(status) - 2(total) - 2(chunk_len) - 3(padding) = 56
                        let mut reply = [0u8; 61];
                        reply[0] = 0;
                        reply[1..3].copy_from_slice(&(total as u16).to_le_bytes());
                        reply[3..5].copy_from_slice(&(chunk as u16).to_le_bytes());
                        unsafe {
                            reply[5..5 + chunk]
                                .copy_from_slice(&CAPSET_DATA[idx][offset..offset + chunk]);
                        }
                        ipc::reply(caller, &reply[..5 + chunk]).ok();
                    }
                }
            }
        }

        // --- 3D context lifecycle ---
        GPU_CMD_CTX_CREATE => {
            if !unsafe { VIRGL_ENABLED } {
                ipc::reply(caller, &[1]).ok();
            } else {
                let capset_id =
                    u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                // Find free context slot
                let mut slot = None;
                unsafe {
                    for i in 0..MAX_CONTEXTS {
                        if !CONTEXTS[i].in_use {
                            slot = Some(i);
                            break;
                        }
                    }
                }
                match slot {
                    None => {
                        ipc::reply(caller, &[2]).ok();
                    }
                    Some(idx) => {
                        let ctx_id = unsafe {
                            let id = NEXT_CTX_ID;
                            NEXT_CTX_ID += 1;
                            id
                        };
                        // Build debug name from PID
                        let mut debug_name = [0u8; 64];
                        debug_name[0] = b'p';
                        debug_name[1] = b'i';
                        debug_name[2] = b'd';
                        debug_name[3] = b':';
                        let pid_bytes = msg.from.to_le_bytes();
                        debug_name[4..12].copy_from_slice(&pid_bytes);
                        let create = VirtioGpuCtxCreate {
                            hdr: VirtioGpuCtrlHdr::with_ctx(VIRTIO_GPU_CMD_CTX_CREATE, ctx_id),
                            nlen: 12,
                            context_init: capset_id,
                            debug_name,
                        };
                        cmd_buf.write_val(0, create);
                        send_cmd(
                            dev,
                            controlq,
                            cmd_buf,
                            resp_buf,
                            core::mem::size_of::<VirtioGpuCtxCreate>(),
                            24,
                        );
                        let resp_hdr: VirtioGpuCtrlHdr = resp_buf.read_val(0);
                        if resp_hdr.type_ != VIRTIO_GPU_RESP_OK_NODATA {
                            ipc::reply(caller, &[3]).ok();
                        } else {
                            unsafe {
                                CONTEXTS[idx] = GpuContext {
                                    in_use: true,
                                    ctx_id,
                                    owner_pid: msg.from,
                                };
                            }
                            let mut reply = [0u8; 5];
                            reply[0] = 0;
                            reply[1..5].copy_from_slice(&ctx_id.to_le_bytes());
                            ipc::reply(caller, &reply).ok();
                        }
                    }
                }
            }
        }
        GPU_CMD_CTX_DESTROY => {
            let ctx_id = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
            match find_context(ctx_id, msg.from) {
                None => {
                    ipc::reply(caller, &[1]).ok();
                }
                Some(idx) => {
                    let hdr = VirtioGpuCtrlHdr::with_ctx(VIRTIO_GPU_CMD_CTX_DESTROY, ctx_id);
                    cmd_buf.write_val(0, hdr);
                    send_cmd(dev, controlq, cmd_buf, resp_buf, 24, 24);
                    unsafe {
                        CONTEXTS[idx] = GpuContext::empty();
                    }
                    ipc::reply(caller, &[0]).ok();
                }
            }
        }
        GPU_CMD_CTX_ATTACH_RESOURCE => {
            let ctx_id = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
            let resource_id =
                u32::from_le_bytes([msg.data[5], msg.data[6], msg.data[7], msg.data[8]]);
            match find_context(ctx_id, msg.from) {
                None => {
                    ipc::reply(caller, &[1]).ok();
                }
                Some(_) => {
                    let attach = VirtioGpuCtxResource {
                        hdr: VirtioGpuCtrlHdr::with_ctx(VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE, ctx_id),
                        resource_id,
                        _padding: 0,
                    };
                    cmd_buf.write_val(0, attach);
                    send_cmd(
                        dev,
                        controlq,
                        cmd_buf,
                        resp_buf,
                        core::mem::size_of::<VirtioGpuCtxResource>(),
                        24,
                    );
                    ipc::reply(caller, &[0]).ok();
                }
            }
        }
        GPU_CMD_CTX_DETACH_RESOURCE => {
            let ctx_id = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
            let resource_id =
                u32::from_le_bytes([msg.data[5], msg.data[6], msg.data[7], msg.data[8]]);
            match find_context(ctx_id, msg.from) {
                None => {
                    ipc::reply(caller, &[1]).ok();
                }
                Some(_) => {
                    let detach = VirtioGpuCtxResource {
                        hdr: VirtioGpuCtrlHdr::with_ctx(VIRTIO_GPU_CMD_CTX_DETACH_RESOURCE, ctx_id),
                        resource_id,
                        _padding: 0,
                    };
                    cmd_buf.write_val(0, detach);
                    send_cmd(
                        dev,
                        controlq,
                        cmd_buf,
                        resp_buf,
                        core::mem::size_of::<VirtioGpuCtxResource>(),
                        24,
                    );
                    ipc::reply(caller, &[0]).ok();
                }
            }
        }

        // --- 3D resources ---
        GPU_CMD_CREATE_RESOURCE_3D => {
            if !unsafe { VIRGL_ENABLED } {
                ipc::reply(caller, &[1]).ok();
            } else {
                let target =
                    u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                let format =
                    u32::from_le_bytes([msg.data[5], msg.data[6], msg.data[7], msg.data[8]]);
                let bind =
                    u32::from_le_bytes([msg.data[9], msg.data[10], msg.data[11], msg.data[12]]);
                let w =
                    u32::from_le_bytes([msg.data[13], msg.data[14], msg.data[15], msg.data[16]]);
                let h =
                    u32::from_le_bytes([msg.data[17], msg.data[18], msg.data[19], msg.data[20]]);
                let depth =
                    u32::from_le_bytes([msg.data[21], msg.data[22], msg.data[23], msg.data[24]]);
                let array_size =
                    u32::from_le_bytes([msg.data[25], msg.data[26], msg.data[27], msg.data[28]]);
                let last_level =
                    u32::from_le_bytes([msg.data[29], msg.data[30], msg.data[31], msg.data[32]]);
                let nr_samples =
                    u32::from_le_bytes([msg.data[33], msg.data[34], msg.data[35], msg.data[36]]);
                let flags =
                    u32::from_le_bytes([msg.data[37], msg.data[38], msg.data[39], msg.data[40]]);

                let rid = unsafe {
                    let id = NEXT_RESOURCE_ID;
                    NEXT_RESOURCE_ID += 1;
                    id
                };
                let create = VirtioGpuResourceCreate3d {
                    hdr: VirtioGpuCtrlHdr::new(VIRTIO_GPU_CMD_RESOURCE_CREATE_3D),
                    resource_id: rid,
                    target,
                    format,
                    bind,
                    width: w,
                    height: h,
                    depth,
                    array_size,
                    last_level,
                    nr_samples,
                    flags,
                    _padding: 0,
                };
                cmd_buf.write_val(0, create);
                send_cmd(
                    dev,
                    controlq,
                    cmd_buf,
                    resp_buf,
                    core::mem::size_of::<VirtioGpuResourceCreate3d>(),
                    24,
                );
                let resp_hdr: VirtioGpuCtrlHdr = resp_buf.read_val(0);
                if resp_hdr.type_ != VIRTIO_GPU_RESP_OK_NODATA {
                    ipc::reply(caller, &[2]).ok();
                } else {
                    // Track resource
                    unsafe {
                        for i in 0..MAX_RESOURCES {
                            if !RESOURCES[i].in_use {
                                RESOURCES[i] = GpuResource {
                                    in_use: true,
                                    resource_id: rid,
                                    owner_pid: msg.from,
                                    is_3d: true,
                                    format,
                                };
                                break;
                            }
                        }
                    }
                    let mut reply = [0u8; 5];
                    reply[0] = 0;
                    reply[1..5].copy_from_slice(&rid.to_le_bytes());
                    ipc::reply(caller, &reply).ok();
                }
            }
        }

        // --- Command submission ---
        GPU_CMD_SUBMIT_3D => {
            let ctx_id = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
            let cmd_cap = u32::from_le_bytes([msg.data[5], msg.data[6], msg.data[7], msg.data[8]]);
            let cmd_size =
                u32::from_le_bytes([msg.data[9], msg.data[10], msg.data[11], msg.data[12]]);

            if !unsafe { VIRGL_ENABLED } || find_context(ctx_id, msg.from).is_none() {
                ipc::reply(caller, &[1]).ok();
            } else {
                let mut cap_info = capabilities::CapabilityInfo {
                    base_addr: 0,
                    size: 0,
                    permissions: 0,
                    owner: 0,
                    capability_id: 0,
                };
                if capabilities::identify(cmd_cap as u64, &mut cap_info).is_err() {
                    ipc::reply(caller, &[2]).ok();
                } else {
                    let submit = VirtioGpuCmdSubmit {
                        hdr: VirtioGpuCtrlHdr::with_ctx(VIRTIO_GPU_CMD_SUBMIT_3D, ctx_id),
                        size: cmd_size,
                        _padding: 0,
                    };
                    cmd_buf.write_val(0, submit);
                    send_cmd_submit(
                        dev,
                        controlq,
                        cmd_buf,
                        cap_info.base_addr,
                        cmd_size,
                        resp_buf,
                    );
                    let resp_hdr: VirtioGpuCtrlHdr = resp_buf.read_val(0);
                    if resp_hdr.type_ != VIRTIO_GPU_RESP_OK_NODATA {
                        ipc::reply(caller, &[3]).ok();
                    } else {
                        ipc::reply(caller, &[0]).ok();
                    }
                }
            }
        }

        // --- 3D transfers ---
        GPU_CMD_TRANSFER_TO_HOST_3D | GPU_CMD_TRANSFER_FROM_HOST_3D => {
            let ctx_id = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
            let resource_id =
                u32::from_le_bytes([msg.data[5], msg.data[6], msg.data[7], msg.data[8]]);
            let level = u32::from_le_bytes([msg.data[9], msg.data[10], msg.data[11], msg.data[12]]);
            let x = u32::from_le_bytes([msg.data[13], msg.data[14], msg.data[15], msg.data[16]]);
            let y = u32::from_le_bytes([msg.data[17], msg.data[18], msg.data[19], msg.data[20]]);
            let z = u32::from_le_bytes([msg.data[21], msg.data[22], msg.data[23], msg.data[24]]);
            let w = u32::from_le_bytes([msg.data[25], msg.data[26], msg.data[27], msg.data[28]]);
            let h = u32::from_le_bytes([msg.data[29], msg.data[30], msg.data[31], msg.data[32]]);
            let d = u32::from_le_bytes([msg.data[33], msg.data[34], msg.data[35], msg.data[36]]);
            let stride =
                u32::from_le_bytes([msg.data[37], msg.data[38], msg.data[39], msg.data[40]]);
            let layer_stride =
                u32::from_le_bytes([msg.data[41], msg.data[42], msg.data[43], msg.data[44]]);
            let offset_lo =
                u32::from_le_bytes([msg.data[45], msg.data[46], msg.data[47], msg.data[48]]);
            let offset_hi =
                u32::from_le_bytes([msg.data[49], msg.data[50], msg.data[51], msg.data[52]]);
            let offset = (offset_hi as u64) << 32 | offset_lo as u64;

            if !unsafe { VIRGL_ENABLED } || find_context(ctx_id, msg.from).is_none() {
                ipc::reply(caller, &[1]).ok();
            } else {
                let cmd_type = if msg.data[0] == GPU_CMD_TRANSFER_TO_HOST_3D {
                    VIRTIO_GPU_CMD_TRANSFER_TO_HOST_3D
                } else {
                    VIRTIO_GPU_CMD_TRANSFER_FROM_HOST_3D
                };
                let transfer = VirtioGpuTransfer3d {
                    hdr: VirtioGpuCtrlHdr::with_ctx(cmd_type, ctx_id),
                    box_: VirtioGpuBox { x, y, z, w, h, d },
                    offset,
                    resource_id,
                    level,
                    stride,
                    layer_stride,
                };
                cmd_buf.write_val(0, transfer);
                send_cmd(
                    dev,
                    controlq,
                    cmd_buf,
                    resp_buf,
                    core::mem::size_of::<VirtioGpuTransfer3d>(),
                    24,
                );
                ipc::reply(caller, &[0]).ok();
            }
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
