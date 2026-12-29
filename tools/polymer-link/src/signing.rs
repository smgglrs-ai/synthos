use anyhow::{Context, Result};
use ml_dsa::{Generate, KeyExport, KeyInit, Keypair, MlDsa44, SignatureEncoding, Signer, Verifier};
use std::fs;
use std::path::Path;

pub type MlDsa44SigningKey = ml_dsa::SigningKey<MlDsa44>;
pub type MlDsa44VerifyingKey = ml_dsa::VerifyingKey<MlDsa44>;
pub type MlDsa44Signature = ml_dsa::Signature<MlDsa44>;

pub const MLDSA44_PUBKEY_SIZE: usize = 1312;
pub const MLDSA44_SEED_SIZE: usize = 32;
pub const MLDSA44_SIG_SIZE: usize = 2420;

pub fn generate_keypair() -> (MlDsa44VerifyingKey, MlDsa44SigningKey) {
    let sk = MlDsa44SigningKey::generate();
    let vk = sk.verifying_key();
    (vk, sk)
}

/// Header format_flags bit marking the binary as carrying an
/// ML-DSA-44 signature trailer. MUST be set BEFORE signing (the
/// signature covers the header). The kernel loader treats this
/// bit — not a size heuristic — as the signed/unsigned
/// discriminator (SYNTHOS-086 slice (d): the old size-only
/// inference made every unsigned binary larger than the trailer
/// "verify" garbage bytes).
pub const FORMAT_FLAG_SIGNED: u32 = 0x1;

/// Set the signed flag in the polymer header (format_flags at
/// bytes 12..16, LE). No-op if already set.
pub fn set_signed_flag(binary: &mut Vec<u8>) -> Result<()> {
    const HEADER_FORMAT_FLAGS_OFFSET: usize = 12;
    if binary.len() < HEADER_FORMAT_FLAGS_OFFSET + 4 {
        anyhow::bail!("Binary too small for a polymer header");
    }
    let mut flags = u32::from_le_bytes(
        binary[HEADER_FORMAT_FLAGS_OFFSET..HEADER_FORMAT_FLAGS_OFFSET + 4]
            .try_into()
            .unwrap(),
    );
    flags |= FORMAT_FLAG_SIGNED;
    binary[HEADER_FORMAT_FLAGS_OFFSET..HEADER_FORMAT_FLAGS_OFFSET + 4]
        .copy_from_slice(&flags.to_le_bytes());
    Ok(())
}

pub fn sign_binary(binary_data: &[u8], secret_key: &MlDsa44SigningKey) -> Result<Vec<u8>> {
    let sig: MlDsa44Signature = secret_key.sign(binary_data);
    let sig_bytes = sig.to_bytes();

    if sig_bytes.len() != MLDSA44_SIG_SIZE {
        anyhow::bail!(
            "Unexpected signature size: expected {}, got {}",
            MLDSA44_SIG_SIZE,
            sig_bytes.len()
        );
    }

    Ok(sig_bytes.to_vec())
}

pub fn verify_signature(
    binary_data: &[u8],
    signature: &[u8],
    public_key: &MlDsa44VerifyingKey,
) -> Result<bool> {
    if signature.len() != MLDSA44_SIG_SIZE {
        anyhow::bail!(
            "Invalid signature size: expected {}, got {}",
            MLDSA44_SIG_SIZE,
            signature.len()
        );
    }

    let sig = MlDsa44Signature::try_from(signature)
        .map_err(|_| anyhow::anyhow!("Failed to parse signature"))?;

    match public_key.verify(binary_data, &sig) {
        Ok(()) => Ok(true),
        Err(_) => Ok(false),
    }
}

pub fn save_keypair(
    pubkey_path: &Path,
    seckey_path: &Path,
    public_key: &MlDsa44VerifyingKey,
    secret_key: &MlDsa44SigningKey,
) -> Result<()> {
    fs::write(pubkey_path, public_key.to_bytes()).context("Failed to write public key")?;

    fs::write(seckey_path, secret_key.to_bytes()).context("Failed to write secret key")?;

    eprintln!("Saved keypair:");
    eprintln!(
        "  Public key:  {} ({} bytes)",
        pubkey_path.display(),
        MLDSA44_PUBKEY_SIZE
    );
    eprintln!(
        "  Secret key:  {} ({} bytes)",
        seckey_path.display(),
        MLDSA44_SEED_SIZE
    );

    Ok(())
}

pub fn load_secret_key(path: &Path) -> Result<MlDsa44SigningKey> {
    let key_bytes = fs::read(path)
        .with_context(|| format!("Failed to read secret key from {}", path.display()))?;

    if key_bytes.len() != MLDSA44_SEED_SIZE {
        anyhow::bail!(
            "Invalid secret key size: expected {}, got {}",
            MLDSA44_SEED_SIZE,
            key_bytes.len()
        );
    }

    let seed: ml_dsa::Seed = key_bytes
        .as_slice()
        .try_into()
        .map_err(|_| anyhow::anyhow!("Invalid seed length"))?;
    Ok(MlDsa44SigningKey::new(&seed))
}

pub fn load_public_key(path: &Path) -> Result<MlDsa44VerifyingKey> {
    let key_bytes = fs::read(path)
        .with_context(|| format!("Failed to read public key from {}", path.display()))?;

    if key_bytes.len() != MLDSA44_PUBKEY_SIZE {
        anyhow::bail!(
            "Invalid public key size: expected {}, got {}",
            MLDSA44_PUBKEY_SIZE,
            key_bytes.len()
        );
    }

    let enc: ml_dsa::EncodedVerifyingKey<MlDsa44> = key_bytes
        .as_slice()
        .try_into()
        .map_err(|_| anyhow::anyhow!("Invalid public key length"))?;
    Ok(MlDsa44VerifyingKey::new(&enc))
}

pub fn add_signature_to_binary(
    binary: Vec<u8>,
    signature: &[u8],
    public_key: &MlDsa44VerifyingKey,
) -> Result<Vec<u8>> {
    let mut signed_binary = binary;
    signed_binary.extend_from_slice(signature);
    signed_binary.extend_from_slice(&public_key.to_bytes());

    eprintln!();
    eprintln!("Added signature:");
    eprintln!("  Signature: {} bytes", MLDSA44_SIG_SIZE);
    eprintln!("  Public key: {} bytes", MLDSA44_PUBKEY_SIZE);
    eprintln!("  Total signed binary: {} bytes", signed_binary.len());

    Ok(signed_binary)
}
