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
//! Protocol: see monomers/silicon/src/main.rs (one request
//! message + one reply per task — atomic, interleave-safe).

#![no_std]
#![no_main]

use libsynthos::types::ProcessId;
use libsynthos::{ipc, memory, process, services};

const CMD_SUBMIT: u8 = 1;
const CMD_TENSOR_ALLOC: u8 = 3;
const CMD_TENSOR_FREE: u8 = 4;
const CMD_MATMUL: u8 = 5;
const CMD_LINEAR_RELU: u8 = 6;

const OP_MATMUL22: u8 = 1;
const OP_AXPY4: u8 = 2;
const OP_RELU4: u8 = 3;

/// Client-side mapping base for silicon region tensors
const REGION_MAP_BASE: u64 = 0x6F00_0300_0000;
const PAGE_SIZE: usize = 4096;

/// Look up the silicon service with a bounded retry: silicon may
/// be spawned in the same disk wave as this program and start
/// later (plain programs have no service-graph ordering). Yield
/// between attempts so the executor can get scheduled.
fn silicon_pid() -> Option<ProcessId> {
    for _ in 0..200 {
        if let Ok(pid) = services::lookup(b"silicon") {
            return Some(ProcessId::new(pid));
        }
        process::yield_now();
    }
    None
}

/// A mapped silicon region tensor (client side).
struct MappedTensor {
    vaddr: u64,
    rows: usize,
    cols: usize,
    handle: u32,
}

impl MappedTensor {
    fn get(&self, r: usize, c: usize) -> f32 {
        unsafe {
            core::ptr::read_volatile((self.vaddr + ((r * self.cols + c) * 4) as u64) as *const f32)
        }
    }
    fn set(&self, r: usize, c: usize, v: f32) {
        unsafe {
            core::ptr::write_volatile(
                (self.vaddr + ((r * self.cols + c) * 4) as u64) as *mut f32,
                v,
            )
        }
    }
}

/// Allocate a region tensor from silicon and map it locally.
fn tensor_alloc(rows: usize, cols: usize) -> Option<MappedTensor> {
    let silicon = silicon_pid()?;
    let mut msg = [0u8; 64];
    msg[0] = CMD_TENSOR_ALLOC;
    msg[2..4].copy_from_slice(&(rows as u16).to_le_bytes());
    msg[4..6].copy_from_slice(&(cols as u16).to_le_bytes());
    ipc::send(silicon, &msg).ok()?;
    let reply = ipc::receive().ok()?;
    if reply.data[0] != STATUS_OK {
        return None;
    }
    let cap_idx = reply.data[1] as u64;
    let pages = u16::from_le_bytes([reply.data[2], reply.data[3]]) as usize;
    let phys_page =
        u32::from_le_bytes([reply.data[4], reply.data[5], reply.data[6], reply.data[7]]);
    let handle = u32::from_le_bytes([reply.data[8], reply.data[9], reply.data[10], reply.data[11]]);

    // Map the pages at our own address (compositor-surface pattern)
    let vaddr = REGION_MAP_BASE + (handle as u64) * 0x10_0000;
    for p in 0..pages {
        memory::map_page(
            vaddr + (p * PAGE_SIZE) as u64,
            phys_page as u64 + p as u64,
            0x8000000000000007,
            cap_idx,
        )
        .ok()?;
    }
    Some(MappedTensor {
        vaddr,
        rows,
        cols,
        handle,
    })
}

fn tensor_free(t: &MappedTensor) {
    let silicon = match silicon_pid() {
        Some(pid) => pid,
        None => return,
    };
    let mut msg = [0u8; 64];
    msg[0] = CMD_TENSOR_FREE;
    msg[4..8].copy_from_slice(&t.handle.to_le_bytes());
    let _ = ipc::send(silicon, &msg);
    let _ = ipc::receive();
}

