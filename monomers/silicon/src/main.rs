//! Silicon — the AI workload executor monomer (SYNTHOS-073)
//!
//! Registers as "silicon" service. Executes inference operator
//! tasks on CPU using the VERIFIED dual-pipeline kernels from
//! catalyst-verified (bit-exact fast path: matmul_fast, add_scaled,
//! relu — see operators_fast.rs for the equivalence proofs).
//!
//! Protocol (this monomer owns it — no shared IDL):
//!   A task is TWO request messages followed by ONE reply:
//!     msg1: [CMD_SUBMIT, op, pad, pad, f32 x 15]   (62 bytes used)
//!     msg2: [CMD_SUBMIT_CONT, f32 x 15]            (61 bytes used)
//!     reply: [STATUS, result_count, pad, pad, f32 x 15]
//!
//!   Ops:
//!     OP_MATMUL22: out = A(2x2) x B(2x2). Inputs: A's 4 values,
//!                  then B's 4 values (msg1), unused slots ignored.
//!                  Reply: 4 result values.
//!     OP_AXPY8:    out = a + s*b over 8 elements. Inputs: s, then
//!                  a's 8 values, then b's 8 values. Reply: 8 values.
//!     OP_RELU8:    out = relu(x) over 8 elements. Reply: 8 values.
//!
//! Scheduling discipline: single-threaded FIFO service — fair by
//! construction; the contract any future multi-queue/accelerated
//! executor must keep is model-checked in formal/tla/
//! SiliconScheduler.tla (no loss, no duplication, tenant
//! isolation, eventual completion under weak fairness).
//!
//! Tensors are statics, not stack locals: Tensor2 is 16 KiB and
//! monomer stacks are shallow.

#![no_std]
#![no_main]

use libsynthos::{process, ipc, services};
use libsynthos::types::ProcessId;
use catalyst_verified::tensor::Tensor2;
use catalyst_verified::operators;
use catalyst_verified::operators_fast;

// ---------------------------------------------------------------------------
// Protocol constants
// ---------------------------------------------------------------------------

const CMD_SUBMIT: u8 = 1;       // task header + first payload chunk
const CMD_SUBMIT_CONT: u8 = 2;  // second payload chunk

const OP_MATMUL22: u8 = 1;
const OP_AXPY8: u8 = 2;
const OP_RELU8: u8 = 3;

const STATUS_OK: u8 = 0;
const STATUS_BAD_OP: u8 = 1;
const STATUS_BAD_PAYLOAD: u8 = 2;
const STATUS_INTERNAL: u8 = 3;

/// f32 slots per message (msg1 has 62 bytes after cmd/op/pad,
/// msg2 has 63 — both carry 15 f32 with slack)
const SLOTS_PER_MSG: usize = 15;

// ---------------------------------------------------------------------------
// Task buffers (statics: 3 x 16 KiB)
// ---------------------------------------------------------------------------

static mut TASK_A: Tensor2 = Tensor2 {
    rows: 2, cols: 2, stride: 2,
    data: [0.0; catalyst_verified::tensor::MAX_TENSOR_ELEMS],
};
static mut TASK_B: Tensor2 = Tensor2 {
    rows: 2, cols: 2, stride: 2,
    data: [0.0; catalyst_verified::tensor::MAX_TENSOR_ELEMS],
};
static mut TASK_OUT: Tensor2 = Tensor2 {
    rows: 2, cols: 2, stride: 2,
    data: [0.0; catalyst_verified::tensor::MAX_TENSOR_ELEMS],
};

// Vector-op buffers (elementwise ops over 8 values = 2x4 shape)
// B-transpose buffer for the fast matmul (row-dot form needs B^T)
static mut TASK_BT: Tensor2 = Tensor2 {
    rows: 2, cols: 2, stride: 2,
    data: [0.0; catalyst_verified::tensor::MAX_TENSOR_ELEMS],
};

