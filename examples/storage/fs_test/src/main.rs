//! Filesystem test and benchmark
//!
//! Exercises the StorageServer monomer via IPC:
//! 1. Create inline files (≤2KB)
//! 2. Open + read + verify content
//! 3. Stat to check size
//! 4. Delete and verify removal
//! 5. Benchmark: N create+read+delete cycles with timing

#![no_std]
#![no_main]

use libsynthos::{process, ipc, services};

const FS_CMD_OPEN: u8 = 1;
const FS_CMD_READ: u8 = 2;
const FS_CMD_CLOSE: u8 = 4;
const FS_CMD_STAT: u8 = 5;
const FS_CMD_CREATE: u8 = 11;
const FS_CMD_DELETE: u8 = 12;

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
        if i == 0 { break; }
        i -= 1;
    }
    process::debug_print(&buf[i + 1..]).ok();
}

struct FsClient {
    server: libsynthos::ProcessId,
}

impl FsClient {
    fn new() -> Result<Self, &'static str> {
        let pid = services::lookup(b"fs").map_err(|_| "fs service not found")?;
        Ok(FsClient { server: libsynthos::ProcessId::new(pid) })
    }

    fn create(&self, name: &[u8], data: &[u8]) -> Result<(), u8> {
        let name_len = name.len();
        let data_len = data.len();

        if name_len > 48 || 2 + name_len + 2 + data_len > 64 {
            return Err(0xFF);
        }

        let mut req = [0u8; 64];
        req[0] = FS_CMD_CREATE;
        req[1] = name_len as u8;
        req[2..2 + name_len].copy_from_slice(name);
        let data_off = 2 + name_len;
        req[data_off..data_off + 2].copy_from_slice(&(data_len as u16).to_le_bytes());
        req[data_off + 2..data_off + 2 + data_len].copy_from_slice(data);

        let reply = ipc::call(self.server, &req[..data_off + 2 + data_len])
            .map_err(|_| 0xFE)?;
        if reply.data[0] == 0 { Ok(()) } else { Err(reply.data[0]) }
    }

    fn open(&self, name: &[u8]) -> Result<u8, u8> {
        let mut req = [0u8; 64];
        req[0] = FS_CMD_OPEN;
        req[1] = name.len() as u8;
        req[2..2 + name.len()].copy_from_slice(name);

        let reply = ipc::call(self.server, &req[..2 + name.len()])
            .map_err(|_| 0xFE)?;
        if reply.data[0] == 0 { Ok(reply.data[1]) } else { Err(reply.data[0]) }
    }

    fn read(&self, fd: u8, max_len: u16) -> Result<([u8; 61], usize), u8> {
        let mut req = [0u8; 4];
        req[0] = FS_CMD_READ;
        req[1] = fd;
        req[2..4].copy_from_slice(&max_len.to_le_bytes());

        let reply = ipc::call(self.server, &req).map_err(|_| 0xFE)?;
        if reply.data[0] != 0 {
            return Err(reply.data[0]);
        }
        let len = u16::from_le_bytes([reply.data[1], reply.data[2]]) as usize;
        let mut data = [0u8; 61];
        data[..len].copy_from_slice(&reply.data[3..3 + len]);
        Ok((data, len))
    }

    fn stat(&self, fd: u8) -> Result<(u64, u16), u8> {
        let req = [FS_CMD_STAT, fd];
        let reply = ipc::call(self.server, &req).map_err(|_| 0xFE)?;
        if reply.data[0] != 0 {
            return Err(reply.data[0]);
        }
        let size = u64::from_le_bytes(reply.data[1..9].try_into().unwrap());
        let flags = u16::from_le_bytes(reply.data[17..19].try_into().unwrap());
        Ok((size, flags))
    }

    fn close(&self, fd: u8) -> Result<(), u8> {
        let req = [FS_CMD_CLOSE, fd];
        let reply = ipc::call(self.server, &req).map_err(|_| 0xFE)?;
        if reply.data[0] == 0 { Ok(()) } else { Err(reply.data[0]) }
    }

    fn delete(&self, name: &[u8]) -> Result<(), u8> {
        let mut req = [0u8; 64];
        req[0] = FS_CMD_DELETE;
        req[1] = name.len() as u8;
        req[2..2 + name.len()].copy_from_slice(name);

        let reply = ipc::call(self.server, &req[..2 + name.len()])
            .map_err(|_| 0xFE)?;
        if reply.data[0] == 0 { Ok(()) } else { Err(reply.data[0]) }
    }
}

