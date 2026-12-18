//! Personal-edition online markets.
//!
//! * Expert market — reads the original Octop catalog protocol
//!   (`GET {portal}/api/market/experts`, `success:true`, `data.items`) and
//!   installs expert packages (`manifest.json` + Markdown personality files)
//!   into the local expert library. A small curated catalog is always included
//!   so the page also works offline.
//! * Skill market — reads the SkillHub protocol (`/api/v1/search`,
//!   `/api/v1/showcase/<kind>`, `/api/v1/download?slug=`) and installs the
//!   downloaded ZIP into the local skills library. Built-in skills cover the
//!   offline case.
//!
//! Both upstream origins can be overridden in `<OCTOP_HOME>/market.json`
//! (edited from the UI) or through `SKILL_MARKET_ORIGIN`,
//! `OCTOP_PORTAL_ORIGIN`, `OCTOP_MARKET_REMOTE_ORIGIN` and
//! `CONNECTOR_MARKET_ORIGIN`.

use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::io::{Cursor, Read};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::personal_experts as experts;
use crate::personal_skills as skills;

pub const DEFAULT_SKILL_ORIGIN: &str = "https://api.skillhub.cn";
pub const DEFAULT_PORTAL_ORIGIN: &str = "https://octop.cloud";
pub const DEFAULT_DOWNLOAD_ORIGIN: &str = "https://download.octop.cloud";
/// Connector market: the official catalog is bundled with the app, so an empty
/// override keeps using the official catalog. A non-empty override points to a
/// third-party source origin (its `/api/market/connectors` endpoint is used) or
/// a full catalog JSON URL.
pub const DEFAULT_CONNECTOR_SOURCE: &str = "";

const PORTAL_TIMEOUT: Duration = Duration::from_secs(8);
const PORTAL_MAX_BYTES: usize = 1024 * 1024;
const MARKET_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30);
const MARKET_DOWNLOAD_MAX_BYTES: usize = 32 * 1024 * 1024;
const SKILL_API_TIMEOUT: Duration = Duration::from_secs(10);
const SKILL_API_MAX_BYTES: usize = 4 * 1024 * 1024;
const CATALOG_CACHE_TTL: Duration = Duration::from_secs(30);

const EXPERT_ZIP_MAX_BYTES: usize = 32 * 1024 * 1024;
const EXPERT_UNCOMPRESSED_MAX: u64 = 64 * 1024 * 1024;
const EXPERT_ZIP_MAX_ENTRIES: usize = 2000;
const EXPERT_PROMPT_MAX: usize = 8000;

const SKILL_SECTIONS: [&str; 6] = ["hot", "featured", "newest", "recommended", "trending", "paid"];
/// Expert-market sections; must stay aligned with the front-end `EXPERT_SECTIONS`.
const EXPERT_SECTIONS: [&str; 6] = ["recommended", "hot", "featured", "newest", "trending", "paid"];

const UA_PORTAL: &str = "Octop";
const UA_MARKET: &str = "octop-skillhub-market/1.0";

#[derive(Debug, Clone)]
pub struct MarketError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}

impl MarketError {
    fn new(code: &'static str, status: u16, message: impl Into<String>) -> Self {
        Self { code, status, message: message.into() }
    }

    fn bad(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(code, 400, message)
    }
}

impl std::fmt::Display for MarketError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

pub type MarketResult<T> = Result<T, MarketError>;

// ───────────────────────────── settings ─────────────────────────────

fn config_file() -> PathBuf {
    crate::personal::personal_root().join("market.json")
}

fn env_raw(key: &str) -> Option<String> {
    std::env::var(key).ok().map(|s| s.trim().to_string())
}

fn load_saved() -> Map<String, Value> {
    let raw = match std::fs::read_to_string(config_file()) {
        Ok(raw) => raw,
        Err(_) => return Map::new(),
    };
    serde_json::from_str::<Value>(&raw)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

#[derive(Debug, Clone)]
struct EffectiveSettings {
    skill_origin: String,
    portal_origin: String,
    download_origin: String,
    connector_origin: String,
}

fn effective_settings() -> EffectiveSettings {
    let saved = load_saved();
    let pick = |key: &str| saved.get(key).and_then(Value::as_str).map(|s| s.trim().to_string());

    let skill_origin = pick("skill_origin")
        .filter(|s| !s.is_empty())
        .or_else(|| env_raw("SKILL_MARKET_ORIGIN").filter(|s| !s.is_empty()))
        .unwrap_or_else(|| DEFAULT_SKILL_ORIGIN.to_string());

    // An explicitly empty portal origin disables the remote catalog.
    let portal_origin = match pick("portal_origin") {
        Some(v) => v,
        None => match env_raw("OCTOP_PORTAL_ORIGIN") {
            Some(v) => v,
            None => DEFAULT_PORTAL_ORIGIN.to_string(),
        },
    };

    let download_origin = pick("download_origin")
        .filter(|s| !s.is_empty())
        .or_else(|| env_raw("OCTOP_MARKET_REMOTE_ORIGIN").filter(|s| !s.is_empty()))
        .unwrap_or_else(|| DEFAULT_DOWNLOAD_ORIGIN.to_string());

    let connector_origin = pick("connector_origin")
        .filter(|s| !s.is_empty())
        .or_else(|| env_raw("CONNECTOR_MARKET_ORIGIN").filter(|s| !s.is_empty()))
        .unwrap_or_default();

    EffectiveSettings { skill_origin, portal_origin, download_origin, connector_origin }
}

/// Effective connector-market source override (`""` means the official bundled
/// catalog). Used by `personal_connectors::market_list`.
pub(crate) fn connector_source() -> String {
    effective_settings().connector_origin
}

/// Normalise an origin: keep only `scheme://host[:port]`, drop any path,
/// query, fragment or credentials. A missing scheme implies `https`.
pub fn parse_origin(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("地址为空".into());
    }
    let (scheme, rest) = match s.split_once("://") {
        Some((scheme, rest)) => (scheme.to_ascii_lowercase(), rest),
        None => ("https".to_string(), s),
    };
    if scheme != "http" && scheme != "https" {
        return Err("只支持 http / https 协议".into());
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("").trim();
    let hostport = authority.rsplit('@').next().unwrap_or(authority);
    if hostport.is_empty() {
        return Err("缺少主机名".into());
    }
    let (host, port) = split_host_port(hostport)?;
    if host.is_empty()
        || host.contains(char::is_whitespace)
        || host.chars().any(|c| c.is_control())
    {
        return Err("主机名不合法".into());
    }
    let host = host.to_ascii_lowercase();
    Ok(match port {
        Some(p) => format!("{scheme}://{host}:{p}"),
        None => format!("{scheme}://{host}"),
    })
}

/// Validate and normalise a connector-market source. Accepts either an origin
/// (`https://host[:port]`, its `/api/market/connectors` path is appended when
/// fetching) or a full http(s) catalog JSON URL. Query and fragment are dropped.
pub fn parse_connector_source(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("地址为空".into());
    }
    let (scheme, rest) = match s.split_once("://") {
        Some((scheme, rest)) => (scheme.to_ascii_lowercase(), rest),
        None => ("https".to_string(), s),
    };
    if scheme != "http" && scheme != "https" {
        return Err("只支持 http / https 协议".into());
    }
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let authority = authority.trim();
    let hostport = authority.rsplit('@').next().unwrap_or(authority);
    if hostport.is_empty() {
        return Err("缺少主机名".into());
    }
    let (host, port) = split_host_port(hostport)?;
    if host.is_empty() || host.contains(char::is_whitespace) || host.chars().any(|c| c.is_control()) {
        return Err("主机名不合法".into());
    }
    if path.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("路径不合法".into());
    }
    let host = host.to_ascii_lowercase();
    let base = match port {
        Some(p) => format!("{scheme}://{host}:{p}"),
        None => format!("{scheme}://{host}"),
    };
    let path = path.trim_end_matches('/');
    Ok(format!("{base}{path}"))
}

fn split_host_port(hostport: &str) -> Result<(String, Option<u16>), String> {
    let hostport = hostport.trim();
    if hostport.is_empty() {
        return Err("缺少主机名".into());
    }
    if hostport.starts_with('[') {
        let end = hostport.find(']').ok_or_else(|| "IPv6 主机名不合法".to_string())?;
        let host = hostport[..=end].to_string();
        let rest = &hostport[end + 1..];
        if rest.is_empty() {
            return Ok((host, None));
        }
        let port = rest
            .strip_prefix(':')
            .ok_or_else(|| "IPv6 主机名不合法".to_string())?;
        let n: u32 = port.parse().map_err(|_| "端口不合法".to_string())?;
        if n == 0 || n > 65535 {
            return Err("端口超出范围".into());
        }
        return Ok((host, Some(n as u16)));
    }
    if let Some((host, port)) = hostport.rsplit_once(':') {
        if host.is_empty() {
            return Err("缺少主机名".into());
        }
        if port.is_empty() {
            return Ok((host.to_string(), None));
        }
        let n: u32 = port.parse().map_err(|_| "端口不合法".to_string())?;
        if n == 0 || n > 65535 {
            return Err("端口超出范围".into());
        }
        return Ok((host.to_string(), Some(n as u16)));
    }
    Ok((hostport.to_string(), None))
}

fn url_origin_parts(url: &str) -> Result<(String, String, u16), String> {
    let (scheme, rest) = url
        .trim()
        .split_once("://")
        .ok_or_else(|| "缺少协议".to_string())?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err("协议不支持".into());
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("").trim();
    let hostport = authority.rsplit('@').next().unwrap_or(authority);
    let (host, port) = split_host_port(hostport)?;
    let default_port = if scheme == "https" { 443 } else { 80 };
    Ok((scheme, host.to_ascii_lowercase(), port.unwrap_or(default_port)))
}

