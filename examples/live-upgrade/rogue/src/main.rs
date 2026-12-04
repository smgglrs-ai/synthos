//! Rogue — SYNTHOS-086 slice (d2) NEGATIVE CONTROL.
//!
//! An UNPRIVILEGED program that attempts the live-patch control
//! plane directly: it sleeps past the boot/policy-server phase and
//! past the patch agent's registration window (the agent sleeps 50
//! ticks then registers; this sleeps 100), then calls rotate_cell()
//! WITHOUT ever registering as the patch authority. The (d2) gate
//! must refuse it:
//!
//!   Err(PermissionDenied) -> "ROGUE: rotation REFUSED (as it should be)"
//!   Ok                    -> "ROGUE: ROTATION SUCCEEDED — SECURITY HOLE" + exit(1)
//!   Err(other)            -> "ROGUE: NON-AUTHORITY error" + exit(1)
//!
//! The ERROR-CLASS check is load-bearing evidence: a bare Err()
//! could also come from the staged()-not-yet/false path
//! (ERR_INVALID_ARGUMENT), which would NOT prove the gate refused.
//! Only ERR_PERMISSION_DENIED proves the authority gate did the
//! refusing. (The kernel also prints "PATCH AUTHORITY: PID N
//! refused rotation" — direct COM1 writes can be dropped by UART
//! contention with the console server under heavy traffic, an
//! observed property of serial.rs's write_byte; the gauntlet
//! therefore does not hard-assert that line, the rogue's
//! error-class check is the deterministic evidence.)
//!
//! Ordering note (documented choice): the rogue does NOT need to
//! run after the agent — it never registers, so it cannot steal
//! the authority slot; and if its attempt raced ahead of the
//! agent's registration the gate still refuses (fail-closed on
//! the no-authority state). The 100-tick sleep simply places the
//! attempt in the interesting window: authority registered,
//! staging possibly already done — a refused ROTATION, not a
//! refused nothing-yet.
//!
//! NO manifest (unsigned = unrestricted — the example-build
//! precedent; that is the point of the control).

#![no_std]
#![no_main]

use libsynthos::types::SyscallError;
use libsynthos::{process, services};

#[no_mangle]
pub extern "C" fn _start() -> ! {
    // Let the boot settle past the policy-server phase and past
    // the patch agent's registration (it sleeps 50 ticks first).
    process::sleep(100);

    match services::rotate_cell() {
        Err(SyscallError::PermissionDenied) => {
            process::debug_print(b"ROGUE: rotation REFUSED (as it should be)\n").ok();
        }
        Ok(_) => {
            process::debug_print(b"ROGUE: ROTATION SUCCEEDED \xE2\x80\x94 SECURITY HOLE\n").ok();
            process::exit(1);
        }
        Err(_) => {
            // An error, but NOT the authority gate's — the refusal
            // evidence is inconclusive (e.g. nothing staged yet).
            process::debug_print(b"ROGUE: NON-AUTHORITY error (gate did not refuse)\n").ok();
            process::exit(1);
        }
    }

    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"ROGUE: PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
