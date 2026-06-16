//! Content hashing
//!
//! Minimal 256-bit hash for content addressing.
//! Uses a simple Merkle-Damgård construction over 32-byte blocks.
//! TODO: Replace with BLAKE3 when a no_std crate is available.

pub fn content_hash(data: &[u8]) -> [u8; 32] {
    // FNV-1a extended to 256 bits via 4 independent 64-bit lanes
    let mut h0: u64 = 0xcbf29ce484222325;
    let mut h1: u64 = 0x6c62272e07bb0142;
    let mut h2: u64 = 0xe73e32d235d4f4b5;
    let mut h3: u64 = 0x8b51d7d846899f1a;

    for (i, &b) in data.iter().enumerate() {
        let lane = i & 3;
        match lane {
            0 => { h0 ^= b as u64; h0 = h0.wrapping_mul(0x100000001b3); }
            1 => { h1 ^= b as u64; h1 = h1.wrapping_mul(0x100000001b3); }
            2 => { h2 ^= b as u64; h2 = h2.wrapping_mul(0x100000001b3); }
            _ => { h3 ^= b as u64; h3 = h3.wrapping_mul(0x100000001b3); }
        }
    }

    // Mix length into all lanes
    let len = data.len() as u64;
    h0 ^= len; h0 = h0.wrapping_mul(0x100000001b3);
    h1 ^= len; h1 = h1.wrapping_mul(0x100000001b3);
    h2 ^= len; h2 = h2.wrapping_mul(0x100000001b3);
    h3 ^= len; h3 = h3.wrapping_mul(0x100000001b3);

    let mut result = [0u8; 32];
    result[0..8].copy_from_slice(&h0.to_le_bytes());
    result[8..16].copy_from_slice(&h1.to_le_bytes());
    result[16..24].copy_from_slice(&h2.to_le_bytes());
    result[24..32].copy_from_slice(&h3.to_le_bytes());
    result
}
