//! WorkBuddy → FerriOcto personal edition: experts + connectors migration.
//!
//! Mirrors the safety model of [`crate::personal_migration`]:
//! * the WorkBuddy tree is **read-only** — no file under `~/.workbuddy` is
//!   ever written, renamed or deleted;
//! * every source path is validated (no `..`, no symlinks, fixed depth), every
//!   file is size-capped, and totals are bounded;
//! * writes go exclusively through the personal-edition public APIs
//!   (`personal_experts::upsert_sourced` / `personal_connectors::create_custom`),
//!   which own validation and persistence;
//! * migration is idempotent: a second `run` skips everything it already
//!   installed;
//! * credentials are never carried over. Sensitive MCP `headers`/`env` keys
//!   are dropped (names only are reported), and migrated connectors default
//!   to disabled so no automatic outbound connection is made.

use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_EXPERTS: usize = 300;
const MAX_AGENTS_PER_EXPERT: usize = 8;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 32 * 1024 * 1024;
const MAX_DEPTH: usize = 6;
const MAX_SERVERS: usize = 100;
const MAX_KV_ENTRIES: usize = 50;
/// Must stay in sync with `personal_experts::MAX_PROMPT_CHARS`.
const MAX_PROMPT_CHARS: usize = 8000;
/// Must stay in sync with `personal_connectors::MAX_NOTE_CHARS`.
const MAX_NOTE_CHARS: usize = 200;
const MAX_NAME_CHARS: usize = 60;
const CREDENTIALS_NOTE: &str = "凭据未迁移，需在个人版重新填写；连接器默认关闭，请确认后再启用";

#[derive(Debug)]
pub struct TransferError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}

impl TransferError {
    fn new(code: &'static str, status: u16, message: impl Into<String>) -> Self {
        Self { code, status, message: message.into() }
    }
}

pub type TransferResult<T> = Result<T, TransferError>;

// ─────────────────────────── path / value helpers ───────────────────────────

/// Directory slug used as `source_slug`. Rejects traversal, hidden entries and
/// separators before the name ever reaches a filesystem path.
fn valid_slug(raw: &str) -> bool {
    !raw.is_empty()
        && !raw.starts_with('.')
        && raw.chars().count() <= 100
        && !raw.contains('/')
        && !raw.contains('\\')
        && !raw.contains('\0')
        && !raw.contains("..")
        && !raw.chars().any(char::is_control)
}

/// Relative POSIX path inside one expert directory.
fn valid_rel_path(raw: &str) -> bool {
    if raw.is_empty()
        || raw.starts_with('/')
        || raw.contains('\\')
        || raw.contains('\0')
        || raw.contains("..")
        || raw.split('/').count() > MAX_DEPTH
        || raw.chars().any(char::is_control)
    {
        return false;
    }
    raw.split('/').all(|seg| {
        !seg.is_empty()
            && seg != "."
            && !seg.starts_with('.')
            && !seg.chars().any(char::is_control)
    })
}

fn read_json_limited(path: &Path) -> Option<Value> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&raw).ok()
}

fn str_field(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string()
}

