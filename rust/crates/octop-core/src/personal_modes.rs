//! Agent modes ("聊天模式") for the personal edition.
//!
//! A mode is an agent preset: a tool policy plus a system-prompt fragment.
//! It never switches the model or changes permissions. Three built-in modes
//! (`ptc`, `minimal`, `cordis`) mirror DeepSeek Harness presets and are
//! code constants (read-only, undeletable). User overrides and custom modes
//! live in `<OCTOP_HOME>/modes.json`.
//!
//! Key rules (kept as pure functions so tests can lock them down):
//! - resolve precedence: session mode > global default > builtin `standard`.
//! - a session snapshots its mode on creation; later edits do not affect it.
//! - prompt order: base -> expert -> mode -> security-review (mode only appends).
//! - effective tools = catalog ∩ user-enabled, filtered by policy, then the
//!   6 critical tools are force-unioned back in.
//! - import is atomic: validate every entry before writing anything.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::personal_tool_catalog as catalog;

pub const SCHEMA_VERSION: i64 = 1;
const MODES_FILE: &str = "modes.json";
const DEFAULT_MODE_ID: &str = "standard";
const MAX_MODES: usize = 64;
const MAX_NAME_CHARS: usize = 40;
const MAX_SUMMARY_CHARS: usize = 200;
const MAX_PROMPT_CHARS: usize = 8000;
const MAX_IMPORT_BYTES: usize = 1024 * 1024;
const MAX_TOOL_ROUNDS: i64 = 50;
const CODE_TIMEOUT_MIN_MS: i64 = 1000;
const CODE_TIMEOUT_MAX_MS: i64 = 300_000;

const BUILTIN_IDS: &[&str] = &["standard", "ptc", "minimal", "cordis"];

#[derive(Debug, Clone)]
pub struct ModeError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}

impl ModeError {
    fn new(code: &'static str, status: u16, message: impl Into<String>) -> Self {
        Self { code, status, message: message.into() }
    }
}

impl std::fmt::Display for ModeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

pub type ModeResult<T> = Result<T, ModeError>;

fn err(message: impl Into<String>) -> ModeError {
    ModeError::new("MODE_IMPORT_INVALID", 400, message)
}

fn now_sec() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn modes_file() -> PathBuf {
    crate::personal::personal_root().join(MODES_FILE)
}

fn is_valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() < 2 || bytes.len() > 40 {
        return false;
    }
    let first = bytes[0];
    if !first.is_ascii_lowercase() {
        return false;
    }
    bytes[1..].iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// Built-in modes as JSON values. `standard` is the implicit default preset.
pub fn builtin_modes() -> Vec<Value> {
    vec![
        json!({
            "id": "standard", "name": "标准模式", "builtin": true,
            "origin": "builtin", "summary": "功能完整的编码 Agent，全部可用工具",
            "system_prompt": "",
            "tool_policy": {"strategy": "preset_base", "keep_critical": true, "allow": [], "deny": []},
            "code_mode": {"enabled": false, "runtime": "node", "timeout_ms": 30000},
            "params": {"max_tool_rounds": null, "temperature": null},
            "updated_at": 0,
        }),
        json!({
            "id": "ptc", "name": "PTC 模式", "builtin": true,
            "origin": "builtin", "summary": "用一段脚本编排多步工具调用",
            "system_prompt": "优先用一次脚本完成批量检索或跨文件汇总；脚本失败时回退为逐次工具调用。",
            "tool_policy": {"strategy": "preset_base", "keep_critical": true, "allow": [], "deny": ["workflow_run"]},
            "code_mode": {"enabled": true, "runtime": "node", "timeout_ms": 30000},
            "params": {"max_tool_rounds": 12, "temperature": null},
            "updated_at": 0,
        }),
        json!({
            "id": "minimal", "name": "极简模式", "builtin": true,
            "origin": "builtin", "summary": "只做最小改动，输出简短",
            "system_prompt": "只做被要求的最小改动，输出简短，不写额外说明。",
            "tool_policy": {
                "strategy": "whitelist", "keep_critical": true,
                "allow": ["ls", "read_file", "glob", "grep", "write_todos", "task", "shell", "edit_file"],
                "deny": [],
            },
            "code_mode": {"enabled": false, "runtime": "node", "timeout_ms": 30000},
            "params": {"max_tool_rounds": null, "temperature": null},
            "updated_at": 0,
        }),
        json!({
            "id": "cordis", "name": "创造模式", "builtin": true,
            "origin": "builtin", "summary": "检查运行时能力，用技能或自定义模式补齐",
            "system_prompt": "先检查当前运行时缺少什么能力，再用技能或自定义模式补齐；可试验插件并据此创作新模式。",
            "tool_policy": {"strategy": "preset_base", "keep_critical": true, "allow": [], "deny": []},
            "code_mode": {"enabled": true, "runtime": "node", "timeout_ms": 30000},
            "params": {"max_tool_rounds": null, "temperature": null},
            "updated_at": 0,
        }),
    ]
}

