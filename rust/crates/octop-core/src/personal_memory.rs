//! Local long-term memory for the personal edition.
//!
//! Stored as `<OCTOP_HOME>/memory.json`:
//! `{"enabled": true, "items": [{"id","text","tags":["..."],"created_at","updated_at"}]}`.
//!
//! Memories are private to this machine. At chat time the most relevant items
//! (keyword/bigram overlap with the latest user message) are appended to the
//! system prompt, mirroring how enabled skills are injected.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_ITEMS: usize = 500;
const MAX_TEXT_CHARS: usize = 4000;
const MAX_TAGS: usize = 10;
const MAX_TAG_CHARS: usize = 32;
const INJECT_LIMIT: usize = 5;
const INJECT_TOTAL_CHARS: usize = 4000;

#[derive(Debug, Clone)]
pub struct MemoryError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}

impl MemoryError {
    fn new(code: &'static str, status: u16, message: impl Into<String>) -> Self {
        Self { code, status, message: message.into() }
    }
}

impl std::fmt::Display for MemoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

pub type MemoryResult<T> = Result<T, MemoryError>;

pub fn memory_file() -> PathBuf {
    crate::personal::personal_root().join("memory.json")
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// `load_store` runs on every chat message (memory injection) and on every
/// memory API call. Parsing the whole JSON each time is redundant while the
/// file is unchanged, so keep the parsed value behind a size+mtime fingerprint.
/// `save_store` invalidates explicitly so a write is always visible to the
/// next read in this process.
/// `((len, mtime), parsed store)` — parsed `memory.json` kept by file fingerprint.
type StoreCacheEntry = ((u64, u128), Value);
type StoreCache = Mutex<Option<StoreCacheEntry>>;

static STORE_CACHE: OnceLock<StoreCache> = OnceLock::new();

fn store_fingerprint(path: &Path) -> Option<(u64, u128)> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((meta.len(), modified))
}

fn invalidate_store_cache() {
    if let Some(cache) = STORE_CACHE.get() {
        if let Ok(mut guard) = cache.lock() {
            *guard = None;
        }
    }
}

fn load_store_uncached(path: &Path) -> Value {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(_) => return json!({"enabled": true, "items": []}),
    };
    let parsed: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let enabled = parsed.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let items: Vec<Value> = parsed
        .get("items")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter(|v| v.is_object()).cloned().collect())
        .unwrap_or_default();
    json!({"enabled": enabled, "items": items})
}

fn load_store() -> Value {
    let path = memory_file();
    let fp = store_fingerprint(&path);
    let cache = STORE_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((cached_fp, value)) = guard.as_ref() {
            if Some(*cached_fp) == fp {
                return value.clone();
            }
        }
    }
    let value = load_store_uncached(&path);
    if let Some(fp) = fp {
        if let Ok(mut guard) = cache.lock() {
            *guard = Some((fp, value.clone()));
        }
    }
    value
}

fn save_store(store: &Value) -> MemoryResult<()> {
    let path = memory_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| MemoryError::new("MEMORY_WRITE_FAILED", 500, e.to_string()))?;
    }
    std::fs::write(&path, store.to_string())
        .map_err(|e| MemoryError::new("MEMORY_WRITE_FAILED", 500, e.to_string()))?;
    invalidate_store_cache();
    Ok(())
}

