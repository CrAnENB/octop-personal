//! Port of `octop.infra.auth.sso.discovery` (framework-free part).
//!
//! The upstream `fetch_discovery` takes an `httpx.Client`; here the HTTP call
//! is injected as a closure so the issuer check and the TTL cache stay pure.

use std::collections::HashMap;

use serde_json::Value;

pub const DISCOVERY_PATH: &str = "/.well-known/openid-configuration";
pub const CACHE_TTL_SECONDS: f64 = 3600.0;

fn normalized_issuer(issuer: &str) -> String {
    issuer.trim_end_matches('/').to_string()
}

/// Discovery document URL for an issuer (`issuer.rstrip("/") + path`).
pub fn discovery_url(issuer: &str) -> String {
    format!("{}{}", normalized_issuer(issuer), DISCOVERY_PATH)
}

/// Require the document's `issuer` to match the configured issuer.
pub fn validate_discovery(issuer: &str, discovery: &Value) -> Result<(), String> {
    let normalized = normalized_issuer(issuer);
    match discovery.get("issuer").and_then(|v| v.as_str()) {
        Some(doc_issuer) if normalized_issuer(doc_issuer) == normalized => Ok(()),
        _ => Err("OIDC discovery issuer does not match configured issuer".to_string()),
    }
}

/// In-process cache for OpenID Connect discovery documents.
///
/// `fetch` receives the normalized issuer and returns the parsed document
/// (the upstream `httpx.get(...).raise_for_status().json()` part).
#[derive(Default)]
pub struct DiscoveryCache {
    entries: HashMap<String, (f64, Value)>,
}

impl DiscoveryCache {
    pub fn new() -> Self {
        DiscoveryCache::default()
    }

    /// Return the cached document when still fresh, otherwise fetch + validate
    /// + cache for `CACHE_TTL_SECONDS`.
    pub fn get(
        &mut self,
        issuer: &str,
        now: f64,
        fetch: &mut dyn FnMut(&str) -> Result<Value, String>,
    ) -> Result<Value, String> {
        let key = normalized_issuer(issuer);
        if let Some((expires_at, doc)) = self.entries.get(&key) {
            if *expires_at > now {
                return Ok(doc.clone());
            }
        }
        let doc = fetch(&key)?;
        validate_discovery(&key, &doc)?;
        self.entries
            .insert(key, (now + CACHE_TTL_SECONDS, doc.clone()));
        Ok(doc)
    }

    pub fn invalidate(&mut self, issuer: &str) {
        self.entries.remove(&normalized_issuer(issuer));
    }
}
