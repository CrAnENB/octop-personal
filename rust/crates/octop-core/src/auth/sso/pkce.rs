//! Port of `octop.infra.auth.sso.pkce`: PKCE helpers for OIDC flows.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use sha2::{Digest, Sha256};

use crate::crypto::secrets_store::random_bytes;

fn b64url_nopad(data: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(data)
}

/// `base64.urlsafe_b64encode(sha256(verifier)).rstrip("=")`.
pub fn pkce_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    b64url_nopad(&digest)
}

/// `secrets.token_urlsafe(64)` + S256 challenge → `(verifier, challenge)`.
pub fn new_pkce_pair() -> Result<(String, String), String> {
    let bytes = random_bytes(64).map_err(|e| e.to_string())?;
    let verifier = b64url_nopad(&bytes);
    let challenge = pkce_challenge(&verifier);
    Ok((verifier, challenge))
}
