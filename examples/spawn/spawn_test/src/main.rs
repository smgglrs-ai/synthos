//! Spawn test — dynamically creates a child process via SYS_SPAWN
//!
//! 1. Calls process::spawn(10) to create spawn_child (program index 10)
//! 2. Yields to let the child run
//! 3. The child prints SPAWN_OK and exits

#![no_std]
#![no_main]

use libsynthos::process;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[SPAWN-TST] Starting spawn test\n").ok();

    // Spawn child program (index 10 in BootInfo program table)
    match process::spawn(10) {
        Ok(child_pid) => {
            process::debug_print(b"[SPAWN-TST] Spawned child PID=").ok();
            print_u64(child_pid.as_u64());
            process::debug_print(b"\n").ok();
        }
        Err(_) => {
            process::debug_print(b"[SPAWN-TST] FAIL: spawn\n").ok();
            process::exit(1);
        }
    }

    // Yield to let the child run and print SPAWN_OK
    for _ in 0..5 {
        process::yield_now();
    }

    process::debug_print(b"[SPAWN-TST] Done\n").ok();
    process::exit(0);
}

fn print_u64(val: u64) {
    let mut buf = [b'0'; 3];
    let mut v = val;
    for i in (0..3).rev() {
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    let start = buf.iter().position(|&b| b != b'0').unwrap_or(2);
    process::debug_print(&buf[start..]).ok();
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[SPAWN-TST] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
