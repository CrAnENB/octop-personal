//! Knowledge-base market for the personal edition (1.10.0).
//!
//! Bundled official catalog (`data/knowledge_market_catalog.json`) plus an
//! optional remote catalog served by the configured market portal origin
//! (`GET {portal_origin}/api/market/knowledge`). Installing an item creates a
//! local knowledge base and imports its documents through
//! [`crate::personal_knowledge`], so the result is immediately available to
//! the chat-side RAG injection.

use crate::{personal_knowledge as knowledge, personal_market as market};
use serde_json::{json, Map, Value};
use std::io::Read;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const CATALOG_JSON: &str = include_str!("data/knowledge_market_catalog.json");
const REMOTE_TIMEOUT: Duration = Duration::from_secs(6);
/// Remote catalogs are re-read at most once every 30 seconds per origin.
const REMOTE_CACHE_TTL: Duration = Duration::from_secs(30);
const REMOTE_MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_REMOTE_ITEMS: usize = 100;
const MAX_DOCS: usize = 50;
const MAX_DOC_CHARS: usize = 200_000;

fn err(code: &'static str, status: u16, message: impl Into<String>) -> knowledge::KnowledgeError {
    knowledge::KnowledgeError { code, status, message: message.into() }
}

fn builtin_items() -> Vec<Value> {
    serde_json::from_str::<Value>(CATALOG_JSON)
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter(|v| v.is_object())
        .map(|v| {
            let mut item = v;
            if let Some(obj) = item.as_object_mut() {
                obj.insert("source".into(), json!("official"));
                obj.insert("market_source".into(), json!("官方内置"));
            }
            item
        })
        .collect()
}

fn remote_payload_items(payload: &Value) -> Vec<Value> {
    let raw = payload
        .get("data")
        .and_then(|d| d.get("items"))
        .or_else(|| payload.get("data").and_then(|d| d.get("list")))
        .or_else(|| payload.get("items"))
        .or_else(|| payload.get("list"));
    let arr: &[Value] = match raw {
        Some(Value::Array(a)) => a,
        _ if payload.is_array() => payload.as_array().map(Vec::as_slice).unwrap_or_default(),
        _ => &[],
    };
    arr.iter().filter(|v| v.is_object()).take(MAX_REMOTE_ITEMS).cloned().collect()
}

fn fetch_remote(origin: &str) -> Result<Vec<Value>, String> {
    let base = market::parse_origin(origin)?;
    let url = format!("{base}/api/market/knowledge");
    let resp = ureq::get(&url)
        .set("Accept", "application/json")
        .set("User-Agent", "octop-personal/1.20.0")
        .timeout(REMOTE_TIMEOUT)
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(code, _) => format!("HTTP {code}"),
            ureq::Error::Transport(t) => format!("网络错误：{t}"),
        })?;
    let mut buf = Vec::new();
    resp.into_reader()
        .take(REMOTE_MAX_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("读取响应失败：{e}"))?;
    if buf.len() > REMOTE_MAX_BYTES {
        return Err("响应超过 2 MB 上限".into());
    }
    let payload: Value = serde_json::from_slice(&buf).map_err(|e| format!("目录解析失败：{e}"))?;
    if payload.get("ok").and_then(Value::as_bool) == Some(false)
        || payload.get("success").and_then(Value::as_bool) == Some(false)
    {
        return Err("远程目录返回失败状态".into());
    }
    Ok(remote_payload_items(&payload))
}

/// `(origin, fetched_at, raw_items, error)` — a short-lived cache so listing
/// and installing do not each trigger a network round-trip.
type RemoteCacheEntry = (String, Instant, Vec<Value>, String);
type RemoteCache = Mutex<Option<RemoteCacheEntry>>;

fn remote_cache() -> &'static RemoteCache {
    static CACHE: OnceLock<RemoteCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn fetch_remote_cached(origin: &str) -> Result<Vec<Value>, String> {
    let fresh = {
        let guard = remote_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().and_then(|(cached_origin, at, items, error)| {
            if cached_origin == origin && at.elapsed() < REMOTE_CACHE_TTL {
                Some(if error.is_empty() { Ok(items.clone()) } else { Err(error.clone()) })
            } else {
                None
            }
        })
    };
    if let Some(cached) = fresh {
        return cached;
    }
    let outcome = fetch_remote(origin);
    let stored = match &outcome {
        Ok(items) => (origin.to_string(), Instant::now(), items.clone(), String::new()),
        Err(e) => (origin.to_string(), Instant::now(), Vec::new(), e.clone()),
    };
    *remote_cache().lock().unwrap_or_else(|e| e.into_inner()) = Some(stored);
    outcome
}

