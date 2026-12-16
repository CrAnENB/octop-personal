//! Port of `octop.infra.auth.tokens` (HS256 access-token JWTs).
//!
//! Token layout is byte-compatible with PyJWT's `jwt.encode(payload, secret,
//! algorithm="HS256")` and decode mirrors PyJWT's default validation set.

use crate::pyjson;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::{Hmac, Mac};
use serde_json::{Map, Value};
use sha2::Sha256;
use std::time::{SystemTime, UNIX_EPOCH};

type HmacSha256 = Hmac<Sha256>;

pub const PURPOSE_ACCESS: &str = "access";
pub const PURPOSE_MFA: &str = "mfa";
pub const PURPOSE_REAUTH: &str = "reauth";
pub const PURPOSE_AGENT: &str = "agent";
const VALID_PURPOSES: [&str; 4] = [PURPOSE_ACCESS, PURPOSE_MFA, PURPOSE_REAUTH, PURPOSE_AGENT];

pub const MFA_TOKEN_TTL_SECONDS: i64 = 300;
pub const REAUTH_TOKEN_TTL_SECONDS: i64 = 300;
pub const AGENT_TOKEN_TTL_SECONDS: i64 = 120;
pub const DEFAULT_ACCESS_TTL_SECONDS: i64 = 86400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenError {
    Expired,
    Invalid(String),
    /// `ValueError` raised before any encoding (bad purpose / missing claim).
    Value(String),
}

impl std::fmt::Display for TokenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TokenError::Expired => write!(f, "token expired"),
            TokenError::Invalid(m) => write!(f, "invalid token: {m}"),
            TokenError::Value(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for TokenError {}

/// Inputs to [`sign_token`]; mirrors the keyword arguments of
/// `tokens.sign_token`.
#[derive(Debug, Clone)]
pub struct SignOptions<'a> {
    pub sub: i64,
    pub uname: &'a str,
    pub role: &'a str,
    pub purpose: &'a str,
    pub ttl_seconds: i64,
    pub mfa_version: i64,
    pub password_version: i64,
    pub amr: Option<&'a str>,
    pub jti: Option<&'a str>,
    pub agent_id: Option<&'a str>,
}

impl<'a> SignOptions<'a> {
    pub fn access(sub: i64, uname: &'a str, role: &'a str) -> Self {
        SignOptions {
            sub,
            uname,
            role,
            purpose: PURPOSE_ACCESS,
            ttl_seconds: DEFAULT_ACCESS_TTL_SECONDS,
            mfa_version: 0,
            password_version: 0,
            amr: None,
            jti: None,
            agent_id: None,
        }
    }
}

pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn now_secs_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// `secrets.token_urlsafe(16)`: 16 random bytes, base64url, no padding.
pub fn token_urlsafe_16() -> String {
    let mut buf = [0u8; 16];
    getrandom::getrandom(&mut buf).expect("OS random source unavailable");
    URL_SAFE_NO_PAD.encode(buf)
}

