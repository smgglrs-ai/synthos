//! Keyboard driver monomer — virtio-input PCI device
//!
//! Discovers a virtio-input keyboard via PCI, initializes the virtio
//! modern transport, and serves keyboard events over IPC as "kbd0".

#![no_std]
#![no_main]

use libsynthos::dma::DmaBuffer;
use libsynthos::types::ProcessId;
use libsynthos::virtio::{
    SplitQueue, VirtioDevice, STATUS_ACKNOWLEDGE, STATUS_DRIVER, STATUS_DRIVER_OK,
    STATUS_FEATURES_OK, VRING_DESC_F_WRITE,
};
use libsynthos::wait_events::{EventSource, WaitMode};
use libsynthos::{ipc, irq, pci, print, process, services};

const VIRTIO_VENDOR: u16 = 0x1AF4;
const VIRTIO_INPUT_DEVICE: u16 = 0x1052;

const KBD_CMD_READ_EVENT: u8 = 1;

// Input-router protocol constants
const CMD_INPUT_REGISTER_DEVICE: u8 = 0x20;
const CMD_INPUT_SUBMIT_EVENT: u8 = 0x21;
const INPUT_TYPE_KEY: u8 = 0x01;

static mut INPUT_ROUTER_PID: u64 = 0;
static mut INPUT_DEVICE_ID: u8 = 0;

const EVENT_QUEUE_SIZE: u16 = 32;
const EVENT_BUF_SIZE: usize = 8;

#[repr(C)]
#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioInputEvent {
    type_: u16,
    code: u16,
    value: u32,
}

// Safety: VirtioInputEvent is #[repr(C)], all primitive fields, no padding
unsafe impl libsynthos::untyped::Pod for VirtioInputEvent {}

const EV_KEY: u16 = 1;

const MAX_BUFFERED: usize = 16;
static mut EVENT_BUF: [VirtioInputEvent; MAX_BUFFERED] = [VirtioInputEvent {
    type_: 0,
    code: 0,
    value: 0,
}; MAX_BUFFERED];
static mut EVENT_HEAD: usize = 0;
static mut EVENT_TAIL: usize = 0;

fn push_event(ev: VirtioInputEvent) {
    unsafe {
        let next = (EVENT_HEAD + 1) % MAX_BUFFERED;
        if next != EVENT_TAIL {
            EVENT_BUF[EVENT_HEAD] = ev;
            EVENT_HEAD = next;
        }
    }
}

fn pop_event() -> Option<VirtioInputEvent> {
    unsafe {
        if EVENT_TAIL == EVENT_HEAD {
            return None;
        }
        let ev = EVENT_BUF[EVENT_TAIL];
        EVENT_TAIL = (EVENT_TAIL + 1) % MAX_BUFFERED;
        Some(ev)
    }
}

fn forward_to_input_router(ev: &VirtioInputEvent) {
    let router_pid = unsafe { INPUT_ROUTER_PID };
    if router_pid == 0 {
        return;
    }
    let device_id = unsafe { INPUT_DEVICE_ID };
    let kc = (ev.code as u16).to_le_bytes();
    let flags: u8 = if ev.value != 0 { 0x01 } else { 0x00 };
    let msg = [
        CMD_INPUT_SUBMIT_EVENT,
        device_id,
        INPUT_TYPE_KEY,
        flags,
        kc[0],
        kc[1],
        0, // modifiers (kbd-driver doesn't track modifier state)
        0,
        0,
        0, // timestamp placeholder
    ];
    ipc::send(ProcessId::new(router_pid), &msg).ok();
}