fn clean_tags(raw: &Value) -> MemoryResult<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let Some(arr) = raw.as_array() else {
        if raw.is_null() {
            return Ok(out);
        }
        return Err(MemoryError::new("MEMORY_TAGS_INVALID", 400, "tags must be an array"));
    };
    for item in arr {
        let Some(tag) = item.as_str() else {
            return Err(MemoryError::new("MEMORY_TAGS_INVALID", 400, "tags must be strings"));
        };
        let tag = tag.trim().trim_start_matches('#').trim().to_string();
        if tag.is_empty() {
            continue;
        }
        if tag.chars().count() > MAX_TAG_CHARS {
            return Err(MemoryError::new(
                "MEMORY_TAG_TOO_LONG",
                400,
                format!("tag is longer than {MAX_TAG_CHARS} characters"),
            ));
        }
        if !out.contains(&tag) {
            out.push(tag);
        }
    }
    if out.len() > MAX_TAGS {
        return Err(MemoryError::new(
            "MEMORY_TOO_MANY_TAGS",
            400,
            format!("at most {MAX_TAGS} tags are allowed"),
        ));
    }
    Ok(out)
}

fn clean_text(raw: &str) -> MemoryResult<String> {
    let text = raw.trim().to_string();
    if text.is_empty() {
        return Err(MemoryError::new("MEMORY_TEXT_REQUIRED", 400, "text is required"));
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(MemoryError::new(
            "MEMORY_TEXT_TOO_LONG",
            400,
            format!("text exceeds {MAX_TEXT_CHARS} characters"),
        ));
    }
    Ok(text)
}

/// List memories and the global injection switch.
pub fn list() -> Value {
    let store = load_store();
    let items = store.get("items").cloned().unwrap_or_else(|| json!([]));
    let count = items.as_array().map(|a| a.len()).unwrap_or(0);
    json!({
        "ok": true,
        "enabled": store.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        "items": items,
        "count": count,
    })
}

pub fn set_enabled(enabled: bool) -> MemoryResult<Value> {
    let mut store = load_store();
    store["enabled"] = Value::Bool(enabled);
    save_store(&store)?;
    Ok(list())
}

pub fn add(text_raw: &str, tags_raw: &Value) -> MemoryResult<Value> {
    let text = clean_text(text_raw)?;
    let tags = clean_tags(tags_raw)?;
    let mut store = load_store();
    let items = store
        .get_mut("items")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| MemoryError::new("MEMORY_WRITE_FAILED", 500, "invalid memory store"))?;
    if items.len() >= MAX_ITEMS {
        return Err(MemoryError::new(
            "MEMORY_LIMIT_REACHED",
            400,
            format!("at most {MAX_ITEMS} memories are allowed"),
        ));
    }
    let ts = now_ms() as u64;
    let item = json!({
        "id": format!("mem_{}", crate::ulid::new_ulid().to_lowercase()),
        "text": text,
        "tags": tags,
        "created_at": ts,
        "updated_at": ts,
    });
    items.insert(0, item.clone());
    save_store(&store)?;
    Ok(json!({"ok": true, "item": item}))
}

pub fn update(id_raw: &str, body: &Value) -> MemoryResult<Value> {
    let id = id_raw.trim();
    if id.is_empty() {
        return Err(MemoryError::new("MEMORY_ID_REQUIRED", 400, "id is required"));
    }
    let mut store = load_store();
    let items = store
        .get_mut("items")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| MemoryError::new("MEMORY_WRITE_FAILED", 500, "invalid memory store"))?;
    let Some(item) = items
        .iter_mut()
        .find(|it| it.get("id").and_then(Value::as_str) == Some(id))
    else {
        return Err(MemoryError::new("MEMORY_NOT_FOUND", 404, "memory not found"));
    };
    if let Some(text) = body.get("text").and_then(Value::as_str) {
        let clean = clean_text(text)?;
        item["text"] = Value::String(clean);
    }
    if body.get("tags").is_some() {
        let tags = clean_tags(&body["tags"])?;
        item["tags"] = json!(tags);
    }
    item["updated_at"] = json!(now_ms() as u64);
    let out = item.clone();
    save_store(&store)?;
    Ok(json!({"ok": true, "item": out}))
}

