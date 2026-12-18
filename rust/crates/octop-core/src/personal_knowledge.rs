//! Local knowledge bases (lightweight RAG) for the personal edition.
//!
//! Metadata lives in `<OCTOP_HOME>/knowledge.json`, document bodies in
//! `<OCTOP_HOME>/knowledge/<base_id>/<doc_id>.txt`. At chat time enabled bases
//! are split into chunks, ranked against the latest user message with a small
//! BM25-style keyword score (ASCII words + CJK bigrams) and the top chunks are
//! appended to the system prompt.

use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_BASES: usize = 20;
pub const MAX_DOCS_PER_BASE: usize = 200;
const MAX_DOC_CHARS: usize = 200_000;
const MAX_INJECT_CHARS: usize = 4000;
const INJECT_LIMIT: usize = 5;
const CHUNK_CHARS: usize = 700;
const CHUNK_OVERLAP: usize = 60;

#[derive(Debug, Clone)]
pub struct KnowledgeError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}

impl KnowledgeError {
    fn new(code: &'static str, status: u16, message: impl Into<String>) -> Self {
        Self { code, status, message: message.into() }
    }
}

impl std::fmt::Display for KnowledgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

pub type KnowledgeResult<T> = Result<T, KnowledgeError>;

pub fn meta_file() -> PathBuf {
    crate::personal::personal_root().join("knowledge.json")
}

fn docs_root() -> PathBuf {
    crate::personal::personal_root().join("knowledge")
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn new_id(prefix: &str) -> String {
    format!("{prefix}{}", crate::ulid::new_short_id(10).to_lowercase())
}

fn parse_store_raw(raw: &str) -> Value {
    let parsed: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
    let enabled = parsed.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let bases: Vec<Value> = parsed
        .get("bases")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter(|v| v.is_object()).cloned().collect())
        .unwrap_or_default();
    json!({"enabled": enabled, "bases": bases})
}

fn load_store() -> Value {
    match std::fs::read_to_string(meta_file()) {
        Ok(raw) => parse_store_raw(&raw),
        Err(_) => json!({"enabled": true, "bases": []}),
    }
}

fn save_store(store: &Value) -> KnowledgeResult<()> {
    let path = meta_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| KnowledgeError::new("KNOWLEDGE_WRITE_FAILED", 500, e.to_string()))?;
    }
    std::fs::write(&path, store.to_string())
        .map_err(|e| KnowledgeError::new("KNOWLEDGE_WRITE_FAILED", 500, e.to_string()))
}

fn clean_name(raw: Option<&Value>, code: &'static str, max: usize) -> KnowledgeResult<String> {
    let name = raw
        .and_then(Value::as_str)
        .map(|s| s.trim())
        .unwrap_or("");
    if name.is_empty() {
        return Err(KnowledgeError::new(code, 400, "名称不能为空"));
    }
    Ok(name.chars().take(max).collect())
}

fn clean_description(raw: Option<&Value>) -> String {
    raw.and_then(Value::as_str)
        .map(|s| s.trim())
        .unwrap_or("")
        .chars()
        .take(300)
        .collect()
}

fn base_public(base: &Value) -> Value {
    let docs = base.get("docs").and_then(Value::as_array).cloned().unwrap_or_default();
    let chars: u64 = docs
        .iter()
        .filter_map(|d| d.get("chars").and_then(Value::as_u64))
        .sum();
    let mut out = base.clone();
    if let Some(map) = out.as_object_mut() {
        map.insert("doc_count".into(), json!(docs.len()));
        map.insert("chars".into(), json!(chars));
        map.remove("docs");
    }
    out
}

fn find_base<'a>(store: &'a Value, id: &str) -> Option<&'a Value> {
    store
        .get("bases")
        .and_then(Value::as_array)
        .and_then(|arr| arr.iter().find(|b| b.get("id").and_then(Value::as_str) == Some(id)))
}

pub fn list() -> Value {
    let store = load_store();
    let bases: Vec<Value> = store
        .get("bases")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(base_public).collect())
        .unwrap_or_default();
    json!({
        "enabled": store.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        "bases": bases,
    })
}

pub fn set_enabled(enabled: bool) -> KnowledgeResult<Value> {
    let mut store = load_store();
    store["enabled"] = json!(enabled);
    save_store(&store)?;
    Ok(json!({"ok": true, "enabled": enabled}))
}

