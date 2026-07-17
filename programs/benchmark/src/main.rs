#![no_std]
#![no_main]

use libsynthos::process;

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"benchmark: PANIC!\n").ok();
    process::exit(1);
}

#[inline(always)]
fn rdtsc() -> u64 {
    let lo: u32;
    let hi: u32;
    unsafe {
        core::arch::asm!("rdtsc", out("eax") lo, out("edx") hi, options(nostack, nomem, preserves_flags));
    }
    ((hi as u64) << 32) | (lo as u64)
}

fn print(s: &[u8]) { process::debug_print(s).ok(); }

fn print_num(n: u64) {
    if n == 0 { print(b"0"); return; }
    let mut buf = [0u8; 20];
    let mut i = 20usize;
    let mut v = n;
    while v > 0 { i -= 1; buf[i] = b'0' + (v % 10) as u8; v /= 10; }
    process::debug_print(&buf[i..]).ok();
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print(b"[BENCH] SynthOS Benchmark Results\n");

    // SYS_GET_PID — pure syscall overhead, no scheduling
    let s = rdtsc();
    for _ in 0..1000u64 { let _ = process::getpid(); }
    let getpid = (rdtsc() - s) / 1000;
    print(b"  SYS_GET_PID:  ");
    print_num(getpid);
    print(b" cycles/call\n");

    // SYS_GET_TIME — slightly cheaper (atomic load, no lock)
    let s = rdtsc();
    for _ in 0..1000u64 { let _ = process::get_time(); }
    let gettime = (rdtsc() - s) / 1000;
    print(b"  SYS_GET_TIME: ");
    print_num(gettime);
    print(b" cycles/call\n");

    // SYS_YIELD — context switch (may include scheduling other processes)
    let s = rdtsc();
    for _ in 0..10u64 { process::yield_now(); }
    let yld = (rdtsc() - s) / 10;
    print(b"  SYS_YIELD:    ");
    print_num(yld);
    print(b" cycles/call\n");

    print(b"[BENCH] Done.\n");
    process::exit(0);
}