/// Aggregated "installed from market" overview, including a lightweight
/// version check against the (cached) expert catalog. Used by the market
/// source dialog so users can review/update what they installed.
pub fn installed_overview() -> Value {
    let settings = effective_settings();
    let remote = fetch_remote_experts(&settings.portal_origin, false).unwrap_or_default();
    let experts: Vec<Value> = experts::list()
        .get("experts")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|e| {
                    let src = e.get("source").and_then(Value::as_str).unwrap_or("");
                    !src.is_empty() && src != "local"
                })
                .map(|e| {
                    let slug = e.get("source_slug").and_then(Value::as_str).unwrap_or("");
                    let version = e.get("source_version").and_then(Value::as_str).unwrap_or("");
                    let latest = remote
                        .iter()
                        .find(|it| it.get("slug").and_then(Value::as_str) == Some(slug))
                        .and_then(|it| it.get("version").and_then(Value::as_str))
                        .unwrap_or("");
                    json!({
                        "id": e.get("id").and_then(Value::as_str).unwrap_or(""),
                        "slug": slug,
                        "name": e.get("name").and_then(Value::as_str).unwrap_or(""),
                        "version": version,
                        "latest_version": latest,
                        "update_available": !latest.is_empty() && !version.is_empty() && latest != version,
                        "source": e.get("source").and_then(Value::as_str).unwrap_or(""),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let skills: Vec<Value> = installed_skill_pairs()
        .iter()
        .map(|(slug, name)| {
            json!({
                "slug": slug,
                "name": name,
                "source": if slug.starts_with("builtin-") { "builtin" } else { "local" },
            })
        })
        .collect();
    let connectors = crate::personal_connectors::market_installed();
    let knowledge = crate::personal_knowledge_market::installed();
    let total = experts.len() + skills.len() + connectors.len() + knowledge.len();
    json!({
        "ok": true,
        "experts": experts,
        "skills": skills,
        "connectors": connectors,
        "knowledge": knowledge,
        "total": total,
    })
}

pub fn settings() -> Value {
    let s = effective_settings();
    let saved = load_saved();
    json!({
        "ok": true,
        "settings": {
            "skill_origin": s.skill_origin,
            "portal_origin": s.portal_origin,
            "download_origin": s.download_origin,
            "connector_origin": s.connector_origin,
        },
        "defaults": {
            "skill_origin": DEFAULT_SKILL_ORIGIN,
            "portal_origin": DEFAULT_PORTAL_ORIGIN,
            "download_origin": DEFAULT_DOWNLOAD_ORIGIN,
            "connector_origin": DEFAULT_CONNECTOR_SOURCE,
        },
        "saved": Value::Object(saved),
        "env": {
            "SKILL_MARKET_ORIGIN": env_raw("SKILL_MARKET_ORIGIN"),
            "OCTOP_PORTAL_ORIGIN": env_raw("OCTOP_PORTAL_ORIGIN"),
            "OCTOP_MARKET_REMOTE_ORIGIN": env_raw("OCTOP_MARKET_REMOTE_ORIGIN"),
            "CONNECTOR_MARKET_ORIGIN": env_raw("CONNECTOR_MARKET_ORIGIN"),
        },
    })
}

pub fn save_settings(body: &Value) -> MarketResult<Value> {
    if body.get("reset").and_then(Value::as_bool) == Some(true) {
        let path = config_file();
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }
        return Ok(settings());
    }
    let mut saved = load_saved();
    let fields: [(&str, &str, bool); 3] = [
        ("skill_origin", "技能市场源", false),
        ("portal_origin", "专家 / 知识库市场目录源", true),
        ("download_origin", "专家包下载源", false),
    ];
    for (key, label, allow_empty) in fields {
        let Some(raw) = body.get(key).and_then(Value::as_str) else {
            continue;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            if allow_empty {
                // Portal origin: an explicit empty value disables the remote catalog.
                saved.insert(key.to_string(), json!(""));
            } else {
                saved.remove(key);
            }
            continue;
        }
        let origin = parse_origin(trimmed)
            .map_err(|e| MarketError::bad("MARKET_ORIGIN_INVALID", format!("{label}：{e}")))?;
        saved.insert(key.to_string(), json!(origin));
    }
    if let Some(raw) = body.get("connector_origin").and_then(Value::as_str) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            // Empty connector source means "use the official bundled catalog".
            saved.remove("connector_origin");
        } else {
            let src = parse_connector_source(trimmed).map_err(|e| {
                MarketError::bad("MARKET_ORIGIN_INVALID", format!("连接器市场源：{e}"))
            })?;
            saved.insert("connector_origin".to_string(), json!(src));
        }
    }
    let path = config_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| MarketError::new("MARKET_WRITE_FAILED", 500, e.to_string()))?;
    }
    std::fs::write(&path, Value::Object(saved).to_string())
        .map_err(|e| MarketError::new("MARKET_WRITE_FAILED", 500, e.to_string()))?;
    Ok(settings())
}

// ───────────────────────────── shared helpers ─────────────────────────────

fn http_get(
    url: &str,
    accept: &str,
    ua: &str,
    timeout: Duration,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let resp = match ureq::get(url)
        .set("Accept", accept)
        .set("User-Agent", ua)
        .timeout(timeout)
        .call()
    {
        Ok(r) => r,
        Err(ureq::Error::Status(code, _)) => return Err(format!("HTTP {code}")),
        Err(ureq::Error::Transport(t)) => return Err(format!("网络错误：{t}")),
    };
    let mut buf = Vec::new();
    resp.into_reader()
        .take(max_bytes as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("读取响应失败：{e}"))?;
    if buf.len() > max_bytes {
        return Err(format!("响应超过 {} MB 上限", max_bytes / (1024 * 1024)));
    }
    Ok(buf)
}

fn localized(v: Option<&Value>, lang: &str) -> String {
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

fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn url_encode(raw: &str) -> String {
    let mut out = String::new();
    for b in raw.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

// ───────────────────────────── expert market ─────────────────────────────

enum ExpertCatalogCache {
    Empty,
    Fetched { origin: String, at: Instant, items: Vec<Value> },
}

static EXPERT_CACHE: OnceLock<Mutex<ExpertCatalogCache>> = OnceLock::new();

fn expert_cache() -> &'static Mutex<ExpertCatalogCache> {
    EXPERT_CACHE.get_or_init(|| Mutex::new(ExpertCatalogCache::Empty))
}

fn fetch_remote_experts(origin: &str, force: bool) -> Result<Vec<Value>, String> {
    {
        let guard = expert_cache().lock().unwrap_or_else(|e| e.into_inner());
        if !force {
            if let ExpertCatalogCache::Fetched { origin: cached_origin, at, items } = &*guard {
                if cached_origin == origin && at.elapsed() < CATALOG_CACHE_TTL {
                    return Ok(items.clone());
                }
            }
        }
    }
    let url = format!("{}/api/market/experts", origin.trim_end_matches('/'));
    let bytes = http_get(&url, "application/json", UA_PORTAL, PORTAL_TIMEOUT, PORTAL_MAX_BYTES)?;
    let doc: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("专家市场目录不是有效 JSON：{e}"))?;
    if doc.get("success").and_then(Value::as_bool) != Some(true) {
        return Err("专家市场目录响应缺少 success:true".into());
    }
    let arr = doc
        .pointer("/data/items")
        .and_then(Value::as_array)
        .ok_or_else(|| "专家市场目录缺少 data.items 数组".to_string())?;
    let items: Vec<Value> = arr
        .iter()
        .filter(|v| v.is_object())
        .cloned()
        .collect();
    {
        let mut guard = expert_cache().lock().unwrap_or_else(|e| e.into_inner());
        *guard = ExpertCatalogCache::Fetched {
            origin: origin.to_string(),
            at: Instant::now(),
            items: items.clone(),
        };
    }
    Ok(items)
}

/// Built-in expert cards are compile-time constants; build them once instead of
/// allocating the whole catalog on every market request / install / test call.
fn builtin_experts() -> &'static Vec<Value> {
    static CACHE: OnceLock<Vec<Value>> = OnceLock::new();
    CACHE.get_or_init(build_builtin_experts)
}

