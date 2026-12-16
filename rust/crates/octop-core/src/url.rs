//! Port of `octop.infra.utils.url`.

use regex::Regex;
use std::sync::OnceLock;

fn scheme_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^([A-Za-z][A-Za-z0-9+.-]*)://").unwrap())
}

/// `baidu.com` -> `https://baidu.com`; empty input -> `""`.
///
/// Non-http(s) schemes and scheme-relative URLs yield an empty string / https
/// exactly like the Python helper.
pub fn normalize_nav_url(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return String::new();
    }
    if let Some(caps) = scheme_re().captures(t) {
        let scheme = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
            return t.to_string();
        }
        return String::new();
    }
    if let Some(rest) = t.strip_prefix("//") {
        return format!("https://{rest}");
    }
    format!("https://{t}")
}