pub fn create_base(body: &Value) -> KnowledgeResult<Value> {
    let name = clean_name(body.get("name"), "KNOWLEDGE_NAME_REQUIRED", 60)?;
    let description = clean_description(body.get("description"));
    let mut store = load_store();
    let count = store.get("bases").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
    if count >= MAX_BASES {
        return Err(KnowledgeError::new(
            "KNOWLEDGE_LIMIT",
            400,
            format!("最多创建 {MAX_BASES} 个知识库"),
        ));
    }
    if store
        .get("bases")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .any(|b| b.get("name").and_then(Value::as_str) == Some(name.as_str()))
        })
        .unwrap_or(false)
    {
        return Err(KnowledgeError::new("KNOWLEDGE_EXISTS", 409, "同名知识库已存在"));
    }
    let now = now_ms() as u64;
    let base = json!({
        "id": new_id("k"),
        "name": name,
        "description": description,
        "enabled": true,
        "created_at": now,
        "updated_at": now,
        "docs": [],
    });
    if let Some(arr) = store.get_mut("bases").and_then(Value::as_array_mut) {
        arr.push(base.clone());
    }
    save_store(&store)?;
    Ok(json!({"ok": true, "base": base_public(&base)}))
}

pub fn get_base(id: &str) -> KnowledgeResult<Value> {
    let store = load_store();
    let base = find_base(&store, id)
        .ok_or_else(|| KnowledgeError::new("KNOWLEDGE_NOT_FOUND", 404, "知识库不存在"))?;
    Ok(json!({"ok": true, "base": base}))
}

pub fn update_base(id: &str, body: &Value) -> KnowledgeResult<Value> {
    let mut store = load_store();
    let index = store
        .get("bases")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .position(|b| b.get("id").and_then(Value::as_str) == Some(id))
        })
        .ok_or_else(|| KnowledgeError::new("KNOWLEDGE_NOT_FOUND", 404, "知识库不存在"))?;
    let now = now_ms() as u64;
    // Validate the optional rename before taking a mutable borrow of the base.
    let mut new_name: Option<String> = None;
    if let Some(name) = body.get("name") {
        let cleaned = clean_name(Some(name), "KNOWLEDGE_NAME_REQUIRED", 60)?;
        let dup = store["bases"]
            .as_array()
            .map(|arr| {
                arr.iter().enumerate().any(|(i, b)| {
                    i != index && b.get("name").and_then(Value::as_str) == Some(cleaned.as_str())
                })
            })
            .unwrap_or(false);
        if dup {
            return Err(KnowledgeError::new("KNOWLEDGE_EXISTS", 409, "同名知识库已存在"));
        }
        new_name = Some(cleaned);
    }
    let base = store["bases"]
        .get_mut(index)
        .and_then(Value::as_object_mut)
        .expect("base is object");
    if let Some(cleaned) = new_name {
        base.insert("name".into(), json!(cleaned));
    }
    if let Some(desc) = body.get("description") {
        base.insert("description".into(), json!(clean_description(Some(desc))));
    }
    if let Some(enabled) = body.get("enabled").and_then(Value::as_bool) {
        base.insert("enabled".into(), json!(enabled));
    }
    base.insert("updated_at".into(), json!(now));
    let out = Value::Object(base.clone());
    save_store(&store)?;
    Ok(json!({"ok": true, "base": base_public(&out)}))
}

pub fn delete_base(id: &str) -> KnowledgeResult<Value> {
    let mut store = load_store();
    let before = store.get("bases").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
    if let Some(arr) = store.get_mut("bases").and_then(Value::as_array_mut) {
        arr.retain(|b| b.get("id").and_then(Value::as_str) != Some(id));
    }
    let after = store.get("bases").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
    if before == after {
        return Err(KnowledgeError::new("KNOWLEDGE_NOT_FOUND", 404, "知识库不存在"));
    }
    save_store(&store)?;
    let _ = std::fs::remove_dir_all(docs_root().join(id));
    Ok(json!({"ok": true}))
}

