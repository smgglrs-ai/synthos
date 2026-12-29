//! Silicon — the AI workload executor monomer (SYNTHOS-073)
//!
//! Registers as "silicon" service. Executes inference operator
//! tasks on CPU using the VERIFIED dual-pipeline kernels from
//! catalyst-verified (bit-exact fast path: matmul_fast, add_scaled,
//! relu — see operators_fast.rs for the equivalence proofs).
//!
//! Protocol (this monomer owns it — no shared IDL):
//!   A task is ONE request message and ONE reply — atomic per IPC
//!   message, immune to interleaving when multiple clients submit
//!   concurrently:
//!     msg:   [CMD_SUBMIT, op, pad, pad, f32 x 15]
//!     reply: [STATUS, result_count, pad, pad, f32 x 15]
//!
//!   Ops:
//!     OP_MATMUL22: out = A(2x2) x B(2x2). Inputs: A's 4 values,
//!                  then B's 4 values. Reply: 4 result values.
//!     OP_AXPY4:    out = a + s*b over 4 elements. Inputs: s,
//!                  then a's 4 values, then b's 4 values.
//!                  Reply: 4 values.
//!     OP_RELU4:    out = relu(x) over 4 elements. Reply: 4 values.
//!
//! Scheduling discipline: single-threaded FIFO service — fair by
//! construction; the contract any future multi-queue/accelerated
//! executor must keep is model-checked in formal/tla/
//! SiliconScheduler.tla (no loss, no duplication, tenant
//! isolation, eventual completion under weak fairness).
//!
//! REGION TENSORS (phase 3): large tensors live in shared-memory
//! regions created by silicon (SYS_SHM_CREATE) and shared with
//! clients via derived capabilities — the compositor-surface
//! pattern. Clients map the pages at their own address and read/
//! write directly. Large matmuls over regions are TILED through
//! the verified 4096-element kernels: every arithmetic operation
//! still executes inside catalyst-verified code.
//!
//!   CMD_TENSOR_ALLOC {rows:u16, cols:u16}
//!       -> {status, cap_idx, pages:u16, phys_page:u32, handle:u32}
//!   CMD_TENSOR_FREE {handle:u32}
//!   CMD_MATMUL {hA, hB, hOut:u32} {m, n, k:u16}   out = A·B
//!   CMD_LINEAR_RELU {hW, hX, hB, hOut:u32} {m, k:u16}
//!       out = relu(W·x + b), x: k×1, b: m×1, out: m×1
//!
//! Tensors are statics, not stack locals: Tensor2 is 16 KiB and
//! monomer stacks are shallow.

#![no_std]
#![no_main]

use catalyst_verified::operators;
use catalyst_verified::operators_fast;
use catalyst_verified::tensor::Tensor2;
use libsynthos::types::ProcessId;
use libsynthos::{capabilities, ipc, memory, process, services};

// ---------------------------------------------------------------------------
// Protocol constants
// ---------------------------------------------------------------------------

const CMD_SUBMIT: u8 = 1; // complete task in one message
const CMD_TENSOR_ALLOC: u8 = 3; // region tensor allocation
const CMD_TENSOR_FREE: u8 = 4; // region tensor release
const CMD_MATMUL: u8 = 5; // tiled region matmul
const CMD_LINEAR_RELU: u8 = 6; // fused linear layer + relu

const OP_MATMUL22: u8 = 1;
const OP_AXPY4: u8 = 2;
const OP_RELU4: u8 = 3;

/// Region tensor capacity of the executor.
const MAX_REGIONS: usize = 16;
/// Verified-kernel tile edge (64*64 = 4096 = MAX_TENSOR_ELEMS).
const TILE: usize = 64;
/// Server-side mapping base for regions (own address space).
const REGION_VADDR_BASE: u64 = 0x6F00_0200_0000;
const PAGE_SIZE: usize = 4096;

