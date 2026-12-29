//! AcceleratorInterface HAL — SYNTHOS-073 phase 2 (SPEC.md §5.2)
//!
//! "Carbon Fiber" class hardware abstraction layer for compute
//! accelerators. ARCHITECTURAL RULES (SPEC.md):
//!   1. 100% of the unsafe code required to interface with
//!      GPUs/NPUs lives HERE (see backend/device.rs — currently
//!      an empty, audited quarantine; real MMIO arrives with
//!      hardware, following the UntypedRegion discipline of
//!      SYNTHOS-065).
//!   2. The HAL exposes a SAFE, typed API consumed ONLY by the
//!      silicon monomer. It never trusts, and is never trusted
//!      without verification: silicon checks every accelerated
//!      result against its verified CPU oracle before use
//!      (verify-then-trust offload).
//!
//! Backend: CPU (this implementation) — executes the VERIFIED
//! int8 kernels from catalyst-verified::operators_i8 (i8 operands,
//! i32 accumulation, Kani-proven equal to the float fast path on
//! the integer domain). The backend is selected at build time;
//! a device backend replaces `backend::cpu::i8_matmul` with a
//! driver call behind the same safe signature.
//!
//! Protocol (owned by this monomer):
//!   msg1:  [CMD_I8_MATMUL, pad, pad, pad, i8 x 15]  (A operands)
//!   msg2:  [CMD_CONT, pad, pad, pad, i8 x 15]       (B operands)
//!   reply: [STATUS, count, pad, pad, i32 x 15]      (raw i32
//!          accumulators, little-endian — requantization policy
//!          belongs to silicon, which must verify first)

#![no_std]
#![no_main]

// The unsafe quarantine. All device interaction code goes here
// and nowhere else. Audited with every change.
mod backend {
    pub mod device {
        //! Device backend — UN SAFE QUARANTINE (currently empty).
        //!
        //! When real accelerator hardware lands, all MMIO/DMA
        //! access lives in this module:
        //!   - map device regions via libsynthos::untyped
        //!     (UntypedRegion, SYNTHOS-065) — never raw pointers
        //!   - no pointer escapes: convert to values at the boundary
        //!   - every access goes through read_val/write_val
        //! The CPU backend below needs none of this, which is why
        //! the module compiles empty today.
    }

    pub mod cpu {
        //! CPU backend — pure safe Rust, verified kernels only.
        use catalyst_verified::operators_i8::{i8_matmul, Int32Mat, Int8Mat};

        /// Safe typed signature every backend must expose:
        /// 2x2 int8 matrix product with i32 accumulation.
        /// Returns None on shape mismatch (cannot happen for the
        /// fixed protocol shapes, but the API stays total).
        pub fn i8_matmul22(a: &[[i8; 2]; 2], b: &[[i8; 2]; 2]) -> Option<[[i32; 2]; 2]> {
            let mut a8 = Int8Mat::zeros(2, 2)?;
            let mut b8 = Int8Mat::zeros(2, 2)?;
            for r in 0..2 {
                for c in 0..2 {
                    // Protocol shapes are fixed 2x2; set cannot fail
                    // (bounds-checked kernels — see operators_i8)
                    if !a8.set(r, c, a[r][c]) || !b8.set(r, c, b[r][c]) {
                        return None;
                    }
                }
            }
            let mut out = Int32Mat::zeros(2, 2)?;
            if !i8_matmul(&a8, &b8, &mut out) {
                return None;
            }
            let mut res = [[0i32; 2]; 2];
            for r in 0..2 {
                for c in 0..2 {
                    res[r][c] = out.get(r, c)?;
                }
            }
            Some(res)
        }
    }
}

use libsynthos::types::ProcessId;
use libsynthos::{ipc, process, services};

const CMD_I8_MATMUL: u8 = 1;
const CMD_CONT: u8 = 2;

const STATUS_OK: u8 = 0;
const STATUS_BAD_PAYLOAD: u8 = 2;
const STATUS_INTERNAL: u8 = 3;

const SLOTS: usize = 15;

fn read_i8(data: &[u8], slot: usize) -> Option<i8> {
    let base = 4 + slot;
    if base >= data.len() {
        return None;
    }
    Some(data[base] as i8)
}

fn put_i32(buf: &mut [u8], slot: usize, v: i32) {
    let base = 4 + slot * 4;
    let b = v.to_le_bytes();
    buf[base] = b[0];
    buf[base + 1] = b[1];
    buf[base + 2] = b[2];
    buf[base + 3] = b[3];
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[ACCEL] AcceleratorInterface HAL (cpu backend)\n").ok();

    match services::register(b"accel") {
        Ok(()) => process::debug_print(b"[ACCEL] Registered as 'accel'\n").ok(),
        Err(_) => {
            process::debug_print(b"[ACCEL] FAIL: register\n").ok();
            process::exit(1);
        }
    };

    loop {
        // Request: two messages (A then B operands)
        let msg1 = match ipc::receive() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let sender = ProcessId::new(msg1.from);
        if msg1.data[0] != CMD_I8_MATMUL {
            let mut reply = [0u8; 64];
            reply[0] = STATUS_BAD_PAYLOAD;
            ipc::send(sender, &reply).ok();
            continue;
        }
        let msg2 = match ipc::receive() {
            Ok(m) => m,
            Err(_) => continue,
        };
        if msg2.data[0] != CMD_CONT {
            let mut reply = [0u8; 64];
            reply[0] = STATUS_BAD_PAYLOAD;
            ipc::send(sender, &reply).ok();
            continue;
        }

        // Decode operands (first 4 slots each)
        let mut a = [[0i8; 2]; 2];
        let mut b = [[0i8; 2]; 2];
        let mut ok = true;
        for r in 0..2 {
            for c in 0..2 {
                match read_i8(&msg1.data, r * 2 + c) {
                    Some(v) => a[r][c] = v,
                    None => ok = false,
                }
                match read_i8(&msg2.data, r * 2 + c) {
                    Some(v) => b[r][c] = v,
                    None => ok = false,
                }
            }
        }

        let mut reply = [0u8; 64];
        if !ok {
            reply[0] = STATUS_BAD_PAYLOAD;
        } else {
            // Execute on the backend (verified int8 kernels)
            match backend::cpu::i8_matmul22(&a, &b) {
                Some(res) => {
                    reply[0] = STATUS_OK;
                    reply[1] = 4; // 4 i32 results
                    for r in 0..2 {
                        for c in 0..2 {
                            put_i32(&mut reply, r * 2 + c, res[r][c]);
                        }
                    }
                }
                None => reply[0] = STATUS_INTERNAL,
            }
        }
        ipc::send(sender, &reply).ok();
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[ACCEL] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