/// Split text into overlapping chunks on paragraph/line boundaries.
pub fn chunk_text(text: &str) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut chunks: Vec<String> = Vec::new();
    let mut current = String::new();
    let flush = |current: &mut String, chunks: &mut Vec<String>| {
        let t = current.trim();
        if !t.is_empty() {
            chunks.push(t.to_string());
        }
        current.clear();
    };
    for line in trimmed.lines() {
        let line = line.trim_end();
        if line.chars().count() > CHUNK_CHARS {
            // Flush what we have, then hard-split the long line with overlap.
            flush(&mut current, &mut chunks);
            let chars: Vec<char> = line.chars().collect();
            let mut start = 0;
            while start < chars.len() {
                let end = (start + CHUNK_CHARS).min(chars.len());
                let piece: String = chars[start..end].iter().collect();
                let piece = piece.trim();
                if !piece.is_empty() {
                    chunks.push(piece.to_string());
                }
                if end == chars.len() {
                    break;
                }
                start = end - CHUNK_OVERLAP.min(CHUNK_CHARS / 4);
            }
            continue;
        }
        let next_len = current.chars().count() + line.chars().count() + 1;
        if next_len > CHUNK_CHARS && !current.trim().is_empty() {
            let tail: String = {
                let chars: Vec<char> = current.chars().collect();
                let keep = CHUNK_OVERLAP.min(chars.len());
                chars[chars.len() - keep..].iter().collect()
            };
            flush(&mut current, &mut chunks);
            current = tail;
        }
        if !current.is_empty() && !current.ends_with('\n') {
            current.push('\n');
        }
        current.push_str(line);
        current.push('\n');
    }
    flush(&mut current, &mut chunks);
    chunks
}

fn doc_path(base_id: &str, doc_id: &str) -> PathBuf {
    docs_root().join(base_id).join(format!("{doc_id}.txt"))
}

fn push_doc(store: &mut Value, base_id: &str, name: &str, text: &str) -> KnowledgeResult<Value> {
    let index = store
        .get("bases")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .position(|b| b.get("id").and_then(Value::as_str) == Some(base_id))
        })
        .ok_or_else(|| KnowledgeError::new("KNOWLEDGE_NOT_FOUND", 404, "知识库不存在"))?;
    let docs_len = store["bases"][index]
        .get("docs")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    if docs_len >= MAX_DOCS_PER_BASE {
        return Err(KnowledgeError::new(
            "KNOWLEDGE_DOC_LIMIT",
            400,
            format!("单个知识库最多 {MAX_DOCS_PER_BASE} 篇文档"),
        ));
    }
    let id = new_id("d");
    let path = doc_path(base_id, &id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| KnowledgeError::new("KNOWLEDGE_WRITE_FAILED", 500, e.to_string()))?;
    }
    std::fs::write(&path, text)
        .map_err(|e| KnowledgeError::new("KNOWLEDGE_WRITE_FAILED", 500, e.to_string()))?;
    let now = now_ms() as u64;
    let doc = json!({
        "id": id,
        "name": name,
        "chars": text.chars().count(),
        "chunks": chunk_text(text).len(),
        "added_at": now,
    });
    if let Some(docs) = store["bases"][index].get_mut("docs").and_then(Value::as_array_mut) {
        docs.push(doc.clone());
    }
    store["bases"][index]["updated_at"] = json!(now);
    save_store(store)?;
    Ok(doc)
}

pub fn add_doc(base_id: &str, body: &Value) -> KnowledgeResult<Value> {
    let name = clean_name(body.get("name"), "KNOWLEDGE_DOC_NAME_REQUIRED", 120)?;
    let raw = body.get("text").and_then(Value::as_str).unwrap_or("");
    let text = raw.trim();
    if text.is_empty() {
        return Err(KnowledgeError::new("KNOWLEDGE_TEXT_REQUIRED", 400, "文档内容不能为空"));
    }
    if text.chars().count() > MAX_DOC_CHARS {
        return Err(KnowledgeError::new(
            "KNOWLEDGE_DOC_TOO_LARGE",
            413,
            format!("单篇文档最多 {MAX_DOC_CHARS} 字符"),
        ));
    }
    let mut store = load_store();
    let doc = push_doc(&mut store, base_id, &name, text)?;
    Ok(json!({"ok": true, "doc": doc}))
}

