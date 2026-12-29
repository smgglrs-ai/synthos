//! Input Router — Unified input dispatch monomer
//!
//! Aggregates events from input device drivers (kbd, mouse) and
//! dispatches them to the focused surface's owning process. The
//! compositor controls focus via CMD_INPUT_SET_FOCUS.
//!
//! Event flow:
//!   kbd-driver ──→ input-router ──→ focused client
//!   mouse-driver ─┘       ↑
//!                    focus change
//!   compositor ──────────┘

#![no_std]
#![no_main]

use libsynthos::types::ProcessId;
use libsynthos::{ipc, print, process, services};

// IPC commands (from interfaces::input_event)
const CMD_INPUT_REGISTER_DEVICE: u8 = 0x20;
const CMD_INPUT_SUBMIT_EVENT: u8 = 0x21;
const CMD_INPUT_SET_FOCUS: u8 = 0x22;
const CMD_INPUT_REGISTER_HOTKEY: u8 = 0x23;
const CMD_INPUT_READ_EVENT: u8 = 0x24;

const CMD_INPUT_INJECT_TEST: u8 = 0x25;

const RSP_OK: u8 = 0x00;
const RSP_NO_EVENT: u8 = 0x01;
const RSP_INVALID: u8 = 0x02;

// Event types
const INPUT_TYPE_KEY: u8 = 0x01;
const INPUT_TYPE_MOUSE: u8 = 0x02;

// Device table
const MAX_DEVICES: usize = 8;

#[derive(Clone, Copy)]
struct Device {
    pid: u64,
    device_type: u8,
    active: bool,
}

impl Device {
    const fn empty() -> Self {
        Device {
            pid: 0,
            device_type: 0,
            active: false,
        }
    }
}

// Event queue for clients
const MAX_QUEUED_EVENTS: usize = 32;
const EVENT_SIZE: usize = 16;

#[derive(Clone, Copy)]
struct QueuedEvent {
    event_type: u8,
    data: [u8; EVENT_SIZE],
    len: u8,
}

impl QueuedEvent {
    const fn empty() -> Self {
        QueuedEvent {
            event_type: 0,
            data: [0; EVENT_SIZE],
            len: 0,
        }
    }
}

static mut EVENT_QUEUE: [QueuedEvent; MAX_QUEUED_EVENTS] =
    [QueuedEvent::empty(); MAX_QUEUED_EVENTS];
static mut QUEUE_HEAD: usize = 0;
static mut QUEUE_TAIL: usize = 0;

fn queue_event(ev: QueuedEvent) {
    unsafe {
        let next = (QUEUE_HEAD + 1) % MAX_QUEUED_EVENTS;
        if next != QUEUE_TAIL {
            EVENT_QUEUE[QUEUE_HEAD] = ev;
            QUEUE_HEAD = next;
        }
    }
}

fn dequeue_event() -> Option<QueuedEvent> {
    unsafe {
        if QUEUE_TAIL == QUEUE_HEAD {
            return None;
        }
        let ev = EVENT_QUEUE[QUEUE_TAIL];
        QUEUE_TAIL = (QUEUE_TAIL + 1) % MAX_QUEUED_EVENTS;
        Some(ev)
    }
}

// Hotkey table
const MAX_HOTKEYS: usize = 8;

#[derive(Clone, Copy)]
struct Hotkey {
    keycode: u16,
    modifiers: u8,
    handler_pid: u64,
    active: bool,
}

impl Hotkey {
    const fn empty() -> Self {
        Hotkey {
            keycode: 0,
            modifiers: 0,
            handler_pid: 0,
            active: false,
        }
    }
}

// Focus state
static mut FOCUS_SURFACE_ID: u32 = 0;
static mut FOCUS_OWNER_PID: u64 = 0;
static mut DEVICES: [Device; MAX_DEVICES] = [Device::empty(); MAX_DEVICES];
static mut DEVICE_COUNT: u8 = 0;
static mut HOTKEYS: [Hotkey; MAX_HOTKEYS] = [Hotkey::empty(); MAX_HOTKEYS];