const STATUS_OK: u8 = 0;
const STATUS_BAD_OP: u8 = 1;
const STATUS_BAD_PAYLOAD: u8 = 2;
const STATUS_INTERNAL: u8 = 3;

// AcceleratorInterface HAL protocol (owned by accel-hal)
const ACCEL_CMD_I8_MATMUL: u8 = 1;
const ACCEL_CMD_CONT: u8 = 2;

/// Result of an accelerated matmul attempt.
enum AccelResult {
    /// HAL result, already checked against the local oracle
    Verified([[i32; 2]; 2]),
    /// HAL unavailable or ineligible inputs — caller uses local path
    Unavailable,
    /// HAL produced a result that DISAGREED with the oracle.
    /// The mismatch is logged; the caller must use the oracle.
    Mismatch,
}

/// Offload a 2x2 integer-valued matmul to the HAL, then VERIFY the
/// answer against the local float fast path before trusting it
/// (verify-then-trust: an accelerator is never trusted blindly).
fn accel_matmul22_checked(a: &[[f32; 2]; 2], b: &[[f32; 2]; 2]) -> AccelResult {
    let accel = match services::lookup(b"accel") {
        Ok(pid) => ProcessId::new(pid),
        Err(_) => return AccelResult::Unavailable,
    };

    // Eligibility: the int8 path (unit scale) is exact only on the
    // integer domain within i8 range
    for r in 0..2 {
        for c in 0..2 {
            let (av, bv) = (a[r][c], b[r][c]);
            // Core-safe integrality check (f32::fract is
            // std-only): on |v| <= 127, integer-valued floats
            // round-trip through i32 exactly; NaN fails the range
            // check via the comparison, and NaN != anything here
            let int_ok = |v: f32| v >= -127.0 && v <= 127.0 && v == (v as i32) as f32;
            if !int_ok(av) || !int_ok(bv) {
                return AccelResult::Unavailable;
            }
        }
    }

    // Submit: A operands, then B operands
    let mut msg1 = [0u8; 64];
    msg1[0] = ACCEL_CMD_I8_MATMUL;
    for r in 0..2 {
        for c in 0..2 {
            msg1[4 + r * 2 + c] = a[r][c] as i8 as u8;
        }
    }
    if ipc::send(accel, &msg1).is_err() {
        return AccelResult::Unavailable;
    }
    let mut msg2 = [0u8; 64];
    msg2[0] = ACCEL_CMD_CONT;
    for r in 0..2 {
        for c in 0..2 {
            msg2[4 + r * 2 + c] = b[r][c] as i8 as u8;
        }
    }
    if ipc::send(accel, &msg2).is_err() {
        return AccelResult::Unavailable;
    }
    let reply = match ipc::receive() {
        Ok(r) => r,
        Err(_) => return AccelResult::Unavailable,
    };
    if reply.data[0] != STATUS_OK {
        return AccelResult::Unavailable;
    }

    // Decode the i32 accumulators
    let mut res = [[0i32; 2]; 2];
    for i in 0..4 {
        let base = 4 + i * 4;
        res[i / 2][i % 2] = i32::from_le_bytes([
            reply.data[base],
            reply.data[base + 1],
            reply.data[base + 2],
            reply.data[base + 3],
        ]);
    }

    // VERIFY against the local oracle (float fast path on the same
    // integer values — exact arithmetic, exact comparison)
    for r in 0..2 {
        for c in 0..2 {
            let oracle = a[r][0] * b[0][c] + a[r][1] * b[1][c];
            if res[r][c] as f32 != oracle {
                process::debug_print(
                    b"[SILICON] ACCEL MISMATCH - using verified oracle
",
                )
                .ok();
                return AccelResult::Mismatch;
            }
        }
    }
    AccelResult::Verified(res)
}

/// f32 payload slots per message (60 of the 64 bytes)
const SLOTS_PER_MSG: usize = 15;

