//! PT-recycling churn test — SYNTHOS-080 slice (n)
//!
//! Auto-started (BootInfo PID 2) ONLY when FLOOD_CHR.POLY is present
//! on the ESP. The companion of the concurrent-limit flood test
//! (FLOOD_TST.POLY): instead of sleeping children that hold their
//! PID slots and PT frames, it spawns SHORT-LIVED children in a loop
//! until the kernel refuses.
//!
//! Without PT-frame recycling on process exit, every child leaks its
//! ~8 pool frames and the pool (2560 frames) is exhausted after ~315
//! TOTAL spawns — the loop stops there even though PIDs and memory
//! are plentiful. With recycling (free_process_page_tables walking
//! the whole tree at PID reuse), churn is sustained and the count is
//! bounded only by MAX_CHILDREN or the next real resource.
//!
//! Run at -m 16G alongside the standard environment: the concurrent
//! flood caps at ~315 there (pool-bound, all children alive); THIS
//! test must EXCEED that number by a wide margin to prove the frames
//! come back.

#![no_std]
#![no_main]

use libsynthos::process;

const CHILD_POLY: &[u8] = include_bytes!("../../flood_churn_child/flood_churn_child.poly");

/// Past the old leak-bound (~315) and past the table-region's
/// concurrent capacity (~2300) — high enough to expose the next
/// binding resource if recycling works.
const MAX_CHILDREN: u64 = 5000;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[CHURN] starting\n").ok();

    let mut spawned: u64 = 0;
    let mut consecutive_failures: u64 = 0;
    while spawned < MAX_CHILDREN {
        match process::spawn_data(CHILD_POLY) {
            Ok(_pid) => {
                spawned += 1;
                consecutive_failures = 0;
                // Give the child a scheduling slot to run and exit —
                // the parent's tight spawn loop otherwise starves the
                // ready queue (no syscall preemption by design).
                process::yield_now();
            }
            Err(_) => {
                // A churn loop can transiently fail while many children
                // are mid-flight (PID slots busy). Yield alone is not
                // enough: pure-yield retries burn through in
                // milliseconds while each sleeping child holds its PID
                // for ~200ms, so the retry budget expires before a
                // single slot drains (observed: loop stalled at the
                // process limit under the full desktop). Sleep(1) per
                // failure — safe since the bug (a) fix preserves the
                // sleeper's identity — gives children time to exit and
                // recycle their PIDs. Persistent refusal still ends
                // the loop.
                process::sleep(1);
                consecutive_failures += 1;
                if consecutive_failures >= 1000 {
                    break;
                }
                process::yield_now();
            }
        }
    }

    process::debug_print(b"[CHURN] spawned ").ok();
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
    process::debug_print(b"[CHURN] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
