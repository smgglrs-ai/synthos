#![no_std]
#![allow(clippy::result_unit_err)]

use fips204::ml_dsa_44;
use fips204::traits::{SerDes, Verifier};

pub const SIG_SIZE: usize = 2420;
pub const PUBKEY_SIZE: usize = 1312;

pub fn verify(message: &[u8], sig_bytes: &[u8], pubkey_bytes: &[u8]) -> Result<(), ()> {
    let pk = ml_dsa_44::PublicKey::try_from_bytes(pubkey_bytes.try_into().map_err(|_| ())?)
        .map_err(|_| ())?;
    let sig: [u8; SIG_SIZE] = sig_bytes.try_into().map_err(|_| ())?;
    if pk.verify(message, &sig, &[]) {
        Ok(())
    } else {
        Err(())
    }
}