fn register_device(pid: u64, device_type: u8) -> u8 {
    unsafe {
        if DEVICE_COUNT as usize >= MAX_DEVICES {
            return 0xFF;
        }
        let id = DEVICE_COUNT;
        DEVICES[id as usize] = Device {
            pid,
            device_type,
            active: true,
        };
        DEVICE_COUNT += 1;
        id
    }
}

fn check_hotkey(keycode: u16, modifiers: u8, pressed: bool) -> Option<u64> {
    if !pressed {
        return None;
    }
    unsafe {
        for i in 0..MAX_HOTKEYS {
            if HOTKEYS[i].active
                && HOTKEYS[i].keycode == keycode
                && HOTKEYS[i].modifiers == modifiers
            {
                return Some(HOTKEYS[i].handler_pid);
            }
        }
    }
    None
}

fn register_hotkey(keycode: u16, modifiers: u8, handler_pid: u64) -> u8 {
    unsafe {
        for i in 0..MAX_HOTKEYS {
            if !HOTKEYS[i].active {
                HOTKEYS[i] = Hotkey {
                    keycode,
                    modifiers,
                    handler_pid,
                    active: true,
                };
                return i as u8;
            }
        }
    }
    0xFF
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[INPUT] Starting input router\n");

    services::register(b"input").unwrap_or_else(|_| {
        print::str(b"[INPUT] FAIL: register service\n");
        process::exit(1);
    });

    print::str(b"[INPUT] Registered as 'input', entering service loop\n");

    loop {
        let msg = match ipc::receive() {
            Ok(m) => m,
            Err(_) => {
                process::yield_now();
                continue;
            }
        };

        let caller = ProcessId::new(msg.from);

        match msg.data[0] {
            CMD_INPUT_REGISTER_DEVICE => {
                let device_type = msg.data[1];
                let device_id = register_device(msg.from, device_type);
                if device_id == 0xFF {
                    ipc::reply(caller, &[RSP_INVALID]).ok();
                } else {
                    print::str(b"[INPUT] Device registered: type=");
                    print::u64(device_type as u64);
                    print::str(b" id=");
                    print::u64(device_id as u64);
                    print::str(b"\n");
                    ipc::reply(caller, &[RSP_OK, device_id]).ok();
                }
            }

            CMD_INPUT_SUBMIT_EVENT => {
                // Fire-and-forget from device drivers (SYS_SEND, no reply)
                let event_type = msg.data[2];

                // Check hotkeys for key events
                if event_type == INPUT_TYPE_KEY && msg.len >= 10 {
                    let flags = msg.data[3];
                    let keycode = u16::from_le_bytes([msg.data[4], msg.data[5]]);
                    let modifiers = msg.data[6];
                    let pressed = flags & 0x01 != 0;

                    if let Some(handler) = check_hotkey(keycode, modifiers, pressed) {
                        // Forward to hotkey handler instead of normal dispatch
                        let handler_pid = ProcessId::new(handler);
                        let mut fwd = [0u8; 16];
                        fwd[0] = CMD_INPUT_READ_EVENT;
                        fwd[1] = event_type;
                        let copy_len = (msg.len as usize).min(14);
                        fwd[2..2 + copy_len].copy_from_slice(&msg.data[2..2 + copy_len]);
                        ipc::send(handler_pid, &fwd).ok();
                        continue;
                    }
                }

                // Only queue/forward if there's a focused client
                let owner = unsafe { FOCUS_OWNER_PID };
                if owner != 0 {
                    let copy_len = ((msg.len as usize).saturating_sub(2)).min(EVENT_SIZE);

                    // Queue for polling via CMD_INPUT_READ_EVENT
                    let mut ev = QueuedEvent::empty();
                    ev.event_type = event_type;
                    ev.data[..copy_len].copy_from_slice(&msg.data[2..2 + copy_len]);
                    ev.len = copy_len as u8;
                    queue_event(ev);

                    // Also forward immediately via SYS_SEND
                    let owner_pid = ProcessId::new(owner);
                    let mut fwd = [0u8; 20];
                    fwd[0] = CMD_INPUT_READ_EVENT;
                    fwd[1] = event_type;
                    fwd[2..2 + copy_len].copy_from_slice(&msg.data[2..2 + copy_len]);
                    ipc::send(owner_pid, &fwd).ok();
                }
            }

            CMD_INPUT_SET_FOCUS => {
                // From compositor: [CMD, surface_id:u32 LE, owner_pid:u64 LE]
                if msg.len >= 13 {
                    let surface_id =
                        u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                    let owner_pid = u64::from_le_bytes([
                        msg.data[5],
                        msg.data[6],
                        msg.data[7],
                        msg.data[8],
                        msg.data[9],
                        msg.data[10],
                        msg.data[11],
                        msg.data[12],
                    ]);
                    unsafe {
                        FOCUS_SURFACE_ID = surface_id;
                        FOCUS_OWNER_PID = owner_pid;
                        // Flush stale events from previous focus
                        QUEUE_HEAD = 0;
                        QUEUE_TAIL = 0;
                    }
                    print::str(b"[INPUT] Focus set: surface=");
                    print::u64(surface_id as u64);
                    print::str(b" owner=");
                    print::u64(owner_pid);
                    print::str(b"\n");
                }
                // No reply (fire-and-forget from compositor)
            }

            CMD_INPUT_REGISTER_HOTKEY => {
                // [CMD, keycode:u16 LE, modifiers:u8, handler_pid:u64 LE]
                if msg.len >= 12 {
                    let keycode = u16::from_le_bytes([msg.data[1], msg.data[2]]);
                    let modifiers = msg.data[3];
                    let handler_pid = u64::from_le_bytes([
                        msg.data[4],
                        msg.data[5],
                        msg.data[6],
                        msg.data[7],
                        msg.data[8],
                        msg.data[9],
                        msg.data[10],
                        msg.data[11],
                    ]);
                    let hotkey_id = register_hotkey(keycode, modifiers, handler_pid);
                    if hotkey_id == 0xFF {
                        ipc::reply(caller, &[RSP_INVALID]).ok();
                    } else {
                        ipc::reply(caller, &[RSP_OK, hotkey_id]).ok();
                    }
                } else {
                    ipc::reply(caller, &[RSP_INVALID]).ok();
                }
            }

            CMD_INPUT_READ_EVENT => {
                // Only the focused client may read events
                let owner = unsafe { FOCUS_OWNER_PID };
                if msg.from != owner {
                    ipc::reply(caller, &[RSP_NO_EVENT]).ok();
                } else {
                    match dequeue_event() {
                        Some(ev) => {
                            let mut reply = [0u8; 18];
                            reply[0] = RSP_OK;
                            reply[1] = ev.event_type;
                            let copy_len = ev.len as usize;
                            reply[2..2 + copy_len].copy_from_slice(&ev.data[..copy_len]);
                            ipc::reply(caller, &reply[..2 + copy_len]).ok();
                        }
                        None => {
                            ipc::reply(caller, &[RSP_NO_EVENT]).ok();
                        }
                    }
                }
            }

            CMD_INPUT_INJECT_TEST => {
                // Inject a synthetic key event for testing.
                // [CMD, flags:u8, keycode:u16 LE, modifiers:u8]
                let owner = unsafe { FOCUS_OWNER_PID };
                if owner != 0 {
                    let mut ev = QueuedEvent::empty();
                    ev.event_type = INPUT_TYPE_KEY;
                    let copy_len = ((msg.len as usize).saturating_sub(1)).min(EVENT_SIZE);
                    ev.data[..copy_len].copy_from_slice(&msg.data[1..1 + copy_len]);
                    ev.len = copy_len as u8;
                    queue_event(ev);
                    ipc::reply(caller, &[RSP_OK]).ok();
                } else {
                    ipc::reply(caller, &[RSP_NO_EVENT]).ok();
                }
            }

            _ => {
                ipc::reply(caller, &[0xFF]).ok();
            }
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"[INPUT] PANIC!\n");
    loop {
        core::hint::spin_loop();
    }
}