fn hmac_sign(secret: &[u8], signing_input: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(signing_input);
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

/// Mint a JWT at an explicit timestamp (deterministic tests / parity runs).
pub fn sign_token_at(
    secret: &[u8],
    opts: &SignOptions<'_>,
    now: i64,
) -> Result<String, TokenError> {
    if !VALID_PURPOSES.contains(&opts.purpose) {
        return Err(TokenError::Value(format!(
            "invalid token purpose: '{}'",
            opts.purpose
        )));
    }
    let mut payload = Map::new();
    payload.insert("sub".into(), Value::String(opts.sub.to_string()));
    payload.insert("uname".into(), Value::String(opts.uname.to_string()));
    payload.insert("role".into(), Value::String(opts.role.to_string()));
    payload.insert("purpose".into(), Value::String(opts.purpose.to_string()));
    payload.insert("iat".into(), Value::from(now));
    payload.insert("exp".into(), Value::from(now + opts.ttl_seconds));

    match opts.purpose {
        PURPOSE_ACCESS => {
            payload.insert("mfa_version".into(), Value::from(opts.mfa_version));
            payload.insert(
                "password_version".into(),
                Value::from(opts.password_version),
            );
        }
        PURPOSE_AGENT => {
            let Some(agent_id) = opts.agent_id.filter(|s| !s.is_empty()) else {
                return Err(TokenError::Value("agent tokens require agent_id".into()));
            };
            payload.insert("mfa_version".into(), Value::from(opts.mfa_version));
            payload.insert(
                "password_version".into(),
                Value::from(opts.password_version),
            );
            payload.insert("agent_id".into(), Value::String(agent_id.to_string()));
            let jti = match opts.jti {
                Some(j) if !j.is_empty() => j.to_string(),
                _ => token_urlsafe_16(),
            };
            payload.insert("jti".into(), Value::String(jti));
        }
        PURPOSE_MFA => {
            payload.insert("mfa_version".into(), Value::from(opts.mfa_version));
            let Some(amr) = opts.amr else {
                return Err(TokenError::Value("mfa tokens require amr".into()));
            };
            payload.insert("amr".into(), Value::String(amr.to_string()));
            let jti = match opts.jti {
                Some(j) if !j.is_empty() => j.to_string(),
                _ => token_urlsafe_16(),
            };
            payload.insert("jti".into(), Value::String(jti));
        }
        PURPOSE_REAUTH => {
            let jti = match opts.jti {
                Some(j) if !j.is_empty() => j.to_string(),
                _ => token_urlsafe_16(),
            };
            payload.insert("jti".into(), Value::String(jti));
        }
        _ => unreachable!("purpose validated above"),
    }

    let header = r#"{"alg":"HS256","typ":"JWT"}"#;
    let payload_json = pyjson::dumps_ascii_compact(&Value::Object(payload));
    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.as_bytes()),
        URL_SAFE_NO_PAD.encode(payload_json.as_bytes())
    );
    let sig = hmac_sign(secret, signing_input.as_bytes());
    Ok(format!("{}.{}", signing_input, URL_SAFE_NO_PAD.encode(sig)))
}

/// Mint a JWT using the current wall clock.
pub fn sign_token(secret: &[u8], opts: &SignOptions<'_>) -> Result<String, TokenError> {
    sign_token_at(secret, opts, now_secs())
}

fn decode_segment(seg: &str) -> Result<Vec<u8>, TokenError> {
    if seg.contains('=') {
        // PyJWT rejects/ignores padding? base64url_decode adds padding itself and
        // rejects already-padded input inconsistently; Octop never emits padding.
    }
    URL_SAFE_NO_PAD
        .decode(seg.as_bytes())
        .map_err(|e| TokenError::Invalid(format!("Invalid base64url segment: {e}")))
}

/// Convert a JSON value the way Python's `int(value)` does for the scalar
/// types PyJWT accepts; `None` when conversion fails.
fn py_int(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i)
            } else if let Some(u) = n.as_u64() {
                if u <= i64::MAX as u64 {
                    Some(u as i64)
                } else {
                    None
                }
            } else {
                n.as_f64()
                    .filter(|f| f.is_finite())
                    .map(|f| f.trunc() as i64)
            }
        }
        Value::String(s) => s.trim().parse::<i64>().ok(),
        Value::Bool(b) => Some(if *b { 1 } else { 0 }),
        _ => None,
    }
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
    }
}

