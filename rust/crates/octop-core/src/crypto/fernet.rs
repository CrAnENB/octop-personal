//! Port of `octop.infra.crypto.fernet` (Fernet tokens keyed by purpose).
//!
//! Token format is byte-compatible with `cryptography.fernet.Fernet`:
//! `0x80 || timestamp(8, big-endian) || IV(16) || AES-128-CBC(PKCS7) ||
//! HMAC-SHA256(32)`, urlsafe-base64 with padding.

use crate::pyjson;
use aes::Aes128;
use base64::engine::general_purpose::URL_SAFE;
use base64::Engine;
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use serde_json::{Map, Value};
use sha2::Sha256;
use std::time::{SystemTime, UNIX_EPOCH};

use super::secrets_store::{SecretStore, StoreError};

type Aes128CbcEnc = cbc::Encryptor<Aes128>;
type Aes128CbcDec = cbc::Decryptor<Aes128>;
type HmacSha256 = Hmac<Sha256>;

pub const PURPOSE_CONNECTOR: &str = "connector_fernet";
pub const PURPOSE_BRIDGE: &str = "bridge_fernet";
pub const PURPOSE_SSO: &str = "sso_fernet";
pub const PURPOSE_STORAGE: &str = "storage_fernet";
pub const PURPOSE_PROVIDER: &str = "provider_fernet";
pub const PURPOSE_VOICE: &str = "voice_fernet";
pub const PURPOSE_SETTINGS: &str = "settings_secret_fernet";
pub const PURPOSE_MFA: &str = "mfa_fernet";

pub const FERNET_VERSION: u8 = 0x80;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FernetError {
    InvalidToken,
    InvalidKey(String),
    Store(String),
}

impl std::fmt::Display for FernetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FernetError::InvalidToken => write!(f, "InvalidToken"),
            FernetError::InvalidKey(m) => write!(f, "invalid Fernet key: {m}"),
            FernetError::Store(m) => write!(f, "secret store error: {m}"),
        }
    }
}

impl std::error::Error for FernetError {}

impl From<StoreError> for FernetError {
    fn from(e: StoreError) -> Self {
        FernetError::Store(e.0)
    }
}

/// Generate a fresh URL-safe base64 32-byte key (44 chars with `=`).
pub fn generate_key() -> String {
    let mut raw = [0u8; 32];
    getrandom::getrandom(&mut raw).expect("OS random source unavailable");
    URL_SAFE.encode(raw)
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[derive(Clone)]
pub struct Fernet {
    signing_key: [u8; 16],
    encryption_key: [u8; 16],
}

impl Fernet {
    /// Build from a base64-encoded 32-byte key (as produced by [`generate_key`]).
    pub fn new(key: &[u8]) -> Result<Self, FernetError> {
        let decoded = URL_SAFE
            .decode(key)
            .map_err(|e| FernetError::InvalidKey(e.to_string()))?;
        if decoded.len() != 32 {
            return Err(FernetError::InvalidKey(format!(
                "key must be 32 url-safe base64-encoded bytes, got {} bytes",
                decoded.len()
            )));
        }
        let mut signing_key = [0u8; 16];
        let mut encryption_key = [0u8; 16];
        signing_key.copy_from_slice(&decoded[..16]);
        encryption_key.copy_from_slice(&decoded[16..]);
        Ok(Fernet {
            signing_key,
            encryption_key,
        })
    }

    /// The base64 key material this instance was built from.
    pub fn key_bytes(&self) -> [u8; 32] {
        let mut raw = [0u8; 32];
        raw[..16].copy_from_slice(&self.signing_key);
        raw[16..].copy_from_slice(&self.encryption_key);
        raw
    }

    pub fn encrypt_at(&self, plain: &[u8], timestamp: u64) -> String {
        let mut iv = [0u8; 16];
        getrandom::getrandom(&mut iv).expect("OS random source unavailable");
        let ciphertext = Aes128CbcEnc::new_from_slices(&self.encryption_key, &iv)
            .expect("16-byte key and IV")
            .encrypt_padded_vec_mut::<Pkcs7>(plain);

        let mut basic_info = Vec::with_capacity(1 + 8 + 16 + ciphertext.len());
        basic_info.push(FERNET_VERSION);
        basic_info.extend_from_slice(&timestamp.to_be_bytes());
        basic_info.extend_from_slice(&iv);
        basic_info.extend_from_slice(&ciphertext);
        let tag = hmac_sha256(&self.signing_key, &basic_info);
        basic_info.extend_from_slice(&tag);
        URL_SAFE.encode(basic_info)
    }

    /// Encrypt using the current wall clock (same as Python `Fernet.encrypt`).
    pub fn encrypt(&self, plain: &[u8]) -> String {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.encrypt_at(plain, ts)
    }

    pub fn decrypt(&self, token: &str) -> Result<Vec<u8>, FernetError> {
        let raw = URL_SAFE
            .decode(token.as_bytes())
            .map_err(|_| FernetError::InvalidToken)?;
        // 1 version + 8 timestamp + 16 IV + >=16 ciphertext + 32 HMAC
        if raw.len() < 1 + 8 + 16 + 16 + 32 {
            return Err(FernetError::InvalidToken);
        }
        if raw[0] != FERNET_VERSION {
            return Err(FernetError::InvalidToken);
        }
        let body = &raw[..raw.len() - 32];
        let tag = &raw[raw.len() - 32..];
        let expected = hmac_sha256(&self.signing_key, body);
        if !constant_time_eq(&expected, tag) {
            return Err(FernetError::InvalidToken);
        }
        let iv = &body[9..25];
        let ciphertext = &body[25..];
        if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
            return Err(FernetError::InvalidToken);
        }
        Aes128CbcDec::new_from_slices(&self.encryption_key, iv)
            .map_err(|_| FernetError::InvalidToken)?
            .decrypt_padded_vec_mut::<Pkcs7>(ciphertext)
            .map_err(|_| FernetError::InvalidToken)
    }

    /// Extract the embedded timestamp without decrypting (not in Python API;
    /// helper for tests/tooling).
    pub fn extract_timestamp(&self, token: &str) -> Result<u64, FernetError> {
        let raw = URL_SAFE
            .decode(token.as_bytes())
            .map_err(|_| FernetError::InvalidToken)?;
        if raw.len() < 9 || raw[0] != FERNET_VERSION {
            return Err(FernetError::InvalidToken);
        }
        let mut ts = [0u8; 8];
        ts.copy_from_slice(&raw[1..9]);
        Ok(u64::from_be_bytes(ts))
    }
}