/// On-disk registry: only the default id and overrides/custom modes.
#[derive(Debug, Clone, Default)]
pub struct Registry {
    pub schema_version: i64,
    pub default_mode_id: String,
    pub modes: BTreeMap<String, Value>,
}

/// Load registry. Missing/corrupt/version-mismatched files fall back to empty.
pub fn empty_registry() -> Registry {
    Registry {
        schema_version: SCHEMA_VERSION,
        default_mode_id: DEFAULT_MODE_ID.to_string(),
        modes: BTreeMap::new(),
    }
}

pub fn load_registry() -> Registry {
    let raw = match std::fs::read_to_string(modes_file()) {
        Ok(raw) => raw,
        Err(_) => return empty_registry(),
    };
    let parsed: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(_) => return empty_registry(),
    };
    if !parsed.is_object() {
        return empty_registry();
    }
    if parsed.get("schema_version").and_then(Value::as_i64) != Some(SCHEMA_VERSION) {
        return empty_registry();
    }
    let default_mode_id = parsed
        .get("default_mode_id")
        .and_then(Value::as_str)
        .filter(|id| is_valid_id(id))
        .unwrap_or(DEFAULT_MODE_ID)
        .to_string();
    let mut modes = BTreeMap::new();
    if let Some(obj) = parsed.get("modes").and_then(Value::as_object) {
        for (id, value) in obj {
            if is_valid_id(id) && value.is_object() {
                modes.insert(id.clone(), value.clone());
            }
        }
    }
    Registry { schema_version: SCHEMA_VERSION, default_mode_id, modes }
}

pub fn save_registry(reg: &Registry) -> ModeResult<()> {
    let path = modes_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| ModeError::new("MODE_WRITE_FAILED", 500, e.to_string()))?;
    }
    let body = json!({
        "schema_version": SCHEMA_VERSION,
        "default_mode_id": reg.default_mode_id,
        "modes": reg.modes,
    });
    std::fs::write(&path, body.to_string())
        .map_err(|e| ModeError::new("MODE_WRITE_FAILED", 500, e.to_string()))
}

/// Built-ins merged with on-disk overrides/custom modes. A built-in override
/// may change prompts/policy but keeps `builtin=true` and its id.
pub fn all_modes() -> Vec<Value> {
    let reg = load_registry();
    let mut out: Vec<Value> = builtin_modes()
        .into_iter()
        .map(|mut m| {
            let id = m["id"].as_str().unwrap_or("").to_string();
            if let Some(over) = reg.modes.get(&id) {
                merge_override(&mut m, over);
            }
            m
        })
        .collect();
    for (id, custom) in &reg.modes {
        if BUILTIN_IDS.contains(&id.as_str()) {
            continue;
        }
        let mut m = custom.clone();
        m["id"] = json!(id);
        if let Some(obj) = m.as_object_mut() {
            obj.entry("builtin").or_insert_with(|| json!(false));
            obj.entry("origin").or_insert_with(|| json!("custom"));
        }
        out.push(m);
    }
    out
}

fn merge_override(base: &mut Value, override_value: &Value) {
    for key in ["name", "summary", "system_prompt", "tool_policy", "code_mode", "params"] {
        if let Some(v) = override_value.get(key) {
            base[key] = v.clone();
        }
    }
    base["builtin"] = json!(true);
    base["origin"] = json!("builtin");
}