fn decode_with(
    secret: &[u8],
    token: &str,
    now: f64,
    verify_exp: bool,
) -> Result<Map<String, Value>, TokenError> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err(TokenError::Invalid("Not enough segments".into()));
    }
    let (header_b64, payload_b64, sig_b64) = (parts[0], parts[1], parts[2]);
    let header_bytes = decode_segment(header_b64)?;
    let payload_bytes = decode_segment(payload_b64)?;
    let sig_bytes = decode_segment(sig_b64)?;

    let header: Value = serde_json::from_slice(&header_bytes)
        .map_err(|e| TokenError::Invalid(format!("Invalid header: {e}")))?;
    let Value::Object(header_map) = header else {
        return Err(TokenError::Invalid("Invalid header".into()));
    };
    match header_map.get("alg").and_then(|v| v.as_str()) {
        Some("HS256") => {}
        _ => {
            return Err(TokenError::Invalid(
                "The specified alg value is not allowed".into(),
            ))
        }
    }

    let signing_input = format!("{header_b64}.{payload_b64}");
    let expected = hmac_sign(secret, signing_input.as_bytes());
    if !constant_time_eq(&expected, &sig_bytes) {
        return Err(TokenError::Invalid("Signature verification failed".into()));
    }

    let payload: Value = serde_json::from_slice(&payload_bytes)
        .map_err(|e| TokenError::Invalid(format!("Invalid payload: {e}")))?;
    let Value::Object(mut payload) = payload else {
        return Err(TokenError::Invalid("Invalid payload".into()));
    };

    if let Some(iat_val) = payload.get("iat") {
        let Some(iat) = py_int(iat_val) else {
            return Err(TokenError::Invalid(
                "Issued At claim (iat) must be an integer.".into(),
            ));
        };
        if (iat as f64) > now {
            return Err(TokenError::Invalid(
                "The token is not yet valid (iat)".into(),
            ));
        }
    }
    if let Some(nbf_val) = payload.get("nbf") {
        let Some(nbf) = py_int(nbf_val) else {
            return Err(TokenError::Invalid(
                "Not Before claim (nbf) must be an integer.".into(),
            ));
        };
        if (nbf as f64) > now {
            return Err(TokenError::Invalid(
                "The token is not yet valid (nbf)".into(),
            ));
        }
    }
    if verify_exp {
        if let Some(exp_val) = payload.get("exp") {
            let Some(exp) = py_int(exp_val) else {
                return Err(TokenError::Invalid(
                    "Expiration Time claim (exp) must be an integer.".into(),
                ));
            };
            if (exp as f64) <= now {
                return Err(TokenError::Expired);
            }
        }
    }
    if let Some(aud) = payload.get("aud") {
        if is_truthy(aud) {
            return Err(TokenError::Invalid("Invalid audience".into()));
        }
    }
    if let Some(sub) = payload.get("sub") {
        if !matches!(sub, Value::String(_)) {
            return Err(TokenError::Invalid("Subject must be a string".into()));
        }
    }
    if let Some(jti) = payload.get("jti") {
        if !matches!(jti, Value::String(_)) {
            return Err(TokenError::Invalid("JWT ID must be a string".into()));
        }
    }

    if let Some(sub_val) = payload.get("sub").cloned() {
        let Some(sub_int) = py_int(&sub_val) else {
            return Err(TokenError::Invalid("invalid sub claim".into()));
        };
        payload.insert("sub".into(), Value::from(sub_int));
    }
    Ok(payload)
}

/// Decode and validate a JWT (signature, iat/nbf/exp, aud/iss/sub/jti rules).
pub fn decode_token(secret: &[u8], token: &str) -> Result<Map<String, Value>, TokenError> {
    decode_with(secret, token, now_secs_f64(), true)
}

/// Deterministic variant of [`decode_token`].
pub fn decode_token_at(
    secret: &[u8],
    token: &str,
    now: f64,
) -> Result<Map<String, Value>, TokenError> {
    decode_with(secret, token, now, true)
}

/// Purpose of a token whose signature is valid, even if it has expired.
pub fn signed_token_purpose(secret: &[u8], token: &str) -> Option<String> {
    let payload = decode_with(secret, token, f64::MAX, false).ok()?;
    token_purpose(&payload).ok().flatten()
}

/// Return the `purpose` claim, or `None` when absent (legacy tokens).
///
/// An unknown purpose is an error, matching Python's `InvalidToken`.
pub fn token_purpose(payload: &Map<String, Value>) -> Result<Option<String>, TokenError> {
    let Some(raw) = payload.get("purpose") else {
        return Ok(None);
    };
    match raw {
        Value::String(s) if VALID_PURPOSES.contains(&s.as_str()) => Ok(Some(s.clone())),
        other => Err(TokenError::Invalid(format!("invalid purpose: {other}"))),
    }
}

fn optional_int_claim(payload: &Map<String, Value>, key: &str) -> Result<i64, TokenError> {
    let Some(raw) = payload.get(key) else {
        return Ok(0);
    };
    if raw.is_null() {
        return Ok(0);
    }
    py_int(raw).ok_or_else(|| TokenError::Invalid(format!("invalid {key}")))
}

/// Absent `mfa_version` claim == 0 (pre-MFA tokens).
pub fn token_mfa_version(payload: &Map<String, Value>) -> Result<i64, TokenError> {
    optional_int_claim(payload, "mfa_version")
}

/// Absent `password_version` claim == 0.
pub fn token_password_version(payload: &Map<String, Value>) -> Result<i64, TokenError> {
    optional_int_claim(payload, "password_version")
}