// Vector-op buffers (elementwise ops over 8 values = 2x4 shape)
static mut VEC_A: Tensor2 = Tensor2 {
    rows: 2, cols: 4, stride: 4,
    data: [0.0; catalyst_verified::tensor::MAX_TENSOR_ELEMS],
};
static mut VEC_B: Tensor2 = Tensor2 {
    rows: 2, cols: 4, stride: 4,
    data: [0.0; catalyst_verified::tensor::MAX_TENSOR_ELEMS],
};
static mut VEC_OUT: Tensor2 = Tensor2 {
    rows: 2, cols: 4, stride: 4,
    data: [0.0; catalyst_verified::tensor::MAX_TENSOR_ELEMS],
};

static mut NEXT_TASK_ID: u32 = 1;

// ---------------------------------------------------------------------------
// Payload decoding helpers
// ---------------------------------------------------------------------------

/// Read f32 slot i from a message payload starting at byte offset.
fn read_f32(data: &[u8], slot: usize) -> Option<f32> {
    let base = 4 + slot * 4; // skip [cmd, op, pad, pad]
    if base + 4 > data.len() {
        return None;
    }
    Some(f32::from_le_bytes([
        data[base], data[base + 1], data[base + 2], data[base + 3],
    ]))
}

fn read_f32_cont(data: &[u8], slot: usize) -> Option<f32> {
    let base = 4 + slot * 4; // skip [cmd, pad, pad, pad]
    if base + 4 > data.len() {
        return None;
    }
    Some(f32::from_le_bytes([
        data[base], data[base + 1], data[base + 2], data[base + 3],
    ]))
}

fn put_f32(buf: &mut [u8], slot: usize, v: f32) {
    let base = 4 + slot * 4;
    let b = v.to_le_bytes();
    buf[base] = b[0];
    buf[base + 1] = b[1];
    buf[base + 2] = b[2];
    buf[base + 3] = b[3];
}

// ---------------------------------------------------------------------------
// Task execution — verified kernels only
// ---------------------------------------------------------------------------

/// Combined payload: 30 f32 slots across the two messages.
struct Payload {
    vals: [f32; 2 * SLOTS_PER_MSG],
}

fn decode_payload(msg1: &[u8], msg2: &[u8]) -> Option<Payload> {
    let mut vals = [0.0f32; 2 * SLOTS_PER_MSG];
    for i in 0..SLOTS_PER_MSG {
        vals[i] = read_f32(msg1, i)?;
        vals[SLOTS_PER_MSG + i] = read_f32_cont(msg2, i)?;
    }
    Some(Payload { vals })
}