pub fn mode_by_id(id: &str) -> Option<Value> {
    all_modes().into_iter().find(|m| m["id"].as_str() == Some(id))
}

fn mode_snapshot(id: &str) -> Value {
    mode_by_id(id).unwrap_or_else(|| {
        builtin_modes().into_iter().find(|m| m["id"] == DEFAULT_MODE_ID).unwrap()
    })
}

/// Resolve the mode for a session. Precedence: session mode > global default
/// > builtin `standard`. Returns a detached snapshot.
pub fn resolve_mode(session: Option<&Value>) -> Value {
    let reg = load_registry();
    let session_id = session
        .and_then(|s| s.get("mode_id"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty());
    let id = session_id.unwrap_or(&reg.default_mode_id);
    mode_snapshot(id)
}

/// Compose the effective tool-name list: catalog ∩ enabled, filtered by the
/// mode policy, then critical tools force-unioned back in.
pub fn compose_tools(
    enabled: &[String],
    policy: &Value,
    catalog_names: &[String],
) -> Vec<String> {
    let keep_critical = policy.get("keep_critical").and_then(Value::as_bool).unwrap_or(true);
    let strategy = policy.get("strategy").and_then(Value::as_str).unwrap_or("preset_base");
    let allow: Vec<&str> = policy
        .get("allow")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let deny: Vec<&str> = policy
        .get("deny")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();

    let mut out: Vec<String> = Vec::new();
    for name in catalog_names {
        if !enabled.iter().any(|e| e == name) {
            continue;
        }
        let keep = match strategy {
            "whitelist" => allow.contains(&name.as_str()),
            "blacklist" => !deny.contains(&name.as_str()),
            _ => true,
        };
        if keep {
            out.push(name.clone());
        }
    }
    if keep_critical {
        for name in catalog::critical_tools() {
            if catalog_names.iter().any(|n| n == name) && !out.iter().any(|n| n == name) {
                out.push((*name).to_string());
            }
        }
    }
    out
}

/// Append the mode prompt fragment. The mode only ever appends.
pub fn compose_prompt(base: &str, expert: &str, mode: &Value, review: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for piece in [base.trim(), expert.trim(), mode.get("system_prompt").and_then(Value::as_str).unwrap_or("").trim(), review.trim()] {
        if !piece.is_empty() {
            parts.push(piece.to_string());
        }
    }
    parts.join("\n\n")
}

/// Validate a single mode definition. Used by both save and import preview.
/// Errors use the 7 codes from the spec; unknown fields are ignored with a
/// warning list rather than silently dropped.
pub fn validate_mode(value: &Value, origin: &str) -> ModeResult<(Value, Vec<String>)> {
    if !value.is_object() {
        return Err(err("模式必须是 JSON 对象"));
    }
    let mut warnings: Vec<String> = Vec::new();

    let id = value.get("id").and_then(Value::as_str).unwrap_or("").to_string();
    if !is_valid_id(&id) || BUILTIN_IDS.contains(&id.as_str()) {
        return Err(ModeError::new("MODE_ID_INVALID", 400, format!("非法或保留的模式 id: {id:?}")));
    }
    let name = value.get("name").and_then(Value::as_str).unwrap_or("").trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        return Err(err(format!("name 需为 1–{MAX_NAME_CHARS} 字")));
    }
    let summary = value.get("summary").and_then(Value::as_str).unwrap_or("");
    if summary.chars().count() > MAX_SUMMARY_CHARS {
        return Err(err(format!("summary 不能超过 {MAX_SUMMARY_CHARS} 字")));
    }
    let system_prompt = value.get("system_prompt").and_then(Value::as_str).unwrap_or("");
    if system_prompt.chars().count() > MAX_PROMPT_CHARS {
        return Err(err(format!("system_prompt 不能超过 {MAX_PROMPT_CHARS} 字")));
    }
    if system_prompt.chars().any(|c| c.is_control() && c != '\n' && c != '\r' && c != '\t') {
        return Err(err("system_prompt 含非法控制字符"));
    }

    let policy = value.get("tool_policy").and_then(Value::as_object);
    let strategy = policy
        .and_then(|p| p.get("strategy"))
        .and_then(Value::as_str)
        .unwrap_or("preset_base");
    if !matches!(strategy, "whitelist" | "blacklist" | "preset_base") {
        return Err(err(format!("未知工具策略: {strategy}")));
    }
    if let Some(p) = policy {
        if p.get("keep_critical").and_then(Value::as_bool) == Some(false) {
            return Err(ModeError::new("MODE_CRITICAL_VIOLATION", 400, "核心工具不可禁用"));
        }
        let allow = p.get("allow").and_then(Value::as_array);
        let deny = p.get("deny").and_then(Value::as_array);
        if allow.is_some() && deny.is_some()
            && (allow.map_or(0, |a| a.len()) > 0 && deny.map_or(0, |a| a.len()) > 0)
        {
            return Err(err("白名单与黑名单互斥"));
        }
    }
    let known: Vec<String> = catalog::catalog().into_iter().map(|t| t.name.to_string()).collect();
    for key in ["allow", "deny"] {
        if let Some(arr) = policy.and_then(|p| p.get(key)).and_then(Value::as_array) {
            for tool in arr.iter().filter_map(Value::as_str) {
                if !known.iter().any(|k| k == tool) {
                    return Err(ModeError::new(
                        "MODE_TOOL_UNKNOWN", 400, format!("未知工具: {tool}"),
                    ));
                }
            }
        }
    }

    let code_mode = value.get("code_mode").and_then(Value::as_object);
    let code_enabled = code_mode.and_then(|c| c.get("enabled")).and_then(Value::as_bool).unwrap_or(false);
    let runtime = code_mode.and_then(|c| c.get("runtime")).and_then(Value::as_str).unwrap_or("node");
    let timeout = code_mode.and_then(|c| c.get("timeout_ms")).and_then(Value::as_i64).unwrap_or(30000);
    if code_enabled && !matches!(runtime, "node" | "python") {
        return Err(err(format!("未知代码运行时: {runtime}")));
    }
    if !(CODE_TIMEOUT_MIN_MS..=CODE_TIMEOUT_MAX_MS).contains(&timeout) {
        return Err(ModeError::new("MODE_PARAM_OUT_OF_RANGE", 400, "timeout_ms 超出范围"));
    }

    let params = value.get("params").and_then(Value::as_object);
    let rounds = params.and_then(|p| p.get("max_tool_rounds")).and_then(Value::as_i64);
    if let Some(r) = rounds {
        if !(1..=MAX_TOOL_ROUNDS).contains(&r) {
            return Err(ModeError::new("MODE_PARAM_OUT_OF_RANGE", 400, "max_tool_rounds 超出范围"));
        }
    }
    let temperature = params.and_then(|p| p.get("temperature")).and_then(Value::as_f64);
    if let Some(t) = temperature {
        if !(0.0..=2.0).contains(&t) {
            return Err(ModeError::new("MODE_PARAM_OUT_OF_RANGE", 400, "temperature 超出范围"));
        }
    }

    for key in value.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default() {
        if !matches!(
            key.as_str(),
            "id" | "name" | "summary" | "system_prompt" | "tool_policy" | "code_mode" | "params"
                | "builtin" | "origin" | "updated_at"
        ) {
            warnings.push(format!("忽略未知字段: {key}"));
        }
    }

    let mut out = value.clone();
    out["builtin"] = json!(false);
    out["origin"] = json!(origin);
    out["updated_at"] = json!(now_sec());
    Ok((out, warnings))
}