pub fn remove(id_raw: &str) -> MemoryResult<()> {
    let id = id_raw.trim();
    let mut store = load_store();
    let items = store
        .get_mut("items")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| MemoryError::new("MEMORY_WRITE_FAILED", 500, "invalid memory store"))?;
    let before = items.len();
    items.retain(|it| it.get("id").and_then(Value::as_str) != Some(id));
    if items.len() == before {
        return Err(MemoryError::new("MEMORY_NOT_FOUND", 404, "memory not found"));
    }
    save_store(&store)
}

pub fn clear() -> MemoryResult<Value> {
    let mut store = load_store();
    store["items"] = json!([]);
    save_store(&store)?;
    Ok(list())
}

// ───────────────────────────── relevance ─────────────────────────────

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2A6DF
    )
}

/// Lowercase ASCII words (length ≥ 2) plus CJK bigrams (single-char runs kept).
pub fn query_tokens(text: &str) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut cjk: Vec<char> = Vec::new();
    let flush_word = |word: &mut String, tokens: &mut Vec<String>| {
        if word.chars().count() >= 2 {
            let w = word.to_lowercase();
            if !tokens.contains(&w) {
                tokens.push(w);
            }
        }
        word.clear();
    };
    let flush_cjk = |cjk: &mut Vec<char>, tokens: &mut Vec<String>| {
        if cjk.len() == 1 {
            let s = cjk[0].to_string();
            if !tokens.contains(&s) {
                tokens.push(s);
            }
        } else if cjk.len() > 1 {
            for pair in cjk.windows(2) {
                let s: String = pair.iter().collect();
                if !tokens.contains(&s) {
                    tokens.push(s);
                }
            }
        }
        cjk.clear();
    };
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            flush_cjk(&mut cjk, &mut tokens);
            word.push(ch);
        } else if is_cjk(ch) {
            flush_word(&mut word, &mut tokens);
            cjk.push(ch);
        } else {
            flush_word(&mut word, &mut tokens);
            flush_cjk(&mut cjk, &mut tokens);
        }
    }
    flush_word(&mut word, &mut tokens);
    flush_cjk(&mut cjk, &mut tokens);
    tokens
}

fn score_item(item: &Value, tokens: &[String]) -> i64 {
    if tokens.is_empty() {
        return 0;
    }
    let text = item.get("text").and_then(Value::as_str).unwrap_or("").to_lowercase();
    let tags: Vec<String> = item
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_lowercase)
                .collect()
        })
        .unwrap_or_default();
    let mut score = 0i64;
    for token in tokens {
        if text.contains(token.as_str()) {
            score += 1;
        }
        if tags.iter().any(|tag| tag.contains(token.as_str())) {
            score += 2;
        }
    }
    score
}

/// Up to `limit` memories relevant to `query`, highest score first.
pub fn search(query: &str, limit: usize) -> Vec<Value> {
    let store = load_store();
    let tokens = query_tokens(query);
    let mut scored: Vec<(i64, u64, Value)> = store
        .get("items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|it| {
                    let score = score_item(it, &tokens);
                    if score <= 0 {
                        return None;
                    }
                    let ts = it.get("updated_at").and_then(Value::as_u64).unwrap_or(0);
                    Some((score, ts, it.clone()))
                })
                .collect()
        })
        .unwrap_or_default();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    scored.into_iter().take(limit).map(|(_, _, v)| v).collect()
}

