//! Personal-edition connectors.
//!
//! A local, single-user adaptation of the original connector domain:
//! * the bundled catalog (`data/connectors_catalog.json`, 36 entries) is shown
//!   with bilingual copy, credential fields (or fields derived from `auth_kind`)
//!   and local enable/credential storage in `<OCTOP_HOME>/connectors.json`;
//! * custom MCP servers (HTTP or stdio) can be added, edited, deleted and
//!   exported as `mcpServers` JSON;
//! * HTTP custom servers can be probed with an MCP `initialize` request.
//!
//! There is no OAuth callback server or in-process gateway: credentials are
//! stored locally only and the chat runtime does not call MCP tools yet.

use serde_json::{json, Map, Value};
use std::io::Read;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const CATALOG_JSON: &str = include_str!("data/connectors_catalog.json");
const MAX_CUSTOM: usize = 100;
const MAX_MARKET_INSTALLED: usize = 100;
const MAX_MARKET_ITEMS: usize = 200;
const MAX_NAME_CHARS: usize = 60;
const MAX_NOTE_CHARS: usize = 200;
const MASK_SENTINEL: &str = "********";
const TEST_TIMEOUT: Duration = Duration::from_secs(10);
const TEST_MAX_BYTES: usize = 256 * 1024;
const MARKET_TIMEOUT: Duration = Duration::from_secs(8);
const MARKET_MAX_BYTES: usize = 2 * 1024 * 1024;
const MARKET_UA: &str = "Octop";
const RESERVED_KINDS: [&str; 4] = ["custom", "market", "export", "catalog"];

#[derive(Debug, Clone)]
pub struct ConnError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}

impl ConnError {
    fn new(code: &'static str, status: u16, message: impl Into<String>) -> Self {
        Self { code, status, message: message.into() }
    }

    fn bad(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(code, 400, message)
    }
}

impl std::fmt::Display for ConnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

pub type ConnResult<T> = Result<T, ConnError>;

// ───────────────────────────── catalog ─────────────────────────────

fn catalog() -> &'static Vec<Value> {
    static CATALOG: OnceLock<Vec<Value>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let doc: Value = serde_json::from_str(CATALOG_JSON).unwrap_or(Value::Null);
        doc.get("connectors")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter(|v| v.is_object()).cloned().collect())
            .unwrap_or_default()
    })
}

fn resolve_text(v: Option<&Value>, lang: &str) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Object(map)) => {
            let order: [&str; 2] = if lang.starts_with("zh") { ["zh", "en"] } else { ["en", "zh"] };
            for key in order {
                if let Some(s) = map.get(key).and_then(Value::as_str) {
                    let t = s.trim();
                    if !t.is_empty() {
                        return t.to_string();
                    }
                }
            }
            String::new()
        }
        _ => String::new(),
    }
}

fn derived_fields(auth_kind: &str, lang: &str) -> Vec<Value> {
    let zh = lang.starts_with("zh");
    match auth_kind {
        "personal_token" => vec![json!({
            "key": "token",
            "label": if zh { "个人访问令牌" } else { "Personal access token" },
            "field_type": "password",
            "required": true,
            "secret": true,
            "placeholder": if zh { "粘贴个人访问令牌" } else { "Paste your personal access token" },
            "help": "",
        })],
        "api_key" => vec![json!({
            "key": "api_key",
            "label": "API Key",
            "field_type": "password",
            "required": true,
            "secret": true,
            "placeholder": if zh { "粘贴 API Key" } else { "Paste your API key" },
            "help": "",
        })],
        "imap_app_password" => vec![
            json!({
                "key": "email",
                "label": if zh { "邮箱地址" } else { "Email address" },
                "field_type": "text",
                "required": true,
                "secret": false,
                "placeholder": "name@example.com",
                "help": "",
            }),
            json!({
                "key": "app_password",
                "label": if zh { "IMAP 授权码" } else { "IMAP app password" },
                "field_type": "password",
                "required": true,
                "secret": true,
                "placeholder": if zh { "邮箱服务商生成的授权码" } else { "App password from your mail provider" },
                "help": "",
            }),
        ],
        _ => Vec::new(),
    }
}

fn field_keys(raw: &Value, lang: &str) -> Vec<String> {
    let auth_kind = raw.get("auth_kind").and_then(Value::as_str).unwrap_or("");
    let from_catalog: Vec<Value> = raw
        .get("credential_fields")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let fields = if from_catalog.is_empty() {
        derived_fields(auth_kind, lang)
    } else {
        from_catalog
    };
    fields
        .iter()
        .filter_map(|f| f.get("key").and_then(Value::as_str).map(str::to_string))
        .collect()
}

fn resolve_field(f: &Value, lang: &str) -> Value {
    let field_type = f.get("field_type").and_then(Value::as_str).unwrap_or("text");
    let mut out = Map::new();
    out.insert(
        "key".into(),
        json!(f.get("key").and_then(Value::as_str).unwrap_or("")),
    );
    out.insert("label".into(), json!(resolve_text(f.get("label"), lang)));
    out.insert("field_type".into(), json!(field_type));
    out.insert(
        "required".into(),
        json!(f.get("required").and_then(Value::as_bool).unwrap_or(true)),
    );
    out.insert(
        "secret".into(),
        json!(f
            .get("secret")
            .and_then(Value::as_bool)
            .unwrap_or(field_type == "password")),
    );
    out.insert(
        "placeholder".into(),
        json!(resolve_text(f.get("placeholder"), lang)),
    );
    out.insert("help".into(), json!(resolve_text(f.get("help"), lang)));
    Value::Object(out)
}

fn categories(lang: &str) -> Vec<Value> {
    let zh = lang.starts_with("zh");
    let rows: [(&str, &str, &str); 7] = [
        ("office", "办公", "Office"),
        ("knowledge", "知识库", "Knowledge"),
        ("productivity", "效率", "Productivity"),
        ("media", "媒体", "Media"),
        ("travel", "出行", "Travel"),
        ("professional", "专业服务", "Professional"),
        ("self_hosted", "自托管", "Self-hosted"),
    ];
    rows.iter()
        .map(|(key, z, e)| json!({"key": key, "label": if zh { z } else { e }}))
        .collect()
}

// ───────────────────────────── state ─────────────────────────────

fn state_file() -> PathBuf {
    crate::personal::personal_root().join("connectors.json")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn load_state() -> Map<String, Value> {
    let raw = match std::fs::read_to_string(state_file()) {
        Ok(raw) => raw,
        Err(_) => return Map::new(),
    };
    let mut state = serde_json::from_str::<Value>(&raw)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    if !state.get("builtin").is_some_and(Value::is_object) {
        state.insert("builtin".into(), json!({}));
    }
    if !state.get("custom").is_some_and(Value::is_array) {
        state.insert("custom".into(), json!([]));
    }
    if !state.get("installed").is_some_and(Value::is_object) {
        state.insert("installed".into(), json!({}));
    }
    state
}

fn save_state(state: &Map<String, Value>) -> ConnResult<()> {
    let path = state_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| ConnError::new("CONNECTOR_WRITE_FAILED", 500, e.to_string()))?;
    }
    std::fs::write(&path, Value::Object(state.clone()).to_string())
        .map_err(|e| ConnError::new("CONNECTOR_WRITE_FAILED", 500, e.to_string()))
}

fn mask_map(map: Option<&Value>) -> Value {
    let mut out = Map::new();
    if let Some(Value::Object(m)) = map {
        for (k, v) in m {
            let secret = is_secret_key(k);
            out.insert(
                k.clone(),
                if secret { json!(MASK_SENTINEL) } else { v.clone() },
            );
        }
    }
    Value::Object(out)
}