// ---------------------------------------------------------------------------
// Task buffers (statics: 3 x 16 KiB)
// ---------------------------------------------------------------------------

static mut TASK_A: Tensor2 = Tensor2 {
    rows: 2,
    cols: 2,
    stride: 2,
    data: [0.0; catalyst_verified::tensor::MAX_TENSOR_ELEMS],
};
static mut TASK_B: Tensor2 = Tensor2 {
    rows: 2,
    cols: 2,
    stride: 2,
    data: [0.0; catalyst_verified::tensor::MAX_TENSOR_ELEMS],
};
static mut TASK_OUT: Tensor2 = Tensor2 {
    rows: 2,
    cols: 2,
    stride: 2,
    data: [0.0; catalyst_verified::tensor::MAX_TENSOR_ELEMS],
};

// Vector-op buffers (elementwise ops over 8 values = 2x4 shape)
// B-transpose buffer for the fast matmul (row-dot form needs B^T)
static mut TASK_BT: Tensor2 = Tensor2 {
    rows: 2,
    cols: 2,
    stride: 2,
    data: [0.0; catalyst_verified::tensor::MAX_TENSOR_ELEMS],
};

// Vector-op buffers (elementwise ops over 4 values = 2x2 shape)
static mut VEC_A: Tensor2 = Tensor2 {
    rows: 2,
    cols: 2,
    stride: 2,
    data: [0.0; catalyst_verified::tensor::MAX_TENSOR_ELEMS],
};
static mut VEC_B: Tensor2 = Tensor2 {
    rows: 2,
    cols: 2,
    stride: 2,
    data: [0.0; catalyst_verified::tensor::MAX_TENSOR_ELEMS],
};
static mut VEC_OUT: Tensor2 = Tensor2 {
    rows: 2,
    cols: 2,
    stride: 2,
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
        data[base],
        data[base + 1],
        data[base + 2],
        data[base + 3],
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

/// Task payload: 15 f32 slots from the single request message.
struct Payload {
    vals: [f32; SLOTS_PER_MSG],
}

fn decode_payload(msg: &[u8]) -> Option<Payload> {
    let mut vals = [0.0f32; SLOTS_PER_MSG];
    for i in 0..SLOTS_PER_MSG {
        vals[i] = read_f32(msg, i)?;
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
                // transpose B once, then contiguous row-dot products.
                // This is the ORACLE: always computed locally.
                if !operators_fast::transpose(&TASK_B, &mut TASK_BT) {
                    return Err(STATUS_INTERNAL);
                }
                if !operators_fast::matmul_fast(&TASK_A, &TASK_BT, &mut TASK_OUT) {
                    process::debug_print(b"[SILICON] matmul_fast failed\n").ok();
                    return Err(STATUS_INTERNAL);
                }

                // Accelerator offload (verify-then-trust): try the
                // HAL; if it agrees with the oracle we know the
                // accelerated path is live and correct; if not, the
                // oracle result stands. Either way the reply below
                // carries the VERIFIED value.
                let af = [[p.vals[0], p.vals[1]], [p.vals[2], p.vals[3]]];
                let bf = [[p.vals[4], p.vals[5]], [p.vals[6], p.vals[7]]];
                let mut used_accel = false;
                match accel_matmul22_checked(&af, &bf) {
                    AccelResult::Verified(res) => {
                        // Cross-check passed: HAL result == oracle.
                        // Report the oracle values (already in
                        // TASK_OUT) and note the accelerator ran.
                        let _ = res;
                        used_accel = true;
                    }
                    AccelResult::Mismatch => {
                        // Logged in accel_matmul22_checked; the
                        // oracle result in TASK_OUT is used.
                    }
                    AccelResult::Unavailable => {}
                }

                let mut out = [0.0f32; 15];
                for i in 0..4 {
                    out[i] = TASK_OUT.get(i / 2, i % 2).unwrap_or(0.0);
                }
                if used_accel {
                    process::debug_print(b"[SILICON] accel verified\n").ok();
                }
                Ok((4, out))
            }
            OP_AXPY4 => {
                // vals[0] = s, vals[1..5] = a, vals[5..9] = b
                let s = p.vals[0];
                for r in 0..2 {
                    for c in 0..2 {
                        if !VEC_A.set(r, c, p.vals[1 + r * 2 + c]) {
                            return Err(STATUS_INTERNAL);
                        }
                        if !VEC_B.set(r, c, p.vals[5 + r * 2 + c]) {
                            return Err(STATUS_INTERNAL);
                        }
                    }
                }
                if !operators::add_scaled(&VEC_A, s, &VEC_B, &mut VEC_OUT) {
                    return Err(STATUS_INTERNAL);
                }
                let mut out = [0.0f32; 15];
                for i in 0..4 {
                    out[i] = VEC_OUT.get(i / 2, i % 2).unwrap_or(0.0);
                }
                Ok((4, out))
            }
            OP_RELU4 => {
                for r in 0..2 {
                    for c in 0..2 {
                        if !VEC_A.set(r, c, p.vals[r * 2 + c]) {
                            return Err(STATUS_INTERNAL);
                        }
                    }
                }
                if !operators::relu(&VEC_A, &mut VEC_OUT) {
                    return Err(STATUS_INTERNAL);
                }
                let mut out = [0.0f32; 15];
                for i in 0..4 {
                    out[i] = VEC_OUT.get(i / 2, i % 2).unwrap_or(0.0);
                }
                Ok((4, out))
            }
            _ => Err(STATUS_BAD_OP),
        }
    }
}