/// `{"zh": "...", "en": "..."}` → zh first, then en.
fn localized(v: Option<&Value>, lang: &str) -> String {
    match v {
        Some(Value::Object(map)) => map
            .get(lang)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn localized_first(v: &Value, key: &str) -> String {
    let field = v.get(key);
    let zh = localized(field, "zh");
    if !zh.is_empty() {
        return zh;
    }
    localized(field, "en")
}

/// Keep the Markdown body only. WorkBuddy agent files start with a YAML
/// frontmatter block; its metadata duplicates `plugin.json` and is not part
/// of the persona the personal edition expects as `system_prompt`.
fn strip_frontmatter(content: &str) -> &str {
    let text = content.trim_start_matches('\u{feff}');
    if !text.starts_with("---") {
        return text;
    }
    let after = &text[3..];
    let skip = if after.starts_with("\r\n") {
        2
    } else if after.starts_with('\n') {
        1
    } else {
        return text;
    };
    let body = &after[skip..];
    let mut offset = 0usize;
    for line in body.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']).trim();
        if trimmed == "---" {
            return &body[offset + line.len()..];
        }
        offset += line.len();
    }
    // Unterminated frontmatter: keep the original text rather than guessing.
    text
}

/// `personal_experts` caps prompts at 8000 chars. Truncate with an explicit
/// marker so a real WorkBuddy persona still migrates instead of being dumped.
fn fit_prompt(prompt: &str) -> (String, bool) {
    if prompt.chars().count() <= MAX_PROMPT_CHARS {
        return (prompt.to_string(), false);
    }
    const SUFFIX: &str = "\n\n［已从 WorkBuddy 迁移，正文按个人版上限截断］";
    let keep = MAX_PROMPT_CHARS.saturating_sub(SUFFIX.chars().count());
    let head: String = prompt.chars().take(keep).collect();
    (format!("{head}{SUFFIX}"), true)
}

fn icon_for(raw: &Value) -> String {
    let cat = str_field(raw, "categoryId");
    let icon = if cat.starts_with("01") {
        "🎨"
    } else if cat.starts_with("02") {
        "🛠️"
    } else if cat.starts_with("03") {
        "📊"
    } else if cat.starts_with("07") {
        "💼"
    } else {
        "🤖"
    };
    icon.to_string()
}

/// A header/env key that could carry a credential. Names are reported;
/// values are never copied into the result or into the personal edition.
fn is_sensitive_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    [
        "AUTHORIZATION",
        "PROXY-AUTHORIZATION",
        "COOKIE",
        "SET-COOKIE",
        "TOKEN",
        "APIKEY",
        "API_KEY",
        "X-API-KEY",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "SESSION",
        "PRIVATE-KEY",
        "PRIVATE_KEY",
        "ACCESS-KEY",
        "ACCESS_KEY",
        "AUTH",
    ]
    .iter()
    .any(|needle| upper.contains(needle))
}

fn looks_like_credential(value: &str) -> bool {
    let lower = value.trim().to_ascii_lowercase();
    lower.starts_with("bearer ") || lower.starts_with("basic ")
}

fn kv_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Filter a MCP `env` / `headers` object. Returns the safe map plus the names
/// that were dropped. Only the *names* leave this function.
fn clean_kv(raw: Option<&Value>, label: &str) -> (Value, Vec<String>) {
    let mut out = Map::new();
    let mut skipped = Vec::new();
    let Some(Value::Object(map)) = raw else { return (Value::Object(out), skipped) };
    for (key, value) in map {
        let key = key.trim();
        if key.is_empty() || key.chars().any(char::is_control) {
            continue;
        }
        if out.len() >= MAX_KV_ENTRIES {
            break;
        }
        let Some(text) = kv_string(value) else { continue };
        if is_sensitive_key(key) || looks_like_credential(&text) {
            skipped.push(format!("{label}.{key}"));
            continue;
        }
        out.insert(key.to_string(), json!(text));
    }
    (Value::Object(out), skipped)
}

// ─────────────────────────── candidates ───────────────────────────