fn try_register_with_input_router() {
    match services::lookup(b"input") {
        Ok(pid) => {
            let router = ProcessId::new(pid);
            match ipc::call(router, &[CMD_INPUT_REGISTER_DEVICE, INPUT_TYPE_KEY]) {
                Ok(reply) => {
                    if reply.data[0] == 0x00 {
                        unsafe {
                            INPUT_ROUTER_PID = pid;
                            INPUT_DEVICE_ID = reply.data[1];
                        }
                        print::str(b"[KBD] Registered with input-router (device ");
                        print::u64(reply.data[1] as u64);
                        print::str(b")\n");
                    }
                }
                Err(_) => {}
            }
        }
        Err(_) => {}
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[KBD] Starting keyboard driver\n");

    let dev_idx = match pci::find_by_id(VIRTIO_VENDOR, VIRTIO_INPUT_DEVICE) {
        Some(idx) => {
            print::str(b"[KBD] Found virtio-input at PCI index ");
            print::u64(idx as u64);
            print::str(b"\n");
            idx
        }
        None => {
            print::str(b"[KBD] No virtio-input device found\n");
            process::exit(1);
        }
    };

    let dev = match VirtioDevice::open(dev_idx) {
        Ok(d) => d,
        Err(_) => {
            print::str(b"[KBD] FAIL: virtio open\n");
            process::exit(1);
        }
    };

    dev.reset();
    dev.set_status(STATUS_ACKNOWLEDGE);
    dev.set_status(STATUS_ACKNOWLEDGE | STATUS_DRIVER);
    dev.negotiate_features(0);
    dev.set_status(STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK);

    if dev.status() & STATUS_FEATURES_OK == 0 {
        print::str(b"[KBD] FAIL: features not accepted\n");
        process::exit(1);
    }

    let mut eventq = match SplitQueue::new(EVENT_QUEUE_SIZE) {
        Ok(q) => q,
        Err(_) => {
            print::str(b"[KBD] FAIL: eventq alloc\n");
            process::exit(1);
        }
    };

    let event_bufs = match DmaBuffer::allocate(pci::alloc_bar_vaddr(1), 1) {
        Ok(b) => b,
        Err(_) => {
            print::str(b"[KBD] FAIL: event buf alloc\n");
            process::exit(1);
        }
    };
    event_bufs.zero();

    let mut i = 0u16;
    while i < EVENT_QUEUE_SIZE && i < 16 {
        let buf_paddr = event_bufs.paddr() + (i as u64) * EVENT_BUF_SIZE as u64;
        eventq.add_buf(buf_paddr, EVENT_BUF_SIZE as u32, VRING_DESC_F_WRITE);
        i += 1;
    }

    let msix = match pci::request_msix(dev_idx, 0) {
        Ok(v) => {
            print::str(b"[KBD] MSI-X vector ");
            print::u64(v as u64);
            print::str(b"\n");
            v
        }
        Err(_) => {
            print::str(b"[KBD] MSI-X not available\n");
            0
        }
    };

    // QUEUE_MSIX_VECTOR takes the MSI-X table entry index (0), not the
    // CPU interrupt vector (48+). request_msix used table_entry=0.
    dev.setup_queue(0, &eventq, 0);
    dev.set_status(STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK);
    dev.notify_queue(0);

    services::register(b"kbd0").unwrap_or_else(|_| {
        print::str(b"[KBD] FAIL: register service\n");
        process::exit(1);
    });

    try_register_with_input_router();

    print::str(b"[KBD] Registered as 'kbd0', entering service loop\n");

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

        // Poll used ring on every wakeup (IRQ or IPC)
        while let Some((desc_idx, _len)) = eventq.poll_used() {
            let buf_offset = (desc_idx as usize) * EVENT_BUF_SIZE;
            let ev: VirtioInputEvent = event_bufs.read_val(buf_offset);
            if ev.type_ == EV_KEY {
                push_event(ev);
                forward_to_input_router(&ev);
            }
            let buf_paddr = event_bufs.paddr() + (desc_idx as u64) * EVENT_BUF_SIZE as u64;
            eventq.add_buf(buf_paddr, EVENT_BUF_SIZE as u32, VRING_DESC_F_WRITE);
        }
        dev.notify_queue(0);

        if event.is_irq() {
            irq::ack(msix).ok();
            continue;
        }

        let msg = match ipc::receive() {
            Ok(m) => m,
            Err(_) => continue,
        };

        let caller = libsynthos::ProcessId::new(msg.from);

        match msg.data[0] {
            KBD_CMD_READ_EVENT => match pop_event() {
                Some(ev) if ev.type_ == EV_KEY => {
                    let mut reply = [0u8; 4];
                    reply[0] = 0;
                    reply[1] = ev.code as u8;
                    reply[2] = (ev.code >> 8) as u8;
                    reply[3] = if ev.value != 0 { 1 } else { 0 };
                    ipc::reply(caller, &reply).ok();
                }
                _ => {
                    ipc::reply(caller, &[1]).ok();
                }
            },
            _ => {
                ipc::reply(caller, &[0xFF]).ok();
            }
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"[KBD] PANIC!\n");
    loop {
        core::hint::spin_loop();
    }
}