/// out = A·B via silicon's tiled region matmul.
fn region_matmul(a: &MappedTensor, b: &MappedTensor, out: &MappedTensor) -> bool {
    let silicon = match silicon_pid() {
        Some(pid) => pid,
        None => return false,
    };
    let mut msg = [0u8; 64];
    msg[0] = CMD_MATMUL;
    msg[2..6].copy_from_slice(&a.handle.to_le_bytes());
    msg[6..10].copy_from_slice(&b.handle.to_le_bytes());
    msg[10..14].copy_from_slice(&out.handle.to_le_bytes());
    msg[14..16].copy_from_slice(&(a.rows as u16).to_le_bytes());
    msg[16..18].copy_from_slice(&(b.cols as u16).to_le_bytes());
    msg[18..20].copy_from_slice(&(a.cols as u16).to_le_bytes());
    if ipc::send(silicon, &msg).is_err() {
        print_tag(b"[INFER] linear-relu: send failed\n");
        return false;
    }
    match ipc::receive() {
        Ok(r) => {
            if r.data[0] != STATUS_OK {
                print_tag(b"[INFER] linear-relu: status=");
                let mut c = [b'0' + r.data[0] % 10, b'\n'];
                process::debug_print(&c).ok();
            }
            r.data[0] == STATUS_OK
        }
        Err(_) => {
            print_tag(b"[INFER] linear-relu: receive failed\n");
            false
        }
    }
}

/// out = relu(W·x + b) via silicon's fused region op.
fn region_linear_relu(
    w: &MappedTensor,
    x: &MappedTensor,
    b: &MappedTensor,
    out: &MappedTensor,
) -> bool {
    let silicon = match silicon_pid() {
        Some(pid) => pid,
        None => return false,
    };
    let mut msg = [0u8; 64];
    msg[0] = CMD_LINEAR_RELU;
    msg[2..6].copy_from_slice(&w.handle.to_le_bytes());
    msg[6..10].copy_from_slice(&x.handle.to_le_bytes());
    msg[10..14].copy_from_slice(&b.handle.to_le_bytes());
    msg[14..18].copy_from_slice(&out.handle.to_le_bytes());
    msg[18..20].copy_from_slice(&(w.rows as u16).to_le_bytes());
    msg[20..22].copy_from_slice(&(w.cols as u16).to_le_bytes());
    if ipc::send(silicon, &msg).is_err() {
        return false;
    }
    match ipc::receive() {
        Ok(r) => r.data[0] == STATUS_OK,
        Err(_) => false,
    }
}