fn build_builtin_experts() -> Vec<Value> {
    let raw: [(&str, &str, &str, &str, &str, &str, &str); 6] = [
        (
            "builtin-prompt-engineer",
            "提示词工程师",
            "Prompt Engineer",
            "🧩",
            "tech",
            "把模糊需求拆解成结构清晰、约束明确、可直接复用的高质量提示词。",
            "Turn rough ideas into clear, reusable, production-ready prompts.",
        ),
        (
            "builtin-code-reviewer",
            "资深代码审查员",
            "Senior Code Reviewer",
            "🔍",
            "tech",
            "从正确性、边界条件、安全性、性能与可维护性审查代码，并给出可直接采用的修改建议。",
            "Review code for correctness, edge cases, security, performance and maintainability with concrete fixes.",
        ),
        (
            "builtin-data-analyst",
            "数据分析顾问",
            "Data Analysis Consultant",
            "📊",
            "finance",
            "把业务问题转成可验证的数据分析思路，给出指标口径、计算步骤与结论表达。",
            "Turn business questions into verifiable analysis plans, metric definitions and clear conclusions.",
        ),
        (
            "builtin-weekly-report",
            "周报撰写助手",
            "Weekly Report Writer",
            "📝",
            "content-creation",
            "把零散的工作记录整理成重点突出、成果可量化、下一步清晰的周报。",
            "Turn scattered work notes into a focused, quantified weekly report.",
        ),
        (
            "builtin-english-coach",
            "英语口语教练",
            "English Speaking Coach",
            "🗣️",
            "education",
            "用中英双语纠正表达、扩展地道说法，并按场景组织可练习的对话。",
            "Correct and expand spoken English with bilingual explanations and practice dialogues.",
        ),
        (
            "builtin-travel-planner",
            "旅行规划师",
            "Travel Planner",
            "🧳",
            "lifestyle",
            "根据天数、预算和偏好规划行程，给出交通、住宿、餐饮与备选方案。",
            "Plan itineraries by days, budget and preferences with transport, stays, food and backups.",
        ),
    ];
    raw.iter()
        .map(|(slug, zh, en, icon, scene, desc_zh, desc_en)| {
            let prompt = format!(
                "你是「{zh}」。请先确认用户的目标、输入材料与约束条件；信息不足时只追问最关键的一到两项。\n\n工作方式：\n1. 先给出简要结论或整体思路，再展开细节；\n2. 内容具体可执行，避免空泛套话；必要时用表格、清单或示例说明；\n3. 如涉及外部事实、数据或版本，明确标注不确定之处，不编造；\n4. 输出使用简体中文（用户指定其他语言时遵从其要求），保持结构清晰。\n\n职责范围：{desc_zh}"
            );
            json!({
                "slug": slug,
                "id": slug,
                "label": {"zh": zh, "en": en},
                "description": {"zh": desc_zh, "en": desc_en},
                "scene": scene,
                "icon": icon,
                "icon_name": "",
                "color": "#3b82f6",
                "skill_slugs": [],
                "skill_count": 0,
                "content": {"zh": prompt, "en": prompt},
                "system_prompt": prompt,
                "source": "builtin",
                "version": "1.0.0",
                "updated_at": "2026-12-01T00:00:00Z",
            })
        })
        .collect()
}

fn valid_expert_slug(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() || s.len() > 81 {
        return false;
    }
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Group already-filtered expert items into one of the six market sections.
/// Pure in-memory grouping: no new catalog fields are read and the upstream
/// protocol is untouched. `degraded` means the remote catalog failed, in which
/// case dynamic sections (newest/hot/trending) stay empty so the UI can show a
/// "market unavailable" empty state while built-ins remain usable.
fn expert_section_items(items: &[Value], section: &str, degraded: bool) -> Vec<Value> {
    let is_builtin = |it: &Value| it.get("source").and_then(Value::as_str) == Some("builtin");
    match section {
        // Built-in curated cards are the only "featured" data we have when the
        // catalog carries no featured-weight field.
        "featured" => items.iter().filter(|it| is_builtin(it)).cloned().collect(),
        // Built-ins first as the offline-safe base; the client overrides this
        // section with local scoring when conversation context is available.
        "recommended" => {
            let mut ordered: Vec<Value> =
                items.iter().filter(|it| is_builtin(it)).cloned().collect();
            ordered.extend(items.iter().filter(|it| !is_builtin(it)).cloned());
            ordered
        }
        "newest" | "hot" | "trending" => {
            if degraded {
                return Vec::new();
            }
            // hot/trending are PLACEHOLDER groupings: the expert catalog has no
            // downloads / growth fields yet, so degrade to `updated_at` desc.
            // No download or growth numbers are fabricated.
            let mut ordered = items.to_vec();
            ordered.sort_by(|a, b| {
                let ka = a.get("updated_at").and_then(Value::as_str).unwrap_or("");
                let kb = b.get("updated_at").and_then(Value::as_str).unwrap_or("");
                kb.cmp(ka)
            });
            ordered
        }
        // Paid experts are not part of this release: explicit empty placeholder.
        "paid" => Vec::new(),
        // Empty / "all" / unknown section keeps the full list (backward compatible).
        _ => items.to_vec(),
    }
}

/// Pure assembly of the expert-market response from a merged item list.
/// Split out from network I/O so q/scene filtering and section grouping are
/// unit-testable without touching the remote catalog.
#[allow(clippy::too_many_arguments)]
fn expert_market_payload(
    items: Vec<Value>,
    query: &str,
    scene: &str,
    section: &str,
    source: &str,
    portal: &str,
    remote_count: usize,
    builtin_count: usize,
    warning: String,
) -> Value {
    let q = query.trim().to_lowercase();
    let sc = scene.trim();
    let mut out: Vec<Value> = Vec::new();
    for mut item in items {
        if !sc.is_empty() && item.get("scene").and_then(Value::as_str).unwrap_or("") != sc {
            continue;
        }
        if !q.is_empty() {
            let hay = format!(
                "{} {} {} {} {}",
                item.get("slug").and_then(Value::as_str).unwrap_or(""),
                localized(item.get("label"), "zh"),
                localized(item.get("label"), "en"),
                localized(item.get("description"), "zh"),
                localized(item.get("description"), "en"),
            )
            .to_lowercase();
            if !hay.contains(&q) {
                continue;
            }
        }
        if let Some(obj) = item.as_object_mut() {
            if !obj.contains_key("source") {
                obj.insert("source".into(), json!("remote"));
            }
            let slug = obj
                .get("slug")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let installed_id = experts::market_installed_id(&slug);
            obj.insert("installed".into(), json!(installed_id.is_some()));
            obj.insert(
                "installed_id".into(),
                installed_id.map(Value::String).unwrap_or(Value::Null),
            );
        }
        out.push(item);
    }

    let section = section.trim();
    let echo_section = if section.is_empty() || section == "all" {
        "all"
    } else {
        section
    };
    let degraded = remote_count == 0;
    let mut sections = Map::new();
    for sec in EXPERT_SECTIONS {
        sections.insert(
            sec.to_string(),
            json!(expert_section_items(&out, sec, degraded).len()),
        );
    }
    let section_items = expert_section_items(&out, echo_section, degraded);

    json!({
        "ok": true,
        "items": out,
        "total": out.len(),
        "source": source,
        "origin": portal,
        "remote_count": remote_count,
        "builtin_count": builtin_count,
        "warning": warning,
        "section": echo_section,
        "sections": Value::Object(sections),
        "section_items": section_items,
    })
}

pub fn expert_market_list(query: &str, scene: &str, section: &str) -> Value {
    let s = effective_settings();
    let mut items: Vec<Value> = Vec::new();
    let mut source = "builtin";
    let mut warning = String::new();
    let portal = s.portal_origin.trim().to_string();
    if portal.is_empty() {
        warning = "已关闭远程专家市场，仅显示内置精选".into();
    } else {
        match parse_origin(&portal) {
            Ok(origin) => match fetch_remote_experts(&origin, false) {
                Ok(mut remote) => {
                    remote.sort_by(|a, b| {
                        let ka = a.get("updated_at").and_then(Value::as_str).unwrap_or("");
                        let kb = b.get("updated_at").and_then(Value::as_str).unwrap_or("");
                        kb.cmp(ka)
                    });
                    items.extend(remote);
                    source = "remote";
                }
                Err(e) => {
                    warning = format!("远程专家市场暂时不可用：{e}");
                }
            },
            Err(e) => {
                warning = format!("远程专家市场源无效：{e}");
            }
        }
    }
    let remote_count = items.len();
    let builtin_count = builtin_experts().len();
    items.extend(builtin_experts().iter().cloned());
    expert_market_payload(
        items,
        query,
        scene,
        section,
        source,
        &portal,
        remote_count,
        builtin_count,
        warning,
    )
}

fn icon_emoji(name: &str) -> &'static str {
    match name {
        "code" | "terminal" => "💻",
        "book-open" | "book" => "📚",
        "message-square" | "message-circle" | "chat" => "💬",
        "server" | "database" | "hard-drive" => "🗄️",
        "pen-tool" | "palette" | "design" => "🎨",
        "briefcase" | "building" => "💼",
        "graduation-cap" | "school" => "🎓",
        "heart-pulse" | "stethoscope" => "🩺",
        "scale" | "gavel" => "⚖️",
        "globe" | "map" => "🌍",
        "chart" | "bar-chart" | "trending-up" => "📊",
        "sparkles" | "wand" => "✨",
        "compass" | "navigation" => "🧭",
        "shopping-cart" | "store" => "🛒",
        "megaphone" | "speaker" => "📣",
        "newspaper" | "media" => "📰",
        "heart" | "smile" => "💖",
        "camera" | "image" => "📷",
        "music" => "🎵",
        "plane" | "map-pin" => "🧳",
        _ => "🎭",
    }
}

fn safe_zip_rel(raw: &str) -> Option<String> {
    let normalized = raw.replace('\\', "/");
    let s = normalized.trim_start_matches("./");
    if s.is_empty() || s.starts_with('/') || s.contains(':') {
        return None;
    }
    let parts: Vec<&str> = s.split('/').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() || parts.iter().any(|p| *p == "." || *p == "..") {
        return None;
    }
    Some(parts.join("/"))
}

/// Read at most `cap` bytes from a ZIP entry, detecting overflow with one extra
/// byte. The boundary is bound to bytes actually decompressed — never to the
/// attacker-controlled `uncompressed_size` in the ZIP header. Mirrors
/// `personal_backup::read_bounded`.
fn read_expert_bounded<R: Read>(entry: R, cap: u64) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    entry.take(cap.saturating_add(1)).read_to_end(&mut buf)?;
    Ok(buf)
}

#[derive(Debug)]
struct ParsedExpertPackage {
    manifest: Value,
    name: String,
    description: String,
    icon: String,
    system_prompt: String,
    files: Vec<(String, Vec<u8>)>,
    skill_count: usize,
}