/// Validate and save a single custom mode. Built-in ids cannot be overwritten.
pub fn save_mode(value: &Value) -> ModeResult<(Value, Vec<String>)> {
    let id = value.get("id").and_then(Value::as_str).unwrap_or("").to_string();
    if BUILTIN_IDS.contains(&id.as_str()) {
        return Err(ModeError::new("MODE_ID_INVALID", 400, "内置模式不可覆盖，请另存为副本"));
    }
    let (cleaned, warnings) = validate_mode(value, "custom")?;
    let mut reg = load_registry();
    if reg.modes.len() >= MAX_MODES && !reg.modes.contains_key(&id) {
        return Err(err(format!("自定义模式最多 {MAX_MODES} 个")));
    }
    reg.modes.insert(id, cleaned.clone());
    save_registry(&reg)?;
    Ok((cleaned, warnings))
}

pub fn set_default(id: &str) -> ModeResult<()> {
    if mode_by_id(id).is_none() {
        return Err(err(format!("模式不存在: {id}")));
    }
    let mut reg = load_registry();
    reg.default_mode_id = id.to_string();
    save_registry(&reg)
}

pub fn delete_mode(id: &str) -> ModeResult<()> {
    if BUILTIN_IDS.contains(&id) {
        return Err(ModeError::new("MODE_ID_INVALID", 400, "内置模式不可删除"));
    }
    let mut reg = load_registry();
    if reg.modes.remove(id).is_none() {
        return Err(err(format!("模式不存在: {id}")));
    }
    if reg.default_mode_id == id {
        reg.default_mode_id = DEFAULT_MODE_ID.to_string();
    }
    save_registry(&reg)
}

