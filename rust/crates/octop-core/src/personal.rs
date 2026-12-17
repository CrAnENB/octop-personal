//! Personal (single-machine) edition capabilities.
//!
//! Keeps only what a local individual needs: read the locally signed-in
//! WorkBuddy account, call official models, query the account's credits, and
//! configure/use third-party OpenAI-compatible models. There is no local
//! account system, no administrator login, no JWT and no permission checks.
//!
//! The account store format is the one written by the WorkBuddy account
//! switcher (`~/.wb-switch/accounts.json`); a plain JSON array or an object
//! with an `accounts` array is accepted. Tokens never leave this module —
//! public handlers only see [`sanitized_account`].

use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DOMESTIC_ENDPOINT: &str = "https://www.codebuddy.cn";
const INTERNATIONAL_ENDPOINT: &str = "https://www.workbuddy.ai";
const BILLING_CN: &str = "https://www.codebuddy.cn";
const BILLING_AI: &str = "https://www.workbuddy.ai";
const DEFAULT_CLIENT_VERSION: &str = "5.5.4";
const DEFAULT_CLI_VERSION: &str = "2.137.1";
const ACCOUNTS_FILE_ENV: &str = "OCTOP_WB_ACCOUNTS_FILE";
const STATE_FILE: &str = "personal.json";
const HTTP_TIMEOUT: Duration = Duration::from_secs(45);

// ───────────────────────────── paths / state ─────────────────────────────

/// Current user's home directory: `USERPROFILE` first (Windows), then `HOME`.
/// Shared with `octop-api` and the home-migration module so every root
/// resolver agrees on what "home" means.
pub fn user_home() -> PathBuf {
    std::env::var("USERPROFILE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Root used by the personal edition for its own state.
/// `FERRIOCTO_HOME` takes precedence; `OCTOP_HOME` stays as a legacy alias;
/// otherwise `~/.ferriocto`.
pub fn personal_root() -> PathBuf {
    for key in ["FERRIOCTO_HOME", "OCTOP_HOME"] {
        if let Ok(raw) = std::env::var(key) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
    }
    user_home().join(".ferriocto")
}

/// Serialises tests that temporarily point `OCTOP_HOME` at a temp directory
/// (process-wide env var, shared across parallel test threads).
#[cfg(test)]
pub(crate) static TEST_HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// File holding the locally signed-in WorkBuddy accounts.
pub fn accounts_file() -> PathBuf {
    match std::env::var(ACCOUNTS_FILE_ENV) {
        Ok(raw) if !raw.trim().is_empty() => PathBuf::from(raw.trim()),
        _ => user_home().join(".wb-switch").join("accounts.json"),
    }
}

fn state_file() -> PathBuf {
    personal_root().join(STATE_FILE)
}

/// Load raw account objects from the local account store.
pub fn load_accounts() -> Result<Vec<Value>, String> {
    let path = accounts_file();
    let raw = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("invalid account file {}: {e}", path.display()))?;
    let items = match parsed {
        Value::Array(items) => items,
        Value::Object(mut map) => match map.remove("accounts") {
            Some(Value::Array(items)) => items,
            _ => Vec::new(),
        },
        _ => Vec::new(),
    };
    Ok(items
        .into_iter()
        .filter(|v| v.is_object() && v.get("access_token").and_then(Value::as_str).is_some())
        .collect())
}

/// Parse account records from either a plain JSON array or an object with an
/// `accounts` array (the shapes accepted by the WorkBuddy account switcher).
fn parse_account_records(raw: &str) -> Result<Vec<Value>, String> {
    let parsed: Value = serde_json::from_str(raw)
        .map_err(|e| format!("invalid account file JSON: {e}"))?;
    let items = match parsed {
        Value::Array(items) => items,
        Value::Object(mut map) => match map.remove("accounts") {
            Some(Value::Array(items)) => items,
            _ => return Err("account object has no accounts array".into()),
        },
        _ => return Err("account file is neither an array nor an object".into()),
    };
    Ok(items
        .into_iter()
        .filter(|v| v.is_object())
        .collect())
}

/// Export the full local account file (tokens included) for a manual backup.
/// This runs inside the loopback sidecar only; tokens never travel off-machine.
pub fn export_account_file() -> Result<Vec<Value>, String> {
    let path = accounts_file();
    let raw = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    parse_account_records(&raw)
}

/// Merge records from an exported account file into the local store.
/// Records are matched by `id` (falling back to `uid`); duplicates are skipped.
/// The store is written atomically (temp file + rename) so a crash cannot
/// leave a half-written account file.
pub fn import_account_file(file_text: &str) -> Result<Value, String> {
    let incoming = parse_account_records(file_text)?;
    let path = accounts_file();
    let mut existing = match std::fs::read_to_string(&path) {
        Ok(raw) => parse_account_records(&raw)?,
        Err(_) => Vec::new(),
    };
    let key = |v: &Value| -> String {
        v.get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| v.get("uid").and_then(Value::as_str).filter(|s| !s.is_empty()))
            .unwrap_or("")
            .to_string()
    };
    let mut imported = 0usize;
    let mut skipped = 0usize;
    for mut record in incoming {
        let mut k = key(&record);
        if k.is_empty() {
            k = hex_id();
            record["id"] = json!(k);
        }
        if existing.iter().any(|e| key(e) == k) {
            skipped += 1;
            continue;
        }
        existing.push(record);
        imported += 1;
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.import-tmp");
    std::fs::write(&tmp, Value::Array(existing.clone()).to_string())
        .map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path)
        .map_err(|e| format!("cannot replace {}: {e}", path.display()))?;
    Ok(json!({
        "ok": true,
        "imported": imported,
        "skipped": skipped,
        "total": existing.len(),
    }))
}

/// Public shape of an account: no tokens, no raw auth/profile blobs.
pub fn sanitized_account(acc: &Value) -> Value {
    json!({
        "id": acc.get("id").and_then(Value::as_str).unwrap_or(""),
        "uid": acc.get("uid").and_then(Value::as_str).unwrap_or(""),
        "nickname": account_name(acc),
        "domain": acc.get("domain").and_then(Value::as_str).unwrap_or(""),
        "edition": edition_of(acc).as_str(),
        "expires_at": acc.get("expiresAt").cloned().unwrap_or(Value::Null),
        "logged_in": true,
    })
}

pub fn account_name(acc: &Value) -> String {
    acc.get("nickname")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| acc.get("email").and_then(Value::as_str).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| {
            acc.get("uid")
                .and_then(Value::as_str)
                .unwrap_or("WorkBuddy account")
        })
        .to_string()
}

fn read_state() -> Value {
    std::fs::read_to_string(state_file())
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .unwrap_or_else(|| json!({}))
}

fn write_state(body: Value) -> Result<(), String> {
    let path = state_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, body.to_string()).map_err(|e| e.to_string())
}

/// Current session mode: `"guest"`, `"account"` or `"signed_out"`.
pub fn session_mode() -> &'static str {
    let state = read_state();
    if state.get("guest").and_then(Value::as_bool) == Some(true) {
        "guest"
    } else if state
        .get("account_id")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
    {
        "account"
    } else {
        "signed_out"
    }
}

pub fn is_guest() -> bool {
    session_mode() == "guest"
}

/// Read the selected local account id; `None` means guest or signed out.
pub fn active_account_id() -> Option<String> {
    let state = read_state();
    if state.get("guest").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    state
        .get("account_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub fn clear_active_account() -> Result<(), String> {
    write_state(json!({}))
}

/// "Log in": select one of the locally signed-in WorkBuddy accounts.
pub fn select_account(id: &str) -> Result<Value, String> {
    let accounts = load_accounts()?;
    let found = accounts
        .iter()
        .find(|a| a.get("id").and_then(Value::as_str) == Some(id));
    let Some(acc) = found else {
        return Err("account not found in the local WorkBuddy account store".into());
    };
    write_state(json!({"account_id": id}))?;
    Ok(sanitized_account(acc))
}

/// "Log in as guest": local use only, official models and credits unavailable.
pub fn select_guest() -> Result<Value, String> {
    write_state(json!({"guest": true}))?;
    Ok(json!({
        "id": "guest",
        "nickname": "游客",
        "guest": true,
        "official_models": false,
    }))
}

/// Look up one locally signed-in WorkBuddy account by id WITHOUT changing the
/// global active account. Returns the full object (tokens included) for
/// backend use only — never serialized to the client. This powers per-chat
/// account selection: a conversation can send as account X while the global
/// login stays account Y.
pub fn account_by_id(id: &str) -> Result<Option<Value>, String> {
    let id = id.trim();
    if id.is_empty() {
        return Ok(None);
    }
    Ok(load_accounts()?
        .into_iter()
        .find(|a| a.get("id").and_then(Value::as_str) == Some(id)))
}

/// The active account (full object, with tokens). Never returned to the client.
/// Guests have no account. Reads `personal.json` once and only opens the
/// account store when an account is actually selected.
pub fn active_account() -> Result<Option<Value>, String> {
    let state = read_state();
    if state.get("guest").and_then(Value::as_bool) == Some(true) {
        return Ok(None);
    }
    let Some(id) = state
        .get("account_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    Ok(load_accounts()?
        .into_iter()
        .find(|a| a.get("id").and_then(Value::as_str) == Some(id)))
}

// ───────────────────────────── endpoints ─────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edition {
    Domestic,
    International,
}

impl Edition {
    pub fn as_str(self) -> &'static str {
        match self {
            Edition::Domestic => "domestic",
            Edition::International => "international",
        }
    }
    pub fn api_endpoint(self) -> &'static str {
        match self {
            Edition::Domestic => DOMESTIC_ENDPOINT,
            Edition::International => INTERNATIONAL_ENDPOINT,
        }
    }
    pub fn billing_endpoint(self) -> &'static str {
        match self {
            Edition::Domestic => BILLING_CN,
            Edition::International => BILLING_AI,
        }
    }
}

/// Edition of an account (`variant` / `edition` / `domain`).
pub fn edition_of(acc: &Value) -> Edition {
    for key in ["variant", "edition"] {
        if let Some(raw) = acc.get(key).and_then(Value::as_str) {
            let low = raw.trim().to_ascii_lowercase();
            if matches!(low.as_str(), "intl" | "international" | "ai" | "workbuddy-ai") {
                return Edition::International;
            }
            if !low.is_empty() {
                return Edition::Domestic;
            }
        }
    }
    let domain = acc
        .get("domain")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if domain.ends_with(".workbuddy.ai") {
        Edition::International
    } else {
        Edition::Domestic
    }
}