fn parse_expert_zip(bytes: &[u8], slug: &str) -> MarketResult<ParsedExpertPackage> {
    if bytes.is_empty() {
        return Err(MarketError::bad("EXPERT_PACKAGE_INVALID", "专家压缩包为空"));
    }
    if bytes.len() > EXPERT_ZIP_MAX_BYTES {
        return Err(MarketError::new(
            "EXPERT_PACKAGE_TOO_LARGE",
            413,
            "专家压缩包超过 32 MB 上限",
        ));
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| MarketError::bad("EXPERT_PACKAGE_INVALID", format!("不是有效的 ZIP 压缩包：{e}")))?;
    if archive.len() > EXPERT_ZIP_MAX_ENTRIES {
        return Err(MarketError::new(
            "EXPERT_PACKAGE_TOO_LARGE",
            413,
            format!("压缩包条目数超过 {EXPERT_ZIP_MAX_ENTRIES} 个上限"),
        ));
    }
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut total: u64 = 0;
    for idx in 0..archive.len() {
        let mut file = archive
            .by_index(idx)
            .map_err(|e| MarketError::bad("EXPERT_PACKAGE_INVALID", format!("读取压缩包失败：{e}")))?;
        if file.encrypted() {
            return Err(MarketError::bad("EXPERT_PACKAGE_INVALID", "不支持加密的压缩包"));
        }
        if file.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            continue; // never follow symlinks from an archive
        }
        if file.is_dir() {
            continue;
        }
        let raw_name = file.name().to_string();
        let lower = raw_name.replace('\\', "/").to_ascii_lowercase();
        if lower.starts_with("__macosx/") || lower.contains("/__macosx/") || lower.ends_with(".ds_store") {
            continue;
        }
        let Some(rel) = safe_zip_rel(&raw_name) else {
            return Err(MarketError::bad(
                "EXPERT_PACKAGE_INVALID",
                format!("压缩包包含不安全的路径：{raw_name}"),
            ));
        };
        let size = file.size();
        let compressed = file.compressed_size();
        if size > 1024 * 1024 && (compressed == 0 || size / compressed > 100) {
            return Err(MarketError::bad("EXPERT_PACKAGE_INVALID", "压缩包压缩比异常"));
        }
        // ZIP header sizes are attacker-controlled; a forged small
        // `uncompressed_size` could bypass every check above while the deflate
        // stream expands to gigabytes. Cap the *actual* decompressed bytes with
        // the remaining global budget, then verify via the +1 overflow byte.
        let remaining = EXPERT_UNCOMPRESSED_MAX.saturating_sub(total);
        let data = read_expert_bounded(&mut file, remaining)
            .map_err(|e| MarketError::bad("EXPERT_PACKAGE_INVALID", format!("解压失败：{e}")))?;
        if data.len() as u64 > remaining {
            return Err(MarketError::new(
                "EXPERT_PACKAGE_TOO_LARGE",
                413,
                "专家包解压后超过 64 MB 上限",
            ));
        }
        total = total.saturating_add(data.len() as u64);
        entries.push((rel, data));
    }
    if entries.is_empty() {
        return Err(MarketError::bad("EXPERT_PACKAGE_INVALID", "压缩包内没有文件"));
    }

    // Locate manifest.json: at the archive root, or inside the single top-level dir.
    let has_root_manifest = entries.iter().any(|(p, _)| p == "manifest.json");
    let prefix = if has_root_manifest {
        String::new()
    } else {
        let mut tops: BTreeSet<String> = BTreeSet::new();
        for (p, _) in &entries {
            match p.split_once('/') {
                Some((top, _)) => {
                    tops.insert(top.to_string());
                }
                None => {
                    return Err(MarketError::bad(
                        "EXPERT_PACKAGE_INVALID",
                        "压缩包根目录缺少 manifest.json",
                    ))
                }
            }
        }
        if tops.len() != 1 {
            return Err(MarketError::bad(
                "EXPERT_PACKAGE_INVALID",
                "压缩包需要根目录 manifest.json，或只有一个顶层目录且其中包含 manifest.json",
            ));
        }
        let top = tops.into_iter().next().unwrap_or_default();
        if !entries.iter().any(|(p, _)| p == &format!("{top}/manifest.json")) {
            return Err(MarketError::bad(
                "EXPERT_PACKAGE_INVALID",
                "顶层目录中缺少 manifest.json",
            ));
        }
        format!("{top}/")
    };

    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut manifest_bytes: Option<Vec<u8>> = None;
    let mut skill_count = 0usize;
    for (path, data) in entries {
        let Some(rel) = path.strip_prefix(&prefix) else { continue };
        if rel.is_empty() {
            continue;
        }
        if rel == "manifest.json" {
            manifest_bytes = Some(data);
            continue;
        }
        if rel.starts_with("skills/") && rel.ends_with("/SKILL.md") && rel.split('/').count() == 3 {
            skill_count += 1;
        }
        files.push((rel.to_string(), data));
    }
    let manifest_bytes =
        manifest_bytes.ok_or_else(|| MarketError::bad("EXPERT_PACKAGE_INVALID", "缺少 manifest.json"))?;
    let manifest: Value = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| MarketError::bad("EXPERT_PACKAGE_INVALID", format!("manifest.json 不是有效 JSON：{e}")))?;
    let Some(obj) = manifest.as_object() else {
        return Err(MarketError::bad("EXPERT_PACKAGE_INVALID", "manifest.json 必须是 JSON 对象"));
    };
    let id = obj.get("id").and_then(Value::as_str).map(str::trim).unwrap_or("");
    if id != slug {
        return Err(MarketError::bad(
            "EXPERT_PACKAGE_ID_MISMATCH",
            format!("manifest.json 的 id「{id}」与条目标识「{slug}」不一致"),
        ));
    }
    let name = localized(obj.get("label"), "zh");
    if name.is_empty() {
        return Err(MarketError::bad("EXPERT_PACKAGE_INVALID", "manifest.json 缺少 label"));
    }
    let description = localized(obj.get("description"), "zh");
    let icon_name = obj.get("icon_name").and_then(Value::as_str).unwrap_or("");
    let icon = icon_emoji(icon_name);

    let find_root_md = |wanted: &str| -> Option<String> {
        files
            .iter()
            .find(|(rel, _)| {
                !rel.contains('/') && rel.eq_ignore_ascii_case(wanted)
            })
            .map(|(_, data)| String::from_utf8_lossy(data).trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let mut system_prompt = find_root_md("SOUL.md")
        .or_else(|| {
            files
                .iter()
                .find(|(rel, _)| !rel.contains('/') && rel.to_ascii_lowercase().ends_with(".md"))
                .map(|(_, data)| String::from_utf8_lossy(data).trim().to_string())
        })
        .unwrap_or_default();
    if system_prompt.is_empty() {
        system_prompt = if description.is_empty() {
            format!("你是「{name}」，请围绕你的专长提供具体、可执行的帮助。")
        } else {
            format!("你是「{name}」。{description}")
        };
    }
    system_prompt = truncate_chars(&system_prompt, EXPERT_PROMPT_MAX);

    Ok(ParsedExpertPackage {
        manifest,
        name: truncate_chars(&name, 40),
        description: truncate_chars(&description, 200),
        icon: icon.to_string(),
        system_prompt,
        skill_count,
        files,
    })
}

fn expert_market_dir(slug: &str) -> PathBuf {
    crate::personal::personal_root().join("expert_market").join(slug)
}

fn save_expert_package(
    slug: &str,
    manifest: &Value,
    files: &[(String, Vec<u8>)],
) -> MarketResult<()> {
    let root = expert_market_dir(slug);
    if root.exists() {
        std::fs::remove_dir_all(&root)
            .map_err(|e| MarketError::new("EXPERT_PACKAGE_WRITE_FAILED", 500, e.to_string()))?;
    }
    std::fs::create_dir_all(&root)
        .map_err(|e| MarketError::new("EXPERT_PACKAGE_WRITE_FAILED", 500, e.to_string()))?;
    std::fs::write(root.join("manifest.json"), manifest.to_string())
        .map_err(|e| MarketError::new("EXPERT_PACKAGE_WRITE_FAILED", 500, e.to_string()))?;
    for (rel, data) in files {
        let rel = safe_zip_rel(rel).ok_or_else(|| {
            MarketError::bad("EXPERT_PACKAGE_INVALID", format!("压缩包路径不安全：{rel}"))
        })?;
        let target = root.join(&rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| MarketError::new("EXPERT_PACKAGE_WRITE_FAILED", 500, e.to_string()))?;
        }
        std::fs::write(&target, data)
            .map_err(|e| MarketError::new("EXPERT_PACKAGE_WRITE_FAILED", 500, e.to_string()))?;
    }
    Ok(())
}

fn check_download_origin(download_url: &str, download_origin: &str) -> MarketResult<()> {
    let origin = parse_origin(download_origin).map_err(|e| {
        MarketError::new(
            "EXPERT_MARKET_DOWNLOAD_ORIGIN",
            400,
            format!("专家包下载源无效：{e}"),
        )
    })?;
    let want = url_origin_parts(&origin).map_err(|e| {
        MarketError::new("EXPERT_MARKET_DOWNLOAD_ORIGIN", 400, format!("专家包下载源无效：{e}"))
    })?;
    let got = url_origin_parts(download_url).map_err(|e| {
        MarketError::new(
            "EXPERT_MARKET_DOWNLOAD_ORIGIN",
            400,
            format!("安装包地址不合法：{e}"),
        )
    })?;
    if want != got {
        return Err(MarketError::new(
            "EXPERT_MARKET_DOWNLOAD_ORIGIN",
            400,
            format!(
                "安装包地址 {} 与下载源 {} 不一致，已拒绝下载",
                download_url, origin
            ),
        ));
    }
    Ok(())
}

fn expert_to_market_err(err: experts::ExpertError) -> MarketError {
    MarketError { code: err.code, status: err.status, message: err.message }
}