/// Build the system-prompt block from a candidate list and query. Pure so it
/// can be unit tested without touching the filesystem.
fn build_prompt(items: &[Value], query: &str) -> Option<String> {
    if items.is_empty() {
        return None;
    }
    let tokens = query_tokens(query);
    let mut scored: Vec<(i64, u64, &Value)> = items
        .iter()
        .map(|it| {
            let score = score_item(it, &tokens);
            let ts = it.get("updated_at").and_then(Value::as_u64).unwrap_or(0);
            (score, ts, it)
        })
        .collect();
    let has_match = scored.iter().any(|(s, _, _)| *s > 0);
    if has_match {
        scored.retain(|(s, _, _)| *s > 0);
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        scored.truncate(INJECT_LIMIT);
    } else if scored.len() <= INJECT_LIMIT {
        // Small library with no keyword hit: everything is likely relevant.
        scored.sort_by_key(|a| std::cmp::Reverse(a.1));
    } else {
        return None;
    }
    let mut out = String::from(
        "## 长期记忆\n以下是用户保存在本机的长期记忆。与当前请求相关时请参考；若与用户当前要求冲突，以当前要求为准。\n<memories>\n",
    );
    let mut budget = INJECT_TOTAL_CHARS;
    for (_, _, item) in &scored {
        if budget == 0 {
            break;
        }
        let text = item.get("text").and_then(Value::as_str).unwrap_or("").trim();
        if text.is_empty() {
            continue;
        }
        let tags = item
            .get("tags")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let body: String = text.chars().take(budget).collect();
        budget = budget.saturating_sub(body.chars().count());
        if tags.is_empty() {
            out.push_str(&format!("- {body}\n"));
        } else {
            out.push_str(&format!("- [{tags}] {body}\n"));
        }
    }
    out.push_str("</memories>");
    Some(out)
}

fn last_user_text(messages: &[Value]) -> String {
    for msg in messages.iter().rev() {
        if msg.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        match msg.get("content") {
            Some(Value::String(s)) => return s.clone(),
            Some(Value::Array(parts)) => {
                let mut joined = String::new();
                for part in parts {
                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                        joined.push_str(text);
                    } else if let Some(text) = part.as_str() {
                        joined.push_str(text);
                    }
                }
                return joined;
            }
            _ => {}
        }
    }
    String::new()
}

/// The block to inject for this chat payload, if memory is enabled and there
/// is something worth injecting.
pub fn prompt_for_body(body: &Value) -> Option<String> {
    let store = load_store();
    if !store.get("enabled").and_then(Value::as_bool).unwrap_or(true) {
        return None;
    }
    let items = store.get("items").and_then(Value::as_array)?;
    let query = body
        .get("messages")
        .and_then(Value::as_array)
        .map(|m| last_user_text(m))
        .unwrap_or_default();
    build_prompt(items, &query)
}