fn hex_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:032x}", nanos ^ 0x5eed_5eed_5eed_5eedu128)
}

/// Headers required by the official desktop chat channel. Missing
/// `X-Conversation-ID` is rejected upstream with `11128 request illegal`.
pub fn chat_headers(acc: &Value) -> HashMap<String, String> {
    let mut h = HashMap::new();
    let token = acc.get("access_token").and_then(Value::as_str).unwrap_or("");
    let uid = acc.get("uid").and_then(Value::as_str).unwrap_or("");
    let domain = acc.get("domain").and_then(Value::as_str).unwrap_or("");
    h.insert("Authorization".into(), format!("Bearer {token}"));
    if !uid.is_empty() {
        h.insert("X-User-Id".into(), uid.into());
    } else {
        h.insert("X-No-User-Id".into(), "1".into());
    }
    if !domain.is_empty() {
        h.insert("X-Domain".into(), domain.into());
    } else {
        h.insert("X-No-Department-Info".into(), "1".into());
    }
    match acc.get("enterpriseId").and_then(Value::as_str) {
        Some(v) if !v.is_empty() => {
            h.insert("X-Enterprise-Id".into(), v.into());
        }
        _ => {
            h.insert("X-No-Enterprise-Id".into(), "1".into());
        }
    }
    h.insert("X-Agent-Purpose".into(), "conversation".into());
    h.insert("X-IDE-Name".into(), "WorkBuddy".into());
    h.insert("X-IDE-Type".into(), "desktop".into());
    h.insert("X-Product".into(), "WorkBuddy".into());
    let conv = hex_id();
    let msg = hex_id();
    h.insert("X-Conversation-ID".into(), conv.clone());
    h.insert("X-Conversation-Request-ID".into(), conv.clone());
    h.insert("X-Conversation-Message-ID".into(), msg.clone());
    h.insert("X-Request-ID".into(), msg.clone());
    h.insert("X-Root-Request-ID".into(), conv.clone());
    h.insert("X-Trace-ID".into(), conv.clone());
    h.insert("X-B3-TraceId".into(), conv);
    h.insert("X-B3-SpanId".into(), msg[..16].to_string());
    h.insert("X-B3-Sampled".into(), "1".into());
    h
}

/// `/v3/config` uses a different header family from chat (RPC-like).
fn config_headers(acc: &Value) -> HashMap<String, String> {
    let endpoint = edition_of(acc).api_endpoint();
    let mut h = HashMap::new();
    h.insert("Accept".into(), "application/json, text/plain, */*".into());
    h.insert("Origin".into(), endpoint.into());
    h.insert("Referer".into(), format!("{endpoint}/"));
    h.insert(
        "User-Agent".into(),
        format!(
            "WorkBuddy/{DEFAULT_CLIENT_VERSION} WorkBuddy/{DEFAULT_CLIENT_VERSION} CLI/{DEFAULT_CLI_VERSION}"
        ),
    );
    h.insert("X-Product".into(), "SaaS".into());
    h.insert("X-Request-ID".into(), hex_id());
    h.insert("Accept-Language".into(), "zh-CN".into());
    let token = acc.get("access_token").and_then(Value::as_str).unwrap_or("");
    h.insert("Authorization".into(), format!("Bearer {token}"));
    if let Some(uid) = acc.get("uid").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        h.insert("X-User-Id".into(), uid.into());
    }
    if let Some(domain) = acc.get("domain").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        h.insert("X-Domain".into(), domain.into());
    }
    h
}

fn billing_headers(acc: &Value, origin: &str) -> HashMap<String, String> {
    let mut h = HashMap::new();
    let token = acc.get("access_token").and_then(Value::as_str).unwrap_or("");
    h.insert("Authorization".into(), format!("Bearer {token}"));
    if let Some(uid) = acc.get("uid").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        h.insert("X-User-Id".into(), uid.into());
    }
    if let Some(domain) = acc.get("domain").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        h.insert("X-Domain".into(), domain.into());
    }
    if let Some(eid) = acc
        .get("enterpriseId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        h.insert("X-Enterprise-Id".into(), eid.into());
    }
    h.insert("X-Client-Platform".into(), "web".into());
    h.insert(
        "User-Agent".into(),
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36".into(),
    );
    h.insert("Accept".into(), "application/json, text/plain, */*".into());
    h.insert("Origin".into(), origin.into());
    h.insert("Referer".into(), format!("{origin}/profile/plans-usage"));
    h
}

// ───────────────────────────── HTTP ─────────────────────────────

/// Shared JSON agent: reuses TCP/TLS connections across credits/models calls
/// instead of handshaking from scratch every request.
fn json_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout(HTTP_TIMEOUT)
            .redirects(2)
            .build()
    })
}

/// Blocking JSON request. Call from `tokio::task::spawn_blocking` in handlers.
pub fn http_json(
    method: &str,
    url: &str,
    headers: &HashMap<String, String>,
    body: Option<&Value>,
) -> Result<Value, String> {
    let agent = json_agent();
    let mut req = agent.request(method, url);
    req = req.set("Content-Type", "application/json");
    for (k, v) in headers {
        req = req.set(k, v);
    }
    let result = match body {
        // `&Value` serialises directly; cloning the payload here would only
        // duplicate the whole request body in memory.
        Some(v) if method.eq_ignore_ascii_case("POST") => req.send_json(v),
        _ => req.call(),
    };
    match result {
        Ok(resp) => resp
            .into_json::<Value>()
            .map_err(|e| format!("upstream returned non-JSON: {e}")),
        Err(ureq::Error::Status(code, resp)) => {
            let detail = resp.into_string().unwrap_or_default();
            Err(format!("upstream HTTP {code}: {}", truncate(&detail, 600)))
        }
        Err(ureq::Error::Transport(t)) => Err(format!("upstream transport error: {t}")),
    }
}

/// The official gateway only serves streaming chat completions
/// (`11101 Non-stream chat request is currently not supported`), so read the
/// SSE body to EOF and return its text for aggregation.
///
/// Long answers (especially reasoning models) get their own budget. `ureq`'s
/// `.timeout()` bounds the whole request including reading the body and takes
/// precedence over `.timeout_read()`, so the shared 45s cap would abort any
/// response that streams for longer than that.
const CHAT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const CHAT_TIMEOUT: Duration = Duration::from_secs(300);

fn chat_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout_connect(CHAT_CONNECT_TIMEOUT)
            .timeout(CHAT_TIMEOUT)
            .redirects(2)
            .build()
    })
}

fn http_sse(url: &str, headers: &HashMap<String, String>, body: &Value) -> Result<String, String> {
    use std::io::Read;
    let agent = chat_agent();
    let mut req = agent.post(url).set("Content-Type", "application/json");
    for (k, v) in headers {
        req = req.set(k, v);
    }
    let resp = match req.send_json(body) {
        Ok(resp) => resp,
        Err(ureq::Error::Status(code, resp)) => {
            let detail = resp.into_string().unwrap_or_default();
            return Err(format!("upstream HTTP {code}: {}", truncate(&detail, 600)));
        }
        Err(ureq::Error::Transport(t)) => return Err(format!("upstream transport error: {t}")),
    };
    let mut text = String::new();
    resp.into_reader()
        .take(4 * 1024 * 1024)
        .read_to_string(&mut text)
        .map_err(|e| format!("cannot read upstream stream: {e}"))?;
    Ok(text)
}

/// Aggregate SSE `data:` frames into an OpenAI-shaped response. Non-SSE JSON
/// (upstream error envelopes) is surfaced to the caller as an error.
fn parse_sse(text: &str) -> Result<Value, String> {
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') && !trimmed.starts_with("{\"data") {
        if let Ok(err) = serde_json::from_str::<Value>(trimmed.trim()) {
            if err.get("code").is_some() {
                let msg = err
                    .get("msg")
                    .and_then(Value::as_str)
                    .unwrap_or("upstream error");
                return Err(format!("upstream {}: {}", err.get("code").unwrap(), msg));
            }
        }
    }
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut usage = Value::Null;
    let mut events: i64 = 0;
    let mut tool_calls: Vec<Value> = Vec::new();
    let mut finish_reason = "stop".to_string();
    for line in text.lines() {
        let Some(raw) = line.strip_prefix("data:") else {
            continue;
        };
        let raw = raw.trim();
        if raw.is_empty() || raw == "[DONE]" {
            continue;
        }
        let Ok(frame) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        events += 1;
        if let Some(u) = frame.get("usage").filter(|v| !v.is_null()) {
            usage = u.clone();
        }
        merge_tool_call_deltas(&mut tool_calls, &frame);
        if let Some(reason) = frame.pointer("/choices/0/finish_reason").and_then(Value::as_str) {
            if !reason.is_empty() {
                finish_reason = reason.to_string();
            }
        }
        if let Some(choices) = frame.get("choices").and_then(Value::as_array) {
            for choice in choices {
                let delta = choice.get("delta").or_else(|| choice.get("message"));
                if let Some(delta) = delta {
                    if let Some(s) = delta.get("content").and_then(Value::as_str) {
                        content.push_str(s);
                    } else if let Some(parts) = delta.get("content").and_then(Value::as_array) {
                        for part in parts {
                            if let Some(s) = part
                                .get("text")
                                .or_else(|| part.get("content"))
                                .and_then(Value::as_str)
                            {
                                content.push_str(s);
                            }
                        }
                    }
                    for key in ["reasoning_content", "reasoning", "thinking"] {
                        if let Some(s) = delta.get(key).and_then(Value::as_str) {
                            reasoning.push_str(s);
                        }
                    }
                }
            }
        }
        if let Some(s) = frame
            .get("content")
            .or_else(|| frame.get("answer"))
            .and_then(Value::as_str)
        {
            content.push_str(s);
        }
    }
    let mut message = json!({"role": "assistant", "content": content});
    if !tool_calls.is_empty() {
        message["tool_calls"] = json!(tool_calls);
    }
    Ok(json!({
        "choices": [{"index": 0, "message": message, "finish_reason": finish_reason}],
        "reasoning_content": reasoning,
        "usage": usage,
        "events": events,
    }))
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    s.chars().take(max).collect()
}

// ─────────────────────── official models / chat / credits ───────────────────────