fn remote_expert_item(origin: &str, slug: &str) -> MarketResult<Value> {
    let mut items = fetch_remote_experts(origin, false)
        .map_err(|e| MarketError::new("EXPERT_MARKET_UNAVAILABLE", 502, format!("专家市场暂时不可用：{e}")))?;
    if let Some(found) = items
        .iter()
        .find(|it| it.get("slug").and_then(Value::as_str) == Some(slug))
    {
        return Ok(found.clone());
    }
    items = fetch_remote_experts(origin, true)
        .map_err(|e| MarketError::new("EXPERT_MARKET_UNAVAILABLE", 502, format!("专家市场暂时不可用：{e}")))?;
    items
        .iter()
        .find(|it| it.get("slug").and_then(Value::as_str) == Some(slug))
        .cloned()
        .ok_or_else(|| MarketError::new("EXPERT_MARKET_NOT_FOUND", 404, "专家市场中没有该条目"))
}

/// Install one expert from the market. Returns `{ok, expert, created, ...}`.
pub fn install_expert_market(slug_raw: &str) -> MarketResult<Value> {
    let slug = slug_raw.trim();
    if !valid_expert_slug(slug) {
        return Err(MarketError::bad(
            "EXPERT_MARKET_SLUG_INVALID",
            "专家标识不合法（需以字母或数字开头，仅含字母、数字、.、_、-，最长 81 个字符）",
        ));
    }
    if let Some(b) = builtin_experts()
        .iter()
        .find(|it| it.get("slug").and_then(Value::as_str) == Some(slug))
    {
        let name = localized(b.get("label"), "zh");
        let body = json!({
            "name": name,
            "icon": b.get("icon").and_then(Value::as_str).unwrap_or("🎭"),
            "description": localized(b.get("description"), "zh"),
            "system_prompt": b.get("system_prompt").and_then(Value::as_str).unwrap_or(""),
            "model": "",
            "temperature": Value::Null,
        });
        let (expert, created) = experts::upsert_market(slug, "1.0.0", &body).map_err(expert_to_market_err)?;
        return Ok(json!({
            "ok": true,
            "expert": expert,
            "created": created,
            "updated": !created,
            "slug": slug,
            "version": "1.0.0",
            "source": "builtin",
            "skills": 0,
            "files": 1,
        }));
    }

    let s = effective_settings();
    if s.portal_origin.trim().is_empty() {
        return Err(MarketError::bad(
            "EXPERT_MARKET_DISABLED",
            "已关闭远程专家市场，仅可安装内置精选专家",
        ));
    }
    let origin = parse_origin(&s.portal_origin)
        .map_err(|e| MarketError::new("EXPERT_MARKET_UNAVAILABLE", 502, format!("专家市场源无效：{e}")))?;
    let item = remote_expert_item(&origin, slug)?;
    let download_url = item
        .get("download_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if download_url.is_empty() {
        return Err(MarketError::new(
            "EXPERT_MARKET_NOT_FOUND",
            404,
            "该专家条目没有安装包地址",
        ));
    }
    check_download_origin(&download_url, &s.download_origin)?;
    let bytes = http_get(
        &download_url,
        "application/zip,application/octet-stream,*/*",
        "Octop-Personal/1.7",
        MARKET_DOWNLOAD_TIMEOUT,
        MARKET_DOWNLOAD_MAX_BYTES,
    )
    .map_err(|e| MarketError::new("EXPERT_MARKET_DOWNLOAD_FAILED", 502, format!("下载专家包失败：{e}")))?;
    let pkg = parse_expert_zip(&bytes, slug)?;
    save_expert_package(slug, &pkg.manifest, &pkg.files)?;
    let version = item
        .get("version")
        .and_then(Value::as_str)
        .or_else(|| pkg.manifest.get("version").and_then(Value::as_str))
        .unwrap_or("1.0.0")
        .to_string();
    let body = json!({
        "name": pkg.name,
        "icon": pkg.icon,
        "description": pkg.description,
        "system_prompt": pkg.system_prompt,
        "model": "",
        "temperature": Value::Null,
    });
    let (expert, created) = experts::upsert_market(slug, &version, &body).map_err(expert_to_market_err)?;
    Ok(json!({
        "ok": true,
        "expert": expert,
        "created": created,
        "updated": !created,
        "slug": slug,
        "version": version,
        "source": "remote",
        "skills": pkg.skill_count,
        "files": pkg.files.len() + 1,
    }))
}

// ───────────────────────────── skill market ─────────────────────────────

/// See `builtin_experts`: the built-in skill showcase is constant too.
fn builtin_skills() -> &'static Vec<Value> {
    static CACHE: OnceLock<Vec<Value>> = OnceLock::new();
    CACHE.get_or_init(build_builtin_skills)
}

fn build_builtin_skills() -> Vec<Value> {
    let raw: [(&str, &str, &str, &str, &str, &str, &str); 6] = [
        (
            "builtin-weekly-report",
            "周报生成",
            "把零散工作记录整理成结构清晰、成果可量化的周报",
            "📝",
            "办公效率",
            "1.0.0",
            "# 周报生成\n\n当用户要求写周报、日报或月报时：\n1. 先梳理目标岗位/周期与本期关键事项，信息不足时最多追问 2 个问题；\n2. 按「本周成果（量化数据）」「进行中」「问题与风险」「下周计划」「需要的支持」组织；\n3. 每条成果用动词开头，尽量补充数字、交付物或影响范围，不编造数据；\n4. 末尾提供一版 100 字以内的汇报摘要，方便直接发群消息。\n",
        ),
        (
            "builtin-meeting-notes",
            "会议纪要",
            "把会议录音转写或零散记录整理成决议明确的纪要",
            "📋",
            "办公效率",
            "1.0.0",
            "# 会议纪要\n\n当用户提供会议记录、转写稿或要点时：\n1. 输出会议主题、时间、参会人、目标；\n2. 按议题归纳讨论要点，区分「已达成决议」与「待讨论」；\n3. 生成行动项表格：事项 / 负责人 / 截止时间 / 状态，缺失信息标注「待确认」；\n4. 末尾列出仍存在的分歧和下次会议需要准备的材料。\n",
        ),
        (
            "builtin-code-review",
            "代码审查清单",
            "按正确性、安全、性能与可维护性系统审查代码片段",
            "🔍",
            "研发效率",
            "1.0.0",
            "# 代码审查\n\n当用户贴出代码或 diff 时：\n1. 先一句话总结改动目的与整体评价（可合并 / 需修改）；\n2. 按严重程度列出问题（阻塞、重要、建议），每条给出文件/行号定位、风险说明和可落地的修改示例；\n3. 重点检查：边界条件、错误处理、并发与资源释放、输入校验与注入风险、敏感信息泄露、复杂度与重复；\n4. 不重写无关代码，不做纯风格挑刺。\n",
        ),
        (
            "builtin-translator",
            "中英互译润色",
            "在保留原意和术语一致性的前提下做自然、地道的翻译",
            "🌐",
            "语言学习",
            "1.0.0",
            "# 中英互译润色\n\n当用户要求翻译或润色文本时：\n1. 先判断文本类型（技术文档、邮件、营销文案、口语等），选择匹配语气；\n2. 给出主译文，保留格式、术语和专有名词；必要时在译文后用短注释说明关键取舍；\n3. 如原文存在歧义，列出 1-2 种理解并分别给出译法；\n4. 默认中英互译，用户指定其他语言时遵从。\n",
        ),
        (
            "builtin-data-cleaner",
            "表格数据清洗",
            "为 CSV / Excel 数据设计可复现的清洗与校验步骤",
            "📊",
            "数据分析",
            "1.0.0",
            "# 表格数据清洗\n\n当用户提供表格字段或样本时：\n1. 先列出数据质量问题：缺失值、重复、类型不一致、异常值、格式不统一；\n2. 给出逐步清洗方案（保留原始数据、先备份、每步可验证），并说明每步对行数的影响；\n3. 按用户工具给出可执行写法（Excel 公式/Power Query、Python pandas 或 SQL）；\n4. 输出清洗后的字段字典与校验规则（去重键、主键、取值范围）。\n",
        ),
        (
            "builtin-sql-helper",
            "SQL 查询助手",
            "把业务问题转成正确的 SQL，并解释口径与性能风险",
            "🗄️",
            "研发效率",
            "1.0.0",
            "# SQL 查询助手\n\n当用户描述表结构或业务问题时：\n1. 先确认表名、字段、数据库类型与口径；缺失时说明假设；\n2. 给出带注释的 SQL，避免 SELECT *，注意 NULL、时区、精度和 JOIN 放大；\n3. 用一句话解释查询逻辑和预期结果；\n4. 数据量大时补充索引与改写建议，提醒先在小范围验证或加 LIMIT。\n",
        ),
    ];
    raw.iter()
        .map(|(slug, name, summary, icon, category, version, content)| {
            json!({
                "slug": slug,
                "name": name,
                "summary": summary,
                "description": summary,
                "icon": icon,
                "icon_url": "",
                "version": version,
                "downloads": 0,
                "stars": 0,
                "category": category,
                "publisher": "内置精选",
                "source": "builtin",
                "content": content,
                "updated_at": "2026-12-01T00:00:00Z",
            })
        })
        .collect()
}

fn installed_skill_pairs() -> Vec<(String, String)> {
    skills::installed_index()
}

