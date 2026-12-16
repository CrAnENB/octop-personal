//! Port of `octop.infra.auth.agent_access`.
//!
//! What an agent may do with the API when it acts as the conversation's user.
//! The `agent` token is accepted only inside the boundary below: it cannot sign
//! in, change credentials, run setup, or mint more tokens.

use std::collections::HashSet;

use crate::auth::tokens::{sign_token, SignOptions, AGENT_TOKEN_TTL_SECONDS, PURPOSE_AGENT};
use crate::crypto::secrets_store::SecretStore;
use crate::db::Database;
use crate::users::repo::UserRepo;

// Set on the turn only when the speaker is that Octop user (Dashboard, CLI, MCP).
pub const OCTOP_API_USER_KEY: &str = "octop_api_user";

// Credentials, sign-in, and instance setup stay with the person at the keyboard.
const DENIED_PREFIXES: &[&str] = &[
    "/api/auth/",
    "/api/setup",
    "/api/internal/",
    "/api/admin/security",
    "/api/admin/tls",
    "/api/terminal",
];
// Path segments that change how someone signs in, wherever they appear.
const DENIED_SEGMENTS: &[&str] = &["password", "reset-password", "mfa", "passkey", "passkeys"];
// General settings endpoints that can also change TLS or sign-in security.
const DENIED_WRITE_PREFIXES: &[&str] = &[
    "/api/admin/app-config",
    "/api/settings/captcha",
    "/api/settings/webauthn",
];
const READ_METHODS: &[&str] = &["GET", "HEAD"];
// Reads inside a denied prefix that an agent still needs (who am I talking to).
const ALLOWED_READS: &[&str] = &["/api/auth/me"];

/// `urllib.parse.unquote`: decode `%XX` bytes and UTF-8 (replacement on invalid
/// sequences); malformed escapes are kept literally.
fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `agent_access.routed_path`: the path the router will match for a request
/// target, or `None` if it is unsafe. Drops query/fragment and percent-decodes;
/// dot segments, empty segments, backslashes and control characters are refused.
pub fn routed_path(path: &str) -> Option<String> {
    let without_query = path.split('?').next().unwrap_or("");
    let without_fragment = without_query.split('#').next().unwrap_or("");
    let decoded = percent_decode(without_fragment);
    if decoded.contains('\\') || decoded.contains("//") {
        return None;
    }
    if decoded
        .chars()
        .any(|c| (c as u32) < 0x20 || (c as u32) == 0x7F)
    {
        return None;
    }
    if decoded.split('/').any(|seg| seg == "." || seg == "..") {
        return None;
    }
    Some(decoded)
}

/// `agent_access.agent_request_allowed`: whether an `agent` token may call
/// `method path` (pass the routed/decoded path).
pub fn agent_request_allowed(method: &str, path: &str) -> bool {
    if !path.starts_with("/api/") || path.contains("..") {
        return false;
    }
    let verb = method.to_uppercase();
    let is_read = READ_METHODS.contains(&verb.as_str());
    if is_read && ALLOWED_READS.contains(&path) {
        return true;
    }
    if DENIED_PREFIXES
        .iter()
        .any(|p| path == p.trim_end_matches('/') || path.starts_with(p))
    {
        return false;
    }
    if !is_read
        && DENIED_WRITE_PREFIXES
            .iter()
            .any(|p| path == *p || path.starts_with(&format!("{p}/")))
    {
        return false;
    }
    let segments: HashSet<String> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase())
        .collect();
    if DENIED_SEGMENTS.iter().any(|d| segments.contains(*d)) {
        return false;
    }
    is_read || matches!(verb.as_str(), "POST" | "PUT" | "PATCH" | "DELETE")
}

/// `agent_access.mint_agent_token`: sign an `agent` token for an active user,
/// bound to their current credential versions.
pub fn mint_agent_token(
    db: &Database,
    secret_repo: &dyn SecretStore,
    user_id: i64,
    agent_id: &str,
) -> Result<String, String> {
    let row = UserRepo::new(db)
        .get(user_id)
        .map_err(|e| e.to_string())?;
    let row = match row {
        Some(r) if r.disabled == 0 => r,
        _ => return Err("user not active".to_string()),
    };
    let secret = secret_repo
        .get("jwt")
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "jwt secret missing".to_string())?;
    let opts = SignOptions {
        sub: row.id,
        uname: &row.username,
        role: &row.role,
        purpose: PURPOSE_AGENT,
        ttl_seconds: AGENT_TOKEN_TTL_SECONDS,
        mfa_version: row.mfa_version,
        password_version: row.password_version,
        amr: None,
        jti: None,
        agent_id: Some(agent_id),
    };
    sign_token(&secret, &opts).map_err(|e| format!("{e:?}"))
}
