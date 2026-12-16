//! Port of `octop.infra.utils.locale`.

use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Locale {
    Zh,
    En,
}

impl Locale {
    pub fn as_str(self) -> &'static str {
        match self {
            Locale::Zh => "zh",
            Locale::En => "en",
        }
    }
}

pub const DEFAULT_LOCALE: Locale = Locale::Zh;
pub const SUPPORTED_LOCALES: [Locale; 2] = [Locale::Zh, Locale::En];

/// `normalize_locale`: empty/None -> `zh`; `zh*`/`zh-*` -> `zh`; everything else -> `en`.
pub fn normalize_locale(raw: Option<&str>) -> Locale {
    let Some(raw) = raw else {
        return DEFAULT_LOCALE;
    };
    if raw.is_empty() {
        return DEFAULT_LOCALE;
    }
    let lower = raw.to_lowercase().replace('_', "-");
    if lower.starts_with("zh") {
        Locale::Zh
    } else {
        Locale::En
    }
}

const IM_ZH: [&str; 7] = [
    "feishu", "wecom", "weixin", "dingtalk", "qq", "xiaoyi", "yuanbao",
];

/// Pick locale: stored user preference wins, then explicit override, then
/// metadata (`locale` / `language` / `lang`), then channel hints.
pub fn resolve_locale(
    user_locale: Option<&str>,
    explicit: Option<&str>,
    channel_type: &str,
    metadata: Option<&Map<String, Value>>,
) -> Locale {
    if let Some(v) = user_locale {
        if !v.is_empty() {
            return normalize_locale(Some(v));
        }
    }
    if let Some(v) = explicit {
        if !v.is_empty() {
            return normalize_locale(Some(v));
        }
    }
    if let Some(meta) = metadata {
        for key in ["locale", "language", "lang"] {
            if let Some(val) = meta.get(key) {
                let truthy = match val {
                    Value::Null => false,
                    Value::Bool(b) => *b,
                    Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
                    Value::String(s) => !s.is_empty(),
                    _ => true,
                };
                if truthy {
                    let text = match val {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    return normalize_locale(Some(&text));
                }
            }
        }
    }
    if IM_ZH.contains(&channel_type) {
        return Locale::Zh;
    }
    if channel_type == "telegram" {
        return Locale::En;
    }
    DEFAULT_LOCALE
}

/// Port of `resolve_user_locale` with a lookup closure standing in for
/// `user_repo.get(user_id)` returning the row's `locale` attribute.
pub fn resolve_user_locale<F>(
    lookup_locale: F,
    user_id: i64,
    channel_type: &str,
    metadata: Option<&Map<String, Value>>,
) -> Locale
where
    F: FnOnce(i64) -> Option<String>,
{
    let user_loc = if user_id > 0 {
        lookup_locale(user_id)
    } else {
        None
    };
    resolve_locale(user_loc.as_deref(), None, channel_type, metadata)
}

/// Pick locale from HTTP `Accept-Language` (first tag), else default.
pub fn resolve_request_locale(accept_language: Option<&str>) -> Locale {
    if let Some(raw) = accept_language {
        if !raw.is_empty() {
            let first = raw.split(',').next().unwrap_or("").trim();
            let first = first.split(';').next().unwrap_or("").trim();
            return normalize_locale(Some(first));
        }
    }
    DEFAULT_LOCALE
}