fn normalize_remote_item(v: &Value, origin: &str) -> Option<Value> {
    let slug = v.get("slug").or_else(|| v.get("id")).and_then(Value::as_str)?.trim();
    let name = v.get("name").and_then(Value::as_str).unwrap_or(slug).trim();
    if slug.is_empty() || name.is_empty() || slug.chars().count() > 120 || name.chars().count() > 60 {
        return None;
    }
    static NO_DOCS: Vec<Value> = Vec::new();
    let docs: Vec<Value> = v
        .get("docs")
        .and_then(Value::as_array)
        .unwrap_or(&NO_DOCS)
        .iter()
        .take(MAX_DOCS)
        .filter_map(|d| {
            let text = d.get("text").and_then(Value::as_str)?;
            if text.trim().is_empty() || text.chars().count() > MAX_DOC_CHARS {
                return None;
            }
            Some(json!({
                "name": d.get("name").and_then(Value::as_str).unwrap_or("远程文档"),
                "text": text,
            }))
        })
        .collect();
    let mut obj = Map::new();
    obj.insert("slug".into(), json!(slug));
    obj.insert("name".into(), json!(name));
    obj.insert("description".into(), json!(v.get("description").and_then(Value::as_str).unwrap_or("")));
    obj.insert("category".into(), json!(v.get("category").and_then(Value::as_str).unwrap_or("远程")));
    let tags: Vec<String> = v
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .take(12)
                .collect()
        })
        .unwrap_or_default();
    obj.insert("tags".into(), json!(tags));
    obj.insert("docs".into(), json!(docs));
    obj.insert("source".into(), json!("remote"));
    obj.insert("market_source".into(), json!(origin));
    Some(Value::Object(obj))
}

