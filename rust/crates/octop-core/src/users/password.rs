//! Argon2id password hashing and change-password policy checks.
//!
//! Mirrors `octop.infra.users.password`. Hash parameters match the
//! `argon2-cffi` `PasswordHasher()` defaults (`argon2id`, v19, m=65536,
//! t=3, p=4, 32-byte hash, 16-byte salt) so hashes produced by either
//! implementation verify on the other side.

use crate::errors::OctopError;
use crate::errors_codes as codes;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};

pub const MIN_PASSWORD_LENGTH: usize = 8;

const MEMORY_COST_KIB: u32 = 65_536;
const TIME_COST: u32 = 3;
const PARALLELISM: u32 = 4;

const COMMON_PASSWORDS: &[&str] = &[
    "password",
    "password1",
    "password12",
    "password123",
    "12345678",
    "123456789",
    "qwerty123",
    "admin123",
    "welcome1",
    "letmein1",
    "changeme1",
    "octop123",
    "abc12345",
    "iloveyou1",
];

fn hasher() -> Argon2<'static> {
    let params =
        Params::new(MEMORY_COST_KIB, TIME_COST, PARALLELISM, None).expect("argon2 parameters");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

/// Hash `plain` into a PHC string. Empty input is an error (Python `ValueError`).
pub fn hash_password(plain: &str) -> Result<String, String> {
    if plain.is_empty() {
        return Err("password must not be empty".into());
    }
    let mut raw = [0u8; 16];
    getrandom::getrandom(&mut raw).map_err(|e| e.to_string())?;
    let salt = SaltString::encode_b64(&raw).map_err(|e| e.to_string())?;
    hasher()
        .hash_password(plain.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| e.to_string())
}

/// Verify `plain` against a stored PHC hash; malformed hashes return `false`.
pub fn verify_password(plain: &str, hashed: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hashed) else {
        return false;
    };
    Argon2::default()
        .verify_password(plain.as_bytes(), &parsed)
        .is_ok()
}

/// Raise `OctopError` when `password` is too weak or equals `old_password`.
pub fn validate_password_policy(
    password: &str,
    old_password: Option<&str>,
) -> Result<(), OctopError> {
    if let Some(old) = old_password {
        if password == old {
            return Err(OctopError::new(
                codes::PASSWORD_SAME_AS_OLD,
                "new password must differ from current password",
            ));
        }
    }
    // Python `len(str)` counts code points, same as `chars().count()`.
    if password.chars().count() < MIN_PASSWORD_LENGTH {
        return Err(OctopError::new(
            codes::PASSWORD_TOO_WEAK,
            "password too short",
        ));
    }
    let has_letter = password.chars().any(|c| c.is_alphabetic());
    let has_digit = password.chars().any(|c| c.is_numeric());
    if !(has_letter && has_digit) {
        return Err(OctopError::new(
            codes::PASSWORD_TOO_WEAK,
            "password must include letters and digits",
        ));
    }
    if COMMON_PASSWORDS.contains(&password.to_lowercase().as_str()) {
        return Err(OctopError::new(
            codes::PASSWORD_TOO_WEAK,
            "password is too common",
        ));
    }
    Ok(())
}
