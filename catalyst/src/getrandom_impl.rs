//! Custom getrandom implementation for SynthOS kernel
//!
//! This provides a minimal entropy source for the kernel's cryptographic operations.
//! In a production system, this would integrate with hardware RNG sources.

use getrandom::{register_custom_getrandom, Error};

/// Simple PRNG for kernel entropy (UNSAFE FOR PRODUCTION)
/// TODO: Replace with hardware entropy sources (RDRAND, RDSEED, etc.)
static mut COUNTER: u64 = 0x1234567890abcdef;

fn kernel_getrandom(dest: &mut [u8]) -> Result<(), Error> {
    unsafe {
        for chunk in dest.chunks_mut(8) {
            // Simple linear congruential generator - NOT cryptographically secure
            COUNTER = COUNTER.wrapping_mul(0x5851f42d4c957f2d).wrapping_add(0x14057b7ef767814f);
            let bytes = COUNTER.to_le_bytes();

            for (i, &byte) in bytes.iter().enumerate() {
                if i < chunk.len() {
                    chunk[i] = byte;
                }
            }
        }
    }
    Ok(())
}

register_custom_getrandom!(kernel_getrandom);