fn is_secret_key(key: &str) -> bool {
    let l = key.to_ascii_lowercase();
    ["token", "key", "secret", "password", "passwd", "auth", "cookie", "credential", "session"]
        .iter()
        .any(|p| l.contains(p))
}

// ───────────────────────────── public views ─────────────────────────────

fn public_builtin(raw: &Value, state: &Map<String, Value>, lang: &str) -> Value {
    let kind = raw.get("kind").and_then(Value::as_str).unwrap_or("");
    let auth_kind = raw.get("auth_kind").and_then(Value::as_str).unwrap_or("");
    let from_catalog: Vec<Value> = raw
        .get("credential_fields")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let raw_fields = if from_catalog.is_empty() {
        derived_fields(auth_kind, lang)
    } else {
        from_catalog
    };
    let fields: Vec<Value> = raw_fields.iter().map(|f| resolve_field(f, lang)).collect();

    let saved = state
        .get("builtin")
        .and_then(|b| b.get(kind));
    let creds = saved
        .and_then(|s| s.get("credentials"))
        .and_then(Value::as_object);
    let filled: Vec<String> = fields
        .iter()
        .filter_map(|f| f.get("key").and_then(Value::as_str))
        .filter(|key| {
            creds
                .and_then(|c| c.get(*key))
                .and_then(Value::as_str)
                .is_some_and(|v| !v.is_empty())
        })
        .map(str::to_string)
        .collect();
    let mut public_creds = Map::new();
    if let Some(map) = creds {
        for (k, v) in map {
            let Some(s) = v.as_str() else { continue };
            if s.is_empty() {
                continue;
            }
            let secret = fields.iter().any(|f| {
                f.get("key").and_then(Value::as_str) == Some(k.as_str())
                    && (f.get("secret").and_then(Value::as_bool) == Some(true)
                        || f.get("field_type").and_then(Value::as_str) == Some("password"))
            });
            public_creds.insert(
                k.clone(),
                if secret { json!(MASK_SENTINEL) } else { json!(s) },
            );
        }
    }
    let configured = !filled.is_empty();
    let enabled = saved
        .and_then(|s| s.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    json!({
        "kind": kind,
        "name": resolve_text(raw.get("name"), lang),
        "description": resolve_text(raw.get("description"), lang),
        "category": raw.get("category").cloned().unwrap_or(Value::Null),
        "auth_kind": auth_kind,
        "mcp_mode": raw.get("mcp_mode").cloned().unwrap_or(Value::Null),
        "phase": raw.get("phase").cloned().unwrap_or(Value::Null),
        "icon": raw.get("icon").cloned().unwrap_or(Value::Null),
        "color": raw.get("color").cloned().unwrap_or(Value::Null),
        "doc_url": raw.get("doc_url").cloned().unwrap_or(Value::Null),
        "quick_auth_url": raw.get("quick_auth_url").cloned().unwrap_or(Value::Null),
        "guide_url": raw.get("guide_url").cloned().unwrap_or(Value::Null),
        "manual_url": raw.get("manual_url").cloned().unwrap_or(Value::Null),
        "login_url": raw.get("login_url").cloned().unwrap_or(Value::Null),
        "auth_hint": resolve_text(raw.get("auth_hint"), lang),
        "allowed_tools": raw.get("allowed_tools").cloned().unwrap_or(Value::Null),
        "mcp_url": raw.get("mcp_url").cloned().unwrap_or(Value::Null),
        "credential_fields": fields,
        "enabled": enabled,
        "configured": configured,
        "filled_fields": filled,
        "credentials": Value::Object(public_creds),
        "is_custom": false,
        "source": raw.get("source").and_then(Value::as_str).unwrap_or("official"),
        "market_source": raw.get("market_source").cloned().unwrap_or(Value::Null),
    })
}

fn public_custom(c: &Value) -> Value {
    let mut out = c.clone();
    if let Some(obj) = out.as_object_mut() {
        obj.insert("headers".into(), mask_map(obj.get("headers")));
        obj.insert("env".into(), mask_map(obj.get("env")));
        obj.insert("is_custom".into(), json!(true));
    }
    out
}

fn is_official_kind(kind: &str) -> bool {
    catalog()
        .iter()
        .any(|c| c.get("kind").and_then(Value::as_str) == Some(kind))
}

/// Official catalog followed by remote connectors installed from a market source.
fn all_entries(state: &Map<String, Value>) -> Vec<Value> {
    let mut entries: Vec<Value> = catalog().to_vec();
    if let Some(map) = state.get("installed").and_then(Value::as_object) {
        let mut extra: Vec<&Value> = map
            .values()
            .filter(|v| {
                v.is_object()
                    && v.get("kind")
                        .and_then(Value::as_str)
                        .is_some_and(|k| !is_official_kind(k))
            })
            .collect();
        extra.sort_by_key(|v| v.get("installed_at").and_then(Value::as_u64).unwrap_or(0));
        entries.extend(extra.into_iter().cloned());
    }
    entries
}

pub fn list(lang: &str) -> Value {
    let state = load_state();
    let raw_entries = all_entries(&state);
    let entries: Vec<Value> = raw_entries
        .iter()
        .map(|raw| public_builtin(raw, &state, lang))
        .collect();
    let custom: Vec<Value> = state
        .get("custom")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(public_custom).collect())
        .unwrap_or_default();
    let builtin_count = entries.len();
    let custom_count = custom.len();
    let market_count = state
        .get("installed")
        .and_then(Value::as_object)
        .map(|m| {
            m.values()
                .filter(|v| {
                    v.get("kind")
                        .and_then(Value::as_str)
                        .is_some_and(|k| !is_official_kind(k))
                })
                .count()
        })
        .unwrap_or(0);
    json!({
        "ok": true,
        "catalog": entries,
        "custom": custom,
        "categories": categories(lang),
        "count": builtin_count + custom_count,
        "builtin_count": builtin_count,
        "custom_count": custom_count,
        "market_installed_count": market_count,
        "official_count": catalog().len(),
    })
}

// ───────────────────────────── builtin updates ─────────────────────────────

pub fn update_builtin(kind: &str, body: &Value, lang: &str) -> ConnResult<Value> {
    let mut state = load_state();
    let raw = all_entries(&state)
        .into_iter()
        .find(|c| c.get("kind").and_then(Value::as_str) == Some(kind))
        .ok_or_else(|| ConnError::new("CONNECTOR_NOT_FOUND", 404, "连接器不存在"))?;
    let builtin = state
        .entry("builtin")
        .or_insert_with(|| json!({}));
    if !builtin.is_object() {
        *builtin = json!({});
    }
    let map = builtin.as_object_mut().unwrap();
    let entry = map
        .entry(kind.to_string())
        .or_insert_with(|| json!({"enabled": false, "credentials": {}}));
    if !entry.is_object() {
        *entry = json!({"enabled": false, "credentials": {}});
    }
    let obj = entry.as_object_mut().unwrap();
    if let Some(enabled) = body.get("enabled").and_then(Value::as_bool) {
        obj.insert("enabled".into(), json!(enabled));
    }
    let allowed = field_keys(&raw, lang);
    let creds = obj
        .entry("credentials")
        .or_insert_with(|| json!({}));
    if !creds.is_object() {
        *creds = json!({});
    }
    let cm = creds.as_object_mut().unwrap();
    if let Some(clear) = body.get("clear_fields").and_then(Value::as_array) {
        for key in clear.iter().filter_map(Value::as_str) {
            cm.remove(key);
        }
    }
    if let Some(incoming) = body.get("credentials").and_then(Value::as_object) {
        for (key, value) in incoming {
            if !allowed.is_empty() && !allowed.iter().any(|k| k == key) {
                continue;
            }
            match value {
                Value::Null => {
                    cm.remove(key);
                }
                Value::String(s) => {
                    let t = s.trim();
                    if t.is_empty() || t == MASK_SENTINEL {
                        continue;
                    }
                    if t.chars().count() > 4096 {
                        return Err(ConnError::bad("CONNECTOR_CREDENTIAL_TOO_LONG", "凭据内容过长"));
                    }
                    cm.insert(key.clone(), json!(t));
                }
                _ => {}
            }
        }
    }
    if cm.is_empty() {
        // keep an empty object for a stable shape
    }
    save_state(&state)?;
    Ok(json!({
        "ok": true,
        "connector": public_builtin(&raw, &state, lang),
    }))
}

