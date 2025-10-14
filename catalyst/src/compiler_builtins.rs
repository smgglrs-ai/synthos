//! Compiler builtins for no_std environment
//! Provides mem* functions required by LLVM

use core::ffi::c_void;

#[no_mangle]
pub unsafe extern "C" fn memcpy(dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    let dest_bytes = dest as *mut u8;
    let src_bytes = src as *const u8;
    for i in 0..n {
        *dest_bytes.add(i) = *src_bytes.add(i);
    }
    dest
}

#[no_mangle]
pub unsafe extern "C" fn memset(dest: *mut c_void, c: i32, n: usize) -> *mut c_void {
    let dest_bytes = dest as *mut u8;
    let byte = c as u8;
    for i in 0..n {
        *dest_bytes.add(i) = byte;
    }
    dest
}

#[no_mangle]
pub unsafe extern "C" fn memcmp(s1: *const c_void, s2: *const c_void, n: usize) -> i32 {
    let a = s1 as *const u8;
    let b = s2 as *const u8;
    for i in 0..n {
        let diff = (*a.add(i) as i32) - (*b.add(i) as i32);
        if diff != 0 {
            return diff;
        }
    }
    0
}