/// Harness preset -> our mode field mapping. Only known fields are mapped;
/// unknown plugins are dropped with a warning.
const HARNESS_PLUGIN_MAP: &[(&str, &str)] = &[
    ("shell", "shell"), ("filesystem", "read_file"), ("code-mode", "run_code"),
    ("skills", "read_file"), ("web", "web_fetch"), ("plan", "write_todos"),
];

pub fn adapt_harness(value: &Value) -> ModeResult<Value> {
    if !value.is_object() {
        return Err(err("Harness 预设必须是 JSON 对象"));
    }
    let id = value.get("id").or_else(|| value.get("name")).and_then(Value::as_str).unwrap_or("");
    let slug: String = id
        .chars()
        .map(|c| if c.is_ascii_lowercase() || c.is_ascii_digit() { c } else { '-' })
        .collect::<String>()
        .trim_matches('-')
        .chars()
        .take(38)
        .collect();
    let mut out_id = if slug.is_empty() { "imported".to_string() } else { slug };
    while mode_by_id(&out_id).is_some() {
        out_id.push_str("-2");
    }
    let mut allow: Vec<String> = Vec::new();
    if let Some(plugins) = value.get("plugins").and_then(Value::as_array) {
        for p in plugins.iter().filter_map(Value::as_str) {
            if let Some((_, target)) = HARNESS_PLUGIN_MAP.iter().find(|(src, _)| *src == p) {
                if !allow.contains(&target.to_string()) {
                    allow.push((*target).to_string());
                }
            }
        }
    }
    let mut prompt = String::new();
    for key in ["prompt", "persona"] {
        if let Some(s) = value.get(key).and_then(Value::as_str) {
            if !prompt.is_empty() { prompt.push_str("\n\n"); }
            prompt.push_str(s);
        }
    }
    if prompt.chars().count() > MAX_PROMPT_CHARS {
        prompt = prompt.chars().take(MAX_PROMPT_CHARS).collect();
    }
    let code_enabled = value.get("codeMode").and_then(Value::as_bool).unwrap_or(false)
        || value.get("code_mode").and_then(Value::as_bool).unwrap_or(false)
        || allow.iter().any(|a| a == "run_code");
    Ok(json!({
        "id": out_id,
        "name": value.get("name").and_then(Value::as_str).unwrap_or("导入模式"),
        "summary": "从 Harness 预设导入",
        "system_prompt": prompt,
        "tool_policy": {"strategy": "whitelist", "keep_critical": true, "allow": allow, "deny": []},
        "code_mode": {"enabled": code_enabled, "runtime": "node", "timeout_ms": 30000},
        "params": {"max_tool_rounds": null, "temperature": null},
    }))
}