/// Add several documents to one knowledge base in a single request.
/// Each entry is `{name?, text}`; failures are reported per entry so one bad
/// document does not abort the rest of the batch.
pub fn import_docs(base_id: &str, body: &Value) -> KnowledgeResult<Value> {
    let docs = body
        .get("docs")
        .and_then(Value::as_array)
        .ok_or_else(|| KnowledgeError::new("KNOWLEDGE_DOCS_REQUIRED", 400, "需要 docs 数组"))?;
    if docs.len() > 50 {
        return Err(KnowledgeError::new("KNOWLEDGE_IMPORT_TOO_LARGE", 400, "单次最多导入 50 篇文档"));
    }
    let mut imported: Vec<Value> = Vec::new();
    let mut failed: Vec<Value> = Vec::new();
    for (i, d) in docs.iter().enumerate() {
        let name = d
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("导入文档 {}", i + 1));
        let text = d.get("text").and_then(Value::as_str).unwrap_or("").to_string();
        match add_doc(base_id, &json!({"name": name, "text": text})) {
            Ok(v) => imported.push(v),
            Err(e) => failed.push(json!({"name": name, "error": e.message})),
        }
    }
    Ok(json!({"ok": true, "count": imported.len(), "imported": imported, "failed": failed}))
}

pub fn delete_doc(base_id: &str, doc_id: &str) -> KnowledgeResult<Value> {
    let mut store = load_store();
    let index = store
        .get("bases")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .position(|b| b.get("id").and_then(Value::as_str) == Some(base_id))
        })
        .ok_or_else(|| KnowledgeError::new("KNOWLEDGE_NOT_FOUND", 404, "知识库不存在"))?;
    let before = store["bases"][index]
        .get("docs")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    if let Some(docs) = store["bases"][index].get_mut("docs").and_then(Value::as_array_mut) {
        docs.retain(|d| d.get("id").and_then(Value::as_str) != Some(doc_id));
    }
    let after = store["bases"][index]
        .get("docs")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    if before == after {
        return Err(KnowledgeError::new("KNOWLEDGE_DOC_NOT_FOUND", 404, "文档不存在"));
    }
    store["bases"][index]["updated_at"] = json!(now_ms() as u64);
    save_store(&store)?;
    let _ = std::fs::remove_file(doc_path(base_id, doc_id));
    Ok(json!({"ok": true}))
}

struct Chunk {
    base_id: String,
    base_name: String,
    doc_id: String,
    doc_name: String,
    text: String,
    /// Lowercased `text`, computed once when the index is built instead of
    /// once per query token on every search.
    lower: String,
    /// `lower.chars().count()`, also precomputed for the length normalisation.
    lower_chars: usize,
}

impl Chunk {
    fn new(base_id: &str, base_name: &str, doc_id: &str, doc_name: &str, piece: String) -> Self {
        let lower = piece.to_lowercase();
        let lower_chars = lower.chars().count();
        Self {
            base_id: base_id.to_string(),
            base_name: base_name.to_string(),
            doc_id: doc_id.to_string(),
            doc_name: doc_name.to_string(),
            text: piece,
            lower,
            lower_chars,
        }
    }
}

/// File paths (and their size + mtime) feeding the chunk index for all
/// enabled bases; used to detect when the cached index must be rebuilt.
fn doc_fingerprints(store: &Value) -> Vec<(PathBuf, u64, u128)> {
    let mut out: Vec<(PathBuf, u64, u128)> = Vec::new();
    let Some(bases) = store.get("bases").and_then(Value::as_array) else {
        return out;
    };
    for base in bases {
        if !base.get("enabled").and_then(Value::as_bool).unwrap_or(true) {
            continue;
        }
        let bid = base.get("id").and_then(Value::as_str).unwrap_or("");
        let Some(docs) = base.get("docs").and_then(Value::as_array) else {
            continue;
        };
        for doc in docs {
            let did = doc.get("id").and_then(Value::as_str).unwrap_or("");
            let path = doc_path(bid, did);
            let (len, mtime) = match std::fs::metadata(&path) {
                Ok(meta) => (
                    meta.len(),
                    meta.modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos())
                        .unwrap_or(0),
                ),
                Err(_) => (u64::MAX, 0),
            };
            out.push((path, len, mtime));
        }
    }
    out
}

/// Build chunks for every enabled base (documents are read once per index
/// build, not once per chat message).
fn build_chunks(store: &Value) -> Vec<Chunk> {
    let mut out: Vec<Chunk> = Vec::new();
    let Some(bases) = store.get("bases").and_then(Value::as_array) else {
        return out;
    };
    for base in bases {
        if !base.get("enabled").and_then(Value::as_bool).unwrap_or(true) {
            continue;
        }
        let bid = base.get("id").and_then(Value::as_str).unwrap_or("");
        let bname = base.get("name").and_then(Value::as_str).unwrap_or("");
        let Some(docs) = base.get("docs").and_then(Value::as_array) else {
            continue;
        };
        for doc in docs {
            let did = doc.get("id").and_then(Value::as_str).unwrap_or("");
            let dname = doc.get("name").and_then(Value::as_str).unwrap_or("");
            let Ok(text) = std::fs::read_to_string(doc_path(bid, did)) else {
                continue;
            };
            for piece in chunk_text(&text) {
                out.push(Chunk::new(bid, bname, did, dname, piece));
            }
        }
    }
    out
}