fn run_tests(fs: &FsClient) -> bool {
    let mut passed = 0u32;
    let mut failed = 0u32;

    // Test 1: Create an inline file
    print_str(b"  Test 1: Create inline file...");
    match fs.create(b"hello.txt", b"Hello, SynthFS!") {
        Ok(()) => { print_str(b" OK\n"); passed += 1; }
        Err(e) => { print_str(b" FAIL("); print_u64(e as u64); print_str(b")\n"); failed += 1; }
    }

    // Test 2: Open the file
    print_str(b"  Test 2: Open file...");
    let fd = match fs.open(b"hello.txt") {
        Ok(fd) => { print_str(b" OK (fd="); print_u64(fd as u64); print_str(b")\n"); passed += 1; fd }
        Err(e) => { print_str(b" FAIL("); print_u64(e as u64); print_str(b")\n"); failed += 1; return false; }
    };

    // Test 3: Stat the file
    print_str(b"  Test 3: Stat file...");
    match fs.stat(fd) {
        Ok((size, _flags)) => {
            if size == 15 {
                print_str(b" OK (size=15)\n");
                passed += 1;
            } else {
                print_str(b" FAIL (size="); print_u64(size); print_str(b")\n");
                failed += 1;
            }
        }
        Err(e) => { print_str(b" FAIL("); print_u64(e as u64); print_str(b")\n"); failed += 1; }
    }

    // Test 4: Read the file
    print_str(b"  Test 4: Read file...");
    match fs.read(fd, 61) {
        Ok((data, len)) => {
            if len == 15 && &data[..15] == b"Hello, SynthFS!" {
                print_str(b" OK (verified)\n");
                passed += 1;
            } else {
                print_str(b" FAIL (data mismatch, len="); print_u64(len as u64); print_str(b")\n");
                failed += 1;
            }
        }
        Err(e) => { print_str(b" FAIL("); print_u64(e as u64); print_str(b")\n"); failed += 1; }
    }

    // Test 5: Close the file
    print_str(b"  Test 5: Close file...");
    match fs.close(fd) {
        Ok(()) => { print_str(b" OK\n"); passed += 1; }
        Err(e) => { print_str(b" FAIL("); print_u64(e as u64); print_str(b")\n"); failed += 1; }
    }

    // Test 6: Delete the file
    print_str(b"  Test 6: Delete file...");
    match fs.delete(b"hello.txt") {
        Ok(()) => { print_str(b" OK\n"); passed += 1; }
        Err(e) => { print_str(b" FAIL("); print_u64(e as u64); print_str(b")\n"); failed += 1; }
    }

    // Test 7: Verify file is gone
    print_str(b"  Test 7: Open deleted file (expect fail)...");
    match fs.open(b"hello.txt") {
        Ok(_) => { print_str(b" FAIL (should not exist)\n"); failed += 1; }
        Err(3) => { print_str(b" OK (not found)\n"); passed += 1; }
        Err(e) => { print_str(b" FAIL("); print_u64(e as u64); print_str(b")\n"); failed += 1; }
    }

    // Test 8: Create + read multiple files
    print_str(b"  Test 8: Multi-file create+read...");
    let mut multi_ok = true;
    for i in 0u8..5 {
        let name = [b'f', b'0' + i];
        let data = [b'D', b'0' + i, b'!'];
        if fs.create(&name, &data).is_err() { multi_ok = false; break; }
        let fd = match fs.open(&name) {
            Ok(fd) => fd,
            Err(_) => { multi_ok = false; break; }
        };
        let (rdata, rlen) = match fs.read(fd, 61) {
            Ok(r) => r,
            Err(_) => { multi_ok = false; break; }
        };
        if rlen != 3 || rdata[0] != b'D' || rdata[1] != b'0' + i || rdata[2] != b'!' {
            multi_ok = false; break;
        }
        fs.close(fd).ok();
        fs.delete(&name).ok();
    }
    if multi_ok { print_str(b" OK (5 files)\n"); passed += 1; }
    else { print_str(b" FAIL\n"); failed += 1; }

    // Benchmark: create+open+read+close+delete cycle
    print_str(b"  Benchmark: 20 create+read+delete cycles...");
    let t0: u64 = 0; // no get_time syscall yet
    let cycles = 20u32;
    for i in 0..cycles {
        let name = [b'b', b'0' + (i / 10) as u8, b'0' + (i % 10) as u8];
        let data = [0xAA; 16];
        fs.create(&name, &data).ok();
        let fd = fs.open(&name).unwrap_or(0xFF);
        if fd != 0xFF {
            fs.read(fd, 16).ok();
            fs.close(fd).ok();
        }
        fs.delete(&name).ok();
    }
    let t1: u64 = 0;
    let elapsed = t1.saturating_sub(t0);
    print_str(b" ");
    print_u64(elapsed);
    print_str(b" ticks (");
    if cycles > 0 && elapsed > 0 {
        print_u64(elapsed / cycles as u64);
    } else {
        print_str(b"?");
    }
    print_str(b" ticks/op)\n");

    print_str(b"\n  Results: ");
    print_u64(passed as u64);
    print_str(b" passed, ");
    print_u64(failed as u64);
    print_str(b" failed\n");

    failed == 0
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print_str(b"[FS_TEST] Starting filesystem tests\n");

    let fs = FsClient::new().unwrap_or_else(|e| {
        print_str(b"[FS_TEST] FAIL: ");
        print_str(e.as_bytes());
        print_str(b"\n");
        process::exit(1);
    });

    print_str(b"[FS_TEST] Connected to 'fs' service\n");

    if run_tests(&fs) {
        print_str(b"[FS_TEST] ALL TESTS PASSED\n");
    } else {
        print_str(b"[FS_TEST] SOME TESTS FAILED\n");
    }

    process::exit(0);
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print_str(b"[FS_TEST] PANIC!\n");
    loop { core::hint::spin_loop(); }
}