// ───────────────────────────── connector market ─────────────────────────────

fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn localized_value(v: Option<&Value>, max: usize) -> Option<Value> {
    match v {
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(json!(truncate_chars(t, max)))
            }
        }
        Some(Value::Object(map)) => {
            let mut out = Map::new();
            for key in ["zh", "en"] {
                if let Some(s) = map.get(key).and_then(Value::as_str) {
                    let t = s.trim();
                    if !t.is_empty() {
                        out.insert(key.into(), json!(truncate_chars(t, max)));
                    }
                }
            }
            if out.is_empty() {
                None
            } else {
                Some(Value::Object(out))
            }
        }
        _ => None,
    }
}

fn valid_market_kind(kind: &str) -> bool {
    if kind.is_empty() || kind.len() > 64 || RESERVED_KINDS.contains(&kind) {
        return false;
    }
    let mut chars = kind.chars();
    let Some(first) = chars.next() else { return false };
    first.is_ascii_alphanumeric()
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn http_url_or_empty(v: Option<&Value>) -> String {
    match v.and_then(Value::as_str).map(str::trim) {
        Some(s) if valid_http_url(s) => truncate_chars(s, 500),
        _ => String::new(),
    }
}

fn valid_field_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 40
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn clean_market_field(f: &Value) -> Option<Value> {
    let key = f.get("key").and_then(Value::as_str).map(str::trim)?;
    if !valid_field_key(key) {
        return None;
    }
    let field_type = match f.get("field_type").and_then(Value::as_str).unwrap_or("text") {
        t @ ("text" | "password" | "url" | "tags") => t,
        _ => "text",
    };
    let label = localized_value(f.get("label"), 80).unwrap_or_else(|| json!(key));
    let placeholder = localized_value(f.get("placeholder"), 200).unwrap_or_else(|| json!(""));
    let help = localized_value(f.get("help"), 500).unwrap_or_else(|| json!(""));
    let mut out = Map::new();
    out.insert("key".into(), json!(key));
    out.insert("label".into(), label);
    out.insert("field_type".into(), json!(field_type));
    out.insert(
        "required".into(),
        json!(f.get("required").and_then(Value::as_bool).unwrap_or(true)),
    );
    out.insert(
        "secret".into(),
        json!(f
            .get("secret")
            .and_then(Value::as_bool)
            .unwrap_or(field_type == "password")),
    );
    out.insert("placeholder".into(), placeholder);
    out.insert("help".into(), help);
    Some(Value::Object(out))
}

fn normalize_market_entry(raw: &Value, source: &str) -> Option<Value> {
    if !raw.is_object() {
        return None;
    }
    let kind = raw.get("kind").and_then(Value::as_str).map(str::trim)?;
    if !valid_market_kind(kind) {
        return None;
    }
    let name = localized_value(raw.get("name"), 120)?;
    let description = localized_value(raw.get("description"), 2000).unwrap_or_else(|| json!(""));
    let auth_kind = match raw.get("auth_kind").and_then(Value::as_str).unwrap_or("") {
        k @ ("personal_token" | "oauth2" | "auth_code" | "api_key" | "imap_app_password"
        | "session_cookie" | "api_credentials" | "custom_fields") => k,
        _ => "custom_fields",
    };
    let category = match raw.get("category").and_then(Value::as_str).unwrap_or("") {
        c @ ("office" | "knowledge" | "productivity" | "media" | "travel" | "professional"
        | "self_hosted") => c,
        _ => "professional",
    };
    let phase = match raw.get("phase").and_then(Value::as_str).unwrap_or("") {
        p @ ("available" | "coming_soon") => p,
        _ => "available",
    };
    let mcp_mode = match raw.get("mcp_mode").and_then(Value::as_str).unwrap_or("") {
        m @ ("remote" | "gateway" | "internal" | "stdio") => m,
        _ => "remote",
    };
    let remote_transport = match raw.get("remote_transport").and_then(Value::as_str).unwrap_or("") {
        t @ ("raw_http" | "streamable_http" | "sse") => t,
        _ => "raw_http",
    };
    let icon = raw
        .get("icon")
        .and_then(Value::as_str)
        .map(|s| truncate_chars(s.trim(), 16))
        .unwrap_or_default();
    let color = raw
        .get("color")
        .and_then(Value::as_str)
        .map(|s| truncate_chars(s.trim(), 32))
        .unwrap_or_default();
    let auth_hint = localized_value(raw.get("auth_hint"), 2000).unwrap_or_else(|| json!(""));
    let fields: Vec<Value> = raw
        .get("credential_fields")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(clean_market_field)
                .take(20)
                .collect()
        })
        .unwrap_or_default();
    let allowed_tools: Vec<Value> = raw
        .get("allowed_tools")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 100)
                .take(100)
                .map(|s| json!(s))
                .collect()
        })
        .unwrap_or_default();
    let mut out = Map::new();
    out.insert("kind".into(), json!(kind));
    out.insert("name".into(), name);
    out.insert("description".into(), description);
    out.insert("auth_kind".into(), json!(auth_kind));
    out.insert("category".into(), json!(category));
    out.insert("phase".into(), json!(phase));
    out.insert("mcp_mode".into(), json!(mcp_mode));
    out.insert("remote_transport".into(), json!(remote_transport));
    out.insert("icon".into(), json!(icon));
    out.insert("color".into(), json!(color));
    out.insert("doc_url".into(), json!(http_url_or_empty(raw.get("doc_url"))));
    out.insert("quick_auth_url".into(), json!(http_url_or_empty(raw.get("quick_auth_url"))));
    out.insert("login_url".into(), json!(http_url_or_empty(raw.get("login_url"))));
    out.insert("guide_url".into(), json!(http_url_or_empty(raw.get("guide_url"))));
    out.insert("manual_url".into(), json!(http_url_or_empty(raw.get("manual_url"))));
    out.insert("auth_hint".into(), auth_hint);
    out.insert("allowed_tools".into(), Value::Array(allowed_tools));
    out.insert("mcp_url".into(), json!(http_url_or_empty(raw.get("mcp_url"))));
    out.insert("oauth_issuer".into(), json!(http_url_or_empty(raw.get("oauth_issuer"))));
    out.insert("credential_fields".into(), Value::Array(fields));
    out.insert("source".into(), json!("remote"));
    out.insert("market_source".into(), json!(source));
    Some(Value::Object(out))
}

/// Resolve the catalog URL for a connector-market source: an origin gets the
/// `/api/market/connectors` path appended; a full URL path is used verbatim.
fn resolve_market_url(source: &str) -> String {
    let base = source.trim().trim_end_matches('/');
    let rest = base.split_once("://").map(|(_, r)| r).unwrap_or(base);
    if rest.contains('/') {
        base.to_string()
    } else {
        format!("{base}/api/market/connectors")
    }
}