/// Official model catalog from `/v3/config`, with the legacy enterprise
/// endpoint as fallback.
///
/// `/v3/config` carries two datasets: `data.models[]` is the full platform
/// catalog (with capability fields), while `data.agents[].models[]` is the
/// menu the official client actually shows. We prefer the menu whenever it is
/// present and only fall back to the catalog otherwise — listing the whole
/// catalog exposes non-chat / internal entries that fail upstream with 11102.
/// Non-chat entries are filtered out (see [`is_non_chat_model_id`] and
/// [`entry_non_chat`]) and the menu order is preserved.
pub fn official_models(acc: &Value) -> Result<Value, String> {
    let endpoint = edition_of(acc).api_endpoint();
    let mut models: Vec<Value> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut source = "empty";
    let mut paid_switches: Vec<Value> = Vec::new();
    match http_json(
        "GET",
        &format!("{endpoint}/v3/config"),
        &config_headers(acc),
        None,
    ) {
        Ok(payload) => {
            let (found, src) = extract_models(&payload);
            if !found.is_empty() {
                source = src;
                models.extend(found);
            }
            // 「免费变体被频控 → 消耗积分继续」的官方映射：productFeaturesConfig.
            // ModelRateLimitCap.lines[] = {freeId, paidId, allowPaidSwitch, ...}。
            // 上游没有请求字段可表达「用积分继续」，官方客户端的做法就是把
            // model 从 freeId 换成 paidId 重发；不带这份映射前端只能原样重发，
            // 每次都被同一个 6004 拒掉。
            paid_switches = extract_paid_switches(&payload);
        }
        Err(e) => errors.push(e),
    }
    if models.is_empty() {
        let paths = match edition_of(acc) {
            Edition::Domestic => [
                "/console/enterprises/personal/models",
                "/v2/enterprises/personal/models",
            ],
            Edition::International => [
                "/v2/enterprises/personal/models",
                "/console/enterprises/personal/models",
            ],
        };
        for path in paths {
            match http_json(
                "GET",
                &format!("{endpoint}{path}"),
                &config_headers(acc),
                None,
            ) {
                Ok(payload) => {
                    let (found, src) = extract_models(&payload);
                    if !found.is_empty() {
                        source = src;
                        models.extend(found);
                        break;
                    }
                }
                Err(e) => errors.push(e),
            }
        }
    }
    dedup_models(&mut models);
    Ok(json!({
        "ok": !models.is_empty(),
        "endpoint": endpoint,
        "source": source,
        "models": models,
        "paid_switches": paid_switches,
        "errors": errors,
    }))
}

/// Fetch the security-review rules pushed by the upstream server.
///
/// Defaults to `<gateway>/v3/security-review/rules`; a non-empty
/// `url_override` (from local `security-review.json` `upstream_rules_url`)
/// replaces the URL so a user can point at an enterprise/proxy gateway.
pub fn official_security_rules(acc: &Value, url_override: &str) -> Result<Value, String> {
    let custom = !url_override.trim().is_empty();
    let url = if custom {
        url_override.trim().to_string()
    } else {
        format!(
            "{}{}",
            edition_of(acc).api_endpoint(),
            crate::personal_security_review::UPSTREAM_RULES_PATH
        )
    };
    http_json("GET", &url, &security_rules_headers(acc, custom), None)
}

/// Build request headers for the rules endpoint. A custom (user-supplied) URL
/// gets neutral headers only — never this machine's WorkBuddy credentials.
///
/// The caller deliberately does not require an official sign-in for a custom
/// rules URL, so sending `Authorization` / `X-User-Id` / `X-Domain` to an
/// arbitrary host would leak the signed-in account's token. The official
/// gateway keeps the full header set so its endpoint can authenticate.
fn security_rules_headers(acc: &Value, custom_url: bool) -> HashMap<String, String> {
    if !custom_url {
        return config_headers(acc);
    }
    let mut h = HashMap::new();
    h.insert("Accept".into(), "application/json, text/plain, */*".into());
    h.insert("User-Agent".into(), format!("WorkBuddy/{DEFAULT_CLIENT_VERSION}"));
    h
}

/// Extract the free→paid model pairs the upstream publishes under
/// `productFeaturesConfig.ModelRateLimitCap.lines`. Only lines that actually
/// allow the paid switch and carry a non-empty `paidId` are returned.
fn extract_paid_switches(payload: &Value) -> Vec<Value> {
    let lines = payload
        .pointer("/data/productFeaturesConfig/ModelRateLimitCap/lines")
        .and_then(Value::as_array);
    let Some(lines) = lines else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in lines {
        let free = line.get("freeId").and_then(Value::as_str).map(str::trim).unwrap_or("");
        let paid = line.get("paidId").and_then(Value::as_str).map(str::trim).unwrap_or("");
        if free.is_empty() || paid.is_empty() || free == paid {
            continue;
        }
        if line.get("allowPaidSwitch").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let mut item = Map::new();
        item.insert("free_id".into(), json!(free));
        item.insert("paid_id".into(), json!(paid));
        if let Some(name) = line.get("displayName").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            item.insert("display_name".into(), json!(name));
        }
        out.push(Value::Object(item));
    }
    out
}

fn positive_u64(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(n) => n
            .as_u64()
            .or_else(|| n.as_f64().filter(|f| *f > 0.0).map(|f| f as u64)),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
    .filter(|n| *n > 0)
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str())
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Normalize the upstream model reasoning metadata into the capability shape
/// the personal UI (and the original Octop dashboard) consumes.
fn reasoning_config_of(item: &Value) -> Option<Value> {
    let raw = item.get("reasoning").filter(|v| v.is_object());
    let supports = item
        .get("supportsReasoning")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || raw.is_some();
    if !supports {
        return None;
    }
    let only_reasoning = item
        .get("onlyReasoning")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut efforts = string_list(raw.and_then(|r| r.get("supportedEfforts")));
    let default_effort = raw
        .and_then(|r| r.get("defaultEffort").or_else(|| r.get("effort")))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let can_disable = raw
        .and_then(|r| r.get("canDisableThinking"))
        .and_then(Value::as_bool)
        .or_else(|| item.get("canDisableThinking").and_then(Value::as_bool))
        .unwrap_or(false);
    if efforts.is_empty() && default_effort.is_some() && !only_reasoning {
        // The model exposes a default effort but no explicit list: offer the
        // common triplet the gateway accepts.
        efforts = vec!["low".into(), "medium".into(), "high".into()];
    }
    let toggle = can_disable;
    let adapter = if toggle || !efforts.is_empty() {
        "openai_reasoning_effort"
    } else {
        "status_only"
    };
    let default_effort = if adapter == "status_only" {
        Value::Null
    } else {
        match default_effort {
            Some(de) if efforts.iter().any(|e| e == &de) => Value::String(de),
            _ => Value::Null,
        }
    };
    let efforts = if adapter == "status_only" {
        Vec::new()
    } else {
        efforts
    };
    Some(json!({
        "supported": true,
        "toggle": toggle,
        "default_mode": if toggle { "auto" } else { "enabled" },
        "efforts": efforts,
        "default_effort": default_effort,
        "adapter": adapter,
    }))
}

