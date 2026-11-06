//! Infer — end-to-end AI inference demonstrator (SYNTHOS-073)
//!
//! Runs a 2-layer relu MLP that solves XOR, executed ENTIRELY
//! through the silicon monomer's verified kernels:
//!
//!   layer 1:  h = relu(W1 · x + b1)   W1 = [[1,1],[1,1]], b1 = [0,-1]
//!   layer 2:  y = W2 · h + b2         W2 = [1,-2],         b2 = 0
//!
//! All weights and inputs are integer-valued, so every intermediate
//! is EXACTLY representable in f32 — the expected outputs are exact,
//! no tolerance needed. The point of the demonstrator: the full
//! chain (typed IPC -> silicon monomer -> bit-exact verified
//! operators) produces the mathematically correct result.
//!
//! XOR truth table through this network:
//!   s = x0 + x1;  h = [relu(s), relu(s-1)];  y = h0 - 2*h1
//!   (0,0) -> s=0 -> h=[0,0]   -> y = 0 - 0   = 0
//!   (0,1) -> s=1 -> h=[1,0]   -> y = 1 - 0   = 1
//!   (1,0) -> s=1 -> h=[1,0]   -> y = 1 - 0   = 1
//!   (1,1) -> s=2 -> h=[2,1]   -> y = 2 - 2   = 0
//!
//! Protocol: see monomers/silicon/src/main.rs (two request
//! messages + one reply per task).

#![no_std]
#![no_main]

use libsynthos::{process, ipc, services};
use libsynthos::types::ProcessId;

const CMD_SUBMIT: u8 = 1;
const CMD_SUBMIT_CONT: u8 = 2;

const OP_MATMUL22: u8 = 1;
const OP_AXPY8: u8 = 2;
const OP_RELU8: u8 = 3;

const STATUS_OK: u8 = 0;

const SLOTS_PER_MSG: usize = 15;

/// Submit one task to silicon. vals = 30 f32 payload slots.
/// Returns the result values (up to 15) on success.
fn submit(op: u8, vals: &[f32; 2 * SLOTS_PER_MSG]) -> Option<[f32; 15]> {
    let silicon = match services::lookup(b"silicon") {
        Ok(pid) => pid,
        Err(_) => {
            process::debug_print(b"[INFER] FAIL: silicon service not found\n").ok();
            return None;
        }
    };
    let silicon = ProcessId::new(silicon);

    let mut msg1 = [0u8; 64];
    msg1[0] = CMD_SUBMIT;
    msg1[1] = op;
    for i in 0..SLOTS_PER_MSG {
        put_f32(&mut msg1, i, vals[i]);
    }
    // The protocol is send-header, send-payload, receive-reply
    if ipc::send(silicon, &msg1).is_err() {
        process::debug_print(b"[INFER] FAIL: send msg1\n").ok();
        return None;
    }

    let mut msg2 = [0u8; 64];
    msg2[0] = CMD_SUBMIT_CONT;
    for i in 0..SLOTS_PER_MSG {
        put_f32(&mut msg2, i, vals[SLOTS_PER_MSG + i]);
    }
    if ipc::send(silicon, &msg2).is_err() {
        process::debug_print(b"[INFER] FAIL: send msg2\n").ok();
        return None;
    }

    let reply = match ipc::receive() {
        Ok(r) => r,
        Err(_) => {
            process::debug_print(b"[INFER] FAIL: receive\n").ok();
            return None;
        }
    };
    if reply.data[0] != STATUS_OK {
        process::debug_print(b"[INFER] FAIL: status=").ok();
        let mut c = [b'0' + reply.data[0], b'\n'];
        process::debug_print(&c).ok();
        return None;
    }
    let count = reply.data[1] as usize;
    let mut out = [0.0f32; 15];
    for i in 0..count.min(15) {
        out[i] = read_f32(&reply.data, i)?;
    }
    Some(out)
}

fn put_f32(buf: &mut [u8], slot: usize, v: f32) {
    let base = 4 + slot * 4;
    let b = v.to_le_bytes();
    buf[base] = b[0];
    buf[base + 1] = b[1];
    buf[base + 2] = b[2];
    buf[base + 3] = b[3];
}

fn read_f32(data: &[u8], slot: usize) -> Option<f32> {
    let base = 4 + slot * 4;
    if base + 4 > data.len() {
        return None;
    }
    Some(f32::from_le_bytes([
        data[base], data[base + 1], data[base + 2], data[base + 3],
    ]))
}

