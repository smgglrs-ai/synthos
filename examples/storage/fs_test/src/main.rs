//! Filesystem test — exercises VFS routing through libsynthos::fs
//!
//! Tests both RamFS (/tmp) and StorageServer (/data) paths.

#![no_std]
#![no_main]

use libsynthos::{process, fs};

fn print_str(s: &[u8]) {
    process::debug_print(s).ok();
}

fn print_u64(val: u64) {
    let mut buf = [b'0'; 20];
    let mut v = val;
    if v == 0 { process::debug_print(b"0").ok(); return; }
    let mut i = 19;
    while v > 0 {
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if i == 0 { break; }
        i -= 1;
    }
    process::debug_print(&buf[i + 1..]).ok();
}

fn run_tests() -> (u32, u32) {
    let mut passed = 0u32;
    let mut failed = 0u32;

    // === Persistent storage tests (StorageServer via /data) ===
    print_str(b"\n  --- Persistent storage (/data) ---\n");

    // Test 1: Create a file on persistent storage
    print_str(b"  Test 1: Create /data/hello.txt...");
    match fs::create(b"/data/hello.txt", b"Hello, SynthFS!") {
        Ok(()) => { print_str(b" OK\n"); passed += 1; }
        Err(_) => { print_str(b" FAIL\n"); failed += 1; return (passed, failed); }
    }

    // Test 2: Open the file via VFS
    print_str(b"  Test 2: Open /data/hello.txt...");
    let fd = match fs::open(b"/data/hello.txt", fs::O_RDONLY) {
        Ok(fd) => { print_str(b" OK (fd="); print_u64(fd as u64); print_str(b")\n"); passed += 1; fd }
        Err(_) => { print_str(b" FAIL\n"); failed += 1; return (passed, failed); }
    };

    // Test 3: Stat the file
    print_str(b"  Test 3: Stat /data/hello.txt...");
    match fs::stat(b"/data/hello.txt") {
        Ok((size, _)) if size == 15 => { print_str(b" OK (size=15)\n"); passed += 1; }
        Ok((size, _)) => { print_str(b" FAIL (size="); print_u64(size); print_str(b")\n"); failed += 1; }
        Err(_) => { print_str(b" FAIL\n"); failed += 1; }
    }

    // Test 4: Read and verify content
    print_str(b"  Test 4: Read /data/hello.txt...");
    let mut buf = [0u8; 64];
    match fs::read(fd, &mut buf) {
        Ok(n) if n == 15 && &buf[..15] == b"Hello, SynthFS!" => {
            print_str(b" OK (verified)\n"); passed += 1;
        }
        Ok(n) => { print_str(b" FAIL (len="); print_u64(n as u64); print_str(b")\n"); failed += 1; }
        Err(_) => { print_str(b" FAIL\n"); failed += 1; }
    }

    // Test 5: Close
    print_str(b"  Test 5: Close...");
    match fs::close(fd) {
        Ok(()) => { print_str(b" OK\n"); passed += 1; }
        Err(_) => { print_str(b" FAIL\n"); failed += 1; }
    }

    // Test 6: Delete
    print_str(b"  Test 6: Delete /data/hello.txt...");
    match fs::delete(b"/data/hello.txt") {
        Ok(()) => { print_str(b" OK\n"); passed += 1; }
        Err(_) => { print_str(b" FAIL\n"); failed += 1; }
    }

    // Test 7: Open deleted file (expect fail)
    print_str(b"  Test 7: Open deleted (expect fail)...");
    match fs::open(b"/data/hello.txt", fs::O_RDONLY) {
        Err(_) => { print_str(b" OK (not found)\n"); passed += 1; }
        Ok(_) => { print_str(b" FAIL (should not exist)\n"); failed += 1; }
    }

    // Test 8: Multiple files
    print_str(b"  Test 8: Multi-file...");
    let mut ok = true;
    for i in 0u8..5 {
        let name = [b'/', b'd', b'a', b't', b'a', b'/', b'f', b'0' + i];
        let data = [b'D', b'0' + i];
        if fs::create(&name, &data).is_err() { ok = false; break; }
        let fd = match fs::open(&name, fs::O_RDONLY) {
            Ok(fd) => fd,
            Err(_) => { ok = false; break; }
        };
        let mut rb = [0u8; 8];
        match fs::read(fd, &mut rb) {
            Ok(2) if rb[0] == b'D' && rb[1] == b'0' + i => {}
            _ => { ok = false; break; }
        }
        fs::close(fd).ok();
        fs::delete(&name).ok();
    }
    if ok { print_str(b" OK (5 files)\n"); passed += 1; }
    else { print_str(b" FAIL\n"); failed += 1; }

    // Test 9: Readdir — create files, list them, verify
    print_str(b"  Test 9: Readdir...");
    fs::create(b"/data/docs/a.txt", b"A").ok();
    fs::create(b"/data/docs/b.txt", b"B").ok();
    fs::create(b"/data/other.txt", b"X").ok();

    let mut names = [[0u8; 64]; 8];
    let mut lens = [0u8; 8];
    match fs::readdir(b"/data/docs/", 0, &mut names, &mut lens) {
        Ok(count) if count >= 2 => {
            print_str(b" OK (");
            print_u64(count as u64);
            print_str(b" entries)\n");
            passed += 1;
        }
        Ok(count) => {
            print_str(b" FAIL (count=");
            print_u64(count as u64);
            print_str(b")\n");
            failed += 1;
        }
        Err(_) => { print_str(b" FAIL (error)\n"); failed += 1; }
    }

    // Clean up
    fs::delete(b"/data/docs/a.txt").ok();
    fs::delete(b"/data/docs/b.txt").ok();
    fs::delete(b"/data/other.txt").ok();

    (passed, failed)
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print_str(b"[FS_TEST] Starting VFS filesystem tests\n");

    let (passed, failed) = run_tests();

    print_str(b"\n  Results: ");
    print_u64(passed as u64);
    print_str(b" passed, ");
    print_u64(failed as u64);
    print_str(b" failed\n");

    if failed == 0 {
        print_str(b"[FS_TEST] ALL TESTS PASSED\n");
    } else {
        print_str(b"[FS_TEST] SOME TESTS FAILED\n");
    }

    process::exit(if failed == 0 { 0 } else { 1 });
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print_str(b"[FS_TEST] PANIC!\n");
    loop { core::hint::spin_loop(); }
}
