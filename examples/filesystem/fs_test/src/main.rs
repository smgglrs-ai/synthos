#![no_std]
#![no_main]

use libsynthos::fs;
use libsynthos::process;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    process::debug_print(b"[FS] Starting filesystem test\n").ok();

    // Step 1: Create and write a file
    let fd = match fs::open(b"hello.txt", fs::O_RDWR | fs::O_CREATE) {
        Ok(fd) => fd,
        Err(_) => {
            process::debug_print(b"[FS] FAIL: open(create) failed\n").ok();
            process::exit(1);
        }
    };
    process::debug_print(b"[FS] Created hello.txt\n").ok();

    let msg = b"Hello, SynthOS!";
    match fs::write(fd, msg) {
        Ok(n) => {
            if n != msg.len() {
                process::debug_print(b"[FS] FAIL: short write\n").ok();
                process::exit(1);
            }
        }
        Err(_) => {
            process::debug_print(b"[FS] FAIL: write failed\n").ok();
            process::exit(1);
        }
    }
    process::debug_print(b"[FS] Wrote 15 bytes\n").ok();

    // Close the file
    if fs::close(fd).is_err() {
        process::debug_print(b"[FS] FAIL: close failed\n").ok();
        process::exit(1);
    }

    // Step 2: Re-open and read back
    let fd2 = match fs::open(b"hello.txt", fs::O_RDONLY) {
        Ok(fd) => fd,
        Err(_) => {
            process::debug_print(b"[FS] FAIL: open(read) failed\n").ok();
            process::exit(1);
        }
    };

    let mut buf = [0u8; 64];
    let n = match fs::read(fd2, &mut buf) {
        Ok(n) => n,
        Err(_) => {
            process::debug_print(b"[FS] FAIL: read failed\n").ok();
            process::exit(1);
        }
    };

    if n != msg.len() {
        process::debug_print(b"[FS] FAIL: read length mismatch\n").ok();
        process::exit(1);
    }

    let mut i = 0;
    while i < n {
        if buf[i] != msg[i] {
            process::debug_print(b"[FS] FAIL: data mismatch\n").ok();
            process::exit(1);
        }
        i += 1;
    }
    process::debug_print(b"[FS] Read-back verified\n").ok();

    if fs::close(fd2).is_err() {
        process::debug_print(b"[FS] FAIL: close(2) failed\n").ok();
        process::exit(1);
    }

    // Step 3: Stat the file
    match fs::stat(b"hello.txt") {
        Ok((size, _owner)) => {
            if size != 15 {
                process::debug_print(b"[FS] FAIL: stat size wrong\n").ok();
                process::exit(1);
            }
        }
        Err(_) => {
            process::debug_print(b"[FS] FAIL: stat failed\n").ok();
            process::exit(1);
        }
    }
    process::debug_print(b"[FS] Stat verified (size=15)\n").ok();

    // Step 4: Open with O_TRUNC, verify size reset
    let fd3 = match fs::open(b"hello.txt", fs::O_RDWR | fs::O_TRUNC) {
        Ok(fd) => fd,
        Err(_) => {
            process::debug_print(b"[FS] FAIL: open(trunc) failed\n").ok();
            process::exit(1);
        }
    };

    // Write new data
    let msg2 = b"Truncated!";
    match fs::write(fd3, msg2) {
        Ok(n) => {
            if n != msg2.len() {
                process::debug_print(b"[FS] FAIL: short write after trunc\n").ok();
                process::exit(1);
            }
        }
        Err(_) => {
            process::debug_print(b"[FS] FAIL: write after trunc failed\n").ok();
            process::exit(1);
        }
    }

    if fs::close(fd3).is_err() {
        process::debug_print(b"[FS] FAIL: close(3) failed\n").ok();
        process::exit(1);
    }

    // Verify size is now 10
    match fs::stat(b"hello.txt") {
        Ok((size, _)) => {
            if size != 10 {
                process::debug_print(b"[FS] FAIL: stat after trunc wrong\n").ok();
                process::exit(1);
            }
        }
        Err(_) => {
            process::debug_print(b"[FS] FAIL: stat after trunc failed\n").ok();
            process::exit(1);
        }
    }
    process::debug_print(b"[FS] Truncate+rewrite verified\n").ok();

    // Step 5: Stat non-existent file returns error
    if fs::stat(b"nope.txt").is_ok() {
        process::debug_print(b"[FS] FAIL: stat(nope) should fail\n").ok();
        process::exit(1);
    }
    process::debug_print(b"[FS] Missing file stat correctly fails\n").ok();

    process::debug_print(b"FS_OK\n").ok();
    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    process::debug_print(b"[FS] PANIC!\n").ok();
    loop {
        core::hint::spin_loop();
    }
}
