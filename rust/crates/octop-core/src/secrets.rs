//! Port of `octop.infra.utils.secret_fields` (dynamic-dict secret handling).
//!
//! Declared pydantic `Secret` fields are a Python typing concern; the dynamic
//! dict rules (`_SECRET_FIELD_NAMES` / `_SECRET_SUFFIXES`) and JSON helpers are
//! ported 1:1. Passing `model = None` matches the dynamic-dict path.

use crate::pyjson;
use serde_json::{Map, Value};

pub const SECRET_FIELD_NAMES: [&str; 12] = [
    "api_key",
    "app_secret",
    "bot_token",
    "client_secret",
    "encrypt_key",
    "http_proxy_auth",
    "password",
    "secret",
    "secret_key",
    "security_token",
    "sk",
    "token",
];
pub const SECRET_SUFFIXES: [&str; 4] = ["_api_key", "_password", "_secret", "_token"];

/// True when a dynamic dict key holds a credential rather than an identifier.
pub fn is_secret_field(name: &str, extra_keys: &[String]) -> bool {
    let key = name.trim().to_lowercase();
    if key.is_empty() {
        return false;
    }
    if SECRET_FIELD_NAMES.contains(&key.as_str()) {
        return true;
    }
    if extra_keys.iter().any(|k| k.to_lowercase() == key) {
        return true;
    }
    SECRET_SUFFIXES.iter().any(|suffix| key.ends_with(suffix))
}

/// True when the client did not supply a new secret: `None`, empty/blank
/// strings, and masks such as `sk-****` or `••••` count as "keep stored".
pub fn blank_secret(value: Option<&Value>) -> bool {
    let Some(value) = value else {
        return true;
    };
    let Value::String(s) = value else {
        return false;
    };
    let text = s.trim();
    if text.is_empty() {
        return true;
    }
    if text.chars().all(|c| c == '*' || c == '\u{2022}') {
        return true;
    }
    if text.contains("****") {
        let head = text.split('*').next().unwrap_or("");
        let tail = &text[head.len()..];
        let head_alnum = !head.is_empty() && head.chars().all(|c| c.is_alphanumeric());
        if head_alnum && head.chars().count() <= 4 && tail.chars().all(|c| c == '*') {
            return true;
        }
    }
    false
}

/// Python `not blank_secret(value) and value not in ("", None)`.
fn has_stored_secret(value: &Value) -> bool {
    if value.is_null() {
        return false;
    }
    if let Value::String(s) = value {
        if s.is_empty() {
            return false;
        }
    }
    !blank_secret(Some(value))
}

/// Drop secret values. Second item lists keys that had a stored secret.
pub fn redact_mapping(
    data: &Map<String, Value>,
    extra_keys: &[String],
) -> (Map<String, Value>, Vec<String>) {
    let mut kept = Map::new();
    let mut present = Vec::new();
    for (key, value) in data {
        if !is_secret_field(key, extra_keys) {
            kept.insert(key.clone(), value.clone());
            continue;
        }
        if has_stored_secret(value) {
            present.push(key.clone());
        }
    }
    (kept, present)
}

/// Python `value is None or (isinstance(value, str) and not value.strip())`.
fn explicit_clear(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.trim().is_empty(),
        _ => false,
    }
}

/// Fill unmodified secret fields from `stored`; newly typed secrets win.
pub fn merge_blank_secrets(
    submitted: &Map<String, Value>,
    stored: &Map<String, Value>,
    extra_keys: &[String],
) -> Map<String, Value> {
    let mut merged: Map<String, Value> = submitted.clone();
    for (name, stored_value) in stored {
        if !is_secret_field(name, extra_keys) {
            continue;
        }
        if !merged.contains_key(name) {
            if has_stored_secret(stored_value) {
                merged.insert(name.clone(), stored_value.clone());
            }
            continue;
        }
        let incoming = merged.get(name).cloned();
        if explicit_clear(incoming.as_ref()) {
            merged.shift_remove(name);
        } else if blank_secret(incoming.as_ref()) {
            if has_stored_secret(stored_value) {
                merged.insert(name.clone(), stored_value.clone());
            } else {
                merged.shift_remove(name);
            }
        }
    }
    let keys: Vec<String> = merged.keys().cloned().collect();
    for key in keys {
        let secret = is_secret_field(&key, extra_keys);
        if secret {
            let blank = merged
                .get(&key)
                .map(|v| blank_secret(Some(v)))
                .unwrap_or(false);
            if blank {
                merged.shift_remove(&key);
            }
        }
    }
    merged
}

/// Return config JSON with secret keys removed, plus the removed names.
///
/// Non-string / invalid JSON / non-object inputs are returned unchanged
/// (as `Some(raw)`), matching the Python helper's passthrough.
pub fn redact_config_json(
    raw: Option<&str>,
    extra_keys: &[String],
) -> (Option<String>, Vec<String>) {
    let Some(raw) = raw else {
        return (None, Vec::new());
    };
    if raw.trim().is_empty() {
        return (Some(raw.to_string()), Vec::new());
    }
    let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
        return (Some(raw.to_string()), Vec::new());
    };
    let Value::Object(obj) = parsed else {
        return (Some(raw.to_string()), Vec::new());
    };
    let (redacted, present) = redact_mapping(&obj, extra_keys);
    (Some(pyjson::dumps(&Value::Object(redacted))), present)
}

/// Keep stored secrets the submitted JSON omits; `""`/`null` clears one.
pub fn merge_config_json(
    submitted: Option<&str>,
    stored: Option<&str>,
    extra_keys: &[String],
) -> Option<String> {
    let submitted = submitted?;
    let trimmed = submitted.trim();
    let incoming: Value = if trimmed.is_empty() {
        Value::Object(Map::new())
    } else {
        match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => return Some(submitted.to_string()),
        }
    };
    let Value::Object(incoming) = incoming else {
        return Some(submitted.to_string());
    };
    let base: Map<String, Value> = match stored {
        Some(s) if !s.trim().is_empty() => match serde_json::from_str::<Value>(s) {
            Ok(Value::Object(m)) => m,
            _ => Map::new(),
        },
        _ => Map::new(),
    };
    let merged = merge_blank_secrets(&incoming, &base, extra_keys);
    Some(pyjson::dumps(&Value::Object(merged)))
}

/// Prefer a newly typed secret, otherwise the stored one.
pub fn coalesce_secret(typed: Option<&str>, stored: Option<&str>) -> Option<String> {
    if let Some(t) = typed {
        if !t.trim().is_empty() {
            let v = Value::String(t.to_string());
            if !blank_secret(Some(&v)) {
                return Some(t.trim().to_string());
            }
        }
    }
    let saved = stored.map(|s| s.trim()).unwrap_or("");
    if !saved.is_empty() && !blank_secret(Some(&Value::String(saved.to_string()))) {
        return Some(saved.to_string());
    }
    if typed.is_some() {
        return Some(String::new());
    }
    None
}

/// Helper used by tests/CLI: build a JSON object from a JSON string.
pub fn parse_object(raw: &str) -> Map<String, Value> {
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|v| match v {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default()
}