fn fetch_market_doc(source: &str) -> Result<Value, String> {
    let url = resolve_market_url(source);
    let resp = match ureq::get(&url)
        .set("Accept", "application/json")
        .set("User-Agent", MARKET_UA)
        .timeout(MARKET_TIMEOUT)
        .call()
    {
        Ok(r) => r,
        Err(ureq::Error::Status(code, _)) => {
            return Err(format!("{url}: HTTP {code}"));
        }
        Err(ureq::Error::Transport(t)) => {
            return Err(format!("{url}: 网络错误：{t}"));
        }
    };
    let mut buf = Vec::new();
    resp.into_reader()
        .take(MARKET_MAX_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("{url}: 读取响应失败：{e}"))?;
    if buf.len() > MARKET_MAX_BYTES {
        return Err(format!("{url}: 响应超过 {} MB 上限", MARKET_MAX_BYTES / (1024 * 1024)));
    }
    let doc: Value = serde_json::from_slice(&buf).map_err(|e| format!("{url}: 返回的不是有效 JSON：{e}"))?;
    if doc.get("success").and_then(Value::as_bool) == Some(false) {
        let msg = doc
            .get("msg")
            .or_else(|| doc.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("success=false");
        return Err(format!("{url}: 源返回失败：{msg}"));
    }
    Ok(doc)
}

fn extract_market_entries(doc: &Value) -> Option<Vec<Value>> {
    if let Some(arr) = doc.as_array() {
        return Some(arr.clone());
    }
    for ptr in ["/data/items", "/connectors", "/items", "/data/connectors", "/data"] {
        if let Some(arr) = doc.pointer(ptr).and_then(Value::as_array) {
            return Some(arr.clone());
        }
    }
    None
}

/// The official catalog is a compile-time constant; keep its kind set cached
/// instead of rebuilding the HashSet on every market listing.
fn official_kinds() -> &'static std::collections::HashSet<String> {
    static KINDS: OnceLock<std::collections::HashSet<String>> = OnceLock::new();
    KINDS.get_or_init(|| {
        catalog()
            .iter()
            .filter_map(|c| c.get("kind").and_then(Value::as_str).map(str::to_string))
            .collect()
    })
}

fn market_item(mut public: Value, source: &str, installed: bool) -> Value {
    if let Some(obj) = public.as_object_mut() {
        obj.insert("source".into(), json!(source));
        obj.insert("installed".into(), json!(installed));
        obj.insert(
            "official".into(),
            json!(source == "official"),
        );
        if source == "remote" && obj.get("market_source").map_or(true, Value::is_null) {
            obj.insert("market_source".into(), json!(""));
        }
    }
    public
}

/// List the connector market: the official bundled catalog plus entries from a
/// configured third-party source (origin + `/api/market/connectors`, or a full
/// catalog JSON URL). Unreachable sources degrade to the official catalog with
/// a warning.
pub fn market_list(lang: &str) -> Value {
    let source = crate::personal_market::connector_source();
    let state = load_state();
    let official_set = official_kinds();
    let official_total = official_set.len();
    let official_raw = catalog();

    let mut items: Vec<Value> = Vec::with_capacity(official_total + 8);
    for raw in official_raw {
        let public = public_builtin(raw, &state, lang);
        items.push(market_item(public, "official", true));
    }

    let mut seen: std::collections::HashSet<String> = official_set.clone();
    let mut official_plus_remote = false;
    let mut warning = String::new();
    let mut remote_count = 0usize;
    let empty_state = Map::new();

    if !source.is_empty() {
        match fetch_market_doc(&source).and_then(|doc| {
            extract_market_entries(&doc).ok_or_else(|| {
                "返回格式不是连接器目录（需要 connectors / items / data.items 数组）".to_string()
            })
        }) {
            Ok(arr) => {
                official_plus_remote = true;
                let installed_map = state.get("installed").and_then(Value::as_object);
                let mut added = 0usize;
                for raw in &arr {
                    if added >= MAX_MARKET_ITEMS {
                        break;
                    }
                    let Some(norm) = normalize_market_entry(raw, &source) else { continue };
                    let kind = norm.get("kind").and_then(Value::as_str).unwrap_or("").to_string();
                    if !seen.insert(kind.clone()) {
                        continue;
                    }
                    let stored = installed_map.and_then(|m| m.get(&kind)).cloned();
                    let (def, installed, st) = match stored {
                        Some(def) => (def, true, &state),
                        None => (norm, false, &empty_state),
                    };
                    let public = public_builtin(&def, st, lang);
                    items.push(market_item(public, "remote", installed));
                    added += 1;
                    remote_count += 1;
                }
            }
            Err(e) => {
                warning = format!("第三方连接器市场源暂时不可用，已仅显示官方目录：{e}");
            }
        }
    }

    // Installed remote connectors stay visible in the market even when the
    // active source no longer lists them or has been switched back to official.
    if let Some(map) = state.get("installed").and_then(Value::as_object) {
        let mut installed_defs: Vec<&Value> = map
            .values()
            .filter(|v| {
                v.get("kind")
                    .and_then(Value::as_str)
                    .is_some_and(|k| !seen.contains(k))
            })
            .collect();
        installed_defs.sort_by_key(|v| v.get("installed_at").and_then(Value::as_u64).unwrap_or(0));
        for def in installed_defs {
            let kind = def.get("kind").and_then(Value::as_str).unwrap_or("").to_string();
            if !seen.insert(kind) {
                continue;
            }
            let public = public_builtin(def, &state, lang);
            items.push(market_item(public, "remote", true));
            remote_count += 1;
        }
    }

    let total = items.len();
    json!({
        "ok": true,
        "items": items,
        "total": total,
        "source": if source.is_empty() { "official" } else if official_plus_remote { "official+remote" } else { "official" },
        "origin": source,
        "official_count": official_total,
        "remote_count": remote_count,
        "installed_count": state.get("installed").and_then(Value::as_object).map(|m| m.len()).unwrap_or(0),
        "warning": warning,
    })
}

/// Install (or update) a connector from the configured third-party market
/// source into the local connector catalog.
pub fn install_market(kind: &str, lang: &str) -> ConnResult<Value> {
    let kind = kind.trim();
    if !valid_market_kind(kind) {
        return Err(ConnError::bad("CONNECTOR_KIND_INVALID", "连接器标识不合法"));
    }
    let mut state = load_state();
    if let Some(raw) = catalog()
        .iter()
        .find(|c| c.get("kind").and_then(Value::as_str) == Some(kind))
    {
        return Ok(json!({
            "ok": true,
            "connector": public_builtin(raw, &state, lang),
            "installed": true,
            "updated": false,
            "source": "official",
            "already_official": true,
        }));
    }
    let source = crate::personal_market::connector_source();
    if source.is_empty() {
        return Err(ConnError::bad(
            "CONNECTOR_MARKET_SOURCE_REQUIRED",
            "当前使用官方内置目录；如需安装第三方连接器，请先在「市场源」填写连接器市场源",
        ));
    }
    let doc = fetch_market_doc(&source)
        .map_err(|e| ConnError::new("CONNECTOR_MARKET_FETCH_FAILED", 502, format!("读取连接器市场失败：{e}")))?;
    let arr = extract_market_entries(&doc).ok_or_else(|| {
        ConnError::new(
            "CONNECTOR_MARKET_INVALID",
            502,
            "连接器市场返回格式无效（需要 connectors / items / data.items 数组）",
        )
    })?;
    let norm = arr
        .iter()
        .find_map(|raw| {
            let n = normalize_market_entry(raw, &source)?;
            (n.get("kind").and_then(Value::as_str) == Some(kind)).then_some(n)
        })
        .ok_or_else(|| ConnError::new("CONNECTOR_MARKET_NOT_FOUND", 404, "市场源中没有该连接器"))?;
    let installed = state
        .get("installed")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let existed = installed.contains_key(kind);
    if !existed && installed.len() >= MAX_MARKET_INSTALLED {
        return Err(ConnError::bad(
            "CONNECTOR_LIMIT",
            format!("最多安装 {MAX_MARKET_INSTALLED} 个市场连接器"),
        ));
    }
    let mut def = norm;
    let now = now_ms();
    if let Some(obj) = def.as_object_mut() {
        obj.insert("source".into(), json!("remote"));
        obj.insert("market_source".into(), json!(source));
        let installed_at = if existed {
            installed
                .get(kind)
                .and_then(|v| v.get("installed_at"))
                .cloned()
                .unwrap_or_else(|| json!(now))
        } else {
            json!(now)
        };
        obj.insert("installed_at".into(), installed_at);
    }
    let installed_entry = state
        .entry("installed")
        .or_insert_with(|| json!({}));
    if !installed_entry.is_object() {
        *installed_entry = json!({});
    }
    installed_entry
        .as_object_mut()
        .unwrap()
        .insert(kind.to_string(), def.clone());
    save_state(&state)?;
    Ok(json!({
        "ok": true,
        "connector": public_builtin(&def, &state, lang),
        "installed": true,
        "updated": existed,
        "source": "remote",
        "market_source": source,
    }))
}

