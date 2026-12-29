//! Mouse/tablet driver monomer — virtio-input PCI device (absolute)
//!
//! Discovers the second virtio-input device on the PCI bus (the first
//! is claimed by kbd-driver). Reads absolute position events from a
//! virtio-tablet and forwards them to the input-router as mouse events.

#![no_std]
#![no_main]

use libsynthos::dma::DmaBuffer;
use libsynthos::input;
use libsynthos::virtio::{
    SplitQueue, VirtioDevice, STATUS_ACKNOWLEDGE, STATUS_DRIVER, STATUS_DRIVER_OK,
    STATUS_FEATURES_OK, VRING_DESC_F_WRITE,
};
use libsynthos::{irq, pci, print, process, services};

const VIRTIO_VENDOR: u16 = 0x1AF4;
const VIRTIO_INPUT_DEVICE: u16 = 0x1052;

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;

const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;

const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;

const EVENT_QUEUE_SIZE: u16 = 32;
const EVENT_BUF_SIZE: usize = 8;

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioInputEvent {
    type_: u16,
    code: u16,
    value: u32,
}

unsafe impl libsynthos::untyped::Pod for VirtioInputEvent {}

static mut PENDING_X: i16 = 0;
static mut PENDING_Y: i16 = 0;
static mut BUTTONS: u8 = 0;
static mut INPUT_DEV: Option<input::InputDevice> = None;
static mut FIRST_EVENT: bool = true;

fn find_second_virtio_input() -> Option<usize> {
    let count = pci::device_count().ok()?;
    let mut found = 0;
    for i in 0..count {
        if let Ok(info) = pci::device_info(i) {
            if info.vendor_id == VIRTIO_VENDOR && info.device_id == VIRTIO_INPUT_DEVICE {
                found += 1;
                if found == 2 {
                    return Some(i);
                }
            }
        }
    }
    None
}

fn flush_event() {
    unsafe {
        if let Some(ref dev) = INPUT_DEV {
            dev.submit_mouse(BUTTONS, PENDING_X, PENDING_Y, 0, 0);
        }
    }
}

fn process_event(ev: &VirtioInputEvent) {
    match ev.type_ {
        EV_ABS => match ev.code {
            ABS_X => unsafe {
                PENDING_X = ev.value.min(32767) as i16;
            },
            ABS_Y => unsafe {
                PENDING_Y = ev.value.min(32767) as i16;
            },
            _ => {}
        },
        EV_KEY => {
            let pressed = ev.value != 0;
            match ev.code {
                BTN_LEFT => unsafe {
                    if pressed {
                        BUTTONS |= 1;
                    } else {
                        BUTTONS &= !1;
                    }
                },
                BTN_RIGHT => unsafe {
                    if pressed {
                        BUTTONS |= 2;
                    } else {
                        BUTTONS &= !2;
                    }
                },
                BTN_MIDDLE => unsafe {
                    if pressed {
                        BUTTONS |= 4;
                    } else {
                        BUTTONS &= !4;
                    }
                },
                _ => {}
            }
        }
        EV_SYN => {
            unsafe {
                if FIRST_EVENT {
                    FIRST_EVENT = false;
                    print::str(b"[MOUSE] First event: x=");
                    print::u64(PENDING_X as u64);
                    print::str(b" y=");
                    print::u64(PENDING_Y as u64);
                    print::str(b"\n");
                }
            }
            flush_event();
        }
        _ => {}
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    print::str(b"[MOUSE] Starting mouse/tablet driver\n");

    let dev_idx = match find_second_virtio_input() {
        Some(idx) => {
            print::str(b"[MOUSE] Found virtio-input at PCI index ");
            print::u64(idx as u64);
            print::str(b"\n");
            idx
        }
        None => {
            print::str(b"[MOUSE] No second virtio-input device found\n");
            process::exit(1);
        }
    };

    let dev = match VirtioDevice::open(dev_idx) {
        Ok(d) => d,
        Err(_) => {
            print::str(b"[MOUSE] FAIL: virtio open\n");
            process::exit(1);
        }
    };

    dev.reset();
    dev.set_status(STATUS_ACKNOWLEDGE);
    dev.set_status(STATUS_ACKNOWLEDGE | STATUS_DRIVER);
    dev.negotiate_features(0);
    dev.set_status(STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK);

    if dev.status() & STATUS_FEATURES_OK == 0 {
        print::str(b"[MOUSE] FAIL: features not accepted\n");
        process::exit(1);
    }

    let mut eventq = match SplitQueue::new(EVENT_QUEUE_SIZE) {
        Ok(q) => q,
        Err(_) => {
            print::str(b"[MOUSE] FAIL: eventq alloc\n");
            process::exit(1);
        }
    };

    let event_bufs = match DmaBuffer::allocate(pci::alloc_bar_vaddr(1), 1) {
        Ok(b) => b,
        Err(_) => {
            print::str(b"[MOUSE] FAIL: event buf alloc\n");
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
            // request_msix already registers the IRQ forward in the kernel —
            // do NOT call irq::register(v) again (double-registration wastes
            // IRQ_FORWARDS table slots)
            print::str(b"[MOUSE] MSI-X vector ");
            print::u64(v as u64);
            print::str(b"\n");
            v
        }
        Err(_) => {
            print::str(b"[MOUSE] MSI-X not available\n");
            0
        }
    };

    dev.setup_queue(0, &eventq, 0);
    dev.set_status(STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK);
    dev.notify_queue(0);

    services::register(b"mouse0").unwrap_or_else(|_| {
        print::str(b"[MOUSE] FAIL: register service\n");
        process::exit(1);
    });

    match input::InputDevice::register(input::INPUT_TYPE_MOUSE) {
        Ok(d) => {
            unsafe {
                INPUT_DEV = Some(d);
            }
            print::str(b"[MOUSE] Registered with input-router\n");
        }
        Err(_) => {
            print::str(b"[MOUSE] Input router not available\n");
        }
    }

    print::str(b"[MOUSE] Registered as 'mouse0', entering service loop\n");

    let wait_sources = [
        libsynthos::wait_events::EventSource::irq(msix, 0),
        libsynthos::wait_events::EventSource::ipc(1),
    ];
    let wait_count = if msix != 0 { 2 } else { 1 };

    loop {
        match libsynthos::wait_events::wait(
            &wait_sources[..wait_count],
            libsynthos::wait_events::WaitMode::Deterministic,
        ) {
            Ok(ev) => {
                if ev.is_irq() {
                    irq::ack(msix).ok();
                }
            }
            Err(_) => {
                process::yield_now();
                continue;
            }
        }

        while let Some((desc_idx, _len)) = eventq.poll_used() {
            let buf_offset = (desc_idx as usize) * EVENT_BUF_SIZE;
            let ev: VirtioInputEvent = event_bufs.read_val(buf_offset);
            process_event(&ev);
            let buf_paddr = event_bufs.paddr() + (desc_idx as u64) * EVENT_BUF_SIZE as u64;
            eventq.add_buf(buf_paddr, EVENT_BUF_SIZE as u32, VRING_DESC_F_WRITE);
        }
        dev.notify_queue(0);
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"[MOUSE] PANIC!\n");
    loop {
        core::hint::spin_loop();
    }
}
