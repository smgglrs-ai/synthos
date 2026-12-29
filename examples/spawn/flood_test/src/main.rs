//! Process-limit flood test — SYNTHOS-080 slice (a)
//!
//! Auto-started (BootInfo PID 2) ONLY when FLOOD_TST.POLY is present
//! on the ESP (scripts/test-process-limit.sh builds such an ESP; the
//! standard boot test does not, so this never runs there).
//!
//! Spawns its embedded child (flood_child.poly, via include_bytes!)
//! in a loop until the kernel refuses. The only refusal cause is the
//! effective boot-derived process limit being exhausted
//! (scheduler::allocate_pid -> None). Prints the count of children
//! spawned. Run at -m 1G (limit 64) and -m 3G (limit 96): the counts
//! differ iff the boot-derived limit governs spawning — the end-to-end
//! proof that the limit raised by SYNTHOS-080 actually admits more
//! processes on larger machines.

#![no_std]
#![no_main]

use libsynthos::process;

// The child binary, embedded at build time (build flood_child first).
// spawn_data takes a .poly from the caller's memory — no BootInfo
// program-index coupling, no filesystem dependency.
const CHILD_POLY: &[u8] = include_bytes!("../../flood_child/flood_child.poly");

/// Safety cap: well above the hard limit (256) minus boot processes,
/// low enough to bound the loop if refusal somehow never happens.
const MAX_CHILDREN: u64 = 600;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[FLOOD] starting\n").ok();

    let mut spawned: u64 = 0;
    while spawned < MAX_CHILDREN {
        match process::spawn_data(CHILD_POLY) {
            Ok(_pid) => spawned += 1,
            Err(_) => break,
        }
    }

    process::debug_print(b"[FLOOD] spawned ").ok();
    print_u64(spawned);
    process::debug_print(b" children\n").ok();
    process::exit(0);
}

fn print_u64(mut val: u64) {
    if val == 0 {
        process::debug_print(b"0").ok();
        return;
    }
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    while val > 0 {
        i -= 1;
        buf[i] = b'0' + (val % 10) as u8;
        val /= 10;
    }
    process::debug_print(&buf[i..]).ok();
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[FLOOD] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