/// Remove a connector that was installed from a third-party market source.
/// Official catalog entries cannot be uninstalled.
pub fn uninstall_market(kind: &str) -> ConnResult<Value> {
    let kind = kind.trim();
    if is_official_kind(kind) {
        return Err(ConnError::bad(
            "CONNECTOR_OFFICIAL_CANNOT_UNINSTALL",
            "官方目录中的连接器不可卸载",
        ));
    }
    let mut state = load_state();
    let removed = state
        .get_mut("installed")
        .and_then(Value::as_object_mut)
        .and_then(|m| m.remove(kind))
        .is_some();
    if !removed {
        return Err(ConnError::new("CONNECTOR_NOT_FOUND", 404, "未找到已安装的市场连接器"));
    }
    if let Some(builtin) = state.get_mut("builtin").and_then(Value::as_object_mut) {
        builtin.remove(kind);
    }
    save_state(&state)?;
    Ok(json!({"ok": true, "kind": kind}))
}

// ───────────────────────────── custom MCP ─────────────────────────────

// Single SSRF guard for every URL surface (skill import, probe and custom
// MCP test/RPC). The strict public-host rules and the plaintext-HTTP
// allowlist now live in one place: `personal_integrations::is_safe_external_url`.
fn valid_http_url(raw: &str) -> bool {
    crate::personal_integrations::is_safe_external_url(raw)
}

/// HTTP agent that never follows redirects: a public MCP endpoint must not be
/// able to redirect the probe into an internal address.
fn no_redirect_agent() -> ureq::Agent {
    ureq::AgentBuilder::new().redirects(0).build()
}

fn clean_kv(
    incoming: Option<&Value>,
    existing: Option<&Value>,
    code: &'static str,
    label: &str,
) -> ConnResult<Value> {
    let existing_obj = existing.and_then(Value::as_object);
    let mut out = Map::new();
    match incoming {
        None => {
            if let Some(prev) = existing_obj {
                for (k, v) in prev {
                    if let Some(s) = v.as_str() {
                        if !s.is_empty() && s != MASK_SENTINEL {
                            out.insert(k.clone(), json!(s));
                        }
                    }
                }
            }
        }
        Some(Value::Object(map)) => {
            for (k, v) in map {
                let key = k.trim();
                if key.is_empty() {
                    continue;
                }
                let Some(s) = v.as_str() else {
                    return Err(ConnError::bad(code, format!("{label}的值必须是字符串")));
                };
                let t = s.trim();
                if t.is_empty() || t == MASK_SENTINEL {
                    if let Some(prev) = existing_obj
                        .and_then(|o| o.get(key))
                        .and_then(Value::as_str)
                    {
                        if !prev.is_empty() && prev != MASK_SENTINEL {
                            out.insert(key.to_string(), json!(prev));
                        }
                    }
                    continue;
                }
                out.insert(key.to_string(), json!(t));
            }
        }
        Some(_) => return Err(ConnError::bad(code, format!("{label}必须是对象"))),
    }
    Ok(Value::Object(out))
}

fn clean_custom(body: &Value, existing: Option<&Value>) -> ConnResult<Value> {
    let name_raw = body
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if name_raw.is_empty() {
        return Err(ConnError::bad("CONNECTOR_NAME_REQUIRED", "请填写连接器名称"));
    }
    let name: String = name_raw.chars().take(MAX_NAME_CHARS).collect();
    let transport = body
        .get("transport")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            existing
                .and_then(|e| e.get("transport"))
                .and_then(Value::as_str)
                .unwrap_or("http")
                .to_string()
        });
    if transport != "http" && transport != "stdio" {
        return Err(ConnError::bad(
            "CONNECTOR_TRANSPORT_INVALID",
            "transport 只支持 http 或 stdio",
        ));
    }
    let url = body
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let command = body
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if transport == "http" && !valid_http_url(&url) {
        return Err(ConnError::bad(
            "CONNECTOR_URL_INVALID",
            "HTTP 模式需要填写合法的 http(s) MCP 地址",
        ));
    }
    if transport == "stdio" && command.is_empty() {
        return Err(ConnError::bad(
            "CONNECTOR_COMMAND_REQUIRED",
            "stdio 模式需要填写启动命令",
        ));
    }
    let args: Vec<Value> = match body.get("args") {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| json!(s))
            .collect(),
        Some(Value::String(s)) => s
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| json!(line))
            .collect(),
        _ => existing
            .and_then(|e| e.get("args"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    };
    let env = clean_kv(
        body.get("env"),
        existing.and_then(|e| e.get("env")),
        "CONNECTOR_ENV_INVALID",
        "环境变量",
    )?;
    let headers = clean_kv(
        body.get("headers"),
        existing.and_then(|e| e.get("headers")),
        "CONNECTOR_HEADERS_INVALID",
        "请求头",
    )?;
    let enabled = body
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| {
            existing
                .and_then(|e| e.get("enabled"))
                .and_then(Value::as_bool)
                .unwrap_or(true)
        });
    let note: String = body
        .get("note")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .chars()
        .take(MAX_NOTE_CHARS)
        .collect();
    Ok(json!({
        "name": name,
        "transport": transport,
        "url": if transport == "http" { url } else { String::new() },
        "command": if transport == "stdio" { command } else { String::new() },
        "args": args,
        "env": env,
        "headers": headers,
        "enabled": enabled,
        "note": note,
    }))
}

fn new_custom_id() -> String {
    format!("m{}", crate::ulid::new_short_id(10).to_lowercase())
}

pub fn create_custom(body: &Value) -> ConnResult<Value> {
    let mut state = load_state();
    let existing_len = state
        .get("custom")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    if existing_len >= MAX_CUSTOM {
        return Err(ConnError::bad(
            "CONNECTOR_LIMIT",
            format!("最多添加 {MAX_CUSTOM} 个自定义 MCP 连接器"),
        ));
    }
    let cleaned = clean_custom(body, None)?;
    let now = now_ms();
    let mut conn = cleaned;
    if let Some(obj) = conn.as_object_mut() {
        obj.insert("id".into(), json!(new_custom_id()));
        obj.insert("created_at".into(), json!(now));
        obj.insert("updated_at".into(), json!(now));
    }
    let custom = state
        .entry("custom")
        .or_insert_with(|| json!([]));
    if !custom.is_array() {
        *custom = json!([]);
    }
    custom.as_array_mut().unwrap().push(conn.clone());
    save_state(&state)?;
    Ok(json!({"ok": true, "connector": public_custom(&conn)}))
}

