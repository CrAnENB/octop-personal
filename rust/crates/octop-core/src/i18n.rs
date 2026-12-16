//! Port of `octop.i18n.loader` (lookup / tr / flatten_keys).
//!
//! The locale bundles are the repository's `src/octop/i18n/{en,zh}.json`,
//! copied verbatim into `assets/` and embedded at compile time.

use crate::locale::{normalize_locale, Locale};
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::OnceLock;

const EN_JSON: &str = include_str!("../assets/en.json");
const ZH_JSON: &str = include_str!("../assets/zh.json");

fn table(locale: Locale) -> &'static Value {
    static EN: OnceLock<Value> = OnceLock::new();
    static ZH: OnceLock<Value> = OnceLock::new();
    match locale {
        Locale::En => EN.get_or_init(|| serde_json::from_str(EN_JSON).expect("valid en.json")),
        Locale::Zh => ZH.get_or_init(|| serde_json::from_str(ZH_JSON).expect("valid zh.json")),
    }
}

fn resolve_node(table: &Value, key: &str) -> Option<String> {
    let mut node = table;
    for part in key.split('.') {
        match node {
            Value::Object(map) => node = map.get(part)?,
            _ => return None,
        }
    }
    match node {
        Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

/// Dot-path lookup; falls back to `en`; `None` when missing.
pub fn lookup(key: &str, locale: &str) -> Option<String> {
    let loc = normalize_locale(Some(locale));
    if let Some(text) = resolve_node(table(loc), key) {
        return Some(text);
    }
    if loc != Locale::En {
        return resolve_node(table(Locale::En), key);
    }
    None
}

/// Python `str.format(**kwargs)` restricted to `{name}` placeholders and
/// `{{` / `}}` escapes — the only forms present in the Octop bundles.
pub fn format_template(template: &str, kwargs: &[(String, String)]) -> Result<String, String> {
    let mut out = String::with_capacity(template.len());
    let chars: Vec<char> = template.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '{' {
            if i + 1 < chars.len() && chars[i + 1] == '{' {
                out.push('{');
                i += 2;
                continue;
            }
            let Some(end_rel) = chars[i + 1..].iter().position(|&ch| ch == '}') else {
                return Err("unmatched '{' in format string".into());
            };
            let end = i + 1 + end_rel;
            let field: String = chars[i + 1..end].iter().collect();
            if let Some((_, value)) = kwargs.iter().find(|(k, _)| *k == field) {
                out.push_str(value);
            } else {
                return Err(format!("KeyError: '{field}'"));
            }
            i = end + 1;
        } else if c == '}' {
            if i + 1 < chars.len() && chars[i + 1] == '}' {
                out.push('}');
                i += 2;
                continue;
            }
            return Err("single '}' encountered in format string".into());
        } else {
            out.push(c);
            i += 1;
        }
    }
    Ok(out)
}

/// Resolve key for locale (fallback `en`), raising `Err(key)` when missing.
pub fn tr(key: &str, locale: &str, kwargs: &[(String, String)]) -> Result<String, String> {
    let Some(text) = lookup(key, locale) else {
        return Err(format!("KeyError: '{key}'"));
    };
    if kwargs.is_empty() {
        Ok(text)
    } else {
        format_template(&text, kwargs)
    }
}

fn flatten_into(table: &Value, prefix: &str, out: &mut BTreeSet<String>) {
    if let Value::Object(map) = table {
        for (name, value) in map {
            let path = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}.{name}")
            };
            match value {
                Value::Object(_) => flatten_into(value, &path, out),
                Value::String(_) => {
                    out.insert(path);
                }
                _ => {}
            }
        }
    }
}

pub fn flatten_keys(table: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    flatten_into(table, "", &mut out);
    out
}

pub fn all_keys_for_locale(locale: &str) -> BTreeSet<String> {
    flatten_keys(table(normalize_locale(Some(locale))))
}

/// String entries of one top-level section (e.g. `tools`, `skills`) for the
/// locale, falling back to the whole `en` section when the locale lacks it.
/// Mirrors `all_tool_labels` / `all_skill_labels`.
pub fn section_labels(locale: &str, section: &str) -> serde_json::Map<String, Value> {
    let loc = normalize_locale(Some(locale));
    let pick = |value: Option<&Value>| -> Option<serde_json::Map<String, Value>> {
        let obj = value?.as_object()?;
        Some(
            obj.iter()
                .filter_map(|(k, v)| match v {
                    Value::String(s) => Some((k.clone(), Value::String(s.clone()))),
                    _ => None,
                })
                .collect(),
        )
    };
    if let Some(found) = pick(table(loc).get(section)) {
        return found;
    }
    if loc != Locale::En {
        if let Some(found) = pick(table(Locale::En).get(section)) {
            return found;
        }
    }
    serde_json::Map::new()
}

/// `octop.i18n.domains.tools.all_tool_labels`.
pub fn all_tool_labels(locale: &str) -> serde_json::Map<String, Value> {
    section_labels(locale, "tools")
}

/// `octop.i18n.domains.skills.all_skill_labels`.
pub fn all_skill_labels(locale: &str) -> serde_json::Map<String, Value> {
    section_labels(locale, "skills")
}
