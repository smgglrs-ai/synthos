//! compositor_test — display protocol integration test
//!
//! Exercises the full compositor pipeline:
//! 1. Connect to display service
//! 2. Query display info (resolution)
//! 3. Create surface
//! 4. Allocate shared memory buffer, fill with color
//! 5. Set buffer, transform, damage, commit
//! 6. Wait for FRAME_DONE
//! 7. Destroy surface

#![no_std]
#![no_main]

use libsynthos::display::{
    DamageRect, DisplayClient, SurfaceId, PIXEL_FORMAT_ARGB8888, PIXEL_FORMAT_XBGR8888,
    PIXEL_FORMAT_XRGB8888,
};
use libsynthos::types::ProcessId;
use libsynthos::{capabilities, ipc, memory, print, process, services};

const CMD_FRAME_DONE: u8 = 0x19;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    print::str(b"[COMP_TEST] Starting compositor test\n");
    let mut passed = 0u32;
    let mut failed = 0u32;

    // Test 1: Connect to display service
    print::str(b"  Test 1: Connect to display...");
    let client = match DisplayClient::connect() {
        Ok(c) => {
            print::str(b" OK\n");
            passed += 1;
            c
        }
        Err(_) => {
            print::str(b" FAIL\n");
            print::str(b"[COMP_TEST] TESTS FAILED\n");
            process::exit(1);
        }
    };

    // Test 2: Query display info
    print::str(b"  Test 2: Display info...");
    match client.get_display_info(0) {
        Ok(info) => {
            print::str(b" OK (");
            print::u64(info.width as u64);
            print::str(b"x");
            print::u64(info.height as u64);
            print::str(b")\n");
            passed += 1;
        }
        Err(_) => {
            print::str(b" FAIL\n");
            failed += 1;
        }
    }

    // Test 3: Create surface
    print::str(b"  Test 3: Create surface...");
    let surface = match client.surface_create() {
        Ok(s) => {
            print::str(b" OK (id=");
            print::u64(s.as_u32() as u64);
            print::str(b")\n");
            passed += 1;
            s
        }
        Err(_) => {
            print::str(b" FAIL\n");
            print::str(b"[COMP_TEST] TESTS FAILED\n");
            process::exit(1);
        }
    };

    // Test 4: Allocate SHM buffer (64x64 XRGB8888 = 16KB = 4 pages)
    print::str(b"  Test 4: Allocate buffer...");
    let buf_w: u16 = 64;
    let buf_h: u16 = 64;
    let stride = buf_w * 4;
    let buf_size = stride as u64 * buf_h as u64;
    let pages = (buf_size + 4095) / 4096;
    let buf_vaddr: u64 = 0x210_0000;

    let (cap_idx, _phys) = match memory::shm_create(buf_vaddr, pages) {
        Ok(r) => {
            print::str(b" OK (");
            print::u64(pages);
            print::str(b" pages)\n");
            passed += 1;
            r
        }
        Err(_) => {
            print::str(b" FAIL\n");
            print::str(b"[COMP_TEST] TESTS FAILED\n");
            process::exit(1);
        }
    };

    // Fill buffer with red (XRGB8888: 0x00FF0000)
    let ptr = buf_vaddr as *mut u32;
    for i in 0..(buf_w as usize * buf_h as usize) {
        unsafe {
            core::ptr::write_volatile(ptr.add(i), 0x00FF0000);
        }
    }

    // Grant the SHM capability to the compositor so it can map our buffer
    let compositor_pid = client.pid();
    let granted_idx = match capabilities::grant(cap_idx as u64, compositor_pid) {
        Ok(idx) => idx as u32,
        Err(_) => {
            print::str(b"  Grant SHM to compositor... FAIL\n");
            print::str(b"[COMP_TEST] TESTS FAILED\n");
            process::exit(1);
        }
    };

    // Test 5: Set buffer on surface (shm_handle = compositor's capability index)
    print::str(b"  Test 5: Set buffer...");
    match client.set_buffer(
        surface,
        granted_idx,
        buf_w,
        buf_h,
        stride,
        PIXEL_FORMAT_XRGB8888,
    ) {
        Ok(()) => {
            print::str(b" OK\n");
            passed += 1;
        }
        Err(_) => {
            print::str(b" FAIL\n");
            failed += 1;
        }
    }

    // Test 6: Set transform (position 10,10, z_order 0)
    print::str(b"  Test 6: Set transform...");
    match client.set_transform(surface, 10, 10, buf_w as u32, buf_h as u32, 0) {
        Ok(()) => {
            print::str(b" OK\n");
            passed += 1;
        }
        Err(_) => {
            print::str(b" FAIL\n");
            failed += 1;
        }
    }

    // Test 7: Damage full surface
    print::str(b"  Test 7: Damage...");
    match client.damage_full(surface, buf_w, buf_h) {
        Ok(()) => {
            print::str(b" OK\n");
            passed += 1;
        }
        Err(_) => {
            print::str(b" FAIL\n");
            failed += 1;
        }
    }

    // Test 8: Commit (triggers composition)
    print::str(b"  Test 8: Commit...");
    match client.commit(surface) {
        Ok(()) => {
            print::str(b" OK\n");
            passed += 1;
        }
        Err(_) => {
            print::str(b" FAIL\n");
            failed += 1;
        }
    }

    // Test 9: Wait for FRAME_DONE async message
    print::str(b"  Test 9: FRAME_DONE...");
    let mut got_frame_done = false;
    for _ in 0..500 {
        match ipc::try_receive() {
            Ok(Some(msg)) if msg.data[0] == CMD_FRAME_DONE => {
                let sid = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                if sid == surface.as_u32() {
                    got_frame_done = true;
                    break;
                }
            }
            _ => {}
        }
        process::yield_now();
    }
    if got_frame_done {
        print::str(b" OK\n");
        passed += 1;
    } else {
        print::str(b" FAIL (timeout)\n");
        failed += 1;
    }

    // Test 10: Destroy surface
    print::str(b"  Test 10: Destroy surface...");
    match client.surface_destroy(surface) {
        Ok(()) => {
            print::str(b" OK\n");
            passed += 1;
        }
        Err(_) => {
            print::str(b" FAIL\n");
            failed += 1;
        }
    }

    // Test 11: ARGB8888 surface with alpha blending
    print::str(b"  Test 11: ARGB8888 alpha surface...");
    match test_format_surface(
        &client,
        0xA0_0000,
        PIXEL_FORMAT_ARGB8888,
        0x80FF0000,
        50,
        50,
        1,
    ) {
        Ok(()) => {
            print::str(b" OK\n");
            passed += 1;
        }
        Err(_) => {
            print::str(b" FAIL\n");
            failed += 1;
        }
    }

    // Test 12: XBGR8888 surface (channel swap path)
    print::str(b"  Test 12: XBGR8888 surface...");
    match test_format_surface(
        &client,
        0xB0_0000,
        PIXEL_FORMAT_XBGR8888,
        0x000000FF,
        100,
        100,
        2,
    ) {
        Ok(()) => {
            print::str(b" OK\n");
            passed += 1;
        }
        Err(_) => {
            print::str(b" FAIL\n");
            failed += 1;
        }
    }

    // Test 13: Two overlapping surfaces with z-order
    print::str(b"  Test 13: Multi-surface z-order...");
    match test_z_order(&client, 0xC0_0000) {
        Ok(()) => {
            print::str(b" OK\n");
            passed += 1;
        }
        Err(_) => {
            print::str(b" FAIL\n");
            failed += 1;
        }
    }

    // Summary
    print::str(b"  Results: ");
    print::u64(passed as u64);
    print::str(b" passed, ");
    print::u64(failed as u64);
    print::str(b" failed\n");

    if failed > 0 {
        print::str(b"[COMP_TEST] TESTS FAILED\n");
        process::exit(1);
    } else {
        print::str(b"[COMP_TEST] ALL TESTS PASSED\n");
    }

    process::exit(0);
}