pub fn update_custom(id: &str, body: &Value) -> ConnResult<Value> {
    let mut state = load_state();
    let custom = state
        .entry("custom")
        .or_insert_with(|| json!([]));
    if !custom.is_array() {
        *custom = json!([]);
    }
    let arr = custom.as_array_mut().unwrap();
    let idx = arr
        .iter()
        .position(|c| c.get("id").and_then(Value::as_str) == Some(id))
        .ok_or_else(|| ConnError::new("CONNECTOR_NOT_FOUND", 404, "自定义连接器不存在"))?;
    let existing = arr[idx].clone();
    let mut cleaned = clean_custom(body, Some(&existing))?;
    if let Some(obj) = cleaned.as_object_mut() {
        obj.insert("id".into(), json!(id));
        obj.insert(
            "created_at".into(),
            existing.get("created_at").cloned().unwrap_or_else(|| json!(now_ms())),
        );
        obj.insert("updated_at".into(), json!(now_ms()));
    }
    arr[idx] = cleaned.clone();
    save_state(&state)?;
    Ok(json!({"ok": true, "connector": public_custom(&cleaned)}))
}

pub fn delete_custom(id: &str) -> ConnResult<Value> {
    let mut state = load_state();
    let custom = state
        .entry("custom")
        .or_insert_with(|| json!([]));
    if !custom.is_array() {
        *custom = json!([]);
    }
    let arr = custom.as_array_mut().unwrap();
    let before = arr.len();
    arr.retain(|c| c.get("id").and_then(Value::as_str) != Some(id));
    if arr.len() == before {
        return Err(ConnError::new("CONNECTOR_NOT_FOUND", 404, "自定义连接器不存在"));
    }
    save_state(&state)?;
    Ok(json!({"ok": true}))
}

// ───────────────────────────── test / export ─────────────────────────────

fn find_custom(state: &Map<String, Value>, id: &str) -> ConnResult<Value> {
    state
        .get("custom")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|c| c.get("id").and_then(Value::as_str) == Some(id))
        })
        .cloned()
        .ok_or_else(|| ConnError::new("CONNECTOR_NOT_FOUND", 404, "自定义连接器不存在"))
}

/// Probe a custom HTTP MCP server with a JSON-RPC `initialize` request.
pub fn test_custom(id: &str) -> ConnResult<Value> {
    let state = load_state();
    let conn = find_custom(&state, id)?;
    let transport = conn.get("transport").and_then(Value::as_str).unwrap_or("http");
    if transport != "http" {
        return Err(ConnError::bad(
            "CONNECTOR_TEST_UNSUPPORTED",
            "stdio 连接器需要本机进程支持，暂不支持在线测试；可导出配置到支持 MCP 的客户端使用",
        ));
    }
    let url = conn.get("url").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if url.is_empty() {
        return Err(ConnError::bad("CONNECTOR_URL_INVALID", "缺少 MCP 地址"));
    }
    if !valid_http_url(&url) {
        return Err(ConnError::bad(
            "CONNECTOR_URL_INVALID",
            "MCP 地址不安全：仅允许公网 HTTPS 地址或白名单中的 HTTP 地址",
        ));
    }
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": {"name": "Octop Personal", "version": "1.20.0"},
        }
    });
    let agent = no_redirect_agent();
    let mut req = agent
        .post(&url)
        .set("Content-Type", "application/json")
        .set("Accept", "application/json, text/event-stream")
        .set("User-Agent", "Octop-Personal/1.7")
        .timeout(TEST_TIMEOUT);
    if let Some(headers) = conn.get("headers").and_then(Value::as_object) {
        for (k, v) in headers {
            if let Some(s) = v.as_str() {
                if !s.is_empty() && s != MASK_SENTINEL {
                    req = req.set(k, s);
                }
            }
        }
    }
    let outcome = req.send_string(&payload.to_string());
    let (status, text) = match outcome {
        Ok(resp) => {
            let status = resp.status();
            let mut buf = Vec::new();
            resp.into_reader()
                .take(TEST_MAX_BYTES as u64)
                .read_to_end(&mut buf)
                .map_err(|e| ConnError::new("CONNECTOR_TEST_FAILED", 502, format!("读取响应失败：{e}")))?;
            (status, String::from_utf8_lossy(&buf).to_string())
        }
        Err(ureq::Error::Status(code, resp)) => {
            let mut buf = Vec::new();
            let _ = resp.into_reader().take(TEST_MAX_BYTES as u64).read_to_end(&mut buf);
            (code, String::from_utf8_lossy(&buf).to_string())
        }
        Err(ureq::Error::Transport(t)) => {
            return Err(ConnError::new(
                "CONNECTOR_TEST_FAILED",
                502,
                format!("连接失败：{t}"),
            ))
        }
    };
    let looks_mcp = text.contains("\"result\"") || text.contains("protocolVersion") || text.contains("serverInfo");
    if status >= 200 && status < 300 && looks_mcp {
        let mut out = json!({
            "ok": true,
            "status": status,
            "message": "MCP 握手成功",
        });
        if let Some(obj) = out.as_object_mut() {
            let snippet: String = text.chars().take(600).collect();
            obj.insert("response".into(), json!(snippet));
        }
        return Ok(out);
    }
    let snippet: String = text.chars().take(300).collect();
    Err(ConnError::new(
        "CONNECTOR_TEST_FAILED",
        502,
        format!("服务返回 HTTP {status}，不是有效的 MCP initialize 响应：{snippet}"),
    ))
}

/// Extract a JSON-RPC response from either a plain JSON body or an SSE
/// `data: {...}` frame (Streamable HTTP MCP servers may return either).
fn parse_mcp_doc(text: &str) -> Option<Value> {
    if let Ok(v) = serde_json::from_str::<Value>(text.trim()) {
        return Some(v);
    }
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("data:") {
            if let Ok(v) = serde_json::from_str::<Value>(rest.trim()) {
                return Some(v);
            }
        }
    }
    None
}

