//! Patch agent — SYNTHOS-086 slice (c2c).
//!
//! The user-space half of the patched-image rotation gauntlet:
//!
//!   1. stage the SIGNED gen2 kernel image (embedded at build
//!      time — the RT-gauntlet include_bytes pattern, see the
//!      lu_supervisor) via the staging syscall: the kernel
//!      verifies the ML-DSA-44 signature (fail-closed), copies
//!      the sections onto cell 1's grant, and builds the image's
//!      own PML4 (loader/cell_image.rs);
//!   2. request the rotation: the kernel runs the full rotation
//!      sequence (quiesce-ack -> state reset -> trampoline slot
//!      override -> re-SIPI) and cell 1 reboots INTO THE GEN2
//!      IMAGE — its serial marker ("CELL 1: PATCHED IMAGE online")
//!      proves different code is running on the rotated core.
//!
//! The agent itself is UNSIGNED (like every example — absent
//! manifest = unrestricted); the IMAGE it embeds is signed. A
//! corrupted or unsigned embedded image is refused by the kernel
//! and the old image keeps running (the fail-closed path).
//!
//! Build order matters (scripts/test-cells.sh): the gen2 poly is
//! built from a `--features gen2` catalyst BEFORE this crate
//! compiles, because the poly is embedded via include_bytes!.

#![no_std]
#![no_main]

use libsynthos::{process, services};

/// The signed gen2 catalyst image (built by scripts/test-cells.sh
/// from `cargo build --features gen2` + polymer-link --sign).
/// (include_bytes is relative to THIS file: src/ -> patch_agent ->
/// live-upgrade -> examples -> repo root.)
const GEN2_POLY: &[u8] = include_bytes!("../../../../catalyst-gen2.poly");

fn print(s: &[u8]) {
    process::debug_print(s).ok();
}

fn print_u64_mid(prefix: &[u8], v: u64, suffix: &[u8]) {
    let mut buf = [0u8; 24];
    let mut i = buf.len();
    let mut n = v;
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    print(prefix);
    print(&buf[i..]);
    print(suffix);
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    // Give the rest of the boot a moment to settle (the primer
    // spawns us from the standard disk during discovery).
    process::sleep(50);

    print_u64_mid(
        b"PATCHAGENT: staging gen2 image (",
        GEN2_POLY.len() as u64,
        b" bytes)\n",
    );

    match services::stage_cell_image(GEN2_POLY) {
        Ok(()) => {
            print(b"PATCHAGENT: image staged - requesting cell rotation\n");
            match services::rotate_cell() {
                Ok(()) => {
                    print(b"PATCHAGENT: rotation complete (gen2 image live on cell 1)\n");
                }
                Err(_) => {
                    print(b"PATCHAGENT: ROTATE_FAILED (rotation sequence failed)\n");
                }
            }
        }
        Err(_) => {
            // Fail-closed: the old image keeps running.
            print(b"PATCHAGENT: STAGE_FAILED (image rejected - rotation skipped)\n");
        }
    }

    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"PATCHAGENT: PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
