//! Random secrets and what is stored of them. A secret has 256 random bits, for which a slow hash would
//! gain nothing; the password is hashed in [`super::account`].

use ring::rand::{SecureRandom, SystemRandom};

use crate::error::AppError;

pub(super) fn random<const N: usize>() -> Result<[u8; N], AppError> {
    let mut b = [0u8; N];
    SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| AppError::Internal("no randomness from the system".into()))?;
    Ok(b)
}

pub(super) fn random_hex() -> Result<String, AppError> {
    Ok(hex(&random::<32>()?))
}

pub(super) fn hash(secret: &str) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, secret.as_bytes()).as_ref())
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