fn test_format_surface(
    client: &DisplayClient,
    buf_vaddr: u64,
    format: u8,
    pixel: u32,
    x: i32,
    y: i32,
    z: i32,
) -> Result<(), libsynthos::types::SyscallError> {
    let surface = client.surface_create()?;
    let buf_w: u16 = 32;
    let buf_h: u16 = 32;
    let stride = buf_w * 4;
    let pages = 1u64;
    let (cap_idx, _) = memory::shm_create(buf_vaddr, pages)?;

    let ptr = buf_vaddr as *mut u32;
    for i in 0..(buf_w as usize * buf_h as usize) {
        unsafe {
            core::ptr::write_volatile(ptr.add(i), pixel);
        }
    }

    let granted = capabilities::grant(cap_idx as u64, client.pid())? as u32;
    client.set_buffer(surface, granted, buf_w, buf_h, stride, format)?;
    client.set_transform(surface, x, y, buf_w as u32, buf_h as u32, z)?;
    client.damage_full(surface, buf_w, buf_h)?;
    client.commit(surface)?;

    for _ in 0..500 {
        match ipc::try_receive() {
            Ok(Some(msg)) if msg.data[0] == CMD_FRAME_DONE => {
                let sid = u32::from_le_bytes([msg.data[1], msg.data[2], msg.data[3], msg.data[4]]);
                if sid == surface.as_u32() {
                    break;
                }
            }
            _ => {}
        }
        process::yield_now();
    }
    client.surface_destroy(surface)?;
    Ok(())
}

