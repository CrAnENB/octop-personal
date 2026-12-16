//! Port of `octop.infra.errors` (stable error codes, status mapping, envelope).

pub use crate::errors_codes::*;
use crate::i18n;
use crate::locale::{normalize_locale, Locale};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::OnceLock;

const ERROR_CODES_JSON: &str = include_str!("../assets/error_codes.json");

#[derive(Debug, Clone, Copy)]
pub struct CodeInfo {
    pub code: &'static str,
    pub status: u16,
}

fn table() -> &'static HashMap<&'static str, u16> {
    static MAP: OnceLock<HashMap<&'static str, u16>> = OnceLock::new();
    MAP.get_or_init(|| {
        let parsed: Value = serde_json::from_str(ERROR_CODES_JSON).expect("valid error_codes.json");
        let mut map = HashMap::new();
        if let Some(items) = parsed.get("codes").and_then(|v| v.as_array()) {
            for item in items {
                let code = item.get("code").and_then(|v| v.as_str()).unwrap_or("");
                let status = item.get("status").and_then(|v| v.as_u64()).unwrap_or(500) as u16;
                let leaked: &'static str = Box::leak(code.to_string().into_boxed_str());
                map.insert(leaked, status);
            }
        }
        map
    })
}

/// All codes in declaration order (same order as the Python `ErrorCode` enum).
pub fn all_codes() -> Vec<CodeInfo> {
    static CODES: OnceLock<Vec<CodeInfo>> = OnceLock::new();
    CODES
        .get_or_init(|| {
            let parsed: Value =
                serde_json::from_str(ERROR_CODES_JSON).expect("valid error_codes.json");
            parsed
                .get("codes")
                .and_then(|v| v.as_array())
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| {
                            let code = item.get("code")?.as_str()?;
                            let status = item.get("status")?.as_u64()? as u16;
                            // Leak-free: code strings live in the static asset parse
                            // only if we keep them; store from a static leak once.
                            let leaked: &'static str = Box::leak(code.to_string().into_boxed_str());
                            Some(CodeInfo {
                                code: leaked,
                                status,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default()
        })
        .clone()
}

/// Default HTTP status for a code, or `None` for an unknown code.
pub fn default_status(code: &str) -> Option<u16> {
    table().get(code).copied()
}

pub fn is_valid_code(code: &str) -> bool {
    table().contains_key(code)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OctopError {
    pub code: String,
    pub message: String,
    /// 0 in the Python constructor means "use `_DEFAULT_STATUS[code]`".
    pub status: u16,
    pub details: Map<String, Value>,
}

impl OctopError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        let status =
            default_status(code).unwrap_or_else(|| panic!("unknown Octop error code: {code}"));
        OctopError {
            code: code.to_string(),
            message: message.into(),
            status,
            details: Map::new(),
        }
    }

    pub fn with_status(code: &str, message: impl Into<String>, status: u16) -> Self {
        let resolved = if status == 0 {
            default_status(code).unwrap_or_else(|| panic!("unknown Octop error code: {code}"))
        } else {
            status
        };
        OctopError {
            code: code.to_string(),
            message: message.into(),
            status: resolved,
            details: Map::new(),
        }
    }

    pub fn with_details(mut self, details: Map<String, Value>) -> Self {
        self.details = details;
        self
    }

    fn localized_message_inner(&self, locale: &str, kwargs: &[(String, String)]) -> String {
        let loc = normalize_locale(Some(locale));
        let mut merged: Vec<(String, String)> = self
            .details
            .iter()
            .map(|(k, v)| (k.clone(), py_str(v)))
            .collect();
        for (k, v) in kwargs {
            if let Some(slot) = merged.iter_mut().find(|(name, _)| name == k) {
                slot.1 = v.clone();
            } else {
                merged.push((k.clone(), v.clone()));
            }
        }
        let key = format!("errors.{}", self.code);
        i18n::tr(&key, loc.as_str(), &merged).unwrap_or_else(|_| self.message.clone())
    }

    /// i18n message for `code` in `locale`, falling back to `message` when the
    /// bundle has no entry (mirrors `localized_message`'s `KeyError` fallback).
    pub fn localized_message(&self, locale: &str) -> String {
        self.localized_message_inner(locale, &[])
    }

    pub fn localized_message_with(&self, locale: &str, kwargs: &[(String, String)]) -> String {
        self.localized_message_inner(locale, kwargs)
    }

    /// Build an error from the i18n bundle (`OctopError.localized`).
    pub fn localized(code: &str, locale: &str, kwargs: &[(String, String)]) -> Self {
        let loc = normalize_locale(Some(locale));
        let key = format!("errors.{code}");
        let message = i18n::tr(&key, loc.as_str(), kwargs)
            .unwrap_or_else(|_| panic!("missing i18n message for error code {code}"));
        OctopError::new(code, message)
    }

    /// `{"error": {"code", "message", "details"}}`.
    pub fn to_envelope(&self, locale: Option<&str>) -> Value {
        let message = match locale {
            Some(loc) => self.localized_message(loc),
            None => self.message.clone(),
        };
        let mut inner = Map::new();
        inner.insert("code".into(), Value::String(self.code.clone()));
        inner.insert("message".into(), Value::String(message));
        inner.insert("details".into(), Value::Object(self.details.clone()));
        let mut outer = Map::new();
        outer.insert("error".into(), Value::Object(inner));
        Value::Object(outer)
    }
}

/// Python `str(value)` for JSON scalars used when filling i18n placeholders.
fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// `OctopError` for a config file that exists but cannot be parsed.
pub fn corrupt_config_error(path: &str, detail: &str) -> OctopError {
    let mut details = Map::new();
    details.insert("path".into(), Value::String(path.to_string()));
    details.insert("detail".into(), Value::String(detail.to_string()));
    OctopError::new(
        CONFIG_FILE_CORRUPT,
        format!("{path} is not valid JSON ({detail}); fix it and retry — no settings were changed"),
    )
    .with_details(details)
}

impl std::fmt::Display for OctopError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for OctopError {}

/// Convenience: `OctopError` carrying a locale for callers that only pass `str`.
pub fn locale_str(locale: Locale) -> &'static str {
    locale.as_str()
}