struct ChunkIndex {
    store_raw: String,
    files: Vec<(PathBuf, u64, u128)>,
    chunks: Arc<Vec<Chunk>>,
}

static CHUNK_INDEX: OnceLock<Mutex<Option<ChunkIndex>>> = OnceLock::new();

fn index_cache() -> &'static Mutex<Option<ChunkIndex>> {
    CHUNK_INDEX.get_or_init(|| Mutex::new(None))
}

/// Cached chunk index. Reused while `knowledge.json` is unchanged and every
/// document file keeps the same size/mtime, so repeated chat requests only
/// pay for metadata checks instead of re-reading, re-chunking and
/// re-lowercasing every document.
fn cached_chunks() -> Arc<Vec<Chunk>> {
    let (raw, store) = match std::fs::read_to_string(meta_file()) {
        Ok(raw) => {
            let store = parse_store_raw(&raw);
            (raw, store)
        }
        Err(_) => (String::new(), json!({"enabled": true, "bases": []})),
    };
    let files = doc_fingerprints(&store);
    {
        let guard = index_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(index) = guard.as_ref() {
            if index.store_raw == raw && index.files == files {
                return index.chunks.clone();
            }
        }
    }
    let chunks = Arc::new(build_chunks(&store));
    let mut guard = index_cache().lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(ChunkIndex {
        store_raw: raw,
        files,
        chunks: chunks.clone(),
    });
    chunks
}

/// Rank chunks against `query`; returns hits with score > 0, best first.
pub fn search(query: &str, base_id: Option<&str>, limit: usize) -> Value {
    let tokens = crate::personal_memory::query_tokens(query);
    if tokens.is_empty() {
        return json!({"ok": true, "hits": [], "total_chunks": 0});
    }
    let all = cached_chunks();
    let filter = base_id.filter(|f| !f.is_empty());
    let chunks: Vec<&Chunk> = all
        .iter()
        .filter(|c| filter.is_none_or(|f| c.base_id == f))
        .collect();
    let total = chunks.len();
    if total == 0 {
        return json!({"ok": true, "hits": [], "total_chunks": 0});
    }
    // Single scan over the chunk/token matrix. Each chunk string used to be
    // scanned twice: `contains` for document frequency, then `matches().count()`
    // for term frequency. Since `contains(token) == matches(token).count() > 0`,
    // one count feeds both; collect tf per chunk and accumulate df together.
    // Floating-point order is unchanged, so output stays byte-identical.
    let n_f = total as f64;
    let token_len = tokens.len();
    let mut dfs = vec![0usize; token_len];
    let mut tfs: Vec<Vec<usize>> = Vec::with_capacity(chunks.len());
    for chunk in &chunks {
        let lower = chunk.lower.as_str();
        let mut row = Vec::with_capacity(token_len);
        for (ti, token) in tokens.iter().enumerate() {
            let tf = lower.matches(token.as_str()).count().min(5);
            if tf > 0 {
                dfs[ti] += 1;
            }
            row.push(tf);
        }
        tfs.push(row);
    }
    let idfs: Vec<f64> = dfs
        .iter()
        .map(|df| ((n_f + 1.0) / (*df as f64 + 1.0)).ln() + 1.0)
        .collect();
    let mut scored: Vec<(f64, usize)> = Vec::new();
    for (idx, chunk) in chunks.iter().enumerate() {
        let len_norm = ((chunk.lower_chars as f64) / 300.0).sqrt().max(1.0);
        let mut score = 0.0f64;
        let mut hits = 0usize;
        for (ti, tf) in tfs[idx].iter().enumerate() {
            if *tf > 0 {
                hits += 1;
                score += (*tf as f64 * idfs[ti]) / len_norm;
            }
        }
        // reward chunks matching more distinct query terms
        if hits > 1 {
            score *= 1.0 + 0.15 * (hits as f64 - 1.0);
        }
        if score > 0.0 {
            scored.push((score, idx));
        }
    }
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let limit = limit.clamp(1, 20);
    let hits: Vec<Value> = scored
        .into_iter()
        .take(limit)
        .map(|(score, idx)| {
            let c = chunks[idx];
            json!({
                "base_id": c.base_id,
                "base_name": c.base_name,
                "doc_id": c.doc_id,
                "doc_name": c.doc_name,
                "score": (score * 1000.0).round() / 1000.0,
                "text": c.text,
            })
        })
        .collect();
    json!({"ok": true, "hits": hits, "total_chunks": total})
}