/// Enrich one official model entry with icon, context window and reasoning
/// capability metadata from upstream `/v3/config`.
fn official_model_entry(item: &Value) -> Option<Value> {
    let id = item
        .get("id")
        .or_else(|| item.get("modelId"))
        .or_else(|| item.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let name = item
        .get("name")
        .or_else(|| item.get("displayName"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
    let mut entry = Map::new();
    entry.insert("id".into(), json!(id));
    entry.insert("name".into(), json!(name));
    if let Some(desc) = item
        .get("descriptionZh")
        .or_else(|| item.get("descriptionEn"))
        .or_else(|| item.get("description"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        entry.insert("description".into(), json!(desc));
    }
    if let Some(vendor) = item
        .get("vendor")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        entry.insert("vendor".into(), json!(vendor));
    }
    if let Some(window) = positive_u64(item.get("maxInputTokens"))
        .or_else(|| {
            positive_u64(
                item.get("contextWindow")
                    .and_then(|c| c.get("defaultLength")),
            )
        })
        .or_else(|| positive_u64(item.get("contextWindow")))
    {
        entry.insert("context_window".into(), json!(window));
    }
    if let Some(max_out) = positive_u64(item.get("maxOutputTokens")) {
        entry.insert("max_output_tokens".into(), json!(max_out));
    }
    for (src, dst) in [
        ("supportsImages", "supports_images"),
        ("supportsReasoning", "supports_reasoning"),
        ("supportsToolCall", "supports_tool_call"),
        ("onlyReasoning", "only_reasoning"),
        ("isDefault", "is_default"),
    ] {
        if let Some(flag) = item.get(src).and_then(Value::as_bool) {
            entry.insert(dst.into(), json!(flag));
        }
    }
    let tags: Vec<String> = item
        .get("tags")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if !tags.is_empty() {
        entry.insert("tags".into(), json!(tags));
    }
    if let Some(credits) = item.get("credits").and_then(Value::as_str) {
        entry.insert("credits".into(), json!(credits));
    }
    if let Some(config) = reasoning_config_of(item) {
        entry.insert("reasoning_config".into(), config);
    }
    Some(Value::Object(entry))
}

/// Infer a reasoning capability for third-party models from their id and the
/// provider endpoint, mirroring the original Octop presets.
pub fn infer_reasoning_config(
    model_id: &str,
    kind: &str,
    base_url: &str,
    provider_name: &str,
) -> Option<Value> {
    let id = model_id.trim().to_ascii_lowercase();
    let url = base_url.trim().to_ascii_lowercase();
    let name = provider_name.trim().to_ascii_lowercase();
    let kind = kind.trim().to_ascii_lowercase();
    let hay = format!("{id} {url} {name} {kind}");
    if id.is_empty() {
        return None;
    }
    let build = |toggle: bool,
                 efforts: Vec<&str>,
                 default_effort: Option<&str>,
                 adapter: &str|
     -> Option<Value> {
        let efforts: Vec<String> = efforts
            .into_iter()
            .map(|s| s.to_ascii_lowercase())
            .collect();
        let default_effort = match default_effort {
            Some(de) if efforts.iter().any(|e| e == de) => json!(de),
            _ => Value::Null,
        };
        let status_only = adapter == "status_only";
        Some(json!({
            "supported": true,
            "toggle": if status_only { false } else { toggle },
            "default_mode": if status_only || !toggle { "enabled" } else { "auto" },
            "efforts": if status_only { Vec::new() } else { efforts },
            "default_effort": if status_only { Value::Null } else { default_effort },
            "adapter": adapter,
        }))
    };

    // OpenRouter: claude / gemini via their reasoning object.
    if hay.contains("openrouter")
        && (id.starts_with("anthropic/claude-") || id.starts_with("google/gemini-2.5"))
    {
        return build(true, vec!["low", "medium", "high"], Some("medium"), "openrouter");
    }

    // OpenAI reasoning models.
    if id.starts_with("gpt-5") || id == "o3" || id == "o4-mini" {
        let mut efforts = if id == "o3" || id == "o4-mini" {
            vec!["low", "medium", "high"]
        } else {
            vec!["minimal", "low", "medium", "high"]
        };
        if id.starts_with("gpt-5.4") || id.starts_with("gpt-5.5") {
            efforts.push("xhigh");
        }
        let toggle = id.starts_with("gpt-5.2")
            || id.starts_with("gpt-5.4")
            || id.starts_with("gpt-5.5");
        return build(toggle, efforts, Some("medium"), "openai_reasoning_effort");
    }

    // Anthropic Claude 4+ extended thinking.
    if id.starts_with("claude-")
        && (id.contains("-4-") || id.contains("sonnet-4") || id.contains("opus-4"))
    {
        let adapter = if kind == "anthropic" {
            "anthropic_budget"
        } else {
            "openai_reasoning_effort"
        };
        return build(true, vec!["low", "medium", "high"], Some("medium"), adapter);
    }

    // Gemini thinking models.
    if id.starts_with("gemini-") && !id.starts_with("gemini-2.0") {
        let mandatory = id.starts_with("gemini-3") || id == "gemini-2.5-pro";
        let adapter = if kind == "gemini" {
            "openai_reasoning_effort"
        } else {
            "openai_reasoning_effort"
        };
        return build(
            !mandatory,
            vec!["low", "medium", "high"],
            Some(if mandatory { "high" } else { "medium" }),
            adapter,
        );
    }

    if hay.contains("groq") && id.contains("gpt-oss") {
        return build(false, vec!["low", "medium", "high"], Some("medium"), "openai_reasoning_effort");
    }

    if id == "deepseek-reasoner" {
        return build(false, Vec::new(), None, "status_only");
    }
    if id.starts_with("deepseek-v4") || id == "deepseek-flash" {
        let nested = url.contains("lkeap.cloud.tencent.com") || url.contains("tencentmaas.com");
        return build(
            true,
            vec!["high", "max", "xhigh"],
            Some("high"),
            if nested {
                "thinking_nested_effort"
            } else {
                "thinking"
            },
        );
    }
    if id.starts_with("deepseek-r1") {
        return build(false, Vec::new(), None, "status_only");
    }

    if id.starts_with("glm-4.7") || id.starts_with("glm-5") {
        return build(
            true,
            vec!["low", "high", "max", "xhigh"],
            Some("high"),
            "thinking",
        );
    }

    if id.starts_with("kimi-") || hay.contains("moonshot") {
        if id.contains("thinking") {
            return build(false, Vec::new(), None, "status_only");
        }
        if id.starts_with("kimi-k2.5")
            || id.starts_with("kimi-k2.6")
            || id.starts_with("kimi-k2.8")
            || id.starts_with("kimi-k3")
            || hay.contains("moonshot")
        {
            return build(
                true,
                vec!["low", "high", "max"],
                Some("high"),
                "thinking",
            );
        }
    }

    if id.starts_with("qwen3") || id.starts_with("qwq") || id.starts_with("glm-4.7") {
        return build(true, Vec::new(), None, "dashscope");
    }

    if id.starts_with("minimax-m2") || id.starts_with("minimax-m2.5") || id.starts_with("minimax-m2.7")
    {
        return build(false, Vec::new(), None, "status_only");
    }

    if id.starts_with("grok-4") {
        return build(
            id != "grok-4.5",
            vec!["low", "medium", "high"],
            Some("high"),
            "openai_reasoning_effort",
        );
    }

    let _ = name;
    None
}

/// Enrich third-party model entries for the client: keep stored metadata and
/// add an inferred reasoning capability when none was configured explicitly.
pub fn enrich_provider_models(
    models: &[Value],
    kind: &str,
    base_url: &str,
    provider_name: &str,
) -> Vec<Value> {
    models
        .iter()
        .map(|model| {
            let Some(id) = model.get("id").and_then(Value::as_str) else {
                return model.clone();
            };
            if model.get("reasoning_config").is_some_and(|v| v.is_object()) {
                return model.clone();
            }
            let Some(config) = infer_reasoning_config(id, kind, base_url, provider_name) else {
                return model.clone();
            };
            let mut out = model.clone();
            if let Some(map) = out.as_object_mut() {
                map.insert("reasoning_config".into(), config);
            }
            out
        })
        .collect()
}

/// Strip the personal UI reasoning controls from a chat body before it is
/// forwarded upstream. Returns `(clean_body, mode, effort)`.
pub fn take_reasoning(body: &Value) -> (Value, Option<String>, Option<String>) {
    let mut clean = body.clone();
    let mut mode = None;
    let mut effort = None;
    if let Some(map) = clean.as_object_mut() {
        if let Some(raw) = map.remove("reasoning_mode").and_then(|v| match v {
            Value::String(s) => Some(s),
            _ => None,
        }) {
            let m = raw.trim().to_ascii_lowercase();
            if matches!(m.as_str(), "auto" | "enabled" | "disabled") {
                mode = Some(m);
            }
        }
        if let Some(raw) = map.remove("reasoning_effort").and_then(|v| match v {
            Value::String(s) => Some(s),
            _ => None,
        }) {
            let e = raw.trim().to_ascii_lowercase();
            if !e.is_empty() && e != "off" {
                effort = Some(e);
            }
        }
    }
    (clean, mode, effort)
}

/// Official gateway only honours `reasoning_effort`; omitting it turns
/// thinking off, and `off` is rejected upstream (must never be sent).
pub fn apply_official_reasoning(
    payload: &mut Value,
    mode: Option<&str>,
    effort: Option<&str>,
) {
    let Some(map) = payload.as_object_mut() else {
        return;
    };
    map.remove("reasoning_effort");
    if mode == Some("disabled") {
        return;
    }
    let effort = effort
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("off"));
    match effort {
        Some(eff) => {
            map.insert("reasoning_effort".into(), Value::String(eff.to_ascii_lowercase()));
        }
        None if mode == Some("enabled") => {
            map.insert("reasoning_effort".into(), Value::String("medium".into()));
        }
        None => {}
    }
}

fn array_at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Vec<Value>> {
    let mut cur = value;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_array()
}

/// Catalog id lookup: upstream endpoints are inconsistent and use any of
/// `id` / `modelId` / `model` / `name`.
fn catalog_entry_id(item: &Value) -> Option<&str> {
    for key in ["id", "modelId", "model", "name"] {
        if let Some(s) = item
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s);
        }
    }
    None
}

/// Ids that are switches / completion-only helpers rather than selectable
/// chat models: `auto` / `auto-chat` are mode switches, and
/// `nes-*` / `completion-*` / `codewise-*` error out (11102) when sent to
/// `/v2/chat/completions`.
fn is_non_chat_model_id(id: &str) -> bool {
    let lower = id.trim().to_ascii_lowercase();
    lower == "auto"
        || lower == "auto-chat"
        || ["nes-", "completion-", "codewise-"]
            .iter()
            .any(|p| lower.starts_with(p))
}

const NON_CHAT_TAGS: &[&str] = &[
    "text-to-image",
    "image-to-image",
    "text-to-video",
    "image-to-video",
];