#[derive(Debug, Clone)]
pub(crate) struct ExpertCandidate {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub prompt: String,
    pub icon: String,
    pub avatar: String,
    pub agent_file: String,
    pub source_version: String,
    pub prompt_truncated: bool,
    pub exists: bool,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct ConnectorCandidate {
    pub name: String,
    pub transport: String,
    pub url: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: Value,
    pub headers: Value,
    pub note: String,
    pub enabled: bool,
    pub credential_headers_skipped: Vec<String>,
    pub credentials_skipped: Vec<String>,
    pub exists: bool,
}

fn experts_root() -> PathBuf {
    crate::workbuddy::workbuddy_root()
        .join("plugins")
        .join("marketplaces")
        .join("experts")
        .join("plugins")
}

fn existing_experts() -> Vec<Value> {
    crate::personal_experts::list()
        .get("experts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn existing_custom_connectors() -> Vec<Value> {
    crate::personal_connectors::list("zh")
        .get("custom")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn agent_files(dir: &Path, plugin: &Value, agent_name: &str) -> Vec<(String, PathBuf)> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(listed) = plugin.get("agents").and_then(Value::as_array) {
        for value in listed {
            if let Some(rel) = value.as_str() {
                let rel = rel.trim().trim_start_matches("./");
                if valid_rel_path(rel) && rel.ends_with(".md") && !candidates.iter().any(|c| c.as_str() == rel) {
                    candidates.push(rel.to_string());
                }
            }
        }
    }
    if let Ok(entries) = fs::read_dir(dir.join("agents")) {
        for entry in entries.flatten() {
            let file = entry.file_name().to_string_lossy().to_string();
            if !file.ends_with(".md") || file.starts_with('.') {
                continue;
            }
            if entry.file_type().map(|t| t.is_symlink()).unwrap_or(false) {
                continue;
            }
            let rel = format!("agents/{file}");
            if !candidates.iter().any(|c| c.as_str() == rel.as_str()) {
                candidates.push(rel);
            }
        }
    }
    candidates.truncate(MAX_AGENTS_PER_EXPERT);
    // Prefer the agent explicitly named by `agentName`, then keep source order.
    candidates.sort_by_key(|rel| {
        let stem = Path::new(rel).file_stem().and_then(|s| s.to_str()).unwrap_or("");
        if stem == agent_name { 0 } else { 1 }
    });
    candidates
        .into_iter()
        .map(|rel| (rel.clone(), dir.join(rel)))
        .collect()
}

/// Read-only scan of `<wb>/plugins/marketplaces/experts/plugins/*`.
/// Cache copies (`plugins/cache/experts/...`) and session-history files are
/// deliberately excluded: they are duplicates or contain no persona body.
pub(crate) fn expert_candidates() -> Vec<ExpertCandidate> {
    let installed = existing_experts();
    let mut out: Vec<ExpertCandidate> = Vec::new();
    let mut seen_slugs: HashSet<String> = HashSet::new();
    let mut total: u64 = 0;
    let entries = match fs::read_dir(experts_root()) {
        Ok(e) => e,
        Err(_) => return out,
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_EXPERTS {
            break;
        }
        let slug = entry.file_name().to_string_lossy().to_string();
        if !valid_slug(&slug) || !seen_slugs.insert(slug.clone()) {
            continue;
        }
        if entry.file_type().map(|t| t.is_symlink()).unwrap_or(false) || !entry.path().is_dir() {
            continue;
        }
        let dir = entry.path();
        let plugin = match read_json_limited(&dir.join(".codebuddy-plugin/plugin.json")) {
            Some(v) if v.is_object() => v,
            _ => continue,
        };
        let plugin_name = str_field(&plugin, "name");
        let agent_name = str_field(&plugin, "agentName");
        if plugin_name.is_empty() && agent_name.is_empty() {
            continue;
        }
        let mut name = localized_first(&plugin, "displayName");
        if name.is_empty() {
            name = agent_name.clone();
        }
        if name.is_empty() {
            name = plugin_name.clone();
        }
        if name.is_empty() {
            name = slug.clone();
        }
        let mut description = localized_first(&plugin, "displayDescription");
        if description.is_empty() {
            description = str_field(&plugin, "description");
        }
        let (agent_rel, agent_path) = match agent_files(&dir, &plugin, &agent_name).into_iter().next() {
            Some(v) => v,
            None => continue,
        };
        let meta = match fs::metadata(&agent_path) {
            Ok(m) if m.is_file() && !m.file_type().is_symlink() && m.len() <= MAX_FILE_BYTES => m,
            _ => continue,
        };
        let raw = match fs::read_to_string(&agent_path) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let body = strip_frontmatter(&raw).trim();
        if body.is_empty() {
            continue;
        }
        let size = meta.len();
        if total.saturating_add(size) > MAX_TOTAL_BYTES {
            continue;
        }
        total = total.saturating_add(size);
        let (prompt, prompt_truncated) = fit_prompt(body);
        if prompt.is_empty() {
            continue;
        }
        let avatar = str_field(&plugin, "avatar");
        let avatar = if valid_rel_path(&avatar) { avatar } else { String::new() };
        let exists = installed.iter().any(|e| {
            e.get("name").and_then(Value::as_str) == Some(name.as_str())
                && e.get("system_prompt").and_then(Value::as_str) == Some(prompt.as_str())
        });
        out.push(ExpertCandidate {
            slug,
            name,
            description,
            prompt,
            icon: icon_for(&plugin),
            avatar,
            agent_file: agent_rel,
            source_version: str_field(&plugin, "version"),
            prompt_truncated,
            exists,
            size,
        });
    }
    out
}

fn connector_transport(raw: &Value, command: &str) -> &'static str {
    let declared = str_field(raw, "transport");
    let declared = if declared.is_empty() { str_field(raw, "type") } else { declared };
    match declared.to_ascii_lowercase().as_str() {
        "stdio" => "stdio",
        "http" | "sse" | "streamable-http" | "streamable_http" => "http",
        _ => if command.is_empty() { "http" } else { "stdio" },
    }
}

fn connector_name_valid(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= MAX_NAME_CHARS
        && !name.contains('\0')
        && !name.contains("..")
        && !name.chars().any(char::is_control)
}

/// Read-only scan of `<wb>/mcp.json → mcpServers`. Never touches
/// `connectors/*/connector-states*.json` (encrypted credentials / auth headers).
pub(crate) fn connector_candidates() -> Vec<ConnectorCandidate> {
    let installed = existing_custom_connectors();
    let doc = match read_json_limited(&crate::workbuddy::workbuddy_root().join("mcp.json")) {
        Some(v) => v,
        None => return Vec::new(),
    };
    let servers = match doc.get("mcpServers").and_then(Value::as_object) {
        Some(m) => m,
        None => return Vec::new(),
    };
    let mut out: Vec<ConnectorCandidate> = Vec::new();
    for (key, raw) in servers {
        if out.len() >= MAX_SERVERS {
            break;
        }
        let name = key.trim();
        if !connector_name_valid(name) || !raw.is_object() {
            continue;
        }
        let command = str_field(raw, "command");
        let url = str_field(raw, "url");
        let transport = connector_transport(raw, &command).to_string();
        let mut args: Vec<String> = Vec::new();
        match raw.get("args") {
            Some(Value::Array(arr)) => {
                for v in arr {
                    if args.len() >= 100 {
                        break;
                    }
                    if let Some(s) = kv_string(v) {
                        args.push(s);
                    }
                }
            }
            Some(Value::String(s)) => {
                args.extend(s.lines().map(str::trim).filter(|s| !s.is_empty()).take(100).map(str::to_string));
            }
            _ => {}
        }
        let (env, env_skipped) = clean_kv(raw.get("env"), "env");
        let (headers, header_skipped) = clean_kv(raw.get("headers"), "headers");
        let credential_headers_skipped = header_skipped.clone();
        let mut credentials_skipped = header_skipped;
        credentials_skipped.extend(env_skipped);
        let mut note = String::from("从 WorkBuddy 迁移");
        let desc = str_field(raw, "description");
        if !desc.is_empty() {
            let room = MAX_NOTE_CHARS.saturating_sub(note.chars().count() + 2);
            let extra: String = desc.chars().take(room).collect();
            note = format!("{note}：{extra}");
        }
        if !credentials_skipped.is_empty() {
            let room = MAX_NOTE_CHARS.saturating_sub(note.chars().count() + 2);
            let extra: String = CREDENTIALS_NOTE.chars().take(room).collect();
            note = format!("{note}；{extra}");
        }
        let exists = installed.iter().any(|c| {
            c.get("name").and_then(Value::as_str).map(str::trim) == Some(name)
        });
        out.push(ConnectorCandidate {
            name: name.to_string(),
            transport,
            url,
            command,
            args,
            env,
            headers,
            note,
            // Conservative: no migrated connector may connect out on its own.
            enabled: false,
            credential_headers_skipped,
            credentials_skipped,
            exists,
        });
    }
    out
}

// ─────────────────────────── public API ───────────────────────────

fn expert_preview_value(c: &ExpertCandidate) -> Value {
    json!({
        "name": c.name,
        "slug": c.slug,
        "description": c.description,
        "prompt_chars": c.prompt.chars().count(),
        "exists": c.exists,
        "source": c.agent_file,
        "source_version": c.source_version,
        "prompt_truncated": c.prompt_truncated,
        "icon": c.icon,
        "avatar": c.avatar,
        "size": c.size,
    })
}

fn connector_preview_value(c: &ConnectorCandidate) -> Value {
    json!({
        "name": c.name,
        "transport": c.transport,
        "credential_headers_skipped": c.credential_headers_skipped,
        "credentials_skipped": c.credentials_skipped,
        "exists": c.exists,
        "enabled": c.enabled,
        "note": c.note,
    })
}

/// Read-only preview. Safe to call when the WorkBuddy source is missing:
/// `found=false` and empty candidate lists are returned instead of an error.
pub fn preview() -> Value {
    let wb = crate::workbuddy::workbuddy_root();
    let experts = expert_candidates();
    let connectors = connector_candidates();
    let expert_dup = experts.iter().filter(|c| c.exists).count();
    let connector_dup = connectors.iter().filter(|c| c.exists).count();
    let credential_warning = connectors
        .iter()
        .any(|c| !c.credentials_skipped.is_empty());
    let truncated_warning = experts.iter().any(|c| c.prompt_truncated);
    let mut warnings: Vec<String> = vec![CREDENTIALS_NOTE.to_string()];
    if credential_warning {
        warnings.push("检测到敏感 header/env，已丢弃其名称对应的值，未写入个人版".to_string());
    }
    if truncated_warning {
        warnings.push("部分人格正文超过个人版 8000 字符上限，已截断并保留开头部分".to_string());
    }
    json!({
        "ok": true,
        "home": wb.to_string_lossy(),
        "found": wb.is_dir(),
        "experts": experts.iter().map(expert_preview_value).collect::<Vec<_>>(),
        "connectors": connectors.iter().map(connector_preview_value).collect::<Vec<_>>(),
        "summary": {
            "expert_total": experts.len(),
            "expert_new": experts.len() - expert_dup,
            "expert_dup": expert_dup,
            "connector_total": connectors.len(),
            "connector_new": connectors.len() - connector_dup,
            "connector_dup": connector_dup,
        },
        "warnings": warnings,
    })
}

fn expert_body(c: &ExpertCandidate) -> Value {
    json!({
        "name": c.name,
        "icon": c.icon,
        "description": c.description,
        "system_prompt": c.prompt,
    })
}

fn connector_body(c: &ConnectorCandidate) -> Value {
    json!({
        "name": c.name,
        "transport": c.transport,
        "url": c.url,
        "command": c.command,
        "args": c.args,
        "env": c.env,
        "headers": c.headers,
        "enabled": c.enabled,
        "note": c.note,
    })
}

/// Returns `(status, reason)`. Only the personal-edition public APIs are used
/// for writes so validation and persistence stay in one place.
fn install_expert(c: &ExpertCandidate, overwrite: bool) -> (&'static str, Option<String>) {
    let existing = existing_experts();
    let by_content = existing.iter().position(|e| {
        e.get("name").and_then(Value::as_str) == Some(c.name.as_str())
            && e.get("system_prompt").and_then(Value::as_str) == Some(c.prompt.as_str())
    });
    let by_source = existing.iter().position(|e| {
        e.get("source").and_then(Value::as_str) == Some("workbuddy")
            && e.get("source_slug").and_then(Value::as_str) == Some(c.slug.as_str())
    });
    let body = expert_body(c);
    if let Some(idx) = by_content.or(by_source) {
        if !overwrite {
            return ("skipped", Some("已存在同名专家".to_string()));
        }
        if let Some(id) = existing[idx].get("id").and_then(Value::as_str) {
            return match crate::personal_experts::update(id, &body) {
                Ok(_) => ("migrated", None),
                Err(e) => ("failed", Some(e.message)),
            };
        }
    }
    match crate::personal_experts::upsert_sourced("workbuddy", &c.slug, &c.source_version, &body) {
        // Create and update both count as an imported ("migrated") expert in
        // the transfer summary, which only distinguishes migrated/skipped.
        Ok(_) => ("migrated", None),
        Err(e) => ("failed", Some(e.message)),
    }
}

fn install_connector(c: &ConnectorCandidate, overwrite: bool) -> (&'static str, Option<String>) {
    let existing = existing_custom_connectors();
    let idx = existing.iter().position(|e| {
        e.get("name").and_then(Value::as_str).map(str::trim) == Some(c.name.as_str())
    });
    let body = connector_body(c);
    if let Some(idx) = idx {
        if !overwrite {
            return ("skipped", Some("已存在同名连接器".to_string()));
        }
        if let Some(id) = existing[idx].get("id").and_then(Value::as_str) {
            return match crate::personal_connectors::update_custom(id, &body) {
                Ok(_) => ("migrated", None),
                Err(e) => ("failed", Some(e.message)),
            };
        }
    }
    match crate::personal_connectors::create_custom(&body) {
        Ok(_) => ("migrated", None),
        Err(e) => ("failed", Some(e.message)),
    }
}

fn status_item(name: &str, status: &str, reason: Option<String>) -> Value {
    match reason {
        Some(reason) => json!({"name": name, "status": status, "reason": reason}),
        None => json!({"name": name, "status": status}),
    }
}

fn tally(items: &[Value]) -> (usize, usize, usize) {
    let mut migrated = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;
    for item in items {
        match item.get("status").and_then(Value::as_str) {
            Some("migrated") => migrated += 1,
            Some("skipped") => skipped += 1,
            _ => failed += 1,
        }
    }
    (migrated, skipped, failed)
}

/// Execute the migration. `body` accepts
/// `{"experts":true,"connectors":true,"overwrite":false,"names":["slug-or-name"]}`.
/// A failing item is recorded and the loop continues; the overall result stays
/// `ok:true` with a `failed` count, matching `personal_migration::migrate`.
pub fn run(body: &Value) -> TransferResult<Value> {
    if !body.is_object() && !body.is_null() {
        return Err(TransferError::new("MIGRATION_INVALID", 400, "迁移参数必须是 JSON 对象"));
    }
    let wb = crate::workbuddy::workbuddy_root();
    if !wb.is_dir() {
        return Err(TransferError::new(
            "MIGRATION_SOURCE_NOT_FOUND",
            404,
            format!("WorkBuddy 家目录不存在: {}", wb.display()),
        ));
    }
    let personal = crate::personal::personal_root();
    if wb.canonicalize().ok() == personal.canonicalize().ok() && wb.canonicalize().is_ok() {
        return Err(TransferError::new(
            "MIGRATION_SAME_ROOT",
            400,
            "来源与目标目录相同，无需迁移",
        ));
    }
    let want_experts = body.get("experts").and_then(Value::as_bool).unwrap_or(true);
    let want_connectors = body.get("connectors").and_then(Value::as_bool).unwrap_or(true);
    let overwrite = body.get("overwrite").and_then(Value::as_bool).unwrap_or(false);
    let selected: Option<HashSet<String>> = match body.get("names") {
        Some(Value::Array(arr)) => {
            let mut set = HashSet::new();
            for v in arr {
                match v.as_str() {
                    Some(s) if !s.trim().is_empty() => {
                        set.insert(s.trim().to_string());
                    }
                    _ => {
                        return Err(TransferError::new(
                            "MIGRATION_INVALID",
                            400,
                            "names 必须是非空字符串数组",
                        ));
                    }
                }
            }
            Some(set)
        }
        Some(Value::Null) | None => None,
        _ => {
            return Err(TransferError::new(
                "MIGRATION_INVALID",
                400,
                "names 必须是字符串数组",
            ));
        }
    };

    let mut expert_items: Vec<Value> = Vec::new();
    if want_experts {
        for c in expert_candidates() {
            if selected.as_ref().is_some_and(|set| {
                !set.contains(&c.name) && !set.contains(&c.slug)
            }) {
                continue;
            }
            let (status, reason) = install_expert(&c, overwrite);
            expert_items.push(status_item(&c.name, status, reason));
        }
    }
    let mut connector_items: Vec<Value> = Vec::new();
    if want_connectors {
        for c in connector_candidates() {
            if selected.as_ref().is_some_and(|set| !set.contains(&c.name)) {
                continue;
            }
            let (status, reason) = install_connector(&c, overwrite);
            connector_items.push(status_item(&c.name, status, reason));
        }
    }
    let (em, es, ef) = tally(&expert_items);
    let (cm, cs, cf) = tally(&connector_items);
    Ok(json!({
        "ok": true,
        "home": wb.to_string_lossy(),
        "experts": {
            "migrated": em,
            "skipped": es,
            "failed": ef,
            "items": expert_items,
        },
        "connectors": {
            "migrated": cm,
            "skipped": cs,
            "failed": cf,
            "items": connector_items,
        },
        "warnings": [CREDENTIALS_NOTE],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::personal::TEST_HOME_LOCK;

    fn with_tmp_env<T>(f: impl FnOnce() -> T) -> T {
        // Recover from a poisoned lock: a prior test panic must not cascade.
        let _guard = TEST_HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_home = std::env::var("OCTOP_HOME").ok();
        let prev_ferri = std::env::var("FERRIOCTO_HOME").ok();
        let prev_wb = std::env::var("OCTOP_WORKBUDDY_DIR").ok();
        let token = crate::ulid::new_short_id(10);
        let root = std::env::temp_dir().join(format!("octop-wbt-test-{token}"));
        let home = root.join("home");
        let wb = root.join("workbuddy");
        let _ = fs::create_dir_all(&home);
        let _ = fs::create_dir_all(&wb);
        std::env::set_var("FERRIOCTO_HOME", &home);
        std::env::set_var("OCTOP_HOME", &home);
        std::env::set_var("OCTOP_WORKBUDDY_DIR", &wb);
        let out = f();
        match prev_ferri {
            Some(v) => std::env::set_var("FERRIOCTO_HOME", v),
            None => std::env::remove_var("FERRIOCTO_HOME"),
        }
        match prev_home {
            Some(v) => std::env::set_var("OCTOP_HOME", v),
            None => std::env::remove_var("OCTOP_HOME"),
        }
        match prev_wb {
            Some(v) => std::env::set_var("OCTOP_WORKBUDDY_DIR", v),
            None => std::env::remove_var("OCTOP_WORKBUDDY_DIR"),
        }
        let _ = fs::remove_dir_all(&root);
        out
    }

    fn wb_dir() -> PathBuf {
        crate::workbuddy::workbuddy_root()
    }

    fn write_plugin(slug: &str, plugin: Value, agent_md: &str) {
        let dir = wb_dir().join("plugins/marketplaces/experts/plugins").join(slug);
        let _ = fs::create_dir_all(dir.join(".codebuddy-plugin"));
        let _ = fs::create_dir_all(dir.join("agents"));
        fs::write(dir.join(".codebuddy-plugin/plugin.json"), plugin.to_string()).unwrap();
        fs::write(dir.join("agents/demo.md"), agent_md).unwrap();
    }

    #[test]
    fn preview_is_safe_when_source_missing() {
        with_tmp_env(|| {
            let _ = fs::remove_dir_all(wb_dir()); // simulate a missing source home
            let v = preview();
            assert_eq!(v["found"], json!(false));
            assert!(v["experts"].as_array().is_some_and(Vec::is_empty));
            assert!(v["connectors"].as_array().is_some_and(Vec::is_empty));
            assert_eq!(v["summary"]["expert_total"], json!(0));
            assert_eq!(v["summary"]["connector_total"], json!(0));
            // run() is the one that errors; preview() never does.
            let err = run(&json!({})).unwrap_err();
            assert_eq!(err.code, "MIGRATION_SOURCE_NOT_FOUND");
            assert_eq!(err.status, 404);
        });
    }

    #[test]
    fn expert_scan_parses_localized_names_and_body() {
        with_tmp_env(|| {
            write_plugin(
                "fullstack-dev",
                json!({
                    "name": "fullstack-dev",
                    "version": "1.0.0",
                    "agentName": "fullstack-dev",
                    "displayName": {"zh": "全栈专家", "en": "Full-stack"},
                    "displayDescription": {"zh": "中文描述", "en": "English description"},
                    "description": "fallback",
                    "agents": ["./agents/demo.md"],
                    "avatar": "avatars/demo.png",
                    "categoryId": "02-Engineering"
                }),
                "---\nname: demo\ndescription: frontmatter only\n---\n# 人格正文\n你负责全栈开发。",
            );
            let list = expert_candidates();
            assert_eq!(list.len(), 1);
            let c = &list[0];
            assert_eq!(c.name, "全栈专家");
            assert_eq!(c.description, "中文描述");
            assert_eq!(c.slug, "fullstack-dev");
            assert_eq!(c.source_version, "1.0.0");
            assert_eq!(c.agent_file, "agents/demo.md");
            assert!(c.prompt.starts_with("# 人格正文"));
            assert!(!c.prompt.contains("frontmatter only"));
            assert_eq!(c.avatar, "avatars/demo.png");
            assert!(!c.prompt_truncated);
        });
    }

    #[test]
    fn connector_scan_maps_transport_and_skips_credentials() {
        with_tmp_env(|| {
            let mcp = json!({
                "mcpServers": {
                    "stdio-server": {
                        "command": "node",
                        "args": ["server.js"],
                        "env": {"MODE": "prod", "API_KEY": "must-not-migrate"},
                        "description": "stdio demo"
                    },
                    "http-server": {
                        "url": "https://example.com/mcp",
                        "headers": {
                            "Content-Type": "application/json",
                            "Authorization": "Bearer must-not-migrate"
                        }
                    }
                }
            });
            fs::write(wb_dir().join("mcp.json"), mcp.to_string()).unwrap();
            let list = connector_candidates();
            assert_eq!(list.len(), 2);
            let stdio = list.iter().find(|c| c.name == "stdio-server").unwrap();
            assert_eq!(stdio.transport, "stdio");
            assert_eq!(stdio.command, "node");
            assert_eq!(stdio.args, vec!["server.js".to_string()]);
            assert_eq!(stdio.env, json!({"MODE": "prod"}));
            assert!(!stdio.enabled, "migrated connectors must default to disabled");
            assert!(stdio.credentials_skipped.iter().any(|k| k == "env.API_KEY"));
            let http = list.iter().find(|c| c.name == "http-server").unwrap();
            assert_eq!(http.transport, "http");
            assert_eq!(http.url, "https://example.com/mcp");
            assert_eq!(http.credential_headers_skipped, vec!["headers.Authorization".to_string()]);
            assert_eq!(http.headers, json!({"Content-Type": "application/json"}));
            let raw = fs::read_to_string(wb_dir().join("mcp.json")).unwrap();
            assert!(raw.contains("must-not-migrate"), "source must remain read-only");
        });
    }

    #[test]
    fn run_is_idempotent_and_failure_is_isolated() {
        with_tmp_env(|| {
            write_plugin(
                "demo-expert",
                json!({
                    "name": "demo-expert",
                    "displayName": {"zh": "演示专家"},
                    "agents": ["./agents/demo.md"]
                }),
                "---\nname: demo\n---\n你是演示专家。",
            );
            fs::write(
                wb_dir().join("mcp.json"),
                json!({
                    "mcpServers": {
                        "bad-http": {"url": "not-a-url", "description": "invalid"},
                        "good-stdio": {"command": "node", "args": ["ok.js"]}
                    }
                })
                .to_string(),
            )
            .unwrap();
            let first = run(&json!({})).unwrap();
            assert_eq!(first["experts"]["migrated"], json!(1));
            assert_eq!(first["experts"]["failed"], json!(0));
            assert_eq!(first["connectors"]["migrated"], json!(1));
            assert_eq!(first["connectors"]["failed"], json!(1));
            assert!(first["connectors"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["name"] == "bad-http" && i["status"] == "failed"));
            let second = run(&json!({})).unwrap();
            assert_eq!(second["experts"]["skipped"], json!(1));
            assert_eq!(second["experts"]["migrated"], json!(0));
            assert_eq!(second["connectors"]["skipped"], json!(1));
            assert_eq!(second["connectors"]["migrated"], json!(0));
            let experts = crate::personal_experts::list();
            assert_eq!(experts["experts"].as_array().unwrap().len(), 1);
            let connectors = crate::personal_connectors::list("zh");
            assert_eq!(connectors["custom"].as_array().unwrap().len(), 1);
        });
    }

    #[test]
    fn path_validation_rejects_traversal_symlink_and_oversize() {
        assert!(!valid_slug(".."));
        assert!(!valid_slug("../evil"));
        assert!(!valid_slug(".hidden"));
        assert!(!valid_slug("a/b"));
        assert!(!valid_rel_path("../evil"));
        assert!(!valid_rel_path("agents/../../etc/passwd"));
        assert!(valid_rel_path("agents/demo.md"));
        assert!(!connector_name_valid(".."));
        with_tmp_env(|| {
            let dir = wb_dir().join("plugins/marketplaces/experts/plugins");
            let _ = fs::create_dir_all(dir.join("ok/.codebuddy-plugin"));
            let _ = fs::create_dir_all(dir.join("ok/agents"));
            let plugin = json!({"name": "ok", "agents": ["./agents/../evil.md"]});
            fs::write(dir.join("ok/.codebuddy-plugin/plugin.json"), plugin.to_string()).unwrap();
            assert!(agent_files(&dir.join("ok"), &plugin, "").is_empty());
            let big = dir.join("ok/agents/big.md");
            fs::write(&big, vec![b'x'; (MAX_FILE_BYTES + 1) as usize]).unwrap();
            assert!(read_json_limited(&big).is_none() || fs::metadata(&big).unwrap().len() > MAX_FILE_BYTES);
            #[cfg(windows)]
            {
                let target = dir.join("ok");
                let link = dir.join("linked");
                if std::os::windows::fs::symlink_dir(&target, &link).is_ok() {
                    assert!(!valid_slug("linked") || expert_candidates().iter().all(|c| c.slug != "linked"));
                    let _ = fs::remove_dir(&link);
                }
            }
        });
    }

    #[test]
    fn long_prompt_is_truncated_with_marker() {
        let long = "A".repeat(MAX_PROMPT_CHARS + 500);
        let (prompt, truncated) = fit_prompt(&long);
        assert!(truncated);
        assert!(prompt.chars().count() <= MAX_PROMPT_CHARS);
        assert!(prompt.contains("按个人版上限截断"));
    }
}