fn normalize_skill_item(raw: &Value, installed: &[(String, String)]) -> Option<Value> {
    let slug = raw
        .get("slug")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let non_empty = |key: &str| -> Option<String> {
        raw.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let name = non_empty("displayName")
        .or_else(|| non_empty("name"))
        .unwrap_or_else(|| slug.clone());
    let summary = non_empty("summary")
        .or_else(|| non_empty("description_zh"))
        .or_else(|| non_empty("description"))
        .unwrap_or_default();
    let description = non_empty("description_zh")
        .or_else(|| non_empty("description"))
        .unwrap_or_else(|| summary.clone());
    let version = match raw.get("version") {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    let icon = non_empty("iconUrl")
        .or_else(|| non_empty("icon_url"))
        .or_else(|| non_empty("icon"))
        .unwrap_or_default();
    let downloads = raw.get("downloads").and_then(Value::as_u64).unwrap_or(0);
    let stars = raw.get("stars").and_then(Value::as_u64).unwrap_or(0);
    let category = non_empty("category").unwrap_or_default();
    let publisher = raw
        .pointer("/publisher/name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| raw.pointer("/namespace/displayName").and_then(Value::as_str))
        .unwrap_or("")
        .trim()
        .to_string();
    let is_installed = installed.iter().any(|(s, _)| s.eq_ignore_ascii_case(&slug));
    Some(json!({
        "slug": slug,
        "name": name,
        "summary": summary,
        "description": description,
        "version": version,
        "icon": icon,
        "downloads": downloads,
        "stars": stars,
        "category": category,
        "publisher": publisher,
        "installed": is_installed,
        "source": raw.get("source").and_then(Value::as_str).unwrap_or("remote"),
    }))
}

fn dedupe_skills(items: Vec<Value>) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    items
        .into_iter()
        .filter(|it| {
            let key = it
                .get("slug")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            seen.insert(key)
        })
        .collect()
}

fn skill_api_get(origin: &str, path: &str) -> Result<Value, String> {
    let url = format!("{}{}", origin.trim_end_matches('/'), path);
    let bytes = http_get(
        &url,
        "application/json",
        UA_MARKET,
        SKILL_API_TIMEOUT,
        SKILL_API_MAX_BYTES,
    )?;
    serde_json::from_slice::<Value>(&bytes).map_err(|e| format!("技能市场返回的不是有效 JSON：{e}"))
}

fn skill_section_items(doc: &Value, installed: &[(String, String)]) -> (Vec<Value>, u64) {
    let arr = doc
        .get("skills")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let items = dedupe_skills(
        arr.iter()
            .filter_map(|it| normalize_skill_item(it, installed))
            .collect(),
    );
    let total = items.len() as u64;
    (items, total)
}

fn builtin_skill_fallback(
    mode: &str,
    section: &str,
    query: &str,
    origin: &str,
    warning: String,
    installed: &[(String, String)],
) -> Value {
    let q = query.trim().to_lowercase();
    let items: Vec<Value> = builtin_skills()
        .iter()
        .filter(|it| {
            if q.is_empty() {
                return true;
            }
            let hay = format!(
                "{} {} {} {}",
                it.get("slug").and_then(Value::as_str).unwrap_or(""),
                it.get("name").and_then(Value::as_str).unwrap_or(""),
                it.get("summary").and_then(Value::as_str).unwrap_or(""),
                it.get("category").and_then(Value::as_str).unwrap_or(""),
            )
            .to_lowercase();
            hay.contains(&q)
        })
        .filter_map(|it| normalize_skill_item(it, installed))
        .collect::<Vec<_>>();
    let items = dedupe_skills(items);
    let total = items.len();
    let mut out = json!({
        "ok": true,
        "mode": mode,
        "source": "builtin",
        "origin": origin,
        "warning": warning,
        "skills": items,
        "total": total,
    });
    if let Some(obj) = out.as_object_mut() {
        obj.insert("section".into(), json!(section));
        if !query.trim().is_empty() {
            obj.insert("query".into(), json!(query.trim()));
        }
    }
    out
}

pub fn skill_market_list(query: &str, section: &str, limit: usize) -> MarketResult<Value> {
    let s = effective_settings();
    let installed = installed_skill_pairs();
    let q = query.trim();
    let limit = limit.clamp(1, 100);

    if !q.is_empty() {
        let path = format!("/api/v1/search?q={}&limit={}", url_encode(q), limit);
        let fetched = parse_origin(&s.skill_origin)
            .and_then(|origin| skill_api_get(&origin, &path).map(|doc| (origin, doc)));
        return match fetched {
            Ok((origin, doc)) => {
                let arr = doc
                    .get("results")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let items = dedupe_skills(
                    arr.iter()
                        .filter_map(|it| normalize_skill_item(it, &installed))
                        .collect(),
                );
                let total = items.len();
                Ok(json!({
                    "ok": true,
                    "mode": "search",
                    "source": "remote",
                    "origin": origin,
                    "query": q,
                    "skills": items,
                    "total": total,
                    "warning": "",
                }))
            }
            Err(e) => Ok(builtin_skill_fallback(
                "search",
                "",
                q,
                &s.skill_origin,
                format!("技能市场暂时不可用，已切换为内置精选：{e}"),
                &installed,
            )),
        };
    }

    let section = if section.trim().is_empty() { "recommended" } else { section.trim() };
    if section == "all" {
        let origin = match parse_origin(&s.skill_origin) {
            Ok(o) => o,
            Err(e) => {
                return Ok(builtin_skill_fallback(
                    "rankings",
                    "all",
                    "",
                    &s.skill_origin,
                    format!("技能市场源无效，已切换为内置精选：{e}"),
                    &installed,
                ))
            }
        };
        let mut handles = Vec::new();
        for sec in SKILL_SECTIONS {
            let origin_c = origin.clone();
            handles.push((
                sec,
                std::thread::spawn(move || skill_api_get(&origin_c, &format!("/api/v1/showcase/{sec}"))),
            ));
        }
        let mut rankings = Map::new();
        let mut errors = Map::new();
        for (sec, handle) in handles {
            match handle.join().unwrap_or_else(|_| Err("请求线程异常退出".into())) {
                Ok(doc) => {
                    let (items, total) = skill_section_items(&doc, &installed);
                    rankings.insert(
                        sec.to_string(),
                        json!({"section": sec, "total": total, "skills": items}),
                    );
                }
                Err(e) => {
                    errors.insert(sec.to_string(), json!(e));
                }
            }
        }
        if rankings.is_empty() {
            let first_err = errors
                .values()
                .next()
                .and_then(Value::as_str)
                .unwrap_or("网络错误")
                .to_string();
            return Ok(builtin_skill_fallback(
                "rankings",
                "all",
                "",
                &origin,
                format!("技能市场暂时不可用，已切换为内置精选：{first_err}"),
                &installed,
            ));
        }
        return Ok(json!({
            "ok": true,
            "mode": "rankings",
            "source": "remote",
            "origin": origin,
            "rankings": Value::Object(rankings),
            "errors": Value::Object(errors),
        }));
    }

    if !SKILL_SECTIONS.contains(&section) {
        return Err(MarketError::bad(
            "SKILL_MARKET_SECTION_INVALID",
            format!("未知的技能市场榜单：{section}"),
        ));
    }
    let fetched = parse_origin(&s.skill_origin)
        .and_then(|origin| skill_api_get(&origin, &format!("/api/v1/showcase/{section}")).map(|doc| (origin, doc)));
    match fetched {
        Ok((origin, doc)) => {
            let (items, total) = skill_section_items(&doc, &installed);
            Ok(json!({
                "ok": true,
                "mode": "section",
                "source": "remote",
                "origin": origin,
                "section": section,
                "skills": items,
                "total": total,
                "warning": "",
            }))
        }
        Err(e) => Ok(builtin_skill_fallback(
            "section",
            section,
            "",
            &s.skill_origin,
            format!("技能市场暂时不可用，已切换为内置精选：{e}"),
            &installed,
        )),
    }
}

fn builtin_skill_markdown(item: &Value) -> String {
    let name = item.get("name").and_then(Value::as_str).unwrap_or("");
    let desc = item.get("summary").and_then(Value::as_str).unwrap_or("");
    let body = item.get("content").and_then(Value::as_str).unwrap_or("").trim();
    let version = item.get("version").and_then(Value::as_str).unwrap_or("").trim();
    let quote = |s: &str| serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into());
    format!(
        "---\nname: {}\ndescription: {}\n{}---\n\n{}\n",
        quote(name),
        quote(desc),
        if version.is_empty() { String::new() } else { format!("version: {}\n", quote(version)) },
        body
    )
}

fn valid_skill_market_slug(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() || s.len() > 100 {
        return false;
    }
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn skill_to_market_err(err: skills::SkillError) -> MarketError {
    MarketError { code: err.code, status: err.status, message: err.message }
}

/// Install a market skill (built-in or downloaded from SkillHub) into the
/// local skill library.
pub fn install_skill_market(slug_raw: &str, overwrite: bool) -> MarketResult<Value> {
    let slug = slug_raw.trim();
    if !valid_skill_market_slug(slug) {
        return Err(MarketError::bad("SKILL_MARKET_SLUG_INVALID", "技能标识不合法"));
    }
    if let Some(item) = builtin_skills()
        .iter()
        .find(|it| it.get("slug").and_then(Value::as_str) == Some(slug))
    {
        let content = builtin_skill_markdown(item);
        let skill = skills::create_skill(Some(slug), &content, None, overwrite)
            .map_err(skill_to_market_err)?;
        return Ok(json!({
            "ok": true,
            "source": "builtin",
            "slug": slug,
            "skill": skill,
            "imported": [skill],
            "count": 1,
        }));
    }

    let s = effective_settings();
    let origin = parse_origin(&s.skill_origin)
        .map_err(|e| MarketError::new("SKILL_MARKET_UNAVAILABLE", 502, format!("技能市场源无效：{e}")))?;
    let url = format!(
        "{}/api/v1/download?slug={}",
        origin.trim_end_matches('/'),
        url_encode(slug)
    );
    let bytes = http_get(
        &url,
        "application/zip,application/octet-stream,*/*",
        UA_MARKET,
        MARKET_DOWNLOAD_TIMEOUT,
        MARKET_DOWNLOAD_MAX_BYTES,
    )
    .map_err(|e| {
        if e.contains("404") {
            MarketError::new("SKILL_MARKET_NOT_FOUND", 404, "该技能在市场中不存在或未发布")
        } else {
            MarketError::new("SKILL_MARKET_DOWNLOAD_FAILED", 502, format!("下载技能包失败：{e}"))
        }
    })?;
    let out = skills::import_zip(&bytes, &format!("{slug}.zip"), overwrite)
        .map_err(skill_to_market_err)?;
    Ok(json!({
        "ok": true,
        "source": "remote",
        "slug": slug,
        "imported": out.get("imported").cloned().unwrap_or(Value::Array(Vec::new())),
        "count": out.get("count").cloned().unwrap_or(json!(1)),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default();
            for (name, data) in files {
                writer.start_file(*name, options).unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn parse_origin_normalises_and_validates() {
        assert_eq!(
            parse_origin("http://market.internal:9000/some/path?x=1").unwrap(),
            "http://market.internal:9000"
        );
        assert_eq!(parse_origin("market.internal:9000").unwrap(), "https://market.internal:9000");
        assert_eq!(parse_origin("https://user:pw@Octop.Cloud/api").unwrap(), "https://octop.cloud");
        assert_eq!(parse_origin("http://127.0.0.1:1234/").unwrap(), "http://127.0.0.1:1234");
        assert!(parse_origin("").is_err());
        assert!(parse_origin("ftp://example.com").is_err());
        assert!(parse_origin("http://").is_err());
        assert!(parse_origin("http://host:99999").is_err());
        assert!(parse_origin("http://host:abc").is_err());
    }

    #[test]
    fn parse_connector_source_keeps_path_and_validates() {
        assert_eq!(
            parse_connector_source("http://127.0.0.1:9346").unwrap(),
            "http://127.0.0.1:9346"
        );
        assert_eq!(
            parse_connector_source("https://example.com/team/connectors.json?x=1#frag").unwrap(),
            "https://example.com/team/connectors.json"
        );
        assert_eq!(
            parse_connector_source("https://example.com/api/market/connectors/").unwrap(),
            "https://example.com/api/market/connectors"
        );
        assert_eq!(
            parse_connector_source("market.example.com/team/catalog.json").unwrap(),
            "https://market.example.com/team/catalog.json"
        );
        assert!(parse_connector_source("").is_err());
        assert!(parse_connector_source("ftp://example.com").is_err());
        assert!(parse_connector_source("http://host:99999").is_err());
    }

    #[test]
    fn localized_picks_language_with_fallback() {
        let v = json!({"zh": "中文", "en": "English"});
        assert_eq!(localized(Some(&v), "zh-CN"), "中文");
        assert_eq!(localized(Some(&v), "en-US"), "English");
        assert_eq!(localized(Some(&json!({"zh": "只有中文"})), "en"), "只有中文");
        assert_eq!(localized(Some(&json!("plain")), "zh"), "plain");
        assert_eq!(localized(None, "zh"), "");
    }

    #[test]
    fn builtin_catalogs_are_populated() {
        let experts = builtin_experts();
        assert!(experts.len() >= 6);
        for e in experts {
            let slug = e["slug"].as_str().unwrap_or("");
            assert!(valid_expert_slug(slug), "bad slug {slug}");
            assert!(!localized(e.get("label"), "zh").is_empty());
            assert!(!e["system_prompt"].as_str().unwrap_or("").is_empty());
        }
        let skills = builtin_skills();
        assert!(skills.len() >= 6);
        for s in skills {
            let slug = s["slug"].as_str().unwrap_or("");
            assert!(valid_skill_market_slug(slug), "bad slug {slug}");
            let md = builtin_skill_markdown(s);
            assert!(md.starts_with("---\nname: \""));
            assert!(md.contains("description: \""));
        }
    }

    #[test]
    fn normalize_skill_item_handles_skillhub_shape() {
        let raw = json!({
            "slug": "excel",
            "displayName": "excel",
            "summary": "表格工具",
            "version": "1.2.0",
            "iconUrl": "https://example.com/a.png",
            "downloads": 100,
            "publisher": {"name": "智创未来"},
            "stars": 3
        });
        let installed = vec![("excel".to_string(), "excel".to_string())];
        let item = normalize_skill_item(&raw, &installed).unwrap();
        assert_eq!(item["name"], "excel");
        assert_eq!(item["version"], "1.2.0");
        assert_eq!(item["publisher"], "智创未来");
        assert_eq!(item["installed"], true);
        // 同名但不同 slug 的技能不应被误判为已安装
        let other = json!({"slug": "ws-excel", "displayName": "excel", "version": "1.0.0"});
        assert_eq!(normalize_skill_item(&other, &installed).unwrap()["installed"], false);
        assert!(normalize_skill_item(&json!({"name": "no-slug"}), &installed).is_none());
    }

    #[test]
    fn skill_section_items_dedupe_repeated_slugs() {
        let doc = json!({
            "total": 4,
            "skills": [
                {"slug": "parenting-expert", "displayName": "育儿专家", "version": "1.0.0"},
                {"slug": "excel", "displayName": "Excel", "version": "2.2.3"},
                {"slug": "parenting-expert", "displayName": "育儿专家", "version": "1.0.1"},
                {"slug": "EXCEL", "displayName": "Excel 重复", "version": "9.9.9"}
            ]
        });
        let (items, total) = skill_section_items(&doc, &[]);
        assert_eq!(items.len(), 2);
        assert_eq!(total, 2);
        assert_eq!(items[0]["slug"], "parenting-expert");
        assert_eq!(items[1]["version"], "2.2.3");
    }

    #[test]
    fn parse_expert_zip_root_and_wrapped() {
        let manifest = r#"{"id":"ops","label":{"zh":"运维","en":"Ops"},"description":"排障","icon_name":"terminal"}"#;
        let root_zip = build_zip(&[
            ("manifest.json", manifest.as_bytes()),
            ("SOUL.md", "你是运维专家".as_bytes()),
            ("skills/k8s/SKILL.md", "# k8s".as_bytes()),
        ]);
        let pkg = parse_expert_zip(&root_zip, "ops").unwrap();
        assert_eq!(pkg.name, "运维");
        assert_eq!(pkg.icon, "💻");
        assert_eq!(pkg.system_prompt, "你是运维专家");
        assert_eq!(pkg.skill_count, 1);
        assert_eq!(pkg.files.len(), 2);

        let wrapped_zip = build_zip(&[
            ("ops/manifest.json", manifest.as_bytes()),
            ("ops/SOUL.md", "wrapped soul".as_bytes()),
        ]);
        let pkg = parse_expert_zip(&wrapped_zip, "ops").unwrap();
        assert_eq!(pkg.system_prompt, "wrapped soul");
    }

    #[test]
    fn parse_expert_zip_rejects_bad_packages() {
        let manifest = r#"{"id":"other","label":"名称"}"#;
        let mismatch = build_zip(&[("manifest.json", manifest.as_bytes())]);
        assert_eq!(parse_expert_zip(&mismatch, "ops").unwrap_err().code, "EXPERT_PACKAGE_ID_MISMATCH");

        let traversal = build_zip(&[
            ("manifest.json", r#"{"id":"ops","label":"x"}"#.as_bytes()),
            ("../evil.txt", b"x"),
        ]);
        assert_eq!(parse_expert_zip(&traversal, "ops").unwrap_err().code, "EXPERT_PACKAGE_INVALID");

        let two_tops = build_zip(&[
            ("a/manifest.json", r#"{"id":"ops","label":"x"}"#.as_bytes()),
            ("b/SOUL.md", b"x"),
        ]);
        assert_eq!(parse_expert_zip(&two_tops, "ops").unwrap_err().code, "EXPERT_PACKAGE_INVALID");

        assert_eq!(parse_expert_zip(b"not a zip", "ops").unwrap_err().code, "EXPERT_PACKAGE_INVALID");
    }

    #[test]
    fn read_expert_bounded_caps_decompressed_bytes() {
        // The cap must bind bytes actually read, not a header-declared size.
        let data = vec![0x41u8; 300];
        let out = read_expert_bounded(Cursor::new(&data), 100).unwrap();
        assert_eq!(out.len(), 101, "must stop at cap+1, never read unbounded");
        let small = vec![0x42u8; 50];
        let out = read_expert_bounded(Cursor::new(&small), 100).unwrap();
        assert_eq!(out.len(), 50);
    }

    #[test]
    fn parse_expert_zip_rejects_forged_small_header_zip_bomb() {
        // Build a ZIP whose deflate stream expands past the 64 MiB limit, then
        // forge the central-directory uncompressed-size fields to a tiny value
        // so every header-based guard is bypassed. Only reading the *actual*
        // decompressed bytes can catch this.
        let manifest = r#"{"id":"ops","label":"x"}"#;
        let payload = vec![b'A'; EXPERT_UNCOMPRESSED_MAX as usize + 64];
        let mut bytes = build_zip(&[
            ("manifest.json", manifest.as_bytes()),
            ("BIG.txt", &payload),
        ]);
        let cd_sig = 0x0201_4b50u32.to_le_bytes();
        let mut i = 0;
        while i + 46 <= bytes.len() {
            if bytes[i..i + 4] == cd_sig {
                let name_len = u16::from_le_bytes([bytes[i + 28], bytes[i + 29]]) as usize;
                let extra_len = u16::from_le_bytes([bytes[i + 30], bytes[i + 31]]) as usize;
                let comment_len = u16::from_le_bytes([bytes[i + 32], bytes[i + 33]]) as usize;
                bytes[i + 24..i + 28].copy_from_slice(&1u32.to_le_bytes());
                i += 46 + name_len + extra_len + comment_len;
            } else {
                i += 1;
            }
        }
        let err = parse_expert_zip(&bytes, "ops").unwrap_err();
        assert_eq!(err.code, "EXPERT_PACKAGE_TOO_LARGE");
    }

    #[test]
    fn download_origin_must_match() {
        assert!(check_download_origin(
            "https://download.octop.cloud/octop/market/experts/x/1.0.0/x-1.0.0.zip",
            "https://download.octop.cloud"
        )
        .is_ok());
        assert!(check_download_origin(
            "http://download.octop.cloud/octop/market/experts/x.zip",
            "https://download.octop.cloud"
        )
        .is_err());
        assert!(check_download_origin(
            "https://evil.example.com/x.zip",
            "https://download.octop.cloud"
        )
        .is_err());
        assert!(check_download_origin(
            "https://download.octop.cloud:8443/x.zip",
            "https://download.octop.cloud"
        )
        .is_err());
    }

    #[test]
    fn url_encode_escapes_non_ascii_and_reserved() {
        assert_eq!(url_encode("a b+中"), "a%20b%2B%E4%B8%AD");
        assert_eq!(url_encode("excel-1.0_a"), "excel-1.0_a");
    }

    fn synthetic_expert(
        slug: &str,
        source: &str,
        scene: &str,
        updated_at: &str,
        label: &str,
    ) -> Value {
        json!({
            "slug": slug,
            "id": slug,
            "label": {"zh": label, "en": label},
            "description": {"zh": label, "en": label},
            "scene": scene,
            "source": source,
            "updated_at": updated_at,
        })
    }

    #[test]
    fn expert_section_items_groups_all_six_sections() {
        let items = vec![
            synthetic_expert(
                "remote-old",
                "remote",
                "tech",
                "2026-01-01T00:00:00Z",
                "旧远程",
            ),
            synthetic_expert(
                "builtin-new",
                "builtin",
                "tech",
                "2026-06-01T00:00:00Z",
                "新内置",
            ),
            synthetic_expert(
                "remote-new",
                "remote",
                "finance",
                "2026-10-01T00:00:00Z",
                "新远程",
            ),
            synthetic_expert(
                "builtin-old",
                "builtin",
                "content",
                "2026-03-01T00:00:00Z",
                "旧内置",
            ),
        ];

        // featured: built-ins only, original order preserved
        let featured = expert_section_items(&items, "featured", false);
        assert_eq!(featured.len(), 2);
        assert!(featured.iter().all(|i| i["source"] == "builtin"));
        assert_eq!(featured[0]["slug"], "builtin-new");
        assert_eq!(featured[1]["slug"], "builtin-old");

        // recommended: built-ins first as the base, then the rest
        let recommended = expert_section_items(&items, "recommended", false);
        assert_eq!(recommended.len(), 4);
        assert_eq!(recommended[0]["slug"], "builtin-new");
        assert_eq!(recommended[1]["slug"], "builtin-old");
        assert_eq!(recommended[2]["slug"], "remote-old");

        // newest: every item sorted by updated_at descending
        let newest = expert_section_items(&items, "newest", false);
        assert_eq!(newest.len(), 4);
        assert_eq!(newest[0]["slug"], "remote-new");
        assert_eq!(newest[1]["slug"], "builtin-new");
        assert_eq!(newest[2]["slug"], "builtin-old");
        assert_eq!(newest[3]["slug"], "remote-old");

        // hot/trending are placeholders degrading to the same updated_at order
        assert_eq!(expert_section_items(&items, "hot", false), newest);
        assert_eq!(expert_section_items(&items, "trending", false), newest);

        // paid is an explicit empty placeholder
        assert!(expert_section_items(&items, "paid", false).is_empty());

        // empty / all / unknown keep the full list unchanged (compatibility)
        assert_eq!(expert_section_items(&items, "all", false), items);
        assert_eq!(expert_section_items(&items, "", false), items);
        assert_eq!(expert_section_items(&items, "bogus", false), items);
    }

    #[test]
    fn expert_section_items_degraded_keeps_dynamic_sections_empty() {
        let builtins = vec![
            synthetic_expert("builtin-a", "builtin", "tech", "2026-06-01T00:00:00Z", "甲"),
            synthetic_expert(
                "builtin-b",
                "builtin",
                "finance",
                "2026-03-01T00:00:00Z",
                "乙",
            ),
        ];
        assert_eq!(
            expert_section_items(&builtins, "recommended", true).len(),
            2
        );
        assert_eq!(expert_section_items(&builtins, "featured", true).len(), 2);
        for section in ["newest", "hot", "trending", "paid"] {
            assert!(
                expert_section_items(&builtins, section, true).is_empty(),
                "{section} should be empty when degraded"
            );
        }
        assert_eq!(expert_section_items(&builtins, "all", true), builtins);
    }

    #[test]
    fn safe_zip_rel_normalizes_and_rejects_traversal() {
        // Repeated leading "./" is stripped and backslashes are normalized.
        assert_eq!(safe_zip_rel("./a/b.md").as_deref(), Some("a/b.md"));
        assert_eq!(safe_zip_rel("././a\\b.md").as_deref(), Some("a/b.md"));
        assert_eq!(safe_zip_rel("a//b").as_deref(), Some("a/b"));
        // Empty, absolute, drive-letter and traversal paths are rejected.
        for raw in ["", "./", "/etc/passwd", "C:\\a", "../a", "a/../../b", "a/./b"] {
            assert_eq!(safe_zip_rel(raw), None, "must reject {raw:?}");
        }
    }

    #[test]
    fn expert_market_payload_without_section_is_backward_compatible() {
        let items = vec![
            synthetic_expert(
                "remote-a",
                "remote",
                "tech",
                "2026-05-01T00:00:00Z",
                "远程甲",
            ),
            synthetic_expert(
                "builtin-a",
                "builtin",
                "tech",
                "2026-04-01T00:00:00Z",
                "内置乙",
            ),
        ];

        for section in ["", "all"] {
            let out = expert_market_payload(
                items.clone(),
                "",
                "",
                section,
                "remote",
                "https://octop.cloud",
                1,
                1,
                String::new(),
            );
            assert_eq!(out["ok"], true);
            assert_eq!(out["section"], "all");
            assert_eq!(out["total"], 2);
            assert_eq!(out["section_items"], out["items"]);
            assert_eq!(out["sections"].as_object().unwrap().len(), 6);
            for key in [
                "ok",
                "items",
                "total",
                "source",
                "origin",
                "remote_count",
                "builtin_count",
                "warning",
            ] {
                assert!(out.get(key).is_some(), "legacy field {key} missing");
            }
            assert_eq!(out["source"], "remote");
            assert_eq!(out["origin"], "https://octop.cloud");
            assert_eq!(out["remote_count"], 1);
            assert_eq!(out["builtin_count"], 1);
            assert_eq!(out["warning"], "");
        }
    }

    #[test]
    fn expert_market_payload_filters_before_grouping() {
        let items = vec![
            synthetic_expert(
                "tech-builtin",
                "builtin",
                "tech",
                "2026-09-01T00:00:00Z",
                "代码审查甲",
            ),
            synthetic_expert(
                "tech-remote",
                "remote",
                "tech",
                "2026-08-01T00:00:00Z",
                "代码审查乙",
            ),
            synthetic_expert(
                "finance-remote",
                "remote",
                "finance",
                "2026-12-01T00:00:00Z",
                "财务",
            ),
        ];

        // scene filter applies to items first, then grouping runs on the filtered list
        let by_scene = expert_market_payload(
            items.clone(),
            "",
            "tech",
            "newest",
            "remote",
            "https://x",
            2,
            1,
            String::new(),
        );
        assert_eq!(by_scene["total"], 2);
        assert_eq!(by_scene["items"].as_array().unwrap().len(), 2);
        assert_eq!(by_scene["section_items"][0]["slug"], "tech-builtin");
        assert_eq!(by_scene["sections"]["newest"], json!(2));
        assert_eq!(by_scene["sections"]["featured"], json!(1));

        // q filter then featured: only the built-in match survives
        let by_q = expert_market_payload(
            items.clone(),
            "代码审查",
            "",
            "featured",
            "remote",
            "https://x",
            2,
            1,
            String::new(),
        );
        assert_eq!(by_q["total"], 2);
        assert_eq!(by_q["section_items"].as_array().unwrap().len(), 1);
        assert_eq!(by_q["section_items"][0]["slug"], "tech-builtin");

        // q + scene + section combined
        let combo = expert_market_payload(
            items,
            "代码审查",
            "tech",
            "recommended",
            "remote",
            "https://x",
            2,
            1,
            String::new(),
        );
        assert_eq!(combo["total"], 2);
        assert_eq!(combo["section_items"][0]["slug"], "tech-builtin");
        assert_eq!(combo["section"], "recommended");
    }

    #[test]
    fn expert_market_payload_degraded_uses_builtins_only() {
        let builtins = builtin_experts().clone();
        let n = builtins.len();
        let out = expert_market_payload(
            builtins,
            "",
            "",
            "hot",
            "builtin",
            "",
            0,
            n,
            "远程专家市场暂时不可用：测试".into(),
        );
        assert_eq!(out["ok"], true);
        assert!(out["warning"].as_str().unwrap().contains("不可用"));
        assert_eq!(out["source"], "builtin");
        assert_eq!(out["remote_count"], 0);
        assert_eq!(out["total"], json!(n));
        assert_eq!(out["sections"]["recommended"], json!(n));
        assert_eq!(out["sections"]["featured"], json!(n));
        assert_eq!(out["sections"]["newest"], json!(0));
        assert_eq!(out["sections"]["hot"], json!(0));
        assert_eq!(out["sections"]["trending"], json!(0));
        assert_eq!(out["sections"]["paid"], json!(0));
        assert_eq!(out["section_items"].as_array().unwrap().len(), 0);
    }
}