fn test_z_order(
    client: &DisplayClient,
    buf_vaddr: u64,
) -> Result<(), libsynthos::types::SyscallError> {
    let s1 = client.surface_create()?;
    let s2 = client.surface_create()?;
    let buf_w: u16 = 32;
    let buf_h: u16 = 32;
    let stride = buf_w * 4;

    // Surface 1: blue, z=10 (behind)
    let (cap1, _) = memory::shm_create(buf_vaddr, 1)?;
    let ptr1 = buf_vaddr as *mut u32;
    for i in 0..((buf_w as usize) * (buf_h as usize)) {
        unsafe {
            core::ptr::write_volatile(ptr1.add(i), 0x000000FF);
        }
    }
    let g1 = capabilities::grant(cap1 as u64, client.pid())? as u32;
    client.set_buffer(s1, g1, buf_w, buf_h, stride, PIXEL_FORMAT_XRGB8888)?;
    client.set_transform(s1, 200, 200, buf_w as u32, buf_h as u32, 10)?;
    client.damage_full(s1, buf_w, buf_h)?;

    // Surface 2: green, z=20 (in front), overlapping
    let (cap2, _) = memory::shm_create(buf_vaddr + 0x10000, 1)?;
    let ptr2 = (buf_vaddr + 0x10000) as *mut u32;
    for i in 0..((buf_w as usize) * (buf_h as usize)) {
        unsafe {
            core::ptr::write_volatile(ptr2.add(i), 0x0000FF00);
        }
    }
    let g2 = capabilities::grant(cap2 as u64, client.pid())? as u32;
    client.set_buffer(s2, g2, buf_w, buf_h, stride, PIXEL_FORMAT_XRGB8888)?;
    client.set_transform(s2, 210, 210, buf_w as u32, buf_h as u32, 20)?;
    client.damage_full(s2, buf_w, buf_h)?;

    // Commit s1, wait for FRAME_DONE
    client.commit(s1)?;
    let mut got1 = false;
    for _ in 0..500 {
        match ipc::try_receive() {
            Ok(Some(msg)) if msg.data[0] == CMD_FRAME_DONE => {
                got1 = true;
                break;
            }
            _ => {}
        }
        process::yield_now();
    }

    // Commit s2, wait for FRAME_DONE
    client.commit(s2)?;
    let mut got2 = false;
    for _ in 0..500 {
        match ipc::try_receive() {
            Ok(Some(msg)) if msg.data[0] == CMD_FRAME_DONE => {
                got2 = true;
                break;
            }
            _ => {}
        }
        process::yield_now();
    }

    client.surface_destroy(s1)?;
    client.surface_destroy(s2)?;
    if got1 && got2 {
        Ok(())
    } else {
        Err(libsynthos::types::SyscallError::InvalidArgument)
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    print::str(b"compositor_test: PANIC!\n");
    loop {
        core::hint::spin_loop();
    }
}
