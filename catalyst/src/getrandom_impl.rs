//! Custom getrandom implementation for SynthOS kernel
//!
//! Provides entropy for post-quantum signature verification (ML-DSA-44).
//! Uses RDRAND (hardware RNG). Panics if RDRAND is unavailable — all
//! x86-64 CPUs since Ivy Bridge (2012) and QEMU support it.

/// getrandom 0.3 custom backend entry point.
/// Activated by `--cfg getrandom_backend="custom"` in .cargo/config.toml.
#[no_mangle]
unsafe extern "Rust" fn __getrandom_v03_custom(
    dest: *mut u8,
    len: usize,
) -> Result<(), getrandom::Error> {
    let buf = core::slice::from_raw_parts_mut(dest, len);

    for chunk in buf.chunks_mut(8) {
        let mut val: u64 = 0;
        let mut ok = false;
        for _ in 0..10 {
            let success: u8;
            core::arch::asm!(
                "rdrand {val}",
                "setc {success}",
                val = out(reg) val,
                success = out(reg_byte) success,
                options(nostack),
            );
            if success != 0 {
                ok = true;
                break;
            }
        }
        if !ok {
            panic!("RDRAND failed after 10 retries — no hardware entropy source");
        }

        let bytes = val.to_le_bytes();
        for (i, &byte) in bytes.iter().enumerate() {
            if i < chunk.len() {
                chunk[i] = byte;
            }
        }
    }
    Ok(())
}

#[cfg(kani)]
mod verification {
    /// Property: Byte extraction doesn't panic
    #[kani::proof]
    fn verify_byte_extraction_safe() {
        let value: u64 = kani::any();
        let bytes = value.to_le_bytes();
        assert_eq!(bytes.len(), 8);
    }

    /// Property: Chunk iteration bounds are respected
    #[kani::proof]
    fn verify_chunk_bounds() {
        let mut buffer = [0u8; 5];
        let state: u64 = kani::any();
        let bytes = state.to_le_bytes();
        for (i, &byte) in bytes.iter().enumerate() {
            if i < buffer.len() {
                buffer[i] = byte;
            }
        }
        for i in 0..5 {
            assert_eq!(buffer[i], bytes[i]);
        }
    }
}