fn last_user_text(messages: &[Value]) -> String {
    let mut out = String::new();
    for m in messages.iter().rev() {
        if m.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        match m.get("content") {
            Some(Value::String(s)) => {
                out = s.clone();
                break;
            }
            Some(Value::Array(parts)) => {
                for p in parts {
                    if p.get("type").and_then(Value::as_str) == Some("text") {
                        if let Some(t) = p.get("text").and_then(Value::as_str) {
                            out.push_str(t);
                            out.push('\n');
                        }
                    }
                }
                break;
            }
            _ => {}
        }
    }
    out
}

/// Build the knowledge injection block for a chat body, if any chunk matches.
pub fn prompt_for_body(body: &Value) -> Option<String> {
    let store = load_store();
    if !store.get("enabled").and_then(Value::as_bool).unwrap_or(true) {
        return None;
    }
    let query = last_user_text(body.get("messages").and_then(Value::as_array)?);
    if query.trim().is_empty() {
        return None;
    }
    let result = search(&query, None, INJECT_LIMIT);
    let hits = result.get("hits").and_then(Value::as_array)?;
    if hits.is_empty() {
        return None;
    }
    let mut out = String::from(
        "## 知识库参考\n以下是从用户本机知识库检索到的相关片段。回答时优先参考这些资料，并在引用时注明来源文档名称；若资料与用户当前要求冲突，以当前要求为准。\n<knowledge>\n",
    );
    let mut budget = MAX_INJECT_CHARS;
    let mut used = 0usize;
    for hit in hits {
        if budget == 0 {
            break;
        }
        let doc = hit.get("doc_name").and_then(Value::as_str).unwrap_or("");
        let base = hit.get("base_name").and_then(Value::as_str).unwrap_or("");
        let text = hit.get("text").and_then(Value::as_str).unwrap_or("");
        let clipped: String = text.chars().take(budget).collect();
        let piece = format!("【{base} / {doc}】\n{clipped}\n\n");
        budget = budget.saturating_sub(clipped.chars().count());
        out.push_str(&piece);
        used += 1;
        if used >= INJECT_LIMIT {
            break;
        }
    }
    out.push_str("</knowledge>");
    Some(out)
}