// ---------------------------------------------------------------------------
// Region tensors (phase 3) — shared-memory backed
// ---------------------------------------------------------------------------

struct TensorRegion {
    handle: u32, // monotonic handle (slots are reused on free,
    // so lookup must match by handle, not index)
    rows: usize,
    cols: usize,
    pages: usize,
    phys_base: u64, // physical base for capability derivation
    vaddr: u64,     // server-side mapping
    cap_idx: u64,   // server's region capability
    active: bool,
}

impl TensorRegion {
    const fn empty() -> Self {
        TensorRegion {
            handle: 0,
            rows: 0,
            cols: 0,
            pages: 0,
            phys_base: 0,
            vaddr: 0,
            cap_idx: 0,
            active: false,
        }
    }
}

static mut REGIONS: [TensorRegion; MAX_REGIONS] = [const { TensorRegion::empty() }; MAX_REGIONS];
static mut NEXT_HANDLE: u32 = 1;
static mut NEXT_VADDR: u64 = REGION_VADDR_BASE;

fn region(handle: u32) -> Option<usize> {
    if handle == 0 {
        return None;
    }
    // Match by stored handle: slots are reused after FREE, so the
    // handle-to-slot mapping is NOT handle-1 in general (the
    // region-tensor test frees its regions before MNIST allocates)
    unsafe { REGIONS.iter().position(|r| r.active && r.handle == handle) }
}

/// Read one f32 from a region (server-side mapping).
fn region_read_f32(r: &TensorRegion, row: usize, col: usize) -> f32 {
    let off = (row * r.cols + col) * 4;
    unsafe { core::ptr::read_volatile((r.vaddr + off as u64) as *const f32) }
}

/// Write one f32 into a region.
fn region_write_f32(r: &TensorRegion, row: usize, col: usize, v: f32) {
    let off = (row * r.cols + col) * 4;
    unsafe { core::ptr::write_volatile((r.vaddr + off as u64) as *mut f32, v) }
}

