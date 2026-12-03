//! Migrant — SYNTHOS-086 slice (c3).
//!
//! The TRIVIAL PROCESS the migration slice scoped ("start with
//! a trivial process and NO state migration beyond it"): it
//! registers the service name b"migrant0" (so the patch agent
//! can resolve its PID) and then loops forever, printing one
//! heartbeat line and sleeping. The gauntlet's proof:
//!
//!   - "MIGRANT: alive" appears MULTIPLE times BEFORE the
//!     rotation (the process runs on cell 0);
//!   - the patch agent migrates it (stage -> migrate ->
//!     rotate), the replacement image registers it
//!     ("CELL 1: process N migrated in") and schedules it
//!     ("CELL 1: scheduled migrated process N");
//!   - "MIGRANT: alive" appears AFTER the rotation-complete
//!     line — the SAME process, on the SAME cr3, keeps running
//!     under the PATCHED kernel image.
//!
//! NO manifest (unsigned = unrestricted — the example-build
//! precedent). NO exit: the exit-path ownership of the
//! migrant's page tables (they live in cell 0's PT pool) is the
//! recorded honest gap — the process must never exit on the
//! new image in this slice's gauntlet.

#![no_std]
#![no_main]

use libsynthos::{process, services};

#[no_mangle]
pub extern "C" fn _start() -> ! {
    // Register the service name so the patch agent can find us.
    // (Registration lives on CELL 0's registry — the lookup is
    // a cell-0 operation, done before the migration.)
    if services::register(b"migrant0").is_err() {
        process::debug_print(b"MIGRANT: service registration FAILED\n").ok();
    }

    loop {
        process::debug_print(b"MIGRANT: alive\n").ok();
        // 100ms cadence (not 500ms): the gauntlet needs >= 2
        // pre-rotation lines deterministically — the patch agent's
        // stage->migrate->rotate sequence can complete in ~1s, and a
        // 500ms cadence raced it down to a single line.
        process::sleep(10);
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"MIGRANT: PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