/// Append the knowledge block to the leading system message (or insert one).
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

    #[test]
    fn chunking_splits_long_text_and_keeps_content() {
        let mut text = String::new();
        for i in 0..60 {
            text.push_str(&format!("第 {i} 行：Rust 所有权与借用检查器的规则说明。\n"));
        }
        let chunks = chunk_text(&text);
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|c| c.chars().count() <= CHUNK_CHARS + 100));
        assert!(chunks.iter().any(|c| c.contains("借用检查器")));
    }

    #[test]
    fn chunking_empty_returns_nothing() {
        assert!(chunk_text("   \n  ").is_empty());
    }

    #[test]
    fn chunking_hard_splits_single_long_line() {
        let line: String = "知识库检索测试".repeat(300);
        let chunks = chunk_text(&line);
        assert!(chunks.len() >= 2);
        assert!(chunks.iter().all(|c| c.chars().count() <= CHUNK_CHARS));
    }

    #[test]
    fn query_tokens_and_scoring_order() {
        // Pure scoring check without touching the filesystem.
        let tokens = crate::personal_memory::query_tokens("Rust 借用检查器");
        assert!(tokens.contains(&"rust".to_string()));
        assert!(tokens.contains(&"借用".to_string()));
        assert!(!tokens.is_empty());
    }

    /// Pre-optimisation ranking, kept as a regression oracle: the cached
    /// index must produce byte-identical JSON (`hits`, `score`, `total_chunks`).
    fn original_search(query: &str, base_id: Option<&str>, limit: usize) -> Value {
        let mut chunks = build_chunks(&load_store());
        if let Some(f) = base_id.filter(|f| !f.is_empty()) {
            chunks.retain(|c| c.base_id == f);
        }
        let tokens = crate::personal_memory::query_tokens(query);
        if tokens.is_empty() {
            return json!({"ok": true, "hits": [], "total_chunks": 0});
        }
        let total = chunks.len();
        if total == 0 {
            return json!({"ok": true, "hits": [], "total_chunks": 0});
        }
        // The old code lowercased each chunk once per query token and OR'd in
        // a token-vector check; `lower.contains(token)` covers both because
        // query tokens are already lowercase.
        let df: Vec<(String, usize)> = tokens
            .iter()
            .map(|t| {
                (
                    t.clone(),
                    chunks.iter().filter(|c| c.lower.contains(t.as_str())).count(),
                )
            })
            .collect();
        let n_f = total as f64;
        let mut scored: Vec<(f64, usize)> = Vec::new();
        for (idx, chunk) in chunks.iter().enumerate() {
            let lower = chunk.lower.as_str();
            let len_norm = ((lower.chars().count() as f64) / 300.0).sqrt().max(1.0);
            let mut score = 0.0f64;
            let mut hits = 0usize;
            for (token, dfi) in &df {
                let tf = lower.matches(token.as_str()).count().min(5);
                if tf > 0 {
                    hits += 1;
                    let idf = ((n_f + 1.0) / (*dfi as f64 + 1.0)).ln() + 1.0;
                    score += (tf as f64 * idf) / len_norm;
                }
            }
            if hits > 1 {
                score *= 1.0 + 0.15 * (hits as f64 - 1.0);
            }
            if score > 0.0 {
                scored.push((score, idx));
            }
        }
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let hits: Vec<Value> = scored
            .into_iter()
            .take(limit.clamp(1, 20))
            .map(|(score, idx)| {
                let c = &chunks[idx];
                json!({
                    "base_id": c.base_id,
                    "base_name": c.base_name,
                    "doc_id": c.doc_id,
                    "doc_name": c.doc_name,
                    "score": (score * 1000.0).round() / 1000.0,
                    "text": c.text,
                })
            })
            .collect();
        json!({"ok": true, "hits": hits, "total_chunks": total})
    }

    #[test]
    fn cached_search_matches_original_and_invalidates() {
        let _guard = crate::personal::TEST_HOME_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let previous = std::env::var("OCTOP_HOME").ok();
        let root = std::env::temp_dir().join(format!(
            "octop-kb-perf-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::env::set_var("OCTOP_HOME", &root);
        std::fs::create_dir_all(root.join("knowledge/b1")).unwrap();

        let docs: Vec<Value> = (0..3)
            .map(|i| {
                let did = format!("d{i}");
                let text = format!(
                    "Rust 所有权与借用检查器的规则说明，部署配置与数据库迁移。\nDeployment pipeline for service {i}.\n{}",
                    "扩展说明：缓存失效与索引重建的行为验证。\n".repeat(20)
                );
                std::fs::write(doc_path("b1", &did), text).unwrap();
                json!({"id": did, "name": format!("文档{i}")})
            })
            .collect();
        std::fs::write(
            meta_file(),
            json!({"enabled": true, "bases": [{
                "id": "b1", "name": "知识库1", "enabled": true, "docs": docs
            }]})
            .to_string(),
        )
        .unwrap();

        let query = "Rust 借用检查器 部署配置";
        assert_eq!(search(query, None, 5), original_search(query, None, 5));
        assert_eq!(
            search(query, Some("b1"), 3),
            original_search(query, Some("b1"), 3)
        );
        assert_eq!(search(query, Some("missing"), 5)["total_chunks"], 0);

        // A changed document must invalidate the cached chunk index.
        let mut changed = std::fs::read_to_string(doc_path("b1", "d1")).unwrap();
        changed.push_str("新增唯一关键词：麒麟协议 giraffe-unique-token 仅此一段。\n");
        std::fs::write(doc_path("b1", "d1"), changed).unwrap();
        let unique = "麒麟协议 giraffe-unique-token";
        assert_eq!(search(unique, None, 5), original_search(unique, None, 5));
        assert!(search(unique, None, 5)["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["text"].as_str().unwrap().contains("giraffe-unique-token")));

        match previous {
            Some(v) => std::env::set_var("OCTOP_HOME", v),
            None => std::env::remove_var("OCTOP_HOME"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
