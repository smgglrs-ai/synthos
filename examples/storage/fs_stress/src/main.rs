//! Concurrent filesystem stress test
//!
//! Runs alongside fs_test to exercise the IPC/scheduler under real
//! concurrent load. Both clients do full create/read/verify/delete
//! cycles through StorageServer → NVMe, contending on the same
//! service queues simultaneously.

#![no_std]
#![no_main]

use libsynthos::{fs, process};

fn print_str(s: &[u8]) {
    process::debug_print(s).ok();
}

fn print_u64(val: u64) {
    let mut buf = [b'0'; 20];
    let mut v = val;
    if v == 0 {
        process::debug_print(b"0").ok();
        return;
    }
    let mut i = 19;
    while v > 0 {
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if i == 0 {
            break;
        }
        i -= 1;
    }
    process::debug_print(&buf[i + 1..]).ok();
}

fn run_stress() -> (u32, u32) {
    let mut passed = 0u32;
    let mut failed = 0u32;

    // Round 1: create, read-back, verify, delete — 5 files
    print_str(b"  Round 1: 5-file cycle...");
    let mut ok = true;
    for i in 0u8..5 {
        let name = [b'/', b'd', b'a', b't', b'a', b'/', b's', b'0' + i];
        let data = [b'S', b't', b'r', b'e', b's', b's', b'0' + i];

        if fs::create(&name, &data).is_err() {
            ok = false;
            break;
        }

        let fd = match fs::open(&name, fs::O_RDONLY) {
            Ok(fd) => fd,
            Err(_) => {
                ok = false;
                break;
            }
        };

        let mut rb = [0u8; 16];
        match fs::read(fd, &mut rb) {
            Ok(n) if n == 7 && rb[..7] == data => {}
            _ => {
                ok = false;
                fs::close(fd).ok();
                break;
            }
        }
        fs::close(fd).ok();

        match fs::stat(&name) {
            Ok((size, _)) if size == 7 => {}
            _ => {
                ok = false;
                break;
            }
        }

        if fs::delete(&name).is_err() {
            ok = false;
            break;
        }
    }
    if ok {
        print_str(b" OK\n");
        passed += 1;
    } else {
        print_str(b" FAIL\n");
        failed += 1;
    }

    // Round 2: interleaved creates and deletes
    print_str(b"  Round 2: interleaved create/delete...");
    ok = true;
    for i in 0u8..3 {
        let n1 = [b'/', b'd', b'a', b't', b'a', b'/', b'a', b'0' + i];
        let n2 = [b'/', b'd', b'a', b't', b'a', b'/', b'b', b'0' + i];
        if fs::create(&n1, &[b'A', b'0' + i]).is_err() {
            ok = false;
            break;
        }
        if fs::create(&n2, &[b'B', b'0' + i]).is_err() {
            ok = false;
            break;
        }
        if fs::delete(&n1).is_err() {
            ok = false;
            break;
        }
        match fs::stat(&n2) {
            Ok((2, _)) => {}
            _ => {
                ok = false;
                break;
            }
        }
        if fs::delete(&n2).is_err() {
            ok = false;
            break;
        }
    }
    if ok {
        print_str(b" OK\n");
        passed += 1;
    } else {
        print_str(b" FAIL\n");
        failed += 1;
    }

    // Round 3: repeated create-delete cycle on same name
    print_str(b"  Round 3: overwrite cycle...");
    ok = true;
    let name = b"/data/ow";
    for i in 0u8..4 {
        let data = [b'V', b'0' + i];
        fs::delete(name).ok();
        if fs::create(name, &data).is_err() {
            ok = false;
            break;
        }
        let fd = match fs::open(name, fs::O_RDONLY) {
            Ok(fd) => fd,
            Err(_) => {
                ok = false;
                break;
            }
        };
        let mut rb = [0u8; 8];
        match fs::read(fd, &mut rb) {
            Ok(2) if rb[0] == b'V' && rb[1] == b'0' + i => {}
            _ => {
                ok = false;
                fs::close(fd).ok();
                break;
            }
        }
        fs::close(fd).ok();
    }
    fs::delete(name).ok();
    if ok {
        print_str(b" OK\n");
        passed += 1;
    } else {
        print_str(b" FAIL\n");
        failed += 1;
    }

    // Round 4: isolation — no crash from concurrent access
    print_str(b"  Round 4: isolation check...");
    match fs::open(b"/data/hello.txt", fs::O_RDONLY) {
        Ok(fd) => {
            fs::close(fd).ok();
        }
        Err(_) => {}
    }
    print_str(b" OK\n");
    passed += 1;

    (passed, failed)
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print_str(b"[FS_STRESS] Starting concurrent stress test\n");

    fs::mount(b"/data/", b"fs").ok();

    let (passed, failed) = run_stress();

    print_str(b"  Results: ");
    print_u64(passed as u64);
    print_str(b" passed, ");
    print_u64(failed as u64);
    print_str(b" failed\n");

    if failed == 0 {
        print_str(b"[FS_STRESS] ALL STRESS TESTS PASSED\n");
    } else {
        print_str(b"[FS_STRESS] STRESS TESTS FAILED\n");
    }

    process::exit(if failed == 0 { 0 } else { 1 });
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print_str(b"[FS_STRESS] PANIC!\n");
    loop {
        core::hint::spin_loop();
    }
}
