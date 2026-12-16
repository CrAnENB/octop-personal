//! Port of `octop.infra.auth.sso.redirect_after`.

pub const DEFAULT_REDIRECT_AFTER: &str = "/chat";

/// Return a safe internal redirect path, or the caller's fallback route.
pub fn sanitize_redirect_after_with_default(path: Option<&str>, default: &str) -> String {
    let Some(path) = path.filter(|p| !p.is_empty() && p.starts_with('/')) else {
        return default.to_string();
    };
    // Browsers strip ASCII tabs/newlines before parsing URLs (e.g. /\n/evil.test).
    if path.chars().any(|c| (c as u32) < 32 || (c as u32) == 127) {
        return default.to_string();
    }
    if path.starts_with("//")
        || path.contains('\\')
        || path.contains("://")
        || path.starts_with("http:")
    {
        return default.to_string();
    }
    path.to_string()
}

/// Default fallback is `/chat`.
pub fn sanitize_redirect_after(path: Option<&str>) -> String {
    sanitize_redirect_after_with_default(path, DEFAULT_REDIRECT_AFTER)
}