/// An entry that self-declares it is not a chat model: disabled, tiny output
/// cap (completion helpers), or image/video generation tags.
fn entry_non_chat(item: &Value) -> bool {
    if item.get("disabled").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    if item
        .get("maxOutputTokens")
        .and_then(Value::as_u64)
        .map(|n| n > 0 && n <= 256)
        .unwrap_or(false)
    {
        return true;
    }
    item.get("tags")
        .and_then(Value::as_array)
        .map(|tags| {
            tags.iter().any(|t| {
                t.as_str()
                    .map(|s| {
                        NON_CHAT_TAGS.contains(&s.trim().to_ascii_lowercase().as_str())
                    })
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

/// Extract the selectable official chat models from a config payload.
/// Returns `(models, source)` where `source` is `"menu"` (filtered
/// `data.agents[].models[]`), `"catalog"` (`data.models[]` fallback) or
/// `"empty"`.
fn extract_models(payload: &Value) -> (Vec<Value>, &'static str) {
    // Platform catalog: full entries + non-chat flags. Kept even for entries
    // filtered out of the output so a menu reference to them can still be
    // recognized and dropped.
    let mut entries: HashMap<String, Value> = HashMap::new();
    let mut non_chat_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut catalog: Vec<String> = Vec::new();
    let catalog_items = [
        &["data", "models"][..],
        &["data", "data", "models"][..],
        &["data", "Models"][..],
    ]
    .iter()
    .find_map(|path| array_at(payload, path));
    if let Some(items) = catalog_items {
        for item in items {
            let Some(id) = catalog_entry_id(item) else {
                continue;
            };
            if let Some(entry) = official_model_entry(item) {
                entries.insert(id.to_string(), entry);
            }
            if is_non_chat_model_id(id) || entry_non_chat(item) {
                non_chat_ids.insert(id.to_string());
                continue;
            }
            if !catalog.iter().any(|x| x == id) {
                catalog.push(id.to_string());
            }
        }
    }

    // Agent menu: what the official client lists. Prefer it whenever present.
    let mut visible: Vec<String> = Vec::new();
    if let Some(agents) = array_at(payload, &["data", "agents"]) {
        for agent in agents {
            let Some(items) = agent.get("models").and_then(Value::as_array) else {
                continue;
            };
            for item in items {
                let id = match item {
                    Value::String(s) => s.trim().to_string(),
                    Value::Object(_) => catalog_entry_id(item).unwrap_or("").to_string(),
                    _ => continue,
                };
                if id.is_empty() || is_non_chat_model_id(&id) || non_chat_ids.contains(&id) {
                    continue;
                }
                if !entries.contains_key(&id) {
                    if let Some(entry) = item
                        .as_object()
                        .and_then(|_| official_model_entry(item))
                    {
                        entries.insert(id.clone(), entry);
                    }
                }
                if !visible.iter().any(|x| x == &id) {
                    visible.push(id);
                }
            }
        }
    }

    let (ids, source) = if !visible.is_empty() {
        (visible, "menu")
    } else if !catalog.is_empty() {
        (catalog, "catalog")
    } else {
        // Legacy envelopes: `{data: [...]}`, `{models: [...]}`, root array.
        for path in [
            &["data", "data", "models"][..],
            &["data", "Models"][..],
            &["data"][..],
            &["models"][..],
            &[][..],
        ] {
            let Some(items) = array_at(payload, path) else {
                continue;
            };
            let mut out: Vec<Value> = Vec::new();
            for item in items {
                let Some(id) = catalog_entry_id(item) else {
                    continue;
                };
                if is_non_chat_model_id(id) || entry_non_chat(item) {
                    continue;
                }
                if let Some(entry) = official_model_entry(item) {
                    if !out
                        .iter()
                        .any(|e| e.get("id").and_then(Value::as_str) == Some(id))
                    {
                        out.push(entry);
                    }
                }
            }
            if !out.is_empty() {
                return (out, "catalog");
            }
        }
        return (Vec::new(), "empty");
    };

    let models: Vec<Value> = ids
        .into_iter()
        .map(|id| {
            entries
                .remove(&id)
                .unwrap_or_else(|| json!({"id": id, "name": id}))
        })
        .collect();
    (models, source)
}

/// Drop duplicate ids while preserving the upstream (menu) order.
fn dedup_models(models: &mut Vec<Value>) {
    let mut seen = std::collections::HashSet::new();
    models.retain(|m| {
        m.get("id")
            .and_then(Value::as_str)
            .map(|id| seen.insert(id.to_string()))
            .unwrap_or(false)
    });
}

/// The upstream gateway rejects `role: "developer"` — rewrite it to `system`.
fn sanitize_messages(body: &Value) -> Value {
    let mut out = body.clone();
    if let Some(items) = out.get_mut("messages").and_then(Value::as_array_mut) {
        for item in items {
            if item.get("role").and_then(Value::as_str) == Some("developer") {
                if let Some(map) = item.as_object_mut() {
                    map.insert("role".into(), Value::String("system".into()));
                }
            }
        }
    }
    if let Some(map) = out.as_object_mut() {
        map.insert("stream".into(), Value::Bool(true));
    }
    out
}

/// Call an official model through `/v2/chat/completions` (streaming SSE).
pub fn official_chat(acc: &Value, model: &str, body: &Value) -> Result<Value, String> {
    let endpoint = edition_of(acc).api_endpoint();
    let mut payload = sanitize_messages(body);
    if let Some(map) = payload.as_object_mut() {
        map.insert("model".into(), Value::String(model.to_string()));
    }
    let stream = http_sse(
        &format!("{endpoint}/v2/chat/completions"),
        &chat_headers(acc),
        &payload,
    )?;
    let response = parse_sse(&stream)?;
    Ok(json!({"ok": true, "source": "official", "model": model, "response": response}))
}

/// Extract `(content, reasoning)` deltas from one upstream SSE frame. Handles
/// OpenAI-style `choices[].delta`, top-level `content`/`answer` frames and
/// Anthropic `content_block_delta` events.
fn frame_deltas(frame: &Value) -> (String, String) {
    let mut content = String::new();
    let mut reasoning = String::new();
    if let Some(choices) = frame.get("choices").and_then(Value::as_array) {
        for choice in choices {
            let delta = choice.get("delta").or_else(|| choice.get("message"));
            if let Some(delta) = delta {
                if let Some(s) = delta.get("content").and_then(Value::as_str) {
                    content.push_str(s);
                } else if let Some(parts) = delta.get("content").and_then(Value::as_array) {
                    for part in parts {
                        if let Some(s) = part
                            .get("text")
                            .or_else(|| part.get("content"))
                            .and_then(Value::as_str)
                        {
                            content.push_str(s);
                        }
                    }
                }
                for key in ["reasoning_content", "reasoning", "thinking"] {
                    if let Some(s) = delta.get(key).and_then(Value::as_str) {
                        reasoning.push_str(s);
                    }
                }
            }
        }
    }
    if let Some(s) = frame
        .get("content")
        .or_else(|| frame.get("answer"))
        .and_then(Value::as_str)
    {
        content.push_str(s);
    }
    if frame.get("type").and_then(Value::as_str) == Some("content_block_delta") {
        if let Some(s) = frame.pointer("/delta/text").and_then(Value::as_str) {
            content.push_str(s);
        }
    }
    (content, reasoning)
}

/// Upper bound on streamed tool-call slots (`index`), so a malformed stream
/// cannot force unbounded allocation. Also caps the total size of the
/// accumulated arguments per call.
const MAX_TOOL_CALL_SLOTS: usize = 64;
const MAX_TOOL_CALL_ARGS_CHARS: usize = 64 * 1024;

/// Accumulate OpenAI-style streamed `tool_calls` fragments into whole calls.
///
/// Upstream sends a tool call in pieces: `id`/`function.name` arrive once and
/// `function.arguments` is split across frames. Every fragment carries an
/// `index` telling which call it belongs to. Without this merge the aggregated
/// response has no `tool_calls` at all, so downstream `tool_call_events` finds
/// nothing and the model appears to stop without calling any tool.
fn merge_tool_call_deltas(acc: &mut Vec<Value>, frame: &Value) {
    let Some(parts) = frame
        .pointer("/choices/0/delta/tool_calls")
        .and_then(Value::as_array)
    else {
        return;
    };
    for part in parts {
        let idx = part
            .get("index")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(0) as usize;
        // A malformed or hostile stream must not be able to allocate an
        // arbitrary number of slots: ignore fragments past a sane ceiling.
        if idx >= MAX_TOOL_CALL_SLOTS {
            continue;
        }
        while acc.len() <= idx {
            acc.push(json!({
                "id": "",
                "type": "function",
                "function": {"name": "", "arguments": ""},
            }));
        }
        let slot = &mut acc[idx];
        for key in ["id", "type"] {
            if let Some(v) = part.get(key).and_then(Value::as_str) {
                if !v.is_empty() {
                    slot[key] = json!(v);
                }
            }
        }
        if let Some(function) = part.get("function") {
            if let Some(name) = function.get("name").and_then(Value::as_str) {
                if !name.is_empty() {
                    slot["function"]["name"] = json!(name);
                }
            }
            if let Some(args) = function.get("arguments").and_then(Value::as_str) {
                let prev = slot["function"]["arguments"].as_str().unwrap_or("");
                if prev.len() + args.len() <= MAX_TOOL_CALL_ARGS_CHARS {
                    let joined = format!("{prev}{args}");
                    slot["function"]["arguments"] = json!(joined);
                }
            }
        }
    }
}

/// Error frames that can arrive mid-stream instead of `choices`.
fn frame_error(frame: &Value) -> Option<String> {
    if frame.get("choices").is_some() || frame.get("content").is_some() || frame.get("answer").is_some() {
        return None;
    }
    let code = frame
        .get("code")
        .or_else(|| frame.get("error").and_then(|e| e.get("code")))?;
    let msg = frame
        .get("msg")
        .or_else(|| frame.get("message"))
        .or_else(|| frame.get("error").and_then(|e| e.get("message")))
        .and_then(Value::as_str)
        .unwrap_or("upstream error");
    Some(format!("upstream {code}: {msg}"))
}

/// Recognize upstream "quota / balance exhausted" errors that the personal UI
/// must surface as a "continue with credits" prompt instead of a plain toast.
///
/// The upstream never exposes a machine-readable "pay with credits" flag — it
/// only returns these codes/messages. We keep the original text as the prompt
/// body so the wording matches what the official client shows, and only attach
/// a stable `QUOTA_EXHAUSTED` code the client can branch on. Everything else
/// returns `None` and is reported as a generic upstream error (no behaviour
/// change for ordinary failures).
pub fn quota_fault(err: &str) -> Option<String> {
    // 上游 5.x 对免费模型频控返回 HTTP 429 + `{"code":6004,"msg":...}`（四位
    // 业务码，官方客户端按 6004 识别「消耗积分使用该模型」）；旧版返回 60004。
    // 只匹配完整的数字 token，避免 "160042" 之类误命中。
    let lower = err.to_ascii_lowercase();
    let code_hit = lower
        .split(|c: char| !c.is_ascii_digit())
        .any(|n| n == "6004" || n == "60004");
    let hit = code_hit
        || lower.contains("upstream http 402")
        || lower.contains("insufficient_balance")
        || lower.contains("insufficient_credit")
        || lower.contains("insufficient_quota")
        || lower.contains("quota_exceeded")
        || lower.contains("quota exhausted")
        || lower.contains("usage limit")
        || lower.contains("rate limit exceeded")
        || lower.contains("free trial")
        || lower.contains("trial expired")
        || lower.contains("credits exhausted")
        || lower.contains("out of credits")
        || err.contains("余额不足")
        || err.contains("额度已用")
        || err.contains("额度用完")
        || err.contains("免费额度")
        || err.contains("积分不足")
        || err.contains("积分已用完")
        || err.contains("已用完")
        || err.contains("超出频率限制")
        || err.contains("token 不足")
        || err.contains("账户欠费")
        || err.contains("欠费");
    if !hit {
        return None;
    }
    // Errors arrive as "upstream <code>: <message>"; keep only the human text.
    let message = err.split_once(": ").map(|(_, m)| m).unwrap_or(err);
    Some(human_upstream_message(message.trim()))
}

/// Upstream HTTP errors often carry a JSON envelope (`{"code":6004,"msg":"..."}`)
/// or an SSE error frame. The prompt body should be the human wording only.
fn human_upstream_message(raw: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(raw) {
        for key in ["msg", "message"] {
            if let Some(m) = v.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                return m.to_string();
            }
        }
        if let Some(m) = v
            .get("error")
            .and_then(|e| e.get("message").or_else(|| e.get("msg")))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return m.to_string();
        }
    }
    raw.to_string()
}

/// One incremental piece delivered while a model answer is streaming.
/// `Reasoning` carries the model's thinking/reasoning deltas (when the
/// upstream exposes them); `Content` carries the visible answer text.
#[derive(Debug, Clone, Copy)]
pub enum StreamDelta<'a> {
    Content(&'a str),
    Reasoning(&'a str),
}

/// Incremental variant of [`official_chat`]: forwards text deltas to
/// `on_delta` as upstream SSE frames arrive and returns the same aggregated
/// response shape as the non-streaming call. `on_delta` returning `false`
/// stops reading (the client went away).
pub fn official_chat_stream(
    acc: &Value,
    model: &str,
    body: &Value,
    on_delta: &mut dyn FnMut(StreamDelta<'_>) -> bool,
) -> Result<Value, String> {
    use std::io::{BufRead, BufReader};

    let endpoint = edition_of(acc).api_endpoint();
    let mut payload = sanitize_messages(body);
    if let Some(map) = payload.as_object_mut() {
        map.insert("model".into(), Value::String(model.to_string()));
        map.insert("stream".into(), Value::Bool(true));
    }
    let url = format!("{endpoint}/v2/chat/completions");
    let agent = chat_agent();
    let mut req = agent.post(&url).set("Content-Type", "application/json");
    for (k, v) in chat_headers(acc) {
        req = req.set(&k, &v);
    }
    let resp = match req.send_json(payload) {
        Ok(resp) => resp,
        Err(ureq::Error::Status(code, resp)) => {
            let detail = resp.into_string().unwrap_or_default();
            return Err(format!("upstream HTTP {code}: {}", truncate(&detail, 600)));
        }
        Err(ureq::Error::Transport(t)) => return Err(format!("upstream transport error: {t}")),
    };

    let content_type = resp
        .header("content-type")
        .unwrap_or("")
        .to_ascii_lowercase();
    if !content_type.contains("text/event-stream") && content_type.contains("json") {
        // Upstream answered with a plain JSON envelope (usually an error).
        let text = resp
            .into_string()
            .map_err(|e| format!("cannot read upstream response: {e}"))?;
        let response = parse_sse(&text)?;
        let content = response
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !content.is_empty() {
            let _ = on_delta(StreamDelta::Content(content));
        }
        return Ok(json!({"ok": true, "source": "official", "model": model, "response": response}));
    }

    let mut content = String::new();
    let mut reasoning = String::new();
    let mut tool_calls: Vec<Value> = Vec::new();
    let mut finish_reason = "stop".to_string();
    let mut usage = Value::Null;
    let mut events: i64 = 0;
    for line in BufReader::new(resp.into_reader()).lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                if events == 0 {
                    return Err(format!("cannot read upstream stream: {e}"));
                }
                break;
            }
        };
        let Some(raw) = line.strip_prefix("data:") else {
            continue;
        };
        let raw = raw.trim();
        if raw.is_empty() || raw == "[DONE]" {
            continue;
        }
        let Ok(frame) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        events += 1;
        if let Some(u) = frame.get("usage").filter(|v| !v.is_null()) {
            usage = u.clone();
        }
        merge_tool_call_deltas(&mut tool_calls, &frame);
        if let Some(reason) = frame
            .pointer("/choices/0/finish_reason")
            .and_then(Value::as_str)
        {
            if !reason.is_empty() {
                finish_reason = reason.to_string();
            }
        }
        if let Some(err) = frame_error(&frame) {
            // 额度耗尽等错误帧常常在若干内容帧之后才到达；此前仅在首帧
            // (events == 1) 返回、其余 continue 吞掉，导致函数最终返回 Ok，
            // 后端发正常 done 事件，前端依赖 SSE error / QUOTA_EXHAUSTED
            // 的"用积分继续"弹窗永远不触发。任何错误帧都必须立即上抛。
            // 前端重试时会清空已渲染的 full/thinking，因此直接 Err 安全。
            return Err(err);
        }
        let (delta, think) = frame_deltas(&frame);
        if !think.is_empty() {
            reasoning.push_str(&think);
            if !on_delta(StreamDelta::Reasoning(&think)) {
                break;
            }
        }
        if !delta.is_empty() {
            content.push_str(&delta);
            if !on_delta(StreamDelta::Content(&delta)) {
                break;
            }
        }
    }
    let mut message = json!({"role": "assistant", "content": content});
    if !tool_calls.is_empty() {
        message["tool_calls"] = json!(tool_calls);
    }
    Ok(json!({
        "ok": true,
        "source": "official",
        "model": model,
        "response": {
            "choices": [{
                "index": 0,
                "message": message,
                "finish_reason": finish_reason
            }],
            "reasoning_content": reasoning,
            "usage": usage,
            "events": events,
        }
    }))
}

/// Credits / resource summary for the signed-in account.
pub fn credits(acc: &Value) -> Result<Value, String> {
    let origin = edition_of(acc).billing_endpoint();
    let url = format!("{origin}/billing/meter/get-user-resource-summary");
    let payload = http_json("POST", &url, &billing_headers(acc, origin), Some(&json!({})))?;
    Ok(credit_summary(&payload, &sanitized_account(acc)))
}

/// Turns the upstream billing payload into the shape the personal UI renders.
/// Kept as a pure function so the envelope variants can be unit tested.
fn credit_summary(payload: &Value, account: &Value) -> Value {
    let mut resources = credit_resources(payload);
    let groups = credit_groups(payload);
    attach_group_names(&mut resources, &groups);
    let data = payload.get("data").cloned().unwrap_or_else(|| payload.clone());
    let grouped = |key: &str| -> f64 {
        groups
            .iter()
            .filter_map(|g| g.get(key).and_then(Value::as_f64))
            .sum()
    };
    let pkg_sum = |key: &str| -> f64 {
        resources
            .iter()
            .filter_map(|r| r.get(key).and_then(Value::as_f64))
            .sum()
    };
    let (total_remaining, total_capacity) = if resources.is_empty() && !groups.is_empty() {
        (grouped("remaining"), grouped("total"))
    } else {
        (pkg_sum("remaining"), pkg_sum("total"))
    };
    let credits_left = if total_remaining > 0.0 {
        total_remaining
    } else {
        number_field(&data, &["TotalCredits", "totalCredits"]).unwrap_or(0.0)
    };
    let total_used = (total_capacity - total_remaining).max(0.0);
    json!({
        "ok": true,
        "account": account,
        "total_remaining": credits_left,
        "subscription": first_str(&data, &["SubscriptionPackageName", "subscriptionPackageName"]),
        "is_paid_user": first_str(&data, &["IsPaidUser", "isPaidUser"]),
        "total_capacity": total_capacity,
        "total_used": total_used,
        "resources": resources,
        "groups": groups,
        "raw": data,
    })
}

/// Upstream `Packages` only carry opaque codes (`TCACA_code_007_…`). The
/// readable package names live in `CreditGroups`; join the two by capacity
/// and grant count so the UI never has to show a raw code as a title.
fn attach_group_names(resources: &mut [Value], groups: &[Value]) {
    for r in resources.iter_mut() {
        let Some(total) = r.get("total").and_then(Value::as_f64) else { continue };
        let count = r.get("count").and_then(Value::as_f64);
        let matched = groups.iter().find(|g| {
            let gt = g.get("total").and_then(Value::as_f64).unwrap_or(-1.0);
            let gc = g.get("count").and_then(Value::as_f64);
            if (gt - total).abs() > 0.005 {
                return false;
            }
            match (count, gc) {
                (Some(a), Some(b)) => (a - b).abs() < 0.001,
                _ => true,
            }
        });
        if let (Some(g), Some(obj)) = (matched, r.as_object_mut()) {
            obj.insert("name".into(), g.get("name").cloned().unwrap_or(Value::Null));
            obj.insert("kind".into(), g.get("kind").cloned().unwrap_or(Value::Null));
        }
    }
}

/// Semantic buckets (`套餐基础积分`, `平台奖励积分`, …) returned alongside
/// the raw packages.
fn credit_groups(payload: &Value) -> Vec<Value> {
    let paths: &[&[&str]] = &[
        &["data", "CreditGroups"],
        &["data", "creditGroups"],
        &["data", "data", "CreditGroups"],
        &["data", "Response", "Data", "CreditGroups"],
        &["CreditGroups"],
    ];
    for path in paths {
        let mut cur = payload;
        let mut ok = true;
        for key in *path {
            match cur.get(key) {
                Some(v) => cur = v,
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        let Some(items) = cur.as_array() else { continue };
        let out: Vec<Value> = items
            .iter()
            .filter(|v| v.is_object())
            .filter_map(|r| {
                let name = first_str(r, &["Name", "name", "GroupName", "groupName"]);
                if name.is_null() {
                    return None;
                }
                let remaining = number_field(r, &[
                    "CycleRemainCapacity", "remaining", "Remaining", "Remain", "Balance",
                    "RemainCapacity", "remainCredits",
                ]);
                let total = number_field(r, &[
                    "CycleTotalCapacity", "total", "Total", "Capacity", "Amount",
                    "TotalCapacity", "totalCredits",
                ]);
                let used = number_field(r, &[
                    "CycleUsedCapacity", "used", "Used", "UsedCapacity", "Consumed",
                ])
                .or_else(|| match (total, remaining) {
                    (Some(t), Some(rem)) => Some((t - rem).max(0.0)),
                    _ => None,
                });
                Some(json!({
                    "kind": first_str(r, &["Kind", "kind", "Type", "type"]),
                    "name": name,
                    "remaining": remaining,
                    "total": total,
                    "used": used,
                    "count": number_field(r, &["TotalCount", "count", "Count"]),
                    "unit": first_str(r, &["CapacityUnit", "unit", "Unit"]),
                }))
            })
            .collect();
        if !out.is_empty() {
            return out;
        }
    }
    Vec::new()
}

fn number_field(value: &Value, keys: &[&str]) -> Option<f64> {
    for key in keys {
        if let Some(raw) = value.get(key) {
            let parsed = match raw {
                Value::Number(n) => n.as_f64(),
                Value::String(s) => s.trim().parse::<f64>().ok(),
                _ => None,
            };
            if let Some(v) = parsed {
                return Some(v);
            }
        }
    }
    None
}

/// Pull resource packages out of the many upstream envelope shapes.
fn credit_resources(payload: &Value) -> Vec<Value> {
    let paths: &[&[&str]] = &[
        &["data", "Packages"],
        &["data", "Accounts"],
        &["data", "ResourcePackages"],
        &["data", "data", "Accounts"],
        &["data", "Response", "Data", "Accounts"],
        &["data", "accounts"],
        &["data", "resourcePackages"],
        &["data"],
        &[],
    ];
    for path in paths {
        let mut cur = payload;
        let mut ok = true;
        for key in *path {
            match cur.get(key) {
                Some(v) => cur = v,
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        if let Some(items) = cur.as_array() {
            let out: Vec<Value> = items
                .iter()
                .filter(|v| v.is_object())
                .map(|r| {
                    let code = first_str(r, &["PackageCode", "packageCode", "code", "Code"]);
                    let remaining = number_field(r, &[
                        "remaining", "Remaining", "Remain", "Balance", "remainCredits",
                        "CycleRemainCapacity", "RemainCapacity", "TotalCredits",
                    ]);
                    let total = number_field(r, &[
                        "total", "Total", "Capacity", "Amount", "totalCredits",
                        "CycleTotalCapacity", "TotalCapacity",
                    ]);
                    let expire = number_field(r, &["expireAt", "ExpireAt", "endTime", "EndTime"]);
                    let used = number_field(r, &[
                        "CycleUsedCapacity", "used", "Used", "UsedCapacity", "Consumed",
                        "consumeCredits",
                    ]);
                    json!({
                        "package_code": code,
                        "remaining": remaining,
                        "total": total,
                        "used": used,
                        "count": number_field(r, &["TotalCount", "count", "Count"]),
                        "unit": first_str(r, &["CapacityUnit", "unit", "Unit"]),
                        "expire_at": expire,
                    })
                })
                .collect();
            if !out.is_empty() {
                return out;
            }
        }
    }
    Vec::new()
}

fn first_str(value: &Value, keys: &[&str]) -> Value {
    for key in keys {
        if let Some(v) = value.get(key) {
            if !v.is_null() {
                return v.clone();
            }
        }
    }
    Value::Null
}

/// Extra headers stored on a third-party provider, as an `extra_json` blob.
pub fn extra_headers_blob(map: &Map<String, Value>) -> Option<String> {
    if map.is_empty() {
        return None;
    }
    Some(Value::Object(map.clone()).to_string())
}

#[cfg(test)]
mod stream_tool_call_tests {
    use super::*;
    use crate::personal_agent_mcp::tool_call_events;

    fn calls_from(frames: &[Value]) -> Vec<Value> {
        let mut calls: Vec<Value> = Vec::new();
        for frame in frames {
            merge_tool_call_deltas(&mut calls, frame);
        }
        calls
    }

    #[test]
    fn streamed_tool_call_fragments_merge_into_complete_calls() {
        // Upstream streams one tool call as fragments keyed by `index`: id and
        // name arrive once, arguments are split across several frames.
        let frames = vec![
            json!({"choices": [{"delta": {"tool_calls": [{
                "index": 0, "id": "call_1", "type": "function",
                "function": {"name": "get_weather", "arguments": "{\"city\":"}
            }]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{
                "index": 0, "function": {"arguments": "\"北京\"}"}
            }]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{
                "index": 1, "id": "call_2", "type": "function",
                "function": {"name": "search", "arguments": "{}"}
            }]}}]}),
        ];
        let calls = calls_from(&frames);

        assert_eq!(calls.len(), 2, "two indices must stay two distinct calls");
        assert_eq!(calls[0]["id"], "call_1");
        assert_eq!(calls[0]["function"]["name"], "get_weather");
        assert_eq!(calls[0]["function"]["arguments"], "{\"city\":\"北京\"}");
        assert_eq!(calls[1]["id"], "call_2");
        assert_eq!(calls[1]["function"]["arguments"], "{}");

        // The whole point: the aggregated response must yield tool_call SSE
        // events. Before the fix the streamed response had no tool_calls at
        // all, so this returned an empty vec and the tool never ran.
        let response = json!({
            "choices": [{"message": {
                "role": "assistant", "content": "", "tool_calls": calls
            }}]
        });
        let events = tool_call_events(&response);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["type"], "tool_call");
        assert_eq!(events[0]["name"], "get_weather");
        assert_eq!(events[0]["arguments"], "{\"city\":\"北京\"}");
        assert_eq!(events[1]["name"], "search");
    }

    #[test]
    fn streamed_text_frames_do_not_create_phantom_tool_calls() {
        let calls = calls_from(&[json!({
            "choices": [{"delta": {
                "content": "hello", "reasoning_content": "thinking"
            }}]
        })]);
        assert!(calls.is_empty());
    }

    #[test]
    fn streamed_tool_calls_ignore_absurd_index_and_cap_arguments() {
        // Hostile `index` must not allocate an unbounded number of slots.
        let calls = calls_from(&[json!({"choices": [{"delta": {"tool_calls": [{
            "index": 100000, "id": "bad", "function": {"name": "x", "arguments": "{}"}
        }]}}]})]);
        assert!(calls.is_empty(), "index past the cap must be ignored");

        // Arguments concatenation is capped per call.
        let mut acc: Vec<Value> = Vec::new();
        let chunk = "a".repeat(4096);
        for _ in 0..40 {
            merge_tool_call_deltas(&mut acc, &json!({"choices": [{"delta": {"tool_calls": [{
                "index": 0, "function": {"arguments": chunk}
            }]}}]}));
        }
        let len = acc[0]["function"]["arguments"].as_str().unwrap().len();
        assert!(len <= MAX_TOOL_CALL_ARGS_CHARS, "arguments must stay capped: {len}");
        assert!(len > 0);
    }

    #[test]
    fn quota_fault_matches_exhaustion_but_not_generic_errors() {
        // 60004 = "this model's quota is used up"; official wording kept verbatim.
        let rate = quota_fault("upstream 60004: 您的使用量已超出频率限制，可切换其他模型继续使用。");
        assert_eq!(
            rate.as_deref(),
            Some("您的使用量已超出频率限制，可切换其他模型继续使用。")
        );
        assert!(quota_fault("upstream HTTP 402: payment required").is_some());
        assert!(quota_fault("upstream insufficient_balance: 账户余额不足").is_some());
        assert!(quota_fault("upstream 20000: 服务内部错误").is_none());
        assert!(quota_fault("upstream transport error: connection reset").is_none());
    }

    #[test]
    fn quota_fault_covers_all_exhaustion_phrases() {
        // 每个新增关键词都必须命中；大小写不敏感由 quota_fault 内部处理，
        // 这里用大写 "QUOTA EXHAUSTED" 直接验证这一点。
        let samples = [
            "upstream 10001: insufficient_quota",
            "upstream 10001: QUOTA EXHAUSTED",
            "upstream 10001: you reached the usage limit",
            "upstream 10001: rate limit exceeded",
            "upstream 10001: your free trial has ended",
            "upstream 10001: trial expired",
            "upstream 10001: credits exhausted",
            "upstream 10001: out of credits",
            "upstream 10001: 积分已用完",
            "upstream 10001: 今日调用次数已用完",
            "upstream 10001: 额度用完",
            "upstream 10001: 您的使用量已超出频率限制",
            "upstream 10001: token 不足",
        ];
        for s in samples {
            assert!(quota_fault(s).is_some(), "expected quota match: {s}");
        }
    }

    #[test]
    fn quota_fault_ignores_ordinary_errors() {
        // 普通错误绝不能被误判为额度耗尽，否则会错误弹出"用积分继续"。
        for s in [
            "upstream 401: invalid api key",
            "upstream 404: model not found",
            "upstream 20000: 服务内部错误",
            "upstream transport error: connection reset",
            "upstream 16004: some other code",
            "upstream 60040: retired code",
        ] {
            assert!(quota_fault(s).is_none(), "must not be treated as quota: {s}");
        }
    }

    #[test]
    fn quota_fault_recognizes_upstream_6004_and_keeps_human_text() {
        // 实测上游免费模型频控：HTTP 429 + {"code":6004,"msg":"..."}。
        let raw = "upstream HTTP 429: {\"code\":6004,\"msg\":\"您的使用量已超出频率限制，将在 2026-12-17 11:41:29 UTC+8 重置，您也可以切换其他模型继续使用。\",\"requestId\":\"x\",\"resetAt\":1797478889}";
        let msg = quota_fault(raw).expect("6004 must be treated as quota exhaustion");
        assert!(msg.contains("您的使用量已超出频率限制"), "human text kept: {msg}");
        assert!(!msg.contains("\"code\""), "JSON envelope stripped: {msg}");
        // 裸数字 token 6004 / SSE error frame 同样要中。
        assert!(quota_fault("upstream code 6004: rate limited").is_some());
        assert!(quota_fault("upstream 429: {\"code\":6004}").is_some());
    }

    #[test]
    fn extract_paid_switches_reads_rate_limit_cap_lines() {
        let payload = json!({
            "data": {
                "productFeaturesConfig": {
                    "ModelRateLimitCap": {
                        "lines": [
                            {"freeId": "hy4flash-free", "paidId": "hy4flash", "displayName": "Hy4 flash", "allowPaidSwitch": true},
                            {"freeId": "a-free", "paidId": "a-paid", "allowPaidSwitch": false},
                            {"freeId": "same", "paidId": "same"},
                            {"freeId": "no-paid"}
                        ]
                    }
                }
            }
        });
        let out = extract_paid_switches(&payload);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["free_id"], "hy4flash-free");
        assert_eq!(out[0]["paid_id"], "hy4flash");
        assert_eq!(out[0]["display_name"], "Hy4 flash");
    }

    #[test]
    fn extract_paid_switches_is_empty_without_feature_config() {
        assert!(extract_paid_switches(&json!({"data": {"models": []}})).is_empty());
    }
}

#[cfg(test)]
mod model_filter_tests {
    use super::*;

    fn sample_config() -> Value {
        json!({
            "data": {
                "models": [
                    {"id": "fast-model", "name": "快速", "maxInputTokens": 300000, "maxOutputTokens": 48000,
                     "supportsImages": true, "supportsToolCall": true, "supportsReasoning": true,
                     "reasoning": {"effort": "medium", "summary": "auto"}},
                    {"id": "hy4std", "name": "Hy4", "maxInputTokens": 960000, "maxOutputTokens": 64000,
                     "contextWindow": {"defaultLength": 300000, "supportedLengths": [300000, 960000]},
                     "supportsReasoning": true,
                     "reasoning": {"defaultEffort": "high", "supportedEfforts": ["high"], "canDisableThinking": false}},
                    {"id": "ctx-only", "name": "Ctx Only", "maxOutputTokens": 4096,
                     "contextWindow": {"defaultLength": 128000}, "supportsToolCall": true},
                    {"id": "codewise-rewrite", "name": "rewrite", "maxOutputTokens": 256},
                    {"id": "completion-gf", "name": "completion-gf", "maxOutputTokens": 8192},
                    {"id": "nes-a4", "name": "nes", "maxOutputTokens": 8192},
                    {"id": "hunyuan-image-alpha", "name": "img", "maxOutputTokens": 8192, "tags": ["text-to-image"]},
                    {"id": "kling-video-v3", "name": "vid", "maxOutputTokens": 8192, "tags": ["text-to-video", "image-to-video"]},
                    {"id": "wb-lite", "name": "wb-lite", "maxOutputTokens": 8192, "disabled": true},
                    {"id": "tiny", "name": "tiny", "maxOutputTokens": 256}
                ],
                "agents": [{
                    "name": "cli",
                    "models": ["fast-model", "codewise-rewrite", "hunyuan-image-alpha", "wb-lite", "hy4std", "ctx-only", "auto"]
                }]
            }
        })
    }

    #[test]
    fn menu_is_preferred_and_non_chat_entries_are_dropped() {
        let (models, source) = extract_models(&sample_config());
        assert_eq!(source, "menu");
        let ids: Vec<&str> = models.iter().filter_map(|m| m.get("id").and_then(Value::as_str)).collect();
        assert_eq!(ids, vec!["fast-model", "hy4std", "ctx-only"]);
        for m in &models {
            let id = m.get("id").and_then(Value::as_str).unwrap_or("");
            assert!(!id.starts_with("codewise-") && !id.starts_with("completion-") && !id.starts_with("nes-"));
            assert_ne!(id, "hunyuan-image-alpha");
            assert_ne!(id, "wb-lite");
        }
    }

    #[test]
    fn catalog_entries_keep_capabilities_and_context_fallback() {
        let (models, _) = extract_models(&sample_config());
        let fast = &models[0];
        assert_eq!(fast["name"], "快速");
        assert_eq!(fast["context_window"], 300000);
        assert_eq!(fast["max_output_tokens"], 48000);
        assert_eq!(fast["supports_images"], true);
        assert_eq!(fast["supports_tool_call"], true);
        assert_eq!(fast["supports_reasoning"], true);
        assert_eq!(fast["reasoning_config"]["adapter"], "openai_reasoning_effort");
        let hy4 = &models[1];
        assert_eq!(hy4["context_window"], 960000);
        let ctx_only = &models[2];
        assert_eq!(ctx_only["context_window"], 128000);
        assert_eq!(ctx_only["supports_tool_call"], true);
    }

    #[test]
    fn falls_back_to_catalog_when_menu_missing() {
        let payload = json!({
            "data": {"models": [
                {"id": "b-model", "name": "B"},
                {"id": "a-model", "name": "A"},
                {"id": "codewise-jump", "name": "jump", "maxOutputTokens": 256},
                {"id": "minimax-video-h3", "name": "video", "tags": ["text-to-video"]}
            ]}
        });
        let (models, source) = extract_models(&payload);
        assert_eq!(source, "catalog");
        let ids: Vec<&str> = models.iter().filter_map(|m| m.get("id").and_then(Value::as_str)).collect();
        assert_eq!(ids, vec!["b-model", "a-model"]);
    }

    #[test]
    fn enterprise_agents_only_payload_is_supported() {
        let payload = json!({"data": {"agents": [{"name": "cli", "models": ["m1", "auto-chat", "m2"]}]}});
        let (models, source) = extract_models(&payload);
        assert_eq!(source, "menu");
        let ids: Vec<&str> = models.iter().filter_map(|m| m.get("id").and_then(Value::as_str)).collect();
        assert_eq!(ids, vec!["m1", "m2"]);
        assert_eq!(models[0]["name"], "m1");
    }

    #[test]
    fn unknown_menu_id_gets_minimal_entry() {
        let payload = json!({"data": {"models": [{"id": "known", "name": "Known"}], "agents": [{"models": ["known", "extra"]}]}});
        let (models, source) = extract_models(&payload);
        assert_eq!(source, "menu");
        let ids: Vec<&str> = models.iter().filter_map(|m| m.get("id").and_then(Value::as_str)).collect();
        assert_eq!(ids, vec!["known", "extra"]);
    }

    #[test]
    fn dedup_keeps_menu_order() {
        let mut models = vec![json!({"id": "z"}), json!({"id": "a"}), json!({"id": "z"})];
        dedup_models(&mut models);
        let ids: Vec<&str> = models.iter().filter_map(|m| m.get("id").and_then(Value::as_str)).collect();
        assert_eq!(ids, vec!["z", "a"]);
    }
}

#[cfg(test)]
mod credit_summary_tests {
    use super::*;

    fn sample_payload() -> Value {
        json!({
            "data": {
                "Packages": [
                    {"PackageCode": "TCACA_code_007_nzdH5h4Nl0", "CycleTotalCapacity": "3406",
                     "CycleRemainCapacity": "206.37000086", "CycleUsedCapacity": "3199.62999914",
                     "CapacityUnit": "credits", "TotalCount": 53},
                    {"PackageCode": "TCACA_code_008_cfWoLwvjU4", "CycleTotalCapacity": "500",
                     "CycleRemainCapacity": "0", "CycleUsedCapacity": "500",
                     "CapacityUnit": "credits", "TotalCount": 1}
                ],
                "TotalCredits": "206.37000086",
                "SubscriptionPackageName": "体验版",
                "IsPaidUser": false,
                "CreditGroups": [
                    {"Kind": "plan_base", "Name": "套餐基础积分", "CycleTotalCapacity": "500",
                     "CycleRemainCapacity": "0", "CycleUsedCapacity": "500", "TotalCount": 1},
                    {"Kind": "plan_bonus", "Name": "套餐赠送积分", "CycleTotalCapacity": "0",
                     "CycleRemainCapacity": "0", "CycleUsedCapacity": "0", "TotalCount": 0},
                    {"Kind": "addon", "Name": "购买积分", "CycleTotalCapacity": "0",
                     "CycleRemainCapacity": "0", "CycleUsedCapacity": "0", "TotalCount": 0},
                    {"Kind": "benefit", "Name": "平台奖励积分", "CycleTotalCapacity": "3406",
                     "CycleRemainCapacity": "206.37000086", "CycleUsedCapacity": "3199.62999914", "TotalCount": 53}
                ]
            }
        })
    }

    #[test]
    fn packages_get_readable_names_from_groups() {
        let summary = credit_summary(&sample_payload(), &json!({"nickname": "纸鹤"}));
        let res = summary["resources"].as_array().unwrap();
        assert_eq!(res.len(), 2);
        assert_eq!(res[0]["name"], "平台奖励积分");
        assert_eq!(res[0]["kind"], "benefit");
        assert!((res[0]["used"].as_f64().unwrap() - 3199.62999914).abs() < 1e-6);
        assert_eq!(res[0]["count"].as_f64(), Some(53.0));
        assert_eq!(res[1]["name"], "套餐基础积分");
        assert_eq!(res[1]["kind"], "plan_base");
    }

    #[test]
    fn totals_used_and_subscription_are_derived() {
        let summary = credit_summary(&sample_payload(), &json!({}));
        assert!((summary["total_remaining"].as_f64().unwrap() - 206.37000086).abs() < 1e-6);
        assert_eq!(summary["total_capacity"], 3906.0);
        assert!((summary["total_used"].as_f64().unwrap() - 3699.62999914).abs() < 1e-6);
        assert_eq!(summary["subscription"], "体验版");
        let groups = summary["groups"].as_array().unwrap();
        assert_eq!(groups.len(), 4);
        assert_eq!(groups[0]["name"], "套餐基础积分");
    }

    #[test]
    fn falls_back_to_groups_when_packages_missing() {
        let payload = json!({
            "data": {
                "CreditGroups": [
                    {"Kind": "plan_base", "Name": "套餐基础积分", "CycleTotalCapacity": "100",
                     "CycleRemainCapacity": "40"},
                    {"Kind": "benefit", "Name": "平台奖励积分", "CycleTotalCapacity": "50",
                     "CycleRemainCapacity": "10"}
                ]
            }
        });
        let summary = credit_summary(&payload, &json!({}));
        assert_eq!(summary["resources"].as_array().unwrap().len(), 0);
        assert_eq!(summary["total_capacity"], 150.0);
        assert_eq!(summary["total_remaining"], 50.0);
        assert_eq!(summary["total_used"], 100.0);
    }
}

/// Probe a local Ollama daemon (`http://127.0.0.1:11434`) and list its models.
pub fn detect_ollama() -> Result<Value, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(3))
        .build();
    let resp = agent
        .get("http://127.0.0.1:11434/api/tags")
        .call()
        .map_err(|e| format!("未检测到本机 Ollama 服务（127.0.0.1:11434）：{e}"))?;
    let payload: Value = resp
        .into_json()
        .map_err(|e| format!("Ollama 返回无法解析：{e}"))?;
    let models: Vec<Value> = payload
        .get("models")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|m| {
                    let name = m.get("name").and_then(Value::as_str)?;
                    let mut size = m.get("size").cloned().unwrap_or(Value::Null);
                    if size.is_null() {
                        size = m.get("details").cloned().unwrap_or(Value::Null);
                    }
                    Some(json!({"id": name, "name": name, "size": size}))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({
        "ok": true,
        "base_url": "http://127.0.0.1:11434/v1",
        "models": models,
        "count": models.len(),
    }))
}