/// Region-tensor test: exercises multi-tile matmul (k=130 spans
/// 3 tiles of 64) and multi-strip linear-relu (m=70 spans 2
/// strips). Integer-valued patterns make expected results exact.
fn region_tensor_test() -> bool {
    print_tag(b"[INFER] Region tensor test (tiled kernels)\n");

    // --- MATMUL: A(5x130) · B(130x7) ---
    let a = match tensor_alloc(5, 130) {
        Some(t) => t,
        None => {
            print_tag(b"[INFER] FAIL: alloc A\n");
            return false;
        }
    };
    let b = match tensor_alloc(130, 7) {
        Some(t) => t,
        None => {
            print_tag(b"[INFER] FAIL: alloc B\n");
            return false;
        }
    };
    let out = match tensor_alloc(5, 7) {
        Some(t) => t,
        None => {
            print_tag(b"[INFER] FAIL: alloc out\n");
            return false;
        }
    };
    // Integer-valued patterns
    for r in 0..5 {
        for c in 0..130 {
            a.set(r, c, (((r * 7 + c) % 11) as i32 - 5) as f32);
        }
    }
    for r in 0..130 {
        for c in 0..7 {
            b.set(r, c, (((r * 3 + c * 5) % 13) as i32 - 6) as f32);
        }
    }
    if !region_matmul(&a, &b, &out) {
        print_tag(b"[INFER] FAIL: region matmul\n");
        return false;
    }
    // Verify against a local naive computation (exact: integers)
    let mut matmul_ok = true;
    'outer: for i in 0..5 {
        for j in 0..7 {
            let mut want = 0.0f32;
            for kk in 0..130 {
                want += a.get(i, kk) * b.get(kk, j);
            }
            if (out.get(i, j) - want).abs() > 0.0 {
                matmul_ok = false;
                break 'outer;
            }
        }
    }
    if matmul_ok {
        print_tag(b"[INFER] tiled matmul 5x130x7: PASS\n");
    } else {
        print_tag(b"[INFER] tiled matmul 5x130x7: FAIL\n");
    }

    // --- LINEAR_RELU: W(70x130) x(130x1) + b(70x1) ---
    let w = match tensor_alloc(70, 130) {
        Some(t) => t,
        None => {
            print_tag(b"[INFER] FAIL: alloc W\n");
            return false;
        }
    };
    let x = match tensor_alloc(130, 1) {
        Some(t) => t,
        None => {
            print_tag(b"[INFER] FAIL: alloc x\n");
            return false;
        }
    };
    let bias = match tensor_alloc(70, 1) {
        Some(t) => t,
        None => {
            print_tag(b"[INFER] FAIL: alloc b\n");
            return false;
        }
    };
    let y = match tensor_alloc(70, 1) {
        Some(t) => t,
        None => {
            print_tag(b"[INFER] FAIL: alloc y\n");
            return false;
        }
    };
    for r in 0..70 {
        for c in 0..130 {
            w.set(r, c, (((r * 5 + c * 3) % 17) as i32 - 8) as f32);
        }
        bias.set(r, 0, ((r % 7) as i32 - 3) as f32);
    }
    for r in 0..130 {
        x.set(r, 0, (((r * 11) % 19) as i32 - 9) as f32);
    }
    if !region_linear_relu(&w, &x, &bias, &y) {
        print_tag(b"[INFER] FAIL: region linear-relu\n");
        return false;
    }
    let mut lin_ok = true;
    'outer2: for i in 0..70 {
        let mut want = 0.0f32;
        for kk in 0..130 {
            want += w.get(i, kk) * x.get(kk, 0);
        }
        want += bias.get(i, 0);
        if want < 0.0 {
            want = 0.0;
        }
        if (y.get(i, 0) - want).abs() > 0.0 {
            lin_ok = false;
            break 'outer2;
        }
    }
    if lin_ok {
        print_tag(b"[INFER] linear-relu 70x130: PASS\n");
    } else {
        print_tag(b"[INFER] linear-relu 70x130: FAIL\n");
    }

    tensor_free(&a);
    tensor_free(&b);
    tensor_free(&out);
    tensor_free(&w);
    tensor_free(&x);
    tensor_free(&bias);
    tensor_free(&y);

    matmul_ok && lin_ok
}

const STATUS_OK: u8 = 0;

const SLOTS_PER_MSG: usize = 15;

/// Submit one task to silicon. vals = 15 f32 payload slots.
/// Returns the result values (up to 15) on success.
fn submit(op: u8, vals: &[f32; SLOTS_PER_MSG]) -> Option<[f32; 15]> {
    let silicon = match silicon_pid() {
        Some(pid) => pid,
        None => {
            process::debug_print(b"[INFER] FAIL: silicon service not found\n").ok();
            return None;
        }
    };

    // One atomic task message
    let mut msg = [0u8; 64];
    msg[0] = CMD_SUBMIT;
    msg[1] = op;
    for i in 0..SLOTS_PER_MSG {
        put_f32(&mut msg, i, vals[i]);
    }
    if ipc::send(silicon, &msg).is_err() {
        process::debug_print(b"[INFER] FAIL: send\n").ok();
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
        data[base],
        data[base + 1],
        data[base + 2],
        data[base + 3],
    ]))
}