fn handle_tensor_alloc(client_pid: u64, rows: u16, cols: u16) -> [u8; 64] {
    let mut reply = [0u8; 64];
    let (rows, cols) = (rows as usize, cols as usize);
    if rows == 0 || cols == 0 {
        reply[0] = STATUS_BAD_PAYLOAD;
        return reply;
    }
    let elems = match (rows as u64).checked_mul(cols as u64) {
        Some(e) if e <= 16 * 1024 * 1024 => e, // sanity cap: 16M f32
        _ => {
            reply[0] = STATUS_BAD_PAYLOAD;
            return reply;
        }
    };
    let pages = ((elems * 4) as usize + PAGE_SIZE - 1) / PAGE_SIZE;

    let slot = unsafe { REGIONS.iter().position(|r| !r.active) };
    let slot = match slot {
        Some(i) => i,
        None => {
            reply[0] = STATUS_INTERNAL;
            return reply;
        }
    };

    let vaddr = unsafe { NEXT_VADDR };
    // Create the region: kernel maps it into us at vaddr
    let (cap_idx, phys_base) =
        match memory::shm_create(vaddr, pages as u64).map(|(c, p)| (c as u64, p)) {
            Ok(r) => r,
            Err(_) => {
                reply[0] = STATUS_INTERNAL;
                return reply;
            }
        };
    unsafe {
        NEXT_VADDR += (pages as u64) * PAGE_SIZE as u64;
    }

    let handle = unsafe {
        let h = NEXT_HANDLE;
        NEXT_HANDLE += 1;
        h
    };
    unsafe {
        REGIONS[slot] = TensorRegion {
            handle,
            rows,
            cols,
            pages,
            phys_base,
            vaddr,
            cap_idx,
            active: true,
        };
    }

    // Zero the region (fresh shm pages may not be zeroed for us)
    for row in 0..rows {
        for col in 0..cols {
            region_write_f32(unsafe { &REGIONS[slot] }, row, col, 0.0);
        }
    }

    // Derive a read-write capability for the client
    let client_cap = match capabilities::derive(cap_idx, 3, client_pid) {
        Ok(idx) => idx,
        Err(_) => {
            // Roll back the region
            unsafe {
                REGIONS[slot] = TensorRegion::empty();
            }
            reply[0] = STATUS_INTERNAL;
            return reply;
        }
    };

    // Reply: [status, cap_idx, pages:u16, phys_page:u32, handle:u32]
    reply[0] = STATUS_OK;
    reply[1] = client_cap as u8;
    reply[2] = (pages & 0xFF) as u8;
    reply[3] = (pages >> 8) as u8;
    let pp = (phys_base / PAGE_SIZE as u64) as u32;
    reply[4..8].copy_from_slice(&pp.to_le_bytes());
    reply[8..12].copy_from_slice(&handle.to_le_bytes());
    reply
}

fn handle_tensor_free(handle: u32) -> [u8; 64] {
    let mut reply = [0u8; 64];
    match region(handle) {
        Some(idx) => unsafe {
            REGIONS[idx] = TensorRegion::empty();
            reply[0] = STATUS_OK;
        },
        None => reply[0] = STATUS_BAD_PAYLOAD,
    }
    reply
}

/// Load a region tile into a verified Tensor2.
/// Tile covers rows r0..r0+tr, cols c0..c0+tc of the region.
fn load_tile(
    r: &TensorRegion,
    r0: usize,
    c0: usize,
    tr: usize,
    tc: usize,
    buf: &mut Tensor2,
) -> bool {
    let mut t = match Tensor2::zeros(tr, tc) {
        Some(t) => t,
        None => return false,
    };
    for i in 0..tr {
        for j in 0..tc {
            let v = region_read_f32(r, r0 + i, c0 + j);
            if !t.set(i, j, v) {
                return false;
            }
        }
    }
    *buf = t;
    true
}

/// Store a Tensor2 tile back into a region.
fn store_tile(r: &TensorRegion, r0: usize, c0: usize, t: &Tensor2) -> bool {
    for i in 0..t.rows() {
        for j in 0..t.cols() {
            let v = match t.get(i, j) {
                Some(v) => v,
                None => return false,
            };
            region_write_f32(r, r0 + i, c0 + j, v);
        }
    }
    true
}