/// Append the memory block to the leading system message (or insert one).
pub fn augment_chat_body(body: &mut Value) {
    let Some(prompt) = prompt_for_body(body) else {
        return;
    };
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    if let Some(first) = messages.first_mut() {
        if first.get("role").and_then(Value::as_str) == Some("system") {
            if let Some(content) = first.get_mut("content") {
                if let Some(text) = content.as_str() {
                    *content = Value::String(format!("{text}\n\n{prompt}"));
                    return;
                }
            }
        }
    }
    messages.insert(0, json!({"role": "system", "content": prompt}));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<Value> {
        vec![
            json!({"id": "a", "text": "用户喜欢喝美式咖啡，不加糖", "tags": ["偏好"], "updated_at": 1}),
            json!({"id": "b", "text": "项目使用 Rust 与 TypeScript", "tags": ["工作"], "updated_at": 2}),
            json!({"id": "c", "text": "用户的猫叫煤球", "tags": [], "updated_at": 3}),
        ]
    }

    #[test]
    fn tokens_split_ascii_words_and_cjk_bigrams() {
        let t = query_tokens("Rust 咖啡 Rust");
        assert!(t.contains(&"rust".to_string()));
        assert!(t.contains(&"咖啡".to_string()));
        assert_eq!(t.iter().filter(|x| *x == "rust").count(), 1);
        // punctuation separates CJK runs
        let t2 = query_tokens("你好，世界");
        assert!(t2.contains(&"你好".to_string()));
        assert!(t2.contains(&"世界".to_string()));
    }

    #[test]
    fn prompt_prefers_matching_memories() {
        let prompt = build_prompt(&items(), "我想喝点什么咖啡").unwrap();
        assert!(prompt.contains("美式咖啡"));
        assert!(!prompt.contains("煤球"));
        assert!(!prompt.contains("Rust"));
        assert!(prompt.contains("## 长期记忆"));
    }

    #[test]
    fn prompt_matches_tags_and_ascii() {
        let prompt = build_prompt(&items(), "帮我配置 rust 开发环境").unwrap();
        assert!(prompt.contains("项目使用 Rust"));
    }

    #[test]
    fn small_library_without_match_injects_everything() {
        let prompt = build_prompt(&items(), "今天天气怎么样").unwrap();
        assert!(prompt.contains("咖啡"));
        assert!(prompt.contains("煤球"));
        assert!(prompt.contains("Rust"));
    }

    #[test]
    fn no_items_or_empty_query_is_bounded() {
        assert!(build_prompt(&[], "任意").is_none());
        let many: Vec<Value> = (0..8)
            .map(|i| json!({"id": i.to_string(), "text": format!("无关内容 {i}"), "tags": []}))
            .collect();
        assert!(build_prompt(&many, "zzzz").is_none());
        let prompt = build_prompt(&many, "无关内容 3").unwrap();
        assert!(prompt.matches("- ").count() <= INJECT_LIMIT);
        assert!(prompt.len() <= INJECT_TOTAL_CHARS + 200);
    }

    #[test]
    fn chat_body_only_uses_latest_user_message() {
        let body = json!({
            "messages": [
                {"role": "system", "content": "base"},
                {"role": "user", "content": "我之前说过咖啡"},
                {"role": "assistant", "content": "好的"},
                {"role": "user", "content": [{"type": "text", "text": "我的猫叫什么"}]}
            ]
        });
        assert_eq!(last_user_text(body["messages"].as_array().unwrap()), "我的猫叫什么");
        let prompt = build_prompt(&items(), &last_user_text(body["messages"].as_array().unwrap())).unwrap();
        assert!(prompt.contains("煤球"));
    }

    #[test]
    fn store_cache_matches_uncached_and_invalidates() {
        let _guard = crate::personal::TEST_HOME_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let previous = std::env::var("OCTOP_HOME").ok();
        let root = std::env::temp_dir().join(format!(
            "octop-mem-perf-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::env::set_var("OCTOP_HOME", &root);
        std::fs::create_dir_all(&root).unwrap();
        let path = memory_file();

        // No file: default store, still equal to the uncached path.
        assert_eq!(load_store(), load_store_uncached(&path));
        let store = json!({"enabled": false, "items": [{"id": "a", "text": "缓存测试", "tags": []}]});
        save_store(&store).unwrap();
        assert_eq!(load_store(), load_store_uncached(&path));
        // Repeated reads hit the cached value without re-parsing the file.
        assert_eq!(load_store(), load_store_uncached(&path));

        // Writes through the API invalidate explicitly.
        set_enabled(true).unwrap();
        assert_eq!(load_store()["enabled"], true);

        // External writes invalidate through the size+mtime fingerprint.
        let mut changed = load_store();
        changed["items"] = json!([{"id": "b", "text": "外部写入", "tags": ["外部"]}]);
        std::fs::write(&path, changed.to_string()).unwrap();
        assert_eq!(load_store()["items"][0]["id"], "b");

        match previous {
            Some(v) => std::env::set_var("OCTOP_HOME", v),
            None => std::env::remove_var("OCTOP_HOME"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn text_and_tags_are_validated() {
        assert!(clean_text("   ").is_err());
        assert!(clean_text(&"字".repeat(MAX_TEXT_CHARS + 1)).is_err());
        assert!(clean_tags(&json!(["ok", "ok", "#tag"])).unwrap().len() == 2);
        assert!(clean_tags(&json!("bad")).is_err());
        assert!(clean_tags(&json!(vec!["x".repeat(MAX_TAG_CHARS + 1)])).is_err());
    }
}
