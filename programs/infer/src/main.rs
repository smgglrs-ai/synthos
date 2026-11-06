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

use libsynthos::{process, ipc, services, memory};
use libsynthos::types::ProcessId;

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

/// A mapped silicon region tensor (client side).
struct MappedTensor {
    vaddr: u64,
    rows: usize,
    cols: usize,
    handle: u32,
}

impl MappedTensor {
    fn get(&self, r: usize, c: usize) -> f32 {
        unsafe { core::ptr::read_volatile((self.vaddr + ((r * self.cols + c) * 4) as u64) as *const f32) }
    }
    fn set(&self, r: usize, c: usize, v: f32) {
        unsafe { core::ptr::write_volatile((self.vaddr + ((r * self.cols + c) * 4) as u64) as *mut f32, v) }
    }
}

/// Allocate a region tensor from silicon and map it locally.
fn tensor_alloc(rows: usize, cols: usize) -> Option<MappedTensor> {
    let silicon = ProcessId::new(services::lookup(b"silicon").ok()?);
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
    let phys_page = u32::from_le_bytes([reply.data[4], reply.data[5], reply.data[6], reply.data[7]]);
    let handle = u32::from_le_bytes([reply.data[8], reply.data[9], reply.data[10], reply.data[11]]);

    // Map the pages at our own address (compositor-surface pattern)
    let vaddr = REGION_MAP_BASE + (handle as u64) * 0x10_0000;
    for p in 0..pages {
        memory::map_page(
            vaddr + (p * PAGE_SIZE) as u64,
            phys_page as u64 + p as u64,
            0x8000000000000007,
            cap_idx,
        ).ok()?;
    }
    Some(MappedTensor { vaddr, rows, cols, handle })
}

fn tensor_free(t: &MappedTensor) {
    let silicon = match services::lookup(b"silicon") {
        Ok(pid) => ProcessId::new(pid),
        Err(_) => return,
    };
    let mut msg = [0u8; 64];
    msg[0] = CMD_TENSOR_FREE;
    msg[4..8].copy_from_slice(&t.handle.to_le_bytes());
    let _ = ipc::send(silicon, &msg);
    let _ = ipc::receive();
}

/// out = A·B via silicon's tiled region matmul.
fn region_matmul(a: &MappedTensor, b: &MappedTensor, out: &MappedTensor) -> bool {
    let silicon = match services::lookup(b"silicon") {
        Ok(pid) => ProcessId::new(pid),
        Err(_) => return false,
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
        return false;
    }
    match ipc::receive() {
        Ok(r) => r.data[0] == STATUS_OK,
        Err(_) => false,
    }
}

/// out = relu(W·x + b) via silicon's fused region op.
fn region_linear_relu(w: &MappedTensor, x: &MappedTensor, b: &MappedTensor,
                      out: &MappedTensor) -> bool {
    let silicon = match services::lookup(b"silicon") {
        Ok(pid) => ProcessId::new(pid),
        Err(_) => return false,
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
        None => { print_tag(b"[INFER] FAIL: alloc A\n"); return false; }
    };
    let b = match tensor_alloc(130, 7) {
        Some(t) => t,
        None => { print_tag(b"[INFER] FAIL: alloc B\n"); return false; }
    };
    let out = match tensor_alloc(5, 7) {
        Some(t) => t,
        None => { print_tag(b"[INFER] FAIL: alloc out\n"); return false; }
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
        None => { print_tag(b"[INFER] FAIL: alloc W\n"); return false; }
    };
    let x = match tensor_alloc(130, 1) {
        Some(t) => t,
        None => { print_tag(b"[INFER] FAIL: alloc x\n"); return false; }
    };
    let bias = match tensor_alloc(70, 1) {
        Some(t) => t,
        None => { print_tag(b"[INFER] FAIL: alloc b\n"); return false; }
    };
    let y = match tensor_alloc(70, 1) {
        Some(t) => t,
        None => { print_tag(b"[INFER] FAIL: alloc y\n"); return false; }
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
        if want < 0.0 { want = 0.0; }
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
    let silicon = match services::lookup(b"silicon") {
        Ok(pid) => pid,
        Err(_) => {
            process::debug_print(b"[INFER] FAIL: silicon service not found\n").ok();
            return None;
        }
    };
    let silicon = ProcessId::new(silicon);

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
        data[base], data[base + 1], data[base + 2], data[base + 3],
    ]))
}

/// One forward pass through the MLP for input (x0, x1).
/// Returns y, or None on any protocol/execution failure.
fn forward(x0: f32, x1: f32) -> Option<f32> {
    let zero = [0.0f32; SLOTS_PER_MSG];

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
    vals[5] = 0.0;  vals[6] = -1.0;     // b = [0, -1]
    let q = submit(OP_AXPY4, &vals)?;

    // Layer 1, step 3: h = relu(q)
    let mut vals = zero;
    vals[0] = q[0]; vals[1] = q[1];
    let h = submit(OP_RELU4, &vals)?;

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

    let xor_ok = passes == 4;
    if xor_ok {
        print_tag(b"[INFER] ALL 4 CASES PASS - verified inference pipeline OK\n");
    } else {
        print_tag(b"[INFER] FAILURES DETECTED\n");
    }

    let region_ok = region_tensor_test();

    if xor_ok && region_ok {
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
    loop { core::hint::spin_loop(); }
}