/// Tiled matmul over regions: out = A·B, where A: m×k, B: k×n.
///
/// Every arithmetic operation executes inside the VERIFIED
/// kernels (Tensor2 is capped at 4096 elements, so large
/// matrices are processed as 64x64 tiles; accumulation across
/// k-tiles uses add_scaled — fixed evaluation order).
fn handle_matmul(h_a: u32, h_b: u32, h_out: u32, m: u16, n: u16, k: u16) -> [u8; 64] {
    let mut reply = [0u8; 64];
    let (m, n, k) = (m as usize, n as usize, k as usize);
    let (ia, ib, io) = match (region(h_a), region(h_b), region(h_out)) {
        (Some(a), Some(b), Some(o)) => (a, b, o),
        _ => {
            reply[0] = STATUS_BAD_PAYLOAD;
            return reply;
        }
    };
    unsafe {
        let (ra, rb, ro) = (&REGIONS[ia], &REGIONS[ib], &REGIONS[io]);
        // Shape validation against the allocated regions
        if ra.rows != m
            || ra.cols != k
            || rb.rows != k
            || rb.cols != n
            || ro.rows != m
            || ro.cols != n
        {
            reply[0] = STATUS_BAD_PAYLOAD;
            return reply;
        }

        let mut a_tile = Tensor2::zeros(1, 1).unwrap();
        let mut b_tile = Tensor2::zeros(1, 1).unwrap();
        let mut out_tile = Tensor2::zeros(1, 1).unwrap();
        let mut acc_tile = Tensor2::zeros(1, 1).unwrap();

        let mut i0 = 0;
        while i0 < m {
            let tm = core::cmp::min(TILE, m - i0);
            let mut j0 = 0;
            while j0 < n {
                let tn = core::cmp::min(TILE, n - j0);
                // Accumulator for this output tile
                if Tensor2::zeros(tm, tn).is_none() {
                    reply[0] = STATUS_INTERNAL;
                    return reply;
                }
                out_tile = Tensor2::zeros(tm, tn).unwrap();
                let mut k0 = 0;
                while k0 < k {
                    let tk = core::cmp::min(TILE, k - k0);
                    if !load_tile(ra, i0, k0, tm, tk, &mut a_tile)
                        || !load_tile(rb, k0, j0, tk, tn, &mut b_tile)
                    {
                        reply[0] = STATUS_INTERNAL;
                        return reply;
                    }
                    // Verified kernel: product tile
                    if Tensor2::zeros(tm, tn).is_none() {
                        reply[0] = STATUS_INTERNAL;
                        return reply;
                    }
                    acc_tile = Tensor2::zeros(tm, tn).unwrap();
                    if !operators_fast::matmul_blocked(&a_tile, &b_tile, &mut acc_tile) {
                        reply[0] = STATUS_INTERNAL;
                        return reply;
                    }
                    // Verified kernel: accumulate across k-tiles
                    // (no aliasing: accumulate into a swap buffer)
                    if Tensor2::zeros(tm, tn).is_none() {
                        reply[0] = STATUS_INTERNAL;
                        return reply;
                    }
                    let mut tmp = Tensor2::zeros(tm, tn).unwrap();
                    if !operators::add_scaled(&out_tile, 1.0, &acc_tile, &mut tmp) {
                        reply[0] = STATUS_INTERNAL;
                        return reply;
                    }
                    core::mem::swap(&mut out_tile, &mut tmp);
                    k0 += TILE;
                }
                if !store_tile(ro, i0, j0, &out_tile) {
                    reply[0] = STATUS_INTERNAL;
                    return reply;
                }
                j0 += TILE;
            }
            i0 += TILE;
        }
    }
    reply[0] = STATUS_OK;
    reply
}

