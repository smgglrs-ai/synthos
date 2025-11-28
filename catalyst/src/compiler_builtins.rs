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

// ============================================================================
// Kani Verification Harnesses
// ============================================================================

#[cfg(kani)]
mod verification {
    use super::*;

    /// Property: memcpy copies all bytes correctly
    ///
    /// Verifies that memcpy transfers each byte from source to destination
    /// without corruption or reordering.
    #[kani::proof]
    fn verify_memcpy_correctness() {
        const MAX_SIZE: usize = 8;
        let size: usize = kani::any();
        kani::assume(size <= MAX_SIZE);

        let mut src = [0u8; MAX_SIZE];
        let mut dst = [0u8; MAX_SIZE];

        // Initialize source with symbolic values
        for i in 0..MAX_SIZE {
            src[i] = kani::any();
        }

        unsafe {
            memcpy(
                dst.as_mut_ptr() as *mut c_void,
                src.as_ptr() as *const c_void,
                size,
            );
        }

        // Property: All copied bytes match source
        for i in 0..size {
            assert_eq!(dst[i], src[i]);
        }
    }

    /// Property: memcpy returns destination pointer
    ///
    /// Verifies that memcpy returns the original destination pointer,
    /// which is required by the C standard.
    #[kani::proof]
    fn verify_memcpy_returns_dest() {
        let mut buffer = [0u8; 4];
        let dest_ptr = buffer.as_mut_ptr() as *mut c_void;

        unsafe {
            let result = memcpy(dest_ptr, buffer.as_ptr() as *const c_void, 0);
            assert_eq!(result, dest_ptr);
        }
    }

    /// Property: memset fills all bytes with the specified value
    ///
    /// Verifies that memset correctly fills the entire buffer with
    /// the specified byte value.
    #[kani::proof]
    fn verify_memset_fills_correctly() {
        const MAX_SIZE: usize = 8;
        let size: usize = kani::any();
        let fill_value: i32 = kani::any();
        kani::assume(size <= MAX_SIZE);

        let mut buffer = [0u8; MAX_SIZE];

        unsafe {
            memset(buffer.as_mut_ptr() as *mut c_void, fill_value, size);
        }

        // Property: All bytes in range are set to (fill_value as u8)
        let expected = fill_value as u8;
        for i in 0..size {
            assert_eq!(buffer[i], expected);
        }
    }

    /// Property: memset returns destination pointer
    ///
    /// Verifies that memset returns the original destination pointer.
    #[kani::proof]
    fn verify_memset_returns_dest() {
        let mut buffer = [0u8; 4];
        let dest_ptr = buffer.as_mut_ptr() as *mut c_void;

        unsafe {
            let result = memset(dest_ptr, 0, 0);
            assert_eq!(result, dest_ptr);
        }
    }

    /// Property: memcmp returns 0 for equal buffers
    ///
    /// Verifies that comparing identical buffers returns 0.
    #[kani::proof]
    fn verify_memcmp_equal_buffers() {
        const SIZE: usize = 4;
        let mut a = [0u8; SIZE];
        let mut b = [0u8; SIZE];

        // Fill with same symbolic values
        for i in 0..SIZE {
            let val: u8 = kani::any();
            a[i] = val;
            b[i] = val;
        }

        unsafe {
            let result = memcmp(
                a.as_ptr() as *const c_void,
                b.as_ptr() as *const c_void,
                SIZE,
            );
            assert_eq!(result, 0);
        }
    }

    /// Property: memcmp returns correct sign for first difference
    ///
    /// Verifies that memcmp returns positive when first buffer > second
    /// and negative when first buffer < second.
    #[kani::proof]
    fn verify_memcmp_difference_sign() {
        let a: [u8; 2] = [10, 0];
        let b: [u8; 2] = [5, 0];

        unsafe {
            // a[0] > b[0], so result should be positive
            let result = memcmp(
                a.as_ptr() as *const c_void,
                b.as_ptr() as *const c_void,
                2,
            );
            assert!(result > 0);

            // b[0] < a[0], so result should be negative
            let result2 = memcmp(
                b.as_ptr() as *const c_void,
                a.as_ptr() as *const c_void,
                2,
            );
            assert!(result2 < 0);
        }
    }

    /// Property: memcmp with zero length returns 0
    ///
    /// Verifies that comparing zero bytes always returns 0.
    #[kani::proof]
    fn verify_memcmp_zero_length() {
        let a: [u8; 1] = [42];
        let b: [u8; 1] = [99];

        unsafe {
            let result = memcmp(
                a.as_ptr() as *const c_void,
                b.as_ptr() as *const c_void,
                0,
            );
            assert_eq!(result, 0);
        }
    }

    /// Property: memset truncates value to u8
    ///
    /// Verifies that memset correctly truncates the i32 value to u8.
    #[kani::proof]
    fn verify_memset_truncation() {
        let mut buffer = [0u8; 2];

        unsafe {
            // 0x1234 should be truncated to 0x34
            memset(buffer.as_mut_ptr() as *mut c_void, 0x1234, 2);
        }

        assert_eq!(buffer[0], 0x34);
        assert_eq!(buffer[1], 0x34);
    }
}