fn execute(op: u8, p: &Payload) -> Result<(usize, [f32; 15]), u8> {
    unsafe {
        match op {
            OP_MATMUL22 => {
                // vals[0..4] = A, vals[4..8] = B
                for r in 0..2 {
                    for c in 0..2 {
                        if !TASK_A.set(r, c, p.vals[r * 2 + c]) {
                            process::debug_print(b"[SILICON] set A failed\n").ok();
                            return Err(STATUS_INTERNAL);
                        }
                        if !TASK_B.set(r, c, p.vals[4 + r * 2 + c]) {
                            return Err(STATUS_INTERNAL);
                        }
                    }
                }
                // Fast path (bit-exact to the reference — proven):
                // transpose B once, then contiguous row-dot products
                if !operators_fast::transpose(&TASK_B, &mut TASK_BT) {
                    return Err(STATUS_INTERNAL);
                }
                if !operators_fast::matmul_fast(&TASK_A, &TASK_BT, &mut TASK_OUT) {
                    process::debug_print(b"[SILICON] matmul_fast failed\n").ok();
                    return Err(STATUS_INTERNAL);
                }
                let mut out = [0.0f32; 15];
                for i in 0..4 {
                    out[i] = TASK_OUT.get(i / 2, i % 2).unwrap_or(0.0);
                }
                Ok((4, out))
            }
            OP_AXPY8 => {
                // vals[0] = s, vals[1..9] = a, vals[9..17] = b
                let s = p.vals[0];
                for r in 0..2 {
                    for c in 0..4 {
                        if !VEC_A.set(r, c, p.vals[1 + r * 4 + c]) {
                            return Err(STATUS_INTERNAL);
                        }
                        if !VEC_B.set(r, c, p.vals[9 + r * 4 + c]) {
                            return Err(STATUS_INTERNAL);
                        }
                    }
                }
                if !operators::add_scaled(&VEC_A, s, &VEC_B, &mut VEC_OUT) {
                    return Err(STATUS_INTERNAL);
                }
                let mut out = [0.0f32; 15];
                for i in 0..8 {
                    out[i] = VEC_OUT.get(i / 4, i % 4).unwrap_or(0.0);
                }
                Ok((8, out))
            }
            OP_RELU8 => {
                for r in 0..2 {
                    for c in 0..4 {
                        if !VEC_A.set(r, c, p.vals[r * 4 + c]) {
                            return Err(STATUS_INTERNAL);
                        }
                    }
                }
                if !operators::relu(&VEC_A, &mut VEC_OUT) {
                    return Err(STATUS_INTERNAL);
                }
                let mut out = [0.0f32; 15];
                for i in 0..8 {
                    out[i] = VEC_OUT.get(i / 4, i % 4).unwrap_or(0.0);
                }
                Ok((8, out))
            }
            _ => Err(STATUS_BAD_OP),
        }
    }
}

fn make_reply(status: u8, count: usize, vals: &[f32; 15]) -> [u8; 64] {
    let mut reply = [0u8; 64];
    reply[0] = status;
    reply[1] = count as u8;
    for i in 0..count.min(15) {
        put_f32(&mut reply, i, vals[i]);
    }
    reply
}

// ---------------------------------------------------------------------------
// Service loop
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[SILICON] Starting AI executor\n").ok();

    match services::register(b"silicon") {
        Ok(()) => process::debug_print(b"[SILICON] Registered as 'silicon'\n").ok(),
        Err(_) => {
            process::debug_print(b"[SILICON] FAIL: register\n").ok();
            process::exit(1);
        }
    };

    // FIFO service loop: one task = msg1 (header) + msg2 (payload)
    loop {
        // Phase 1: task header
        let msg1 = match ipc::receive() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let sender = ProcessId::new(msg1.from);

        if msg1.data[0] != CMD_SUBMIT {
            // Unknown command — error reply, no continuation expected
            ipc::send(sender, &make_reply(STATUS_BAD_OP, 0, &[0.0; 15])).ok();
            continue;
        }
        let op = msg1.data[1];

        // Phase 2: payload continuation
        let msg2 = match ipc::receive() {
            Ok(m) => m,
            Err(_) => continue,
        };
        if msg2.data[0] != CMD_SUBMIT_CONT {
            ipc::send(sender, &make_reply(STATUS_BAD_PAYLOAD, 0, &[0.0; 15])).ok();
            continue;
        }

        // Phase 3: decode + execute on verified kernels
        let task_id = unsafe {
            let t = NEXT_TASK_ID;
            NEXT_TASK_ID += 1;
            t
        };
        let _ = task_id; // (ids model-checked in SiliconScheduler.tla)

        let reply = match decode_payload(&msg1.data, &msg2.data) {
            None => make_reply(STATUS_BAD_PAYLOAD, 0, &[0.0; 15]),
            Some(p) => match execute(op, &p) {
                Ok((count, vals)) => make_reply(STATUS_OK, count, &vals),
                Err(status) => make_reply(status, 0, &[0.0; 15]),
            },
        };

        // Phase 4: deliver the result to the submitting tenant only
        ipc::send(sender, &reply).ok();
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[SILICON] PANIC!\n").ok();
    loop { core::hint::spin_loop(); }
}
