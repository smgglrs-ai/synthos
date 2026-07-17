//! Content hashing via BLAKE3 (cryptographic, 256-bit)

pub fn content_hash(data: &[u8]) -> [u8; 32] {
    *blake3::hash(data).as_bytes()
}