/// Call `tools/list` or `tools/call` on a custom HTTP MCP server.
/// Credentials/headers are reused from the saved connector config (masked
/// values are never sent), so no secret ever reaches the browser again.
pub fn mcp_rpc(id: &str, body: &Value) -> ConnResult<Value> {
    let state = load_state();
    let conn = find_custom(&state, id)?;
    if conn.get("transport").and_then(Value::as_str).unwrap_or("http") != "http" {
        return Err(ConnError::bad(
            "CONNECTOR_RPC_UNSUPPORTED",
            "仅 HTTP MCP 支持在线工具调用；stdio 连接器请导出配置后使用",
        ));
    }
    let url = conn.get("url").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if url.is_empty() {
        return Err(ConnError::bad("CONNECTOR_URL_INVALID", "缺少 MCP 地址"));
    }
    if !valid_http_url(&url) {
        return Err(ConnError::bad(
            "CONNECTOR_URL_INVALID",
            "MCP 地址不安全：仅允许公网 HTTPS 地址或白名单中的 HTTP 地址",
        ));
    }
    let method = body.get("method").and_then(Value::as_str).unwrap_or("tools/list");
    if method != "tools/list" && method != "tools/call" {
        return Err(ConnError::bad(
            "CONNECTOR_RPC_METHOD_INVALID",
            "仅支持 tools/list 与 tools/call",
        ));
    }
    let params = body.get("params").cloned().unwrap_or_else(|| json!({}));
    if method == "tools/call" && params.get("name").and_then(Value::as_str).unwrap_or("").is_empty() {
        return Err(ConnError::bad(
            "CONNECTOR_RPC_PARAMS_INVALID",
            "tools/call 需要 params.name",
        ));
    }
    let payload = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let agent = no_redirect_agent();
    let mut req = agent
        .post(&url)
        .set("Content-Type", "application/json")
        .set("Accept", "application/json, text/event-stream")
        .set("User-Agent", "Octop-Personal/1.8")
        .timeout(TEST_TIMEOUT);
    if let Some(headers) = conn.get("headers").and_then(Value::as_object) {
        for (k, v) in headers {
            if let Some(s) = v.as_str() {
                if !s.is_empty() && s != MASK_SENTINEL {
                    req = req.set(k, s);
                }
            }
        }
    }
    let (status, text) = match req.send_string(&payload.to_string()) {
        Ok(resp) => {
            let status = resp.status();
            let mut buf = Vec::new();
            resp.into_reader()
                .take(TEST_MAX_BYTES as u64)
                .read_to_end(&mut buf)
                .map_err(|e| ConnError::new("CONNECTOR_RPC_FAILED", 502, format!("读取响应失败：{e}")))?;
            (status, String::from_utf8_lossy(&buf).to_string())
        }
        Err(ureq::Error::Status(code, resp)) => {
            let mut buf = Vec::new();
            let _ = resp.into_reader().take(TEST_MAX_BYTES as u64).read_to_end(&mut buf);
            (code, String::from_utf8_lossy(&buf).to_string())
        }
        Err(ureq::Error::Transport(t)) => {
            return Err(ConnError::new("CONNECTOR_RPC_FAILED", 502, format!("连接失败：{t}")))
        }
    };
    if !(200..300).contains(&status) {
        let snippet: String = text.chars().take(300).collect();
        return Err(ConnError::new(
            "CONNECTOR_RPC_FAILED",
            502,
            format!("服务返回 HTTP {status}：{snippet}"),
        ));
    }
    let Some(doc) = parse_mcp_doc(&text) else {
        let snippet: String = text.chars().take(300).collect();
        return Err(ConnError::new("CONNECTOR_RPC_FAILED", 502, format!("不是有效的 JSON-RPC 响应：{snippet}")));
    };
    if let Some(err) = doc.get("error") {
        return Err(ConnError::new(
            "CONNECTOR_RPC_ERROR",
            502,
            format!("MCP 返回错误：{}", err.get("message").and_then(Value::as_str).unwrap_or("未知错误")),
        ));
    }
    let result = doc.get("result").cloned().unwrap_or_else(|| json!({}));
    Ok(json!({"ok": true, "method": method, "result": result}))
}