/// One forward pass through the MLP for input (x0, x1).
/// Returns y, or None on any protocol/execution failure.
fn forward(x0: f32, x1: f32) -> Option<f32> {
    let zero = [0.0f32; SLOTS_PER_MSG];

    // Layer 1, step 1: p = W1 · x   (x in column 0 of a 2x2)
    //   A = [[1,1],[1,1]], B = [[x0,0],[x1,0]]  ->  p[0][0] = p[1][0] = s
    let mut vals = zero;
    vals[0] = 1.0;
    vals[1] = 1.0; // A row 0
    vals[2] = 1.0;
    vals[3] = 1.0; // A row 1
    vals[4] = x0;
    vals[5] = 0.0; // B row 0
    vals[6] = x1;
    vals[7] = 0.0; // B row 1
    let p = submit(OP_MATMUL22, &vals)?;
    let s = p[0]; // p[0][0] = x0 + x1

    // Layer 1, step 2: q = p + 1 · b1   (b1 = [0,-1] in first two slots)
    let mut vals = zero;
    vals[0] = 1.0; // scale
    vals[1] = s;
    vals[2] = s; // a = [s, s]
    vals[5] = 0.0;
    vals[6] = -1.0; // b = [0, -1]
    let q = submit(OP_AXPY4, &vals)?;

    // Layer 1, step 3: h = relu(q)
    let mut vals = zero;
    vals[0] = q[0];
    vals[1] = q[1];
    let h = submit(OP_RELU4, &vals)?;

    // Layer 2: y = W2 · h   (W2 = [1,-2] as row 0 of A, h in column 0)
    let mut vals = zero;
    vals[0] = 1.0;
    vals[1] = -2.0; // A row 0 = [1, -2]
    vals[2] = 0.0;
    vals[3] = 0.0; // A row 1
    vals[4] = h[0];
    vals[5] = 0.0; // B row 0 = [h0, 0]
    vals[6] = h[1];
    vals[7] = 0.0; // B row 1 = [h1, 0]
    let y = submit(OP_MATMUL22, &vals)?;

    Some(y[0]) // y[0][0] = h0 - h1
}

fn print_tag(tag: &[u8]) {
    process::debug_print(tag).ok();
}