/// Fused linear layer over regions: out = relu(W·x + b),
/// W: m×k, x: k×1, b: m×1, out: m×1. Built from the same tiled
/// verified kernels.
fn handle_linear_relu(h_w: u32, h_x: u32, h_b: u32, h_out: u32, m: u16, k: u16) -> [u8; 64] {
    let mut reply = [0u8; 64];
    let (m, k) = (m as usize, k as usize);
    let (iw, ix, ib, io) = match (region(h_w), region(h_x), region(h_b), region(h_out)) {
        (Some(w), Some(x), Some(b), Some(o)) => (w, x, b, o),
        _ => {
            process::debug_print(b"[SILICON] linear-relu: bad handle\n").ok();
            reply[0] = STATUS_BAD_PAYLOAD;
            return reply;
        }
    };
    unsafe {
        let (rw, rx, rb, ro) = (&REGIONS[iw], &REGIONS[ix], &REGIONS[ib], &REGIONS[io]);
        if rw.rows != m
            || rw.cols != k
            || rx.rows != k
            || rx.cols != 1
            || rb.rows != m
            || rb.cols != 1
            || ro.rows != m
            || ro.cols != 1
        {
            process::debug_print(b"[SILICON] linear-relu: shape mismatch\n").ok();
            reply[0] = STATUS_BAD_PAYLOAD;
            return reply;
        }

        // Process W in row strips: strip × x = partial column,
        // then + b, relu, store. Strips keep tiles within 4096.
        let mut w_tile = Tensor2::zeros(1, 1).unwrap();
        let mut x_tile = Tensor2::zeros(1, 1).unwrap();
        let mut prod = Tensor2::zeros(1, 1).unwrap();
        let mut bias = Tensor2::zeros(1, 1).unwrap();
        let mut res = Tensor2::zeros(1, 1).unwrap();

        let mut i0 = 0;
        while i0 < m {
            let tm = core::cmp::min(TILE, m - i0);
            let mut k0 = 0;
            // y_strip accumulates W_strip · x over k tiles
            if Tensor2::zeros(tm, 1).is_none() {
                reply[0] = STATUS_INTERNAL;
                return reply;
            }
            let mut y_strip = Tensor2::zeros(tm, 1).unwrap();
            while k0 < k {
                let tk = core::cmp::min(TILE, k - k0);
                if !load_tile(rw, i0, k0, tm, tk, &mut w_tile)
                    || !load_tile(rx, k0, 0, tk, 1, &mut x_tile)
                {
                    reply[0] = STATUS_INTERNAL;
                    return reply;
                }
                if Tensor2::zeros(tm, 1).is_none() {
                    reply[0] = STATUS_INTERNAL;
                    return reply;
                }
                prod = Tensor2::zeros(tm, 1).unwrap();
                if !operators_fast::matmul_blocked(&w_tile, &x_tile, &mut prod) {
                    reply[0] = STATUS_INTERNAL;
                    return reply;
                }
                if Tensor2::zeros(tm, 1).is_none() {
                    reply[0] = STATUS_INTERNAL;
                    return reply;
                }
                let mut tmp = Tensor2::zeros(tm, 1).unwrap();
                if !operators::add_scaled(&y_strip, 1.0, &prod, &mut tmp) {
                    reply[0] = STATUS_INTERNAL;
                    return reply;
                }
                core::mem::swap(&mut y_strip, &mut tmp);
                k0 += TILE;
            }
            // + b, relu
            if !load_tile(rb, i0, 0, tm, 1, &mut bias) {
                reply[0] = STATUS_INTERNAL;
                return reply;
            }
            if Tensor2::zeros(tm, 1).is_none() {
                reply[0] = STATUS_INTERNAL;
                return reply;
            }
            res = Tensor2::zeros(tm, 1).unwrap();
            if !operators::add_scaled(&y_strip, 1.0, &bias, &mut res) {
                reply[0] = STATUS_INTERNAL;
                return reply;
            }
            if Tensor2::zeros(tm, 1).is_none() {
                reply[0] = STATUS_INTERNAL;
                return reply;
            }
            let mut rel = Tensor2::zeros(tm, 1).unwrap();
            if !operators::relu(&res, &mut rel) {
                reply[0] = STATUS_INTERNAL;
                return reply;
            }
            core::mem::swap(&mut res, &mut rel);
            if !store_tile(ro, i0, 0, &res) {
                reply[0] = STATUS_INTERNAL;
                return reply;
            }
            i0 += TILE;
        }
    }
    reply[0] = STATUS_OK;
    reply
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

    // FIFO service loop: one task = one atomic message
    loop {
        let msg = match ipc::receive() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let sender = ProcessId::new(msg.from);

        let cmd = msg.data[0];
        if cmd != CMD_SUBMIT {
            // Region-tensor commands
            let reply = match cmd {
                CMD_TENSOR_ALLOC => {
                    let rows = u16::from_le_bytes([msg.data[2], msg.data[3]]);
                    let cols = u16::from_le_bytes([msg.data[4], msg.data[5]]);
                    handle_tensor_alloc(msg.from, rows, cols)
                }
                CMD_TENSOR_FREE => {
                    let h =
                        u32::from_le_bytes([msg.data[4], msg.data[5], msg.data[6], msg.data[7]]);
                    handle_tensor_free(h)
                }
                CMD_MATMUL => {
                    let ha =
                        u32::from_le_bytes([msg.data[2], msg.data[3], msg.data[4], msg.data[5]]);
                    let hb =
                        u32::from_le_bytes([msg.data[6], msg.data[7], msg.data[8], msg.data[9]]);
                    let ho = u32::from_le_bytes([
                        msg.data[10],
                        msg.data[11],
                        msg.data[12],
                        msg.data[13],
                    ]);
                    let m = u16::from_le_bytes([msg.data[14], msg.data[15]]);
                    let n = u16::from_le_bytes([msg.data[16], msg.data[17]]);
                    let k = u16::from_le_bytes([msg.data[18], msg.data[19]]);
                    handle_matmul(ha, hb, ho, m, n, k)
                }
                CMD_LINEAR_RELU => {
                    let hw =
                        u32::from_le_bytes([msg.data[2], msg.data[3], msg.data[4], msg.data[5]]);
                    let hx =
                        u32::from_le_bytes([msg.data[6], msg.data[7], msg.data[8], msg.data[9]]);
                    let hb = u32::from_le_bytes([
                        msg.data[10],
                        msg.data[11],
                        msg.data[12],
                        msg.data[13],
                    ]);
                    let ho = u32::from_le_bytes([
                        msg.data[14],
                        msg.data[15],
                        msg.data[16],
                        msg.data[17],
                    ]);
                    let m = u16::from_le_bytes([msg.data[18], msg.data[19]]);
                    let k = u16::from_le_bytes([msg.data[20], msg.data[21]]);
                    handle_linear_relu(hw, hx, hb, ho, m, k)
                }
                _ => {
                    let mut r = [0u8; 64];
                    r[0] = STATUS_BAD_OP;
                    r
                }
            };
            ipc::send(sender, &reply).ok();
            continue;
        }
        let op = msg.data[1];

        let task_id = unsafe {
            let t = NEXT_TASK_ID;
            NEXT_TASK_ID += 1;
            t
        };
        let _ = task_id; // (ids model-checked in SiliconScheduler.tla)

        let reply = match decode_payload(&msg.data) {
            None => make_reply(STATUS_BAD_PAYLOAD, 0, &[0.0; 15]),
            Some(p) => match execute(op, &p) {
                Ok((count, vals)) => make_reply(STATUS_OK, count, &vals),
                Err(status) => make_reply(status, 0, &[0.0; 15]),
            },
        };

        // Deliver the result to the submitting tenant only
        ipc::send(sender, &reply).ok();
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[SILICON] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