/// Third-party connectors installed from a connector marketplace.
pub fn market_installed() -> Vec<Value> {
    let state = load_state();
    state
        .get("installed")
        .and_then(Value::as_object)
        .map(|map| {
            map.values()
                .filter(|v| v.is_object())
                .map(|v| {
                    json!({
                        "kind": v.get("kind").and_then(Value::as_str).unwrap_or(""),
                        "name": v.get("name").and_then(Value::as_str).unwrap_or(""),
                        "version": v.get("version").and_then(Value::as_str).unwrap_or(""),
                        "market_source": v.get("market_source").and_then(Value::as_str).unwrap_or(""),
                        "installed_at": v.get("installed_at").and_then(Value::as_u64).unwrap_or(0),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn unique_server_name(servers: &Map<String, Value>, base: &str) -> String {
    let cleaned: String = base
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' })
        .collect();
    let base = if cleaned.trim_matches('-').is_empty() { "mcp".to_string() } else { cleaned };
    if !servers.contains_key(&base) {
        return base;
    }
    for n in 2..1000 {
        let candidate = format!("{base}-{n}");
        if !servers.contains_key(&candidate) {
            return candidate;
        }
    }
    base
}

/// Export custom MCP servers (enabled only) as an `mcpServers` JSON object.
pub fn export_mcp() -> Value {
    let state = load_state();
    build_export_servers(&state)
}

/// Pure builder behind `export_mcp`. Secret-looking `env` / `headers` values
/// are masked with the same `is_secret_key` / `MASK_SENTINEL` logic used by
/// the rest of the module so an export never leaks plaintext credentials.
fn build_export_servers(state: &Map<String, Value>) -> Value {
    let mut servers = Map::new();
    if let Some(arr) = state.get("custom").and_then(Value::as_array) {
        for c in arr {
            if c.get("enabled").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            let name = c.get("name").and_then(Value::as_str).unwrap_or("mcp");
            let transport = c.get("transport").and_then(Value::as_str).unwrap_or("http");
            let mut entry = Map::new();
            if transport == "stdio" {
                entry.insert(
                    "command".into(),
                    c.get("command").cloned().unwrap_or(json!("")),
                );
                if let Some(args) = c.get("args").and_then(Value::as_array) {
                    if !args.is_empty() {
                        entry.insert("args".into(), Value::Array(args.clone()));
                    }
                }
                if let Some(env) = c.get("env").and_then(Value::as_object) {
                    if !env.is_empty() {
                        entry.insert("env".into(), mask_map(Some(&Value::Object(env.clone()))));
                    }
                }
            } else {
                entry.insert("url".into(), c.get("url").cloned().unwrap_or(json!("")));
                if let Some(headers) = c.get("headers").and_then(Value::as_object) {
                    if !headers.is_empty() {
                        entry.insert("headers".into(), mask_map(Some(&Value::Object(headers.clone()))));
                    }
                }
            }
            let unique = unique_server_name(&servers, name);
            servers.insert(unique, Value::Object(entry));
        }
    }
    let count = servers.len();
    json!({"ok": true, "mcpServers": Value::Object(servers), "count": count})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_has_expected_entries() {
        let all = catalog();
        assert!(all.len() >= 30, "catalog too small: {}", all.len());
        let kinds: Vec<&str> = all
            .iter()
            .filter_map(|c| c.get("kind").and_then(Value::as_str))
            .collect();
        for expected in ["github", "tencent-docs", "notion", "ragflow", "dingtalk-cli"] {
            assert!(kinds.contains(&expected), "missing {expected}");
        }
        for c in all {
            assert!(!resolve_text(c.get("name"), "zh").is_empty());
            assert!(!resolve_text(c.get("description"), "en").is_empty());
        }
    }

    #[test]
    fn derived_fields_depend_on_auth_kind() {
        assert_eq!(
            derived_fields("personal_token", "zh")[0]["key"],
            json!("token")
        );
        assert_eq!(derived_fields("api_key", "zh")[0]["key"], json!("api_key"));
        assert_eq!(derived_fields("imap_app_password", "zh").len(), 2);
        assert!(derived_fields("oauth2", "zh").is_empty());
    }

    #[test]
    fn field_resolution_defaults() {
        let field = resolve_field(
            &json!({"key": "api_key", "label": {"zh": "API Key", "en": "API Key"}, "field_type": "password"}),
            "zh",
        );
        assert_eq!(field["secret"], json!(true));
        assert_eq!(field["required"], json!(true));
        let text = resolve_field(&json!({"key": "vault", "label": "库"}), "zh");
        assert_eq!(text["secret"], json!(false));
        assert_eq!(text["field_type"], json!("text"));
    }

    #[test]
    fn secret_keys_are_masked() {
        assert!(is_secret_key("Authorization"));
        assert!(is_secret_key("X-API-Key"));
        assert!(is_secret_key("client_secret"));
        assert!(!is_secret_key("vault"));
        let masked = mask_map(Some(&json!({"Authorization": "Bearer abc", "X-Trace": "1"})));
        assert_eq!(masked["Authorization"], json!(MASK_SENTINEL));
        assert_eq!(masked["X-Trace"], json!("1"));
    }

    #[test]
    fn clean_custom_validates_and_keeps_masked_values() {
        let ok = clean_custom(
            &json!({"name": "我的 MCP", "transport": "http", "url": "https://mcp.example.com/mcp", "headers": {"Authorization": "Bearer secret"}}),
            None,
        )
        .unwrap();
        assert_eq!(ok["transport"], json!("http"));
        assert_eq!(ok["enabled"], json!(true));
        assert_eq!(ok["headers"]["Authorization"], json!("Bearer secret"));

        let existing = ok.clone();
        let updated = clean_custom(
            &json!({"name": "我的 MCP", "transport": "http", "url": "https://mcp.example.com/v2", "headers": {"Authorization": MASK_SENTINEL}}),
            Some(&existing),
        )
        .unwrap();
        assert_eq!(updated["headers"]["Authorization"], json!("Bearer secret"));
        assert_eq!(updated["url"], json!("https://mcp.example.com/v2"));

        assert_eq!(
            clean_custom(&json!({"name": ""}), None).unwrap_err().code,
            "CONNECTOR_NAME_REQUIRED"
        );
        assert_eq!(
            clean_custom(&json!({"name": "x", "transport": "http", "url": "ftp://a"}), None)
                .unwrap_err()
                .code,
            "CONNECTOR_URL_INVALID"
        );
        assert_eq!(
            clean_custom(&json!({"name": "x", "transport": "stdio"}), None)
                .unwrap_err()
                .code,
            "CONNECTOR_COMMAND_REQUIRED"
        );
    }

    #[test]
    fn clean_custom_accepts_stdio_args_lines() {
        let c = clean_custom(
            &json!({"name": "本地 MCP", "transport": "stdio", "command": "npx", "args": "-y\n@modelcontextprotocol/server-filesystem\n/tmp", "env": {"TOKEN": "t"}}),
            None,
        )
        .unwrap();
        assert_eq!(c["args"], json!(["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]));
        assert_eq!(c["command"], json!("npx"));
        assert_eq!(c["env"]["TOKEN"], json!("t"));
    }

    #[test]
    fn unique_server_names_avoid_collisions() {
        let mut servers = Map::new();
        servers.insert("demo".into(), json!({}));
        assert_eq!(unique_server_name(&servers, "demo"), "demo-2");
        assert_eq!(unique_server_name(&servers, "other"), "other");
        assert_eq!(unique_server_name(&servers, "  "), "mcp");
    }

    #[test]
    fn market_url_and_document_shapes() {
        assert_eq!(
            resolve_market_url("https://market.example.com"),
            "https://market.example.com/api/market/connectors"
        );
        assert_eq!(
            resolve_market_url("https://market.example.com/"),
            "https://market.example.com/api/market/connectors"
        );
        assert_eq!(
            resolve_market_url("https://raw.example.com/team/connectors.json"),
            "https://raw.example.com/team/connectors.json"
        );
        let entries = extract_market_entries(&json!({"success": true, "data": {"items": [{"kind": "a"}]}})).unwrap();
        assert_eq!(entries.len(), 1);
        let entries = extract_market_entries(&json!({"connectors": [{"kind": "b"}]})).unwrap();
        assert_eq!(entries[0]["kind"], json!("b"));
        let entries = extract_market_entries(&json!([{"kind": "c"}])).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(extract_market_entries(&json!({"ok": true})).is_none());
    }

    #[test]
    fn market_entry_normalization_is_defensive() {
        let raw = json!({
            "kind": "team-vault",
            "name": {"zh": "团队知识库", "en": "Team Vault"},
            "description": "内部知识库 MCP",
            "auth_kind": "weird_kind",
            "category": "unknown",
            "mcp_mode": "stdio",
            "doc_url": "javascript:alert(1)",
            "icon": "🔐",
            "credential_fields": [
                {"key": "api_key", "label": {"zh": "密钥"}, "field_type": "password"},
                {"key": "bad key!", "label": "x"}
            ]
        });
        let n = normalize_market_entry(&raw, "https://m.example.com").unwrap();
        assert_eq!(n["name"]["zh"], json!("团队知识库"));
        assert_eq!(n["auth_kind"], json!("custom_fields"));
        assert_eq!(n["category"], json!("professional"));
        assert_eq!(n["mcp_mode"], json!("stdio"));
        assert_eq!(n["doc_url"], json!(""));
        assert_eq!(n["source"], json!("remote"));
        assert_eq!(n["credential_fields"].as_array().unwrap().len(), 1);
        assert_eq!(n["credential_fields"][0]["secret"], json!(true));
        assert!(normalize_market_entry(&json!({"kind": "custom", "name": "x"}), "").is_none());
        assert!(normalize_market_entry(&json!({"kind": "ok", "description": "no name"}), "").is_none());
        assert!(normalize_market_entry(&json!({"kind": "Bad Kind", "name": "x"}), "").is_none());
    }

    #[test]
    fn valid_http_url_rejects_internal_and_accepts_public_https() {
        for bad in [
            "http://127.0.0.1:8080/mcp",
            "http://localhost/mcp",
            "http://169.254.169.254/latest/meta-data",
            "http://10.0.0.5/mcp",
            "http://172.16.0.1/mcp",
            "http://192.168.1.10/mcp",
            "http://[::1]:8080/mcp",
            "http://0x7f000001/mcp",
            "http://010.0.0.1/mcp",
            "http://intranet.local/mcp",
            "http://corp.internal/mcp",
            "http://box.localdomain/mcp",
            "http://gw.home.arpa/mcp",
            "http://singlelabel/mcp",
        ] {
            assert!(!valid_http_url(bad), "should reject {bad}");
        }
        assert!(valid_http_url("https://mcp.example.com/v2"));
        assert!(valid_http_url(" https://mcp.example.com/mcp "));
        // Unified http policy: the three GitHub hosts stay allowed for the
        // skill importer, otherwise plaintext HTTP needs an env allowlist
        // entry (exact or sub-domain match); everything else is rejected.
        assert!(valid_http_url("http://github.com/o/r"));
        assert!(!valid_http_url("http://mcp.example.com/mcp"));
    }

    #[test]
    fn export_mcp_masks_secret_headers_and_env() {
        let state = json!({
            "custom": [
                {
                    "name": "http-mcp",
                    "enabled": true,
                    "transport": "http",
                    "url": "https://mcp.example.com/mcp",
                    "headers": {"Authorization": "Bearer secret123", "X-Trace": "trace-1"},
                },
                {
                    "name": "stdio-mcp",
                    "enabled": true,
                    "transport": "stdio",
                    "command": "python",
                    "env": {"API_KEY": "sk-abc", "PLAIN": "visible"},
                }
            ]
        });
        let out = build_export_servers(state.as_object().unwrap());
        let dump = out.to_string();
        assert!(!dump.contains("secret123"), "Authorization leaked: {dump}");
        assert!(!dump.contains("sk-abc"), "API_KEY leaked: {dump}");
        assert_eq!(
            out["mcpServers"]["http-mcp"]["headers"]["Authorization"],
            json!(MASK_SENTINEL)
        );
        assert_eq!(
            out["mcpServers"]["http-mcp"]["headers"]["X-Trace"],
            json!("trace-1")
        );
        assert_eq!(
            out["mcpServers"]["stdio-mcp"]["env"]["API_KEY"],
            json!(MASK_SENTINEL)
        );
        assert_eq!(
            out["mcpServers"]["stdio-mcp"]["env"]["PLAIN"],
            json!("visible")
        );
    }
}