/// One forward pass through the MLP for input (x0, x1).
/// Returns y, or None on any protocol/execution failure.
fn forward(x0: f32, x1: f32) -> Option<f32> {
    let zero = [0.0f32; 2 * SLOTS_PER_MSG];

    // Layer 1, step 1: p = W1 · x   (x in column 0 of a 2x2)
    //   A = [[1,1],[1,1]], B = [[x0,0],[x1,0]]  ->  p[0][0] = p[1][0] = s
    let mut vals = zero;
    vals[0] = 1.0; vals[1] = 1.0;      // A row 0
    vals[2] = 1.0; vals[3] = 1.0;      // A row 1
    vals[4] = x0;  vals[5] = 0.0;      // B row 0
    vals[6] = x1;  vals[7] = 0.0;      // B row 1
    let p = submit(OP_MATMUL22, &vals)?;
    let s = p[0]; // p[0][0] = x0 + x1

    // Layer 1, step 2: q = p + 1 · b1   (b1 = [0,-1] in first two slots)
    let mut vals = zero;
    vals[0] = 1.0;                      // scale
    vals[1] = s;    vals[2] = s;        // a = [s, s]
    vals[9] = 0.0;  vals[10] = -1.0;    // b = [0, -1]
    let q = submit(OP_AXPY8, &vals)?;

    // Layer 1, step 3: h = relu(q)
    let mut vals = zero;
    vals[0] = q[0]; vals[1] = q[1];
    let h = submit(OP_RELU8, &vals)?;

    // Layer 2: y = W2 · h   (W2 = [1,-2] as row 0 of A, h in column 0)
    let mut vals = zero;
    vals[0] = 1.0;  vals[1] = -2.0;    // A row 0 = [1, -2]
    vals[2] = 0.0;  vals[3] = 0.0;     // A row 1
    vals[4] = h[0]; vals[5] = 0.0;     // B row 0 = [h0, 0]
    vals[6] = h[1]; vals[7] = 0.0;     // B row 1 = [h1, 0]
    let y = submit(OP_MATMUL22, &vals)?;

    Some(y[0]) // y[0][0] = h0 - h1
}

fn print_tag(tag: &[u8]) {
    process::debug_print(tag).ok();
}

fn print_f32(v: f32) {
    // Integer-valued results only (XOR MLP): print as integer part
    let i = v as i64;
    let mut buf = [0u8; 12];
    let mut pos = buf.len();
    let mut val = i;
    let neg = val < 0;
    if neg {
        val = -val;
    }
    if val == 0 {
        pos -= 1;
        buf[pos] = b'0';
    }
    while val > 0 && pos > 0 {
        pos -= 1;
        buf[pos] = b'0' + (val % 10) as u8;
        val /= 10;
    }
    if neg && pos > 0 {
        pos -= 1;
        buf[pos] = b'-';
    }
    process::debug_print(&buf[pos..]).ok();
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print_tag(b"[INFER] XOR MLP via silicon (verified kernels)\n");

    let cases: [(f32, f32, f32); 4] = [
        (0.0, 0.0, 0.0),
        (0.0, 1.0, 1.0),
        (1.0, 0.0, 1.0),
        (1.0, 1.0, 0.0),
    ];

    let mut passes = 0;
    for (x0, x1, want) in cases {
        let y = match forward(x0, x1) {
            Some(y) => y,
            None => {
                print_tag(b"[INFER] FAIL: protocol error on case (");
                print_f32(x0);
                print_tag(b",");
                print_f32(x1);
                print_tag(b")\n");
                process::exit(1);
            }
        };
        let ok = (y - want).abs() <= 0.0; // exact arithmetic
        print_tag(b"[INFER] XOR(");
        print_f32(x0);
        print_tag(b",");
        print_f32(x1);
        print_tag(b") = ");
        print_f32(y);
        if ok {
            print_tag(b"  PASS\n");
            passes += 1;
        } else {
            print_tag(b"  FAIL (expected ");
            print_f32(want);
            print_tag(b")\n");
        }
    }

    if passes == 4 {
        print_tag(b"[INFER] ALL 4 CASES PASS - verified inference pipeline OK\n");
        process::exit(0);
    } else {
        print_tag(b"[INFER] FAILURES DETECTED\n");
        process::exit(1);
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[INFER] PANIC!\n").ok();
    loop { core::hint::spin_loop(); }
}
