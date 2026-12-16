//! Port of `octop.infra.auth.sso.public_base`: public URL helpers for SSO callbacks.

pub const OIDC_CALLBACK_PATH: &str = "/api/auth/oidc/callback";
pub const OAUTH_CALLBACK_PATH: &str = "/api/auth/oauth/callback";

/// Build Octop's SSO callback URL from a public origin.
pub fn build_redirect_uri(public_base: &str, callback_path: &str) -> String {
    let path = if callback_path.starts_with('/') {
        callback_path.to_string()
    } else {
        format!("/{callback_path}")
    };
    format!("{}{}", public_base.trim_end_matches('/'), path)
}

pub fn oauth_callback_path() -> &'static str {
    OAUTH_CALLBACK_PATH
}

pub fn oidc_callback_path() -> &'static str {
    OIDC_CALLBACK_PATH
}

/// Return scheme+host origin, or `Err` if the URL is not an origin.
pub fn parse_strict_origin(value: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw0) = value else {
        return Ok(None);
    };
    let raw = raw0.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let err = || "dashboard_origin must be an origin (scheme + host)".to_string();
    let Some(colon) = raw.find(':') else {
        return Err(err());
    };
    let scheme_raw = &raw[..colon];
    let mut sch_chars = scheme_raw.chars();
    let scheme_ok = match sch_chars.next() {
        Some(c) if c.is_ascii_alphabetic() => sch_chars
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')),
        _ => false,
    };
    if !scheme_ok {
        return Err(err());
    }
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(err());
    }
    let rest = &raw[colon + 1..];
    let Some(rest) = rest.strip_prefix("//") else {
        return Err(err());
    };
    let end_of_netloc = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let netloc = &rest[..end_of_netloc];
    if netloc.is_empty() {
        return Err(err());
    }
    let tail = &rest[end_of_netloc..];
    let (before_fragment, fragment) = match tail.split_once('#') {
        Some((a, b)) => (a, b),
        None => (tail, ""),
    };
    let (path, query) = match before_fragment.split_once('?') {
        Some((a, b)) => (a, b),
        None => (before_fragment, ""),
    };
    if !(path.is_empty() || path == "/")
        || !query.is_empty()
        || !fragment.is_empty()
        || netloc.contains('@')
    {
        return Err(err());
    }
    Ok(Some(format!("{scheme}://{netloc}")))
}