/// Validate an import payload atomically. Accepts our native JSON (`modes`)
/// or a single mode. Harness shape is adapted first. Nothing is written.
pub fn validate_import(raw: &str) -> ModeResult<(Vec<Value>, Vec<String>)> {
    if raw.len() > MAX_IMPORT_BYTES {
        return Err(ModeError::new("MODE_IMPORT_TOO_LARGE", 413, "导入文件超过 1MB"));
    }
    let parsed: Value = serde_json::from_str(raw).map_err(|e| err(format!("JSON 解析失败: {e}")))?;
    let is_registry = parsed.is_object() && parsed.get("modes").is_some();
    if is_registry && parsed.get("schema_version").and_then(Value::as_i64) != Some(SCHEMA_VERSION) {
        return Err(ModeError::new("MODE_VERSION_UNSUPPORTED", 400, "schema_version 必须为 1"));
    }
    let harness = parsed.get("plugins").is_some() || parsed.get("codeMode").is_some();
    let candidates: Vec<Value> = if is_registry {
        if let Some(arr) = parsed.get("modes").and_then(Value::as_array) {
            arr.clone()
        } else if let Some(obj) = parsed.get("modes").and_then(Value::as_object) {
            obj.values().cloned().collect()
        } else {
            Vec::new()
        }
    } else if harness {
        vec![adapt_harness(&parsed)?]
    } else {
        vec![parsed.clone()]
    };
    if candidates.is_empty() {
        return Err(err("没有可导入的模式"));
    }
    let mut cleaned_all = Vec::with_capacity(candidates.len());
    let mut warnings = Vec::new();
    for c in candidates {
        let (cleaned, warns) = validate_mode(&c, "imported")?;
        warnings.extend(warns);
        cleaned_all.push(cleaned);
    }
    Ok((cleaned_all, warnings))
}