/// Full catalog (documents included), plus source metadata for the UI.
fn catalog_items() -> (Vec<Value>, String, String, String, usize) {
    let settings = market::settings();
    let origin = settings
        .get("settings")
        .and_then(|s| s.get("portal_origin"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let mut items = builtin_items();
    let mut remote_count = 0usize;
    let mut warning = String::new();
    if origin.is_empty() {
        warning = "未配置市场目录源，仅展示官方内置知识库。".into();
    } else {
        match fetch_remote_cached(&origin) {
            Ok(raw) => {
                for v in &raw {
                    if let Some(item) = normalize_remote_item(v, &origin) {
                        let slug = item.get("slug").and_then(Value::as_str).unwrap_or("");
                        if items.iter().any(|e| e.get("slug").and_then(Value::as_str) == Some(slug)) {
                            continue;
                        }
                        items.push(item);
                        remote_count += 1;
                    }
                }
                if remote_count == 0 && !raw.is_empty() {
                    warning = "远程目录未返回可用的知识库条目，已使用官方内置目录。".into();
                }
            }
            Err(e) => warning = format!("远程知识库目录不可用：{e}（已使用官方内置目录）"),
        }
    }
    let source = if remote_count > 0 { "official+remote" } else { "official" };
    (items, source.to_string(), origin, warning, remote_count)
}

fn installed_names() -> std::collections::HashSet<String> {
    knowledge::list()
        .get("bases")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|b| b.get("name").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Public catalog: document bodies are never sent to the browser. */
pub fn list() -> Value {
    let (items, source, origin, warning, remote_count) = catalog_items();
    let installed = installed_names();
    let out: Vec<Value> = items
        .iter()
        .map(|it| {
            let name = it.get("name").and_then(Value::as_str).unwrap_or("");
            json!({
                "slug": it.get("slug").and_then(Value::as_str).unwrap_or(""),
                "name": name,
                "description": it.get("description").and_then(Value::as_str).unwrap_or(""),
                "category": it.get("category").and_then(Value::as_str).unwrap_or(""),
                "tags": it.get("tags").cloned().unwrap_or_else(|| json!([])),
                "doc_count": it.get("docs").and_then(Value::as_array).map(Vec::len).unwrap_or(0),
                "source": it.get("source").and_then(Value::as_str).unwrap_or("official"),
                "market_source": it.get("market_source").and_then(Value::as_str).unwrap_or("官方内置"),
                "installed": installed.contains(name),
            })
        })
        .collect();
    json!({
        "ok": true,
        "source": source,
        "origin": origin,
        "warning": warning,
        "remote_count": remote_count,
        "official_count": items.len().saturating_sub(remote_count),
        "installed_count": out.iter().filter(|v| v.get("installed").and_then(Value::as_bool) == Some(true)).count(),
        "items": out,
    })
}

/// Market-installed knowledge bases for the "installed market items" view.
/// Uses only the bundled catalog: no network request is needed here.
pub fn installed() -> Vec<Value> {
    let names = installed_names();
    builtin_items()
        .into_iter()
        .filter(|it| names.contains(it.get("name").and_then(Value::as_str).unwrap_or("")))
        .map(|it| {
            json!({
                "slug": it.get("slug").and_then(Value::as_str).unwrap_or(""),
                "name": it.get("name").and_then(Value::as_str).unwrap_or(""),
                "market_source": it.get("market_source").and_then(Value::as_str).unwrap_or("官方内置"),
                "doc_count": it.get("docs").and_then(Value::as_array).map(Vec::len).unwrap_or(0),
            })
        })
        .collect()
}

fn doc_ids(base: &Value) -> Vec<String> {
    base.get("docs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|d| d.get("id").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn import_result(imported: &Value, base_id: &str, name: &str) -> knowledge::KnowledgeResult<Value> {
    let count = imported.get("count").and_then(Value::as_u64).unwrap_or(0);
    let failed = imported.get("failed").cloned().unwrap_or_else(|| json!([]));
    if count == 0 {
        return Err(err(
            "KNOWLEDGE_MARKET_IMPORT_FAILED",
            400,
            format!("知识库「{name}」文档导入失败：{failed}"),
        ));
    }
    Ok(json!({ "ok": true, "base_id": base_id, "name": name, "count": count, "failed": failed }))
}

/// Install one market item into a local knowledge base.
///
/// Overwriting keeps the existing base id: new documents are imported first and
/// the old ones removed only afterwards, so a failed import never loses data.
pub fn install(slug: &str, overwrite: bool) -> knowledge::KnowledgeResult<Value> {
    let slug = slug.trim();
    if slug.is_empty() {
        return Err(err("KNOWLEDGE_MARKET_SLUG_REQUIRED", 400, "需要知识库标识 slug"));
    }
    let (items, _, _, _, _) = catalog_items();
    let item = items
        .iter()
        .find(|v| v.get("slug").and_then(Value::as_str) == Some(slug))
        .ok_or_else(|| err("KNOWLEDGE_MARKET_NOT_FOUND", 404, "知识库市场中不存在该条目"))?;
    let name = item.get("name").and_then(Value::as_str).unwrap_or(slug).trim().to_string();
    let source = item.get("market_source").and_then(Value::as_str).unwrap_or("官方内置");
    let description = format!("来自知识库市场 · {source}");
    let docs = item.get("docs").and_then(Value::as_array).cloned().unwrap_or_default();
    if docs.is_empty() {
        return Err(err("KNOWLEDGE_MARKET_NO_DOCS", 400, "该知识库条目没有可安装的文档"));
    }
    let existing = knowledge::list()
        .get("bases")
        .and_then(Value::as_array)
        .and_then(|arr| arr.iter().find(|b| b.get("name").and_then(Value::as_str) == Some(name.as_str())))
        .and_then(|b| b.get("id").and_then(Value::as_str))
        .map(str::to_string);

    if let Some(id) = existing {
        if !overwrite {
            return Err(err("KNOWLEDGE_MARKET_EXISTS", 409, "已存在同名知识库，可勾选覆盖后重试"));
        }
        let old_docs = doc_ids(&knowledge::get_base(&id)?["base"]);
        // `import_docs` itself enforces the per-base document limit; give a
        // precise error instead of a confusing partial import.
        if old_docs.len().saturating_add(docs.len()) > knowledge::MAX_DOCS_PER_BASE {
            return Err(err(
                "KNOWLEDGE_MARKET_LIMIT",
                400,
                format!("覆盖安装会超出单个知识库 {} 篇文档上限，请先删除部分已有文档", knowledge::MAX_DOCS_PER_BASE),
            ));
        }
        let imported = knowledge::import_docs(&id, &json!({"docs": docs}))?;
        let result = import_result(&imported, &id, &name)?;
        for old in old_docs {
            let _ = knowledge::delete_doc(&id, &old);
        }
        let _ = knowledge::update_base(&id, &json!({"description": description}));
        return Ok(result);
    }

    let created = knowledge::create_base(&json!({ "name": name, "description": description }))?;
    let base_id = created
        .get("base")
        .and_then(|b| b.get("id"))
        .and_then(Value::as_str)
        .ok_or_else(|| err("KNOWLEDGE_MARKET_FAILED", 500, "知识库创建结果缺少 id"))?
        .to_string();
    let imported = knowledge::import_docs(&base_id, &json!({"docs": docs}))?;
    match import_result(&imported, &base_id, &name) {
        Ok(result) => Ok(result),
        Err(e) => {
            // Do not leave an empty base behind when every document failed.
            let _ = knowledge::delete_base(&base_id);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_shape_is_stable() {
        assert_eq!(builtin_items().len(), 6);
        for item in builtin_items() {
            assert!(item.get("slug").and_then(Value::as_str).map(|s| !s.is_empty()).unwrap_or(false));
            assert!(item.get("docs").and_then(Value::as_array).map(|d| !d.is_empty()).unwrap_or(false));
            assert_eq!(item.get("source").and_then(Value::as_str), Some("official"));
        }
    }

    #[test]
    fn list_hides_document_bodies() {
        let out = list();
        assert_eq!(out.get("ok").and_then(Value::as_bool), Some(true));
        let items = out.get("items").and_then(Value::as_array).unwrap();
        assert_eq!(items.len(), 6);
        assert!(items.iter().all(|v| v.get("docs").is_none() && v.get("doc_count").is_some()));
    }

    #[test]
    fn install_rejects_invalid_input_without_touching_disk() {
        assert_eq!(install("", false).unwrap_err().code, "KNOWLEDGE_MARKET_SLUG_REQUIRED");
        assert_eq!(install("  ", true).unwrap_err().code, "KNOWLEDGE_MARKET_SLUG_REQUIRED");
        assert_eq!(install("not-a-real-slug", false).unwrap_err().code, "KNOWLEDGE_MARKET_NOT_FOUND");
    }

    #[test]
    fn remote_item_validation_bounds_fields() {
        let good = json!({"slug":" remote ", "name":" 远程库 ", "docs":[
            {"name":"a.md", "text":"hello"}, {"name":"empty", "text":"   "}
        ]});
        let item = normalize_remote_item(&good, "https://example.com").unwrap();
        assert_eq!(item["slug"], "remote");
        assert_eq!(item["name"], "远程库");
        assert_eq!(item["source"], "remote");
        assert_eq!(item["docs"].as_array().unwrap().len(), 1);
        assert!(normalize_remote_item(&json!({"slug":"x", "name":"x"}), "o").unwrap()["docs"].as_array().unwrap().is_empty());
        assert!(normalize_remote_item(&json!({"slug":"x", "name":"y".repeat(61)}), "o").is_none());
        assert!(normalize_remote_item(&json!({"name":"no-slug"}), "o").is_none());
    }

    #[test]
    fn remote_payload_shapes_are_accepted() {
        let doc = json!({"name": "a.md", "text": "hello"});
        for payload in [
            json!({"ok": true, "data": {"items": [{"slug": "x", "name": "X", "docs": [doc]}]}}),
            json!({"success": true, "items": [{"slug": "x", "name": "X", "docs": [doc]}]}),
            json!([{"slug": "x", "name": "X", "docs": [doc]}]),
        ] {
            assert_eq!(remote_payload_items(&payload).len(), 1);
        }
    }
}
