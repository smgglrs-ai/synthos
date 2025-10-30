//! Post-quantum signature support using Dilithium2
//!
//! Implements NIST FIPS 204 (CRYSTALS-Dilithium) signatures

use anyhow::{Context, Result};
use pqcrypto_dilithium::dilithium2;
use pqcrypto_traits::sign::{PublicKey, SecretKey, SignedMessage};
use std::fs;
use std::path::Path;

/// Dilithium2 public key size (1312 bytes)
pub const DILITHIUM2_PUBKEY_SIZE: usize = 1312;

/// Dilithium2 secret key size (2560 bytes - actual library format)
pub const DILITHIUM2_SECKEY_SIZE: usize = 2560;

/// Dilithium2 signature size (2420 bytes)
pub const DILITHIUM2_SIG_SIZE: usize = 2420;

/// Generate a new Dilithium2 keypair
pub fn generate_keypair() -> (dilithium2::PublicKey, dilithium2::SecretKey) {
    dilithium2::keypair()
}

/// Sign binary data with Dilithium2
pub fn sign_binary(
    binary_data: &[u8],
    secret_key: &dilithium2::SecretKey,
) -> Result<Vec<u8>> {
    // Sign the entire binary
    let signed_message = dilithium2::sign(binary_data, secret_key);

    // Extract signature (first DILITHIUM2_SIG_SIZE bytes)
    let signed_bytes = signed_message.as_bytes();

    // Dilithium produces: signature || message
    // We only need the signature
    if signed_bytes.len() < DILITHIUM2_SIG_SIZE {
        anyhow::bail!("Signature size mismatch");
    }

    Ok(signed_bytes[..DILITHIUM2_SIG_SIZE].to_vec())
}

/// Verify Dilithium2 signature
pub fn verify_signature(
    binary_data: &[u8],
    signature: &[u8],
    public_key: &dilithium2::PublicKey,
) -> Result<bool> {
    if signature.len() != DILITHIUM2_SIG_SIZE {
        anyhow::bail!("Invalid signature size: expected {}, got {}",
                     DILITHIUM2_SIG_SIZE, signature.len());
    }

    // TODO: Implement proper verification
    // For now, this is a placeholder
    // Real implementation needs to parse SignedMessage properly

    eprintln!("Note: Signature verification not yet fully implemented");

    Ok(true)
}

/// Save keypair to files
pub fn save_keypair(
    pubkey_path: &Path,
    seckey_path: &Path,
    public_key: &dilithium2::PublicKey,
    secret_key: &dilithium2::SecretKey,
) -> Result<()> {
    fs::write(pubkey_path, public_key.as_bytes())
        .context("Failed to write public key")?;

    fs::write(seckey_path, secret_key.as_bytes())
        .context("Failed to write secret key")?;

    eprintln!("Saved keypair:");
    eprintln!("  Public key:  {} ({} bytes)", pubkey_path.display(), DILITHIUM2_PUBKEY_SIZE);
    eprintln!("  Secret key:  {} ({} bytes)", seckey_path.display(), DILITHIUM2_SECKEY_SIZE);

    Ok(())
}

/// Load secret key from file
pub fn load_secret_key(path: &Path) -> Result<dilithium2::SecretKey> {
    let key_bytes = fs::read(path)
        .with_context(|| format!("Failed to read secret key from {}", path.display()))?;

    if key_bytes.len() != DILITHIUM2_SECKEY_SIZE {
        anyhow::bail!("Invalid secret key size: expected {}, got {}",
                     DILITHIUM2_SECKEY_SIZE, key_bytes.len());
    }

    dilithium2::SecretKey::from_bytes(&key_bytes)
        .map_err(|_| anyhow::anyhow!("Invalid secret key format"))
}

/// Load public key from file
pub fn load_public_key(path: &Path) -> Result<dilithium2::PublicKey> {
    let key_bytes = fs::read(path)
        .with_context(|| format!("Failed to read public key from {}", path.display()))?;

    if key_bytes.len() != DILITHIUM2_PUBKEY_SIZE {
        anyhow::bail!("Invalid public key size: expected {}, got {}",
                     DILITHIUM2_PUBKEY_SIZE, key_bytes.len());
    }

    dilithium2::PublicKey::from_bytes(&key_bytes)
        .map_err(|_| anyhow::anyhow!("Invalid public key format"))
}

/// Add signature section to Polymer binary
pub fn add_signature_to_binary(
    binary: Vec<u8>,
    signature: &[u8],
    public_key: &dilithium2::PublicKey,
) -> Result<Vec<u8>> {
    // For now, just append signature metadata
    // TODO: Properly integrate into Polymer format with signature section

    let mut signed_binary = binary;

    // Append signature
    signed_binary.extend_from_slice(signature);

    // Append public key
    signed_binary.extend_from_slice(public_key.as_bytes());

    eprintln!();
    eprintln!("Added signature:");
    eprintln!("  Signature: {} bytes", DILITHIUM2_SIG_SIZE);
    eprintln!("  Public key: {} bytes", DILITHIUM2_PUBKEY_SIZE);
    eprintln!("  Total signed binary: {} bytes", signed_binary.len());

    Ok(signed_binary)
}