/// Commit a previously validated import. Atomic: all-or-nothing.
pub fn commit_import(modes: &[Value]) -> ModeResult<Vec<String>> {
    let mut reg = load_registry();
    let mut ids = Vec::with_capacity(modes.len());
    for m in modes {
        let id = m["id"].as_str().unwrap_or("").to_string();
        if !is_valid_id(&id) || BUILTIN_IDS.contains(&id.as_str()) {
            return Err(ModeError::new("MODE_ID_INVALID", 400, format!("非法或保留的 id: {id:?}")));
        }
        ids.push(id.clone());
    }
    for (id, m) in modes.iter().map(|m| (m["id"].as_str().unwrap_or(""), m)) {
        reg.modes.insert(id.to_string(), m.clone());
    }
    save_registry(&reg)?;
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool_names() -> Vec<String> {
        catalog::catalog().into_iter().map(|t| t.name.to_string()).collect()
    }

    #[test]
    fn builtins_have_expected_tool_sets() {
        let all = tool_names();
        let enabled: Vec<String> = all.clone();
        let modes = builtin_modes();
        let minimal = modes.iter().find(|m| m["id"] == "minimal").unwrap();
        let tools = compose_tools(&enabled, &minimal["tool_policy"], &all);
        for critical in catalog::critical_tools() {
            assert!(tools.iter().any(|t| t == critical), "critical tool missing: {critical}");
        }
        assert!(tools.contains(&"shell".to_string()));
        assert!(tools.contains(&"edit_file".to_string()));
        assert_eq!(tools.len(), 8, "minimal must be exactly core 6 + shell + edit_file");

        let ptc = modes.iter().find(|m| m["id"] == "ptc").unwrap();
        assert_eq!(ptc["code_mode"]["enabled"], json!(true));
    }

    #[test]
    fn critical_tools_survive_every_policy() {
        let all = tool_names();
        for strategy in ["whitelist", "blacklist", "preset_base"] {
            let policy = json!({"strategy": strategy, "keep_critical": true, "allow": [], "deny": []});
            let tools = compose_tools(&all, &policy, &all);
            for critical in catalog::critical_tools() {
                assert!(tools.iter().any(|t| t == critical));
            }
        }
    }

    #[test]
    fn resolve_precedence_and_snapshot() {
        let _guard = crate::personal::TEST_HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let previous = std::env::var("FERRIOCTO_HOME").ok();
        let tmp = std::env::temp_dir().join(format!("octop-modes-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::env::set_var("FERRIOCTO_HOME", &tmp);

        let reg = Registry {
            schema_version: SCHEMA_VERSION,
            default_mode_id: "minimal".to_string(),
            modes: BTreeMap::new(),
        };
        save_registry(&reg).unwrap();
        assert_eq!(resolve_mode(None)["id"], json!("minimal"));
        let session = json!({"mode_id": "ptc"});
        assert_eq!(resolve_mode(Some(&session))["id"], json!("ptc"));
        let bad = json!({"mode_id": "does-not-exist"});
        assert_eq!(resolve_mode(Some(&bad))["id"], json!("standard"), "未知模式回退到默认");

        match previous {
            Some(v) => std::env::set_var("FERRIOCTO_HOME", v),
            None => std::env::remove_var("FERRIOCTO_HOME"),
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn prompt_order_is_base_expert_mode_review() {
        let mode = json!({"system_prompt": "MODE"});
        let out = compose_prompt("BASE", "EXPERT", &mode, "REVIEW");
        assert_eq!(out, "BASE\n\nEXPERT\n\nMODE\n\nREVIEW");
    }

    #[test]
    fn import_validation_covers_error_codes() {
        let good = json!({
            "id": "my-mode", "name": "我的模式", "summary": "测试",
            "system_prompt": "做最小改动",
            "tool_policy": {"strategy": "preset_base", "keep_critical": true, "allow": [], "deny": []},
            "code_mode": {"enabled": false, "runtime": "node", "timeout_ms": 30000},
            "params": {"max_tool_rounds": 4, "temperature": null},
        });
        let (cleaned, _) = validate_mode(&good, "imported").unwrap();
        assert_eq!(cleaned["id"], json!("my-mode"));
        assert_eq!(cleaned["origin"], json!("imported"));

        let mut bad = good.clone();
        bad["id"] = json!("ptc");
        assert_eq!(validate_mode(&bad, "imported").unwrap_err().code, "MODE_ID_INVALID");

        let mut bad = good.clone();
        bad["tool_policy"]["keep_critical"] = json!(false);
        assert_eq!(validate_mode(&bad, "imported").unwrap_err().code, "MODE_CRITICAL_VIOLATION");

        let mut bad = good.clone();
        bad["tool_policy"]["deny"] = json!(["no-such-tool"]);
        assert_eq!(validate_mode(&bad, "imported").unwrap_err().code, "MODE_TOOL_UNKNOWN");

        let mut bad = good.clone();
        bad["params"]["max_tool_rounds"] = json!(999);
        assert_eq!(validate_mode(&bad, "imported").unwrap_err().code, "MODE_PARAM_OUT_OF_RANGE");
    }

    #[test]
    fn harness_adaptation_maps_plugins_and_detects_code_mode() {
        let harness = json!({
            "id": "My Harness", "name": "Harness Demo",
            "plugins": ["shell", "unknown-plugin", "code-mode"],
            "prompt": "用脚本批量处理",
        });
        let adapted = adapt_harness(&harness).unwrap();
        assert_eq!(adapted["code_mode"]["enabled"], json!(true));
        let allow = adapted["tool_policy"]["allow"].as_array().unwrap();
        assert!(allow.iter().any(|v| v == "shell"));
        assert!(allow.iter().any(|v| v == "run_code"));
        assert!(!allow.iter().any(|v| v == "unknown-plugin"));
    }

    #[test]
    fn import_is_atomic_and_reports_unknown_fields() {
        let raw = json!({"schema_version": 1, "modes": [{
            "id": "batch-a", "name": "批量A", "system_prompt": "A",
            "mystery_field": "ignored",
            "tool_policy": {"strategy": "preset_base", "keep_critical": true},
            "code_mode": {"enabled": false, "runtime": "node", "timeout_ms": 30000},
            "params": {}
        }]}).to_string();
        let (modes, warnings) = validate_import(&raw).unwrap();
        assert_eq!(modes.len(), 1);
        assert!(warnings.iter().any(|w| w.contains("mystery_field")));
    }

    #[test]
    fn version_mismatch_rejected() {
        let raw = json!({"schema_version": 2, "modes": []}).to_string();
        assert_eq!(validate_import(&raw).unwrap_err().code, "MODE_VERSION_UNSUPPORTED");
    }
}
