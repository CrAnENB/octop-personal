//! Bundled subagent catalog — personal edition.
//!
//! Ported from upstream `infra/agents/subagents/{catalog.py,library/*}` and
//! `api/routers/subagents.py`. 489 definitions (272 zh + 217 en) across 19
//! divisions are extracted verbatim into `data/subagents_catalog.json`.
//! Installing a definition creates (or refreshes) a local expert via
//! `personal_experts`, using the zh body where available.

use crate::personal_experts as experts;
use serde_json::{json, Value};
use std::sync::OnceLock;

const CATALOG_JSON: &str = include_str!("data/subagents_catalog.json");
static CATALOG: OnceLock<Value> = OnceLock::new();

fn catalog() -> &'static Value {
    CATALOG.get_or_init(|| serde_json::from_str(CATALOG_JSON).unwrap_or(json!({"divisions": [], "items": []})))
}

fn items() -> &'static Vec<Value> {
    static ITEMS: OnceLock<Vec<Value>> = OnceLock::new();
    ITEMS.get_or_init(|| {
        catalog().get("items").and_then(Value::as_array).cloned().unwrap_or_default()
    })
}

/// Divisions with counts, zh label preferred.
pub fn divisions() -> Value {
    let mut out: Vec<Value> = catalog()
        .get("divisions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for d in &mut out {
        let id = d.get("id").and_then(Value::as_str).unwrap_or("");
        let count = items().iter().filter(|i| {
            i.get("division").and_then(Value::as_str) == Some(id) && i.get("locale").and_then(Value::as_str) == Some("zh")
        }).count();
        d["count"] = json!(count);
    }
    json!({ "ok": true, "divisions": out })
}

fn public_item(item: &Value) -> Value {
    json!({
        "slug": item.get("slug").cloned().unwrap_or(Value::Null),
        "division": item.get("division").cloned().unwrap_or(Value::Null),
        "locale": item.get("locale").cloned().unwrap_or(Value::Null),
        "name": item.get("name").cloned().unwrap_or(Value::Null),
        "description": item.get("description").cloned().unwrap_or(Value::Null),
        "color": item.get("color").cloned().unwrap_or(Value::Null),
        "emoji": item.get("emoji").cloned().unwrap_or(Value::Null),
        "vibe": item.get("vibe").cloned().unwrap_or(Value::Null),
    })
}

fn locale_of(query: Option<&str>) -> String {
    let loc = query.unwrap_or("zh").to_ascii_lowercase();
    if loc.starts_with("zh") { "zh".to_string() } else { "en".to_string() }
}

/// List summaries. For each slug prefer the requested locale, fall back to the
/// other one (upstream omits untranslated entries; personal edition falls back
/// so every bundled agent remains usable).
pub fn list(division: Option<&str>, locale: Option<&str>) -> Value {
    let loc = locale_of(locale);
    let fallback = if loc == "zh" { "en" } else { "zh" };
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut out = Vec::new();
    for &preferred in &[loc.as_str(), fallback] {
        for item in items() {
            if item.get("locale").and_then(Value::as_str) != Some(preferred) { continue; }
            if let Some(div) = division {
                if !div.is_empty() && item.get("division").and_then(Value::as_str) != Some(div) { continue; }
            }
            let slug = item.get("slug").and_then(Value::as_str).unwrap_or("");
            if slug.is_empty() || !seen.insert(slug.to_string()) { continue; }
            out.push(public_item(item));
        }
    }
    json!({ "ok": true, "items": out, "total": out.len() })
}

fn find_definition(slug: &str, locale: &str) -> Option<&'static Value> {
    let loc = locale_of(Some(locale));
    let fallback = if loc == "zh" { "en" } else { "zh" };
    for preferred in [loc.as_str(), fallback] {
        if let Some(item) = items().iter().find(|i| {
            i.get("slug").and_then(Value::as_str) == Some(slug)
                && i.get("locale").and_then(Value::as_str) == Some(preferred)
        }) {
            return Some(item);
        }
    }
    None
}

/// Full definition including the persona body (system prompt).
pub fn get(slug: &str, locale: &str) -> Value {
    match find_definition(slug, locale) {
        Some(item) => {
            let mut full = public_item(item);
            full["body"] = item.get("body").cloned().unwrap_or(json!(""));
            json!({ "ok": true, "item": full })
        }
        None => json!({ "ok": false, "error": "SUBAGENT_NOT_FOUND", "message": format!("未找到子代理：{slug}") }),
    }
}

/// Install a bundled definition as a local expert. Re-installing refreshes an
/// existing expert created from the same slug (tracked via `source_slug`).
pub fn install(slug: &str, locale: Option<&str>) -> Result<Value, (u16, String)> {
    let item = find_definition(slug, locale.unwrap_or("zh"))
        .ok_or_else(|| (404, format!("未找到子代理：{slug}")))?;
    let body = item.get("body").and_then(Value::as_str).unwrap_or("");
    let name = item.get("name").and_then(Value::as_str).unwrap_or(slug);
    let description = item.get("description").and_then(Value::as_str).unwrap_or("");
    let display = if description.is_empty() {
        name.to_string()
    } else {
        format!("{name} — {description}")
    };

    let payload = json!({
        "name": name,
        "description": display,
        "system_prompt": body,
        "icon": item.get("emoji").and_then(Value::as_str).unwrap_or(""),
    });
    let (expert, created) = experts::upsert_sourced("subagent", slug, "1", &payload)
        .map_err(|e| (e.status, e.message))?;
    Ok(json!({ "ok": true, "expert": expert, "slug": slug, "created": created }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_shape() {
        assert_eq!(catalog().get("divisions").and_then(Value::as_array).map(|a| a.len()), Some(19));
        assert!(items().len() >= 480);
        let zh = items().iter().filter(|i| i.get("locale").and_then(Value::as_str) == Some("zh")).count();
        assert_eq!(zh, 272);
    }

    #[test]
    fn divisions_have_counts() {
        let d = divisions();
        let arr = d["divisions"].as_array().unwrap();
        assert_eq!(arr.len(), 19);
        assert!(arr.iter().all(|x| x.get("count").is_some()));
    }

    #[test]
    fn list_prefers_zh_and_dedupes() {
        let out = list(Some("engineering"), Some("zh"));
        let arr = out["items"].as_array().unwrap();
        assert!(!arr.is_empty());
        assert!(arr.iter().all(|i| i["division"] == "engineering"));
        let slugs: std::collections::HashSet<&str> = arr.iter().filter_map(|i| i["slug"].as_str()).collect();
        assert_eq!(slugs.len(), arr.len());
    }

    #[test]
    fn get_missing_returns_error() {
        let out = get("__definitely_missing__", "zh");
        assert_eq!(out["ok"], false);
    }
}