#[cfg(test)]
mod security_rules_header_tests {
    use super::*;

    fn signed_in_account() -> Value {
        json!({
            "variant": "domestic",
            "access_token": "secret-token-do-not-leak",
            "uid": "user-123",
            "domain": "corp.example.com",
        })
    }

    #[test]
    fn custom_rules_url_never_carries_account_credentials() {
        let h = security_rules_headers(&signed_in_account(), true);
        // No credential-bearing header may be sent to a user-supplied host.
        assert!(!h.contains_key("Authorization"), "{h:?}");
        assert!(!h.contains_key("X-User-Id"), "{h:?}");
        assert!(!h.contains_key("X-Domain"), "{h:?}");
        assert!(!h.values().any(|v| v.contains("secret-token-do-not-leak")), "{h:?}");
        // Neutral request headers are still present.
        assert!(h.contains_key("Accept"));
        assert!(h.contains_key("User-Agent"));
    }

    #[test]
    fn official_rules_url_keeps_full_credentials() {
        let h = security_rules_headers(&signed_in_account(), false);
        assert_eq!(h.get("Authorization").map(String::as_str), Some("Bearer secret-token-do-not-leak"));
        assert_eq!(h.get("X-User-Id").map(String::as_str), Some("user-123"));
        assert_eq!(h.get("X-Domain").map(String::as_str), Some("corp.example.com"));
    }
}