fn print_num(n: u64) {
    if n == 0 {
        print_tag(b"0");
        return;
    }
    let mut buf = [0u8; 20];
    let mut i = 20usize;
    let mut v = n;
    while v > 0 {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    process::debug_print(&buf[i..]).ok();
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

// ===========================================================================
// MNIST — real trained model (SYNTHOS-076 slice D)
//
// A 784 -> 48 -> 10 relu MLP trained offline on MNIST (97.1% test
// accuracy; training script and provenance: data/train.py). The
// weights and 12 labeled test vectors are embedded via
// include_bytes (data/mnist_blob.bin, 186 KiB) and inference runs
// through silicon's region ops:
//   layer 1: h    = relu(W1·x + b1)        CMD_LINEAR_RELU (48x784)
//   layer 2: logits = W2a·haug             CMD_MATMUL (10x49 · 49x1)
//            with the bias folded: haug = [h; 1], W2a = [W2 | b2]
// Classification: argmax(logits).
//
// Blob layout v2 (little-endian f32 unless noted):
//   W1: 48*784, b1: 48, W2: 10*48, b2: 10, N: u32,
//   then N x (784 pixels, label: u32, host_pred: u32,
//             10 reference logits f32)
//
// OUTPUT VERIFICATION: the reference logits are the HOST-ORACLE
// (numpy, full precision at train time). The OS-side logits must
// match within LOGIT_TOLERANCE — the dual-pipeline reduction
// applied at the system boundary: numpy is to silicon what the
// verified CPU kernel is to the HAL. Argmax agreement alone is
// weak evidence (models are noise-robust); logit equivalence is
// the strong claim.
// ===========================================================================

/// Max |SynthOS logit - host reference logit|. Justification:
/// f32 accumulation over 784 terms in different orders (numpy
/// BLAS vs tiled kernels) deviates ~1e-4..1e-3; classification
/// margins are 3.5-12. A gross bug (transposed/misparsed weights)
// produces O(1)+ deviations — three orders above this bound.
const LOGIT_TOLERANCE: f32 = 0.01;

const MNIST_HIDDEN: usize = 48;
const MNIST_BLOB: &[u8] = include_bytes!("../data/mnist_blob.bin");

const MNIST_W1_OFF: usize = 0;
const MNIST_B1_OFF: usize = MNIST_W1_OFF + MNIST_HIDDEN * 784 * 4;
const MNIST_W2_OFF: usize = MNIST_B1_OFF + MNIST_HIDDEN * 4;
const MNIST_B2_OFF: usize = MNIST_W2_OFF + 10 * MNIST_HIDDEN * 4;
const MNIST_N_OFF: usize = MNIST_B2_OFF + 10 * 4;
const MNIST_VEC_OFF: usize = MNIST_N_OFF + 4;

fn blob_f32(off: usize) -> f32 {
    f32::from_le_bytes([
        MNIST_BLOB[off],
        MNIST_BLOB[off + 1],
        MNIST_BLOB[off + 2],
        MNIST_BLOB[off + 3],
    ])
}

fn blob_u32(off: usize) -> u32 {
    u32::from_le_bytes([
        MNIST_BLOB[off],
        MNIST_BLOB[off + 1],
        MNIST_BLOB[off + 2],
        MNIST_BLOB[off + 3],
    ])
}

fn mnist_test() -> bool {
    print_tag(b"[INFER] MNIST 784x48x10 (trained offline, 97.1% test acc)\n");

    let n_vec = blob_u32(MNIST_N_OFF) as usize;

    // Region tensors
    let w1 = match tensor_alloc(MNIST_HIDDEN, 784) {
        Some(t) => t,
        None => {
            print_tag(b"[INFER] FAIL: alloc W1\n");
            return false;
        }
    };
    let b1r = match tensor_alloc(MNIST_HIDDEN, 1) {
        Some(t) => t,
        None => {
            print_tag(b"[INFER] FAIL: alloc b1\n");
            return false;
        }
    };
    let x = match tensor_alloc(784, 1) {
        Some(t) => t,
        None => {
            print_tag(b"[INFER] FAIL: alloc x\n");
            return false;
        }
    };
    let h = match tensor_alloc(MNIST_HIDDEN, 1) {
        Some(t) => t,
        None => {
            print_tag(b"[INFER] FAIL: alloc h\n");
            return false;
        }
    };
    // Layer 2 with folded bias: W2a = [W2 | b2] (10 x 49),
    // haug = [h; 1] (49 x 1)
    let w2a = match tensor_alloc(10, MNIST_HIDDEN + 1) {
        Some(t) => t,
        None => {
            print_tag(b"[INFER] FAIL: alloc W2a\n");
            return false;
        }
    };
    let haug = match tensor_alloc(MNIST_HIDDEN + 1, 1) {
        Some(t) => t,
        None => {
            print_tag(b"[INFER] FAIL: alloc haug\n");
            return false;
        }
    };
    let logits = match tensor_alloc(10, 1) {
        Some(t) => t,
        None => {
            print_tag(b"[INFER] FAIL: alloc logits\n");
            return false;
        }
    };

    // Load weights (one-time)
    for r in 0..MNIST_HIDDEN {
        for c in 0..784 {
            w1.set(r, c, blob_f32(MNIST_W1_OFF + (r * 784 + c) * 4));
        }
        b1r.set(r, 0, blob_f32(MNIST_B1_OFF + r * 4));
    }
    for r in 0..10 {
        for c in 0..MNIST_HIDDEN {
            w2a.set(r, c, blob_f32(MNIST_W2_OFF + (r * MNIST_HIDDEN + c) * 4));
        }
        w2a.set(r, MNIST_HIDDEN, blob_f32(MNIST_B2_OFF + r * 4));
    }

    // Run the test vectors (v2: pixels, label, host_pred, 10 refs)
    let vec_stride = 784 * 4 + 4 + 4 + 10 * 4;
    let mut correct = 0usize;
    let mut max_dev: f32 = 0.0;
    for i in 0..n_vec {
        let voff = MNIST_VEC_OFF + i * vec_stride;
        // Write the image into x
        for p in 0..784 {
            x.set(p, 0, blob_f32(voff + p * 4));
        }
        let label = blob_u32(voff + 784 * 4);
        let host_pred = blob_u32(voff + 784 * 4 + 4);
        let ref_off = voff + 784 * 4 + 8;

        // Layer 1: h = relu(W1·x + b1)
        if !region_linear_relu(&w1, &x, &b1r, &h) {
            print_tag(b"[INFER] FAIL: layer 1\n");
            return false;
        }
        // Augment h with the constant 1
        for p in 0..MNIST_HIDDEN {
            haug.set(p, 0, h.get(p, 0));
        }
        haug.set(MNIST_HIDDEN, 0, 1.0);
        // Layer 2: logits = W2a · haug
        if !region_matmul(&w2a, &haug, &logits) {
            print_tag(b"[INFER] FAIL: layer 2\n");
            return false;
        }
        // Argmax
        let mut best = 0usize;
        let mut best_v = f32::NEG_INFINITY;
        for d in 0..10 {
            let v = logits.get(d, 0);
            if v > best_v {
                best_v = v;
                best = d;
            }
        }

        // OUTPUT VERIFICATION: compare all 10 logits against the
        // host reference (the strong check — argmax alone would
        // pass a corrupted-but-noise-robust pipeline)
        let mut dev_ok = true;
        let mut vec_max: f32 = 0.0;
        for d in 0..10 {
            let diff = (logits.get(d, 0) - blob_f32(ref_off + d * 4)).abs();
            if diff > vec_max {
                vec_max = diff;
            }
            if diff > LOGIT_TOLERANCE {
                dev_ok = false;
            }
        }
        if vec_max > max_dev {
            max_dev = vec_max;
        }

        print_tag(b"[INFER] MNIST ");
        print_num(i as u64);
        print_tag(b": pred ");
        print_num(best as u64);
        print_tag(b" label ");
        print_num(label as u64);
        print_tag(b" dev ");
        print_num((vec_max * 100000.0) as u64);
        print_tag(b"e-5");
        if best as u32 == label && best as u32 == host_pred && dev_ok {
            print_tag(b"  PASS\n");
            correct += 1;
        } else {
            if !dev_ok {
                print_tag(b"  FAIL (logit deviation above tolerance)\n");
            } else {
                print_tag(b"  FAIL\n");
            }
        }
    }

    print_tag(b"[INFER] MNIST result: ");
    print_num(correct as u64);
    print_tag(b"/");
    print_num(n_vec as u64);
    print_tag(b" correct, max logit deviation ");
    print_num((max_dev * 100000.0) as u64);
    print_tag(b"e-5 (tolerance ");
    print_num((LOGIT_TOLERANCE * 100000.0) as u64);
    print_tag(b"e-5)\n");

    tensor_free(&w1);
    tensor_free(&b1r);
    tensor_free(&x);
    tensor_free(&h);
    tensor_free(&w2a);
    tensor_free(&haug);
    tensor_free(&logits);

    correct == n_vec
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

    let xor_ok = passes == 4;
    if xor_ok {
        print_tag(b"[INFER] ALL 4 CASES PASS - verified inference pipeline OK\n");
    } else {
        print_tag(b"[INFER] FAILURES DETECTED\n");
    }

    let region_ok = region_tensor_test();
    let mnist_ok = mnist_test();

    if xor_ok && region_ok && mnist_ok {
        print_tag(b"[INFER] ALL TESTS PASS\n");
        process::exit(0);
    } else {
        print_tag(b"[INFER] FAILURES DETECTED\n");
        process::exit(1);
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[INFER] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