// ── Purpose-keyed helpers (mirror `octop.infra.crypto.fernet`) ──────────────

pub fn get_fernet(repo: &dyn SecretStore, purpose: &str) -> Result<Fernet, FernetError> {
    let raw = repo.get_or_create_with(purpose, &|| generate_key().into_bytes())?;
    Fernet::new(&raw)
}

pub fn encrypt_bytes(
    repo: &dyn SecretStore,
    purpose: &str,
    plain: &[u8],
) -> Result<Vec<u8>, FernetError> {
    Ok(get_fernet(repo, purpose)?.encrypt(plain).into_bytes())
}

pub fn decrypt_bytes(
    repo: &dyn SecretStore,
    purpose: &str,
    blob: &[u8],
) -> Result<Vec<u8>, FernetError> {
    let token = std::str::from_utf8(blob).map_err(|_| FernetError::InvalidToken)?;
    get_fernet(repo, purpose)?.decrypt(token)
}

pub fn encrypt_str(
    repo: &dyn SecretStore,
    purpose: &str,
    plain: &str,
) -> Result<Vec<u8>, FernetError> {
    encrypt_bytes(repo, purpose, plain.as_bytes())
}

pub fn decrypt_str(
    repo: &dyn SecretStore,
    purpose: &str,
    blob: &[u8],
) -> Result<String, FernetError> {
    let bytes = decrypt_bytes(repo, purpose, blob)?;
    String::from_utf8(bytes).map_err(|_| FernetError::InvalidToken)
}

pub fn encrypt_json(
    repo: &dyn SecretStore,
    purpose: &str,
    payload: &Map<String, Value>,
) -> Result<Vec<u8>, FernetError> {
    let text = pyjson::dumps(&Value::Object(payload.clone()));
    encrypt_bytes(repo, purpose, text.as_bytes())
}

pub fn decrypt_json(
    repo: &dyn SecretStore,
    purpose: &str,
    blob: &[u8],
) -> Result<Map<String, Value>, FernetError> {
    let text = decrypt_str(repo, purpose, blob)?;
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Ok(Map::new()),
    }
}

/// Encrypt a TEXT-column secret to an ASCII Fernet token.
pub fn seal_text(
    repo: &dyn SecretStore,
    purpose: &str,
    plain: Option<&str>,
) -> Result<Option<String>, FernetError> {
    match plain {
        None => Ok(None),
        Some(text) => Ok(Some(
            String::from_utf8(encrypt_str(repo, purpose, text)?)
                .map_err(|_| FernetError::InvalidToken)?,
        )),
    }
}

/// Decrypt a TEXT-column secret; legacy plaintext is returned as-is.
///
/// Mirrors Python's `except (InvalidToken, ValueError, UnicodeEncodeError)`.
pub fn open_text(
    repo: &dyn SecretStore,
    purpose: &str,
    stored: Option<&str>,
) -> Result<Option<String>, FernetError> {
    let Some(stored) = stored else {
        return Ok(None);
    };
    if stored.is_empty() || !stored.is_ascii() {
        return Ok(Some(stored.to_string()));
    }
    match decrypt_str(repo, purpose, stored.as_bytes()) {
        Ok(plain) => Ok(Some(plain)),
        Err(FernetError::InvalidToken) | Err(FernetError::InvalidKey(_)) => {
            Ok(Some(stored.to_string()))
        }
        Err(other) => Err(other),
    }
}

/// Encrypt a `secrets.v` blob.
pub fn seal_secret_bytes(
    repo: &dyn SecretStore,
    purpose: &str,
    plain: &[u8],
) -> Result<Vec<u8>, FernetError> {
    encrypt_bytes(repo, purpose, plain)
}

/// Decrypt a `secrets.v` blob; legacy plaintext bytes are returned as-is.
pub fn open_secret_bytes(
    repo: &dyn SecretStore,
    purpose: &str,
    stored: &[u8],
) -> Result<Vec<u8>, FernetError> {
    match decrypt_bytes(repo, purpose, stored) {
        Ok(plain) => Ok(plain),
        Err(FernetError::InvalidToken) => Ok(stored.to_vec()),
        Err(FernetError::InvalidKey(_)) => Ok(stored.to_vec()),
        Err(e @ FernetError::Store(_)) => Err(e),
    }
}
