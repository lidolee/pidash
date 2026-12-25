//! The one account: user name and password (Argon2id).

use std::num::NonZeroU32;

use argon2::{Algorithm, Argon2, Params, Version};
use ring::pbkdf2;
use serde::{Deserialize, Serialize};

use super::secret::random;
use crate::error::AppError;
use crate::request;

/// Recommended by OWASP for Argon2id: 19 MiB, 2 passes. A Raspberry Pi that also drives a wall
/// display cannot spare more memory. Tests use the minimum.
const MEMORY_KIB: u32 = if cfg!(test) { 8 } else { 19 * 1024 };
const PASSES: u32 = if cfg!(test) { 1 } else { 2 };
const MIN_PASSWORD: usize = 10;
/// Nobody gets to make the device hash more than this.
const MAX_PASSWORD: usize = 200;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Account {
    pub user: String,
    /// Changes with every new password, so it also tells whether this is still the same account.
    pub salt: [u8; 16],
    hash: [u8; 32],
}

impl Account {
    /// Validates the input and computes the hash (slow).
    pub(super) fn new(user: &str, password: &str) -> Result<Self, AppError> {
        let user = user.trim().to_lowercase();
        let plain = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
        if !(3..=32).contains(&user.len()) || !user.chars().all(plain) {
            return Err(AppError::BadRequest(
                "The username needs 3 to 32 letters, digits, dots or dashes.".into(),
            ));
        }
        if password.chars().count() < MIN_PASSWORD {
            return Err(AppError::BadRequest(format!(
                "The password needs at least {MIN_PASSWORD} characters."
            )));
        }
        if password.len() > MAX_PASSWORD {
            return Err(AppError::BadRequest("This password is too long.".into()));
        }
        Self::hashed(user, password)
    }

    fn hashed(user: String, password: &str) -> Result<Self, AppError> {
        let salt = random()?;
        let hash = argon2id(password, &salt)?;
        Ok(Account { user, salt, hash })
    }

    pub(super) fn password_ok(&self, password: &str) -> bool {
        let given = || argon2id(password, &self.salt).ok();
        password.len() <= MAX_PASSWORD && given().is_some_and(|h| request::ct_eq(&h, &self.hash))
    }
}

pub(super) fn same_user(given: &str, user: &str) -> bool {
    given.trim().to_lowercase() == user
}

fn argon2id(password: &str, salt: &[u8]) -> Result<[u8; 32], AppError> {
    let fail = |e: argon2::Error| AppError::Internal(format!("Argon2: {e}"));
    let params = Params::new(MEMORY_KIB, PASSES, 1, Some(32)).map_err(fail)?;
    let mut hash = [0; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut hash)
        .map_err(fail)?;
    Ok(hash)
}

/// The rounds used by 0.10.1.
const OLD_ROUNDS: NonZeroU32 = NonZeroU32::new(if cfg!(test) { 10 } else { 600_000 }).unwrap();

/// Account from 0.10.1 (PBKDF2). It stays valid and becomes an [`Account`] on the first sign-in.
/// The second factor no longer exists; its fields stay until then so that 0.10.1 still finds them
/// after a rollback.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct OldAccount {
    pub user: String,
    salt: [u8; 16],
    hash: [u8; 32],
    secret: [u8; 20],
    last_step: u64,
}

impl OldAccount {
    pub(super) fn password_ok(&self, password: &str) -> bool {
        let (salt, given) = (&self.salt, password.as_bytes());
        password.len() <= MAX_PASSWORD
            && pbkdf2::verify(
                pbkdf2::PBKDF2_HMAC_SHA256,
                OLD_ROUNDS,
                salt,
                given,
                &self.hash,
            )
            .is_ok()
    }

    pub(super) fn renewed(&self, password: &str) -> Result<Account, AppError> {
        Account::hashed(self.user.clone(), password)
    }

    pub(super) fn same(&self, other: &OldAccount) -> bool {
        self.salt == other.salt
    }

    #[cfg(test)]
    pub(super) fn for_tests(user: &str, password: &str) -> Self {
        let (salt, mut hash) = ([1; 16], [0; 32]);
        let alg = pbkdf2::PBKDF2_HMAC_SHA256;
        pbkdf2::derive(alg, OLD_ROUNDS, &salt, password.as_bytes(), &mut hash);
        OldAccount {
            user: user.into(),
            salt,
            hash,
            secret: [3; 20],
            last_step: 5,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test vector from the reference implementation (test.c, Argon2id v1.3, t=2, m=2^16, p=1).
    #[test]
    fn matches_the_reference_implementation() {
        let params = Params::new(65536, 2, 1, Some(32)).unwrap();
        let mut hash = [0; 32];
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(b"password", b"somesalt", &mut hash)
            .unwrap();
        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        let want = "09316115d5cf24ed5a15a31a3ba326e5cf32edc24702987c02b6566f61913cf7";
        assert_eq!(hex, want);
    }

    #[test]
    fn name_and_password_have_rules() {
        for (user, password) in [
            ("ab", "long enough!"),
            ("a b c", "long enough!"),
            ("owner", "too short"),
            ("owner", &"x".repeat(MAX_PASSWORD + 1)),
        ] {
            assert!(Account::new(user, password).is_err(), "{user}");
        }
        let a = Account::new(" Owner ", "long enough!").unwrap();
        assert!(same_user("OWNER", &a.user) && !same_user("owne", &a.user));
        assert!(a.password_ok("long enough!") && !a.password_ok("long enough"));
        assert_ne!(a.salt, Account::new("owner", "long enough!").unwrap().salt);
    }
}
