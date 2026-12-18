//! External integration configuration — personal edition.
//!
//! Ported settings surface from upstream routers: `voice`, `media_generation`,
//! `ollama_models`, `onnx_models`, `acp`, `tls`, `observability`, `channels`,
//! `security` (tool approval / command guardrails). External platforms need
//! user-supplied credentials, so the personal edition provides a real,
//! persisted configuration layer + preset catalogue + connection probe; it
//! does not bundle platform SDKs or binary models. `configured=false` is
//! returned honestly when credentials are absent.

use crate::personal::personal_root;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

static INTEG_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone)]
pub struct IntegError { pub code: &'static str, pub status: u16, pub message: String }
type IResult<T> = Result<T, IntegError>;
fn err(code: &'static str, status: u16, msg: impl Into<String>) -> IntegError {
    IntegError { code, status, message: msg.into() }
}

/// SSRF guard shared by the connection probe, the skill URL importer and the
/// custom-MCP test/RPC paths.
///
/// Only https is universally allowed, and only for public DNS hosts. Plain
/// http is restricted to the three GitHub hosts the skill importer downloads
/// from plus any host explicitly named in the `OCTOP_MCP_HTTP_ALLOW`
/// environment variable (comma-separated, exact or sub-domain match).
/// Loopback, private, link-local and literal IP targets - in every common
/// notation, including the `.local` / `.internal` / `.localdomain` /
/// `.home.arpa` suffixes - are always rejected so a remote page cannot use
/// this loopback sidecar to reach the local network.
pub fn is_safe_external_url(url: &str) -> bool {
    let trimmed = url.trim();

    // Parse with the exact same WHATWG parser ureq 2.x uses (the `url` crate).
    // The old implementation derived the host with string splits, which
    // disagreed with ureq on `\`: for special schemes a backslash terminates
    // the authority BEFORE userinfo parsing, so an input such as
    // `https://127.0.0.1\@github.com/` looked like github.com to the guard
    // while ureq actually connected to 127.0.0.1 (parser differential SSRF).
    // Validating the parsed host removes that differential entirely: the host
    // we check below is the host the network client resolves and connects to.
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return false;
    };
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return false;
    }

    // Defence in depth: a raw backslash in the authority is itself a bypass
    // signal even when the parsed host would otherwise look public. Locate the
    // authority relative to the scheme colon and reject it there; a backslash
    // in the path/query after the first `/`, `?` or `#` is harmless.
    if let Some(scheme_end) = trimmed.find(':') {
        let after_scheme = &trimmed[scheme_end + 1..];
        let authority_region = after_scheme.strip_prefix("//").unwrap_or(after_scheme);
        let authority = authority_region
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("");
        if authority.contains('\\') {
            return false;
        }
    }

    // userinfo is a common SSRF/obfuscation vector and none of our callers
    // need it (credentials are supplied out of band). Reject it so forms like
    // `https://127.0.0.1@github.com/` cannot slip through either.
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }

    // `host_str()` is the exact target the client connects to. For IPv6 this
    // is the bracket-less address; `is_ip_literal_host` still rejects `:` and
    // parsed `Ipv6Addr`/`Ipv4Addr` forms (::1, fc00::, mapped v4, ...).
    let Some(host_raw) = parsed.host_str() else {
        return false;
    };
    if host_raw.is_empty()
        || host_raw.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    // Bracketed IPv6 and any IPv6 notation are never allowed.
    if host_raw.starts_with('[') || host_raw.contains(':') {
        return false;
    }
    let host = host_raw.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || !host_looks_public(&host) {
        return false;
    }
    if scheme == "http" {
        const GITHUB_HTTP_ALLOWED: &[&str] = &[
            "github.com",
            "raw.githubusercontent.com",
            "codeload.github.com",
        ];
        return GITHUB_HTTP_ALLOWED.contains(&host.as_str())
            || host_in_http_allowlist(&host);
    }
    true
}

/// Strict public-host check shared by every caller. Combines the original
/// `is_ip_literal_host` rejection with the stricter custom-MCP rules:
/// reserved local suffixes are refused and a public host must be a FQDN with
/// an alphabetic TLD.
fn host_looks_public(host: &str) -> bool {
    if host.is_empty() {
        return false;
    }
    if host == "localhost"
        || [".localhost", ".local", ".internal", ".localdomain", ".home.arpa"]
            .iter()
            .any(|s| host.ends_with(s))
    {
        return false;
    }
    if is_ip_literal_host(host) {
        return false;
    }
    // A public hostname must be a FQDN with an alphabetic TLD.
    let Some((_name, tld)) = host.rsplit_once('.') else {
        return false;
    };
    !tld.is_empty() && tld.chars().all(|c| c.is_ascii_alphabetic())
}

fn is_ip_literal_host(host: &str) -> bool {
    if host.parse::<std::net::Ipv4Addr>().is_ok() || host.parse::<std::net::Ipv6Addr>().is_ok() {
        return true;
    }
    if host.contains(':') {
        // Unbracketed IPv6.
        return true;
    }
    // Decimal / hex integer encodings of IPv4 (2130706433, 0x7f000001).
    if let Some(hex) = host.strip_prefix("0x") {
        return !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit());
    }
    if host.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    // Dotted decimal / octal encodings where every part is numeric, covering
    // odd leading-zero forms `Ipv4Addr` may refuse to parse (010.0.0.1).
    if host
        .split('.')
        .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
    {
        return true;
    }
    // Explicit private / reserved ranges, including odd leading-zero forms
    // that `Ipv4Addr` may refuse to parse.
    for prefix in ["127.", "10.", "192.168.", "169.254.", "0.0.0.0"] {
        if host.starts_with(prefix) {
            return true;
        }
    }
    if let Some(second) = host.strip_prefix("172.").and_then(|r| r.split('.').next()) {
        if let Ok(n) = second.parse::<u8>() {
            if (16..=31).contains(&n) {
                return true;
            }
        }
    }
    false
}

/// Hosts explicitly allowed for plaintext HTTP by the operator via the
/// comma-separated `OCTOP_MCP_HTTP_ALLOW` variable (exact or sub-domain match).
fn host_in_http_allowlist(host: &str) -> bool {
    let Ok(allow) = std::env::var("OCTOP_MCP_HTTP_ALLOW") else {
        return false;
    };
    allow
        .split(',')
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .any(|h| {
            let h = h.trim_end_matches('.').to_ascii_lowercase();
            host == h || host.ends_with(&format!(".{h}"))
        })
}

fn file() -> PathBuf { personal_root().join("integrations.json") }

const DOMAINS: &[&str] = &[
    "voice", "media", "ollama", "onnx", "acp", "tls", "observability", "channels", "guardrails",
];

fn load_all() -> IResult<Value> {
    let path = file();
    let mut root = fs::read_to_string(&path).ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| json!({}));
    if !root.is_object() { root = json!({}); }
    for d in DOMAINS {
        if root.get(*d).is_none() {
            root[*d] = defaults(d);
        }
    }
    // Backward compatibility: guardrails configs saved before `security_level`
    // existed (or with a null value) are read back as the default tier.
    if let Some(guardrails) = root.get_mut("guardrails") {
        let missing = guardrails
            .get("security_level")
            .map(|v| !v.is_string())
            .unwrap_or(true);
        if missing {
            guardrails["security_level"] = json!("default");
        }
    }
    Ok(root)
}

fn save_all(root: &Value) -> IResult<()> {
    let path = file();
    if let Some(p) = path.parent() { fs::create_dir_all(p).map_err(|e| err("INTEG_IO", 500, e.to_string()))?; }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(root).unwrap_or_default())
        .map_err(|e| err("INTEG_IO", 500, e.to_string()))?;
    fs::rename(&tmp, &path).map_err(|e| err("INTEG_IO", 500, e.to_string()))
}

fn defaults(domain: &str) -> Value {
    match domain {
        "voice" => json!({"providers": [], "active": {"stt": "", "tts": ""}}),
        "media" => json!({"enabled": false, "providers": [], "default_image_provider": null, "default_video_provider": null}),
        "ollama" => json!({"enabled": false, "base_url": "http://127.0.0.1:11434", "models": []}),
        "onnx" => json!({"enabled": false, "service_url": "", "model": ""}),
        "acp" => json!({"runners": {}}),
        "tls" => json!({"enabled": false, "domain": "", "email": ""}),
        "observability" => json!({"langfuse": {"enabled": false, "public_key": "", "host": "https://cloud.langfuse.com", "secret_key_set": false}, "cls": {"enabled": false, "region": "", "topic_id": ""}}),
        "channels" => json!({"channels": {}}),
        "guardrails" => json!({
            "security_level": "default",
            "require_approval": ["shell", "file_delete"],
            "command_denylist": ["rm -rf /", "format c:", "del /f /s /q"],
            "max_shell_timeout_sec": 120,
            "block_official_channel": false,
        }),
        _ => json!({}),
    }
}

pub fn list() -> Value {
    match load_all() {
        Ok(root) => {
            // Never expose raw credentials through the bulk list endpoint.
            // sanitize() is idempotent and leaves non-credential domains intact.
            let settings = root.as_object().map(|map| {
                let mut clean = serde_json::Map::new();
                for (domain, value) in map {
                    clean.insert(domain.clone(), sanitize(domain, value));
                }
                Value::Object(clean)
            }).unwrap_or(root);
            json!({"ok": true, "settings": settings, "domains": DOMAINS})
        }
        Err(e) => json!({"ok": false, "error": e.code, "message": e.message}),
    }
}

pub fn get(domain: &str) -> Value {
    if !DOMAINS.contains(&domain) {
        return json!({"ok": false, "error": "INTEG_DOMAIN_INVALID", "message": "未知配置域"});
    }
    match load_all() {
        Ok(root) => json!({"ok": true, "domain": domain, "settings": root.get(domain).cloned().unwrap_or_else(|| defaults(domain))}),
        Err(e) => json!({"ok": false, "error": e.code, "message": e.message}),
    }
}

pub fn put(domain: &str, body: &Value) -> Value {
    let _g = INTEG_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    if !DOMAINS.contains(&domain) {
        return json!({"ok": false, "error": "INTEG_DOMAIN_INVALID", "message": "未知配置域"});
    }
    if !body.is_object() {
        return json!({"ok": false, "error": "INTEG_BODY_INVALID", "message": "配置必须是对象"});
    }
    let result = (|| -> IResult<Value> {
        let mut root = load_all()?;
        let merged = merge_config(root.get(domain).cloned().unwrap_or_else(|| defaults(domain)), body);
        root[domain] = merged.clone();
        save_all(&root)?;
        Ok(merged)
    })();
    match result {
        Ok(s) => json!({"ok": true, "domain": domain, "settings": s}),
        Err(e) => json!({"ok": false, "error": e.code, "message": e.message}),
    }
}

fn merge_config(existing: Value, patch: &Value) -> Value {
    let mut base = existing;
    match (base.as_object_mut(), patch.as_object()) {
        (Some(map), Some(p)) => {
            for (k, v) in p {
                if v.is_object() {
                    let cur = map.get(k).cloned().unwrap_or(json!({}));
                    map.insert(k.clone(), merge_config(cur, v));
                } else {
                    map.insert(k.clone(), v.clone());
                }
            }
            // Recompute `configured` / `secret_key_set` style flags if present.
            if map.contains_key("secret_key") {
                let has = map.get("secret_key").and_then(Value::as_str).map(|s| !s.is_empty()).unwrap_or(false);
                let already = map.get("secret_key_set").and_then(Value::as_bool).unwrap_or(false);
                map.insert("secret_key_set".into(), json!(has || already));
                map.remove("secret_key");
            }
            if map.contains_key("api_key") {
                let has = map.get("api_key").and_then(Value::as_str).map(|s| !s.is_empty()).unwrap_or(false);
                map.insert("api_key_set".into(), json!(has));
                // Keep api_key persisted locally (personal edition stores on device),
                // but ensure the response never echoes it is handled by sanitize().
            }
            Value::Object(map.clone())
        }
        _ => patch.clone(),
    }
}

/// Remove secret values before returning to the UI (masking like upstream).
pub fn sanitize(domain: &str, settings: &Value) -> Value {
    let mut v = settings.clone();
    let secret_keys = [
        "api_key", "secret_key", "token", "app_secret", "app_key", "secret", "access_token",
        "password",
    ];
    fn walk(v: &mut Value, keys: &[&str]) {
        match v {
            Value::Object(map) => {
                for (k, child) in map.iter_mut() {
                    if keys.contains(&k.as_str()) && child.is_string() {
                        let s = child.as_str().unwrap_or("");
                        *child = json!(if s.is_empty() { "" } else { "********" });
                    } else { walk(child, keys); }
                }
            }
            Value::Array(arr) => for c in arr { walk(c, keys); },
            _ => {}
        }
    }
    if domain == "channels" || domain == "observability" || domain == "voice" || domain == "media" {
        walk(&mut v, &secret_keys);
    }
    v
}

/// Credential fields for the channel form, sourced from the single schema in
/// `channels_gateway` so the UI and the offline preflight agree.
fn credential_fields_json(kind: &str) -> Value {
    Value::Array(
        crate::channels_gateway::credential_spec(kind)
            .into_iter()
            .map(|f| f.to_value())
            .collect(),
    )
}

/// Preset catalogue (voice / media providers) — from upstream presets.
pub fn presets(kind: &str) -> Value {
    match kind {
        "media" => json!({"ok": true, "presets": [
            {"id":"openai","display_name":"OpenAI 兼容","base_url":"https://api.openai.com/v1","image_models":["gpt-image-1","dall-e-3"],"video_models":["sora"]},
            {"id":"gemini","display_name":"Google Gemini","base_url":"https://generativelanguage.googleapis.com","image_models":["gemini-2.5-flash-image"],"video_models":["veo"]},
            {"id":"dashscope","display_name":"阿里云百炼","base_url":"https://dashscope.aliyuncs.com/api/v1","image_models":["wanx2.1-t2i-turbo"],"video_models":["wan2.1"]}
        ]}),
        "voice" => json!({"ok": true, "presets": [
            {"id":"openai","display_name":"OpenAI 兼容","capabilities":["stt","tts"],"base_url":"https://api.openai.com/v1"},
            {"id":"azure","display_name":"Azure 语音","capabilities":["stt","tts"],"base_url":"https://api.cognitive.microsoft.com"},
            {"id":"local","display_name":"本地服务","capabilities":["stt","tts"],"base_url":"http://127.0.0.1:9000"}
        ]}),
        "channels" => json!({"ok": true, "kinds": [
            {"kind":"feishu","label":"飞书","hint":"飞书开放平台企业自建应用凭证","fields":credential_fields_json("feishu")},
            {"kind":"dingtalk","label":"钉钉","hint":"钉钉开放平台 Stream 模式机器人","fields":credential_fields_json("dingtalk")},
            {"kind":"wecom","label":"企业微信 AI Bot","hint":"企业微信 AI Bot（第三方 wecom-aibot-sdk），ws_url 非 websocket_url","fields":credential_fields_json("wecom")},
            {"kind":"qq","label":"QQ","hint":"QQ 开放平台 Bot v2，clientSecret 映射为 secret","fields":credential_fields_json("qq")},
            {"kind":"wechat","label":"微信（iLink Bot）","hint":"微信 iLink Bot 扫码绑定所得 token；非个人微信号","fields":credential_fields_json("wechat")}
        ]}),
        _ => json!({"ok": false, "error": "PRESET_KIND_INVALID", "message": "未知预设类型"}),
    }
}

/// Connection probe: a best-effort GET to the configured base_url. No credentials
/// are uploaded by this probe beyond what the user configured for that endpoint.
pub fn probe(base_url: &str) -> Value {
    let url = base_url.trim();
    if url.is_empty() { return json!({"ok": false, "reachable": false, "message": "未配置服务地址"}); }
    if !is_safe_external_url(url) {
        return json!({"ok": false, "reachable": false, "message": "地址不在允许范围"});
    }
    // ureq 2.x configures redirects on the Agent. Disable them so a trusted
    // host cannot 30x-redirect the probe into a loopback/private address.
    let agent = ureq::AgentBuilder::new().redirects(0).build();
    match agent.get(url).timeout(Duration::from_secs(6)).call() {
        Ok(resp) => json!({"ok": true, "reachable": true, "status": resp.status()}),
        Err(ureq::Error::Status(code, _)) => json!({"ok": true, "reachable": true, "status": code}),
        Err(e) => json!({"ok": false, "reachable": false, "message": e.to_string()}),
    }
}

/// Read the three-tier security level from the `guardrails` domain.
///
/// Levels: `"chat_only"` (no tools injected), `"default"` (safe A-class tools)
/// and `"full_access"`. Missing/blank/legacy configs are treated as
/// `"default"` for backward compatibility.
pub fn guardrails_security_level() -> String {
    let cfg = load_all()
        .map(|r| r.get("guardrails").cloned().unwrap_or_else(|| defaults("guardrails")))
        .unwrap_or_else(|_| defaults("guardrails"));
    cfg.get("security_level")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default")
        .to_string()
}

/// Privacy switch: when `guardrails.block_official_channel` is true, requests
/// routed to the official WorkBuddy/CodeBuddy cloud endpoint are refused so
/// conversations and images never leave the machine via that channel.
pub fn official_channel_blocked() -> bool {
    load_all()
        .map(|r| r.get("guardrails").cloned().unwrap_or_else(|| defaults("guardrails")))
        .ok()
        .and_then(|cfg| cfg.get("block_official_channel").and_then(Value::as_bool))
        .unwrap_or(false)
}

/// Guardrail check for a planned shell command (upstream `security.py` +
/// `infra/cron/script_policy.py`). Returns whether it is allowed and why.
pub fn check_command(command: &str) -> Value {
    let cfg = load_all().map(|r| r.get("guardrails").cloned().unwrap_or_else(|| defaults("guardrails")))
        .unwrap_or_else(|_| defaults("guardrails"));
    let denylist: Vec<String> = cfg.get("command_denylist").and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let tokens = normalized_command_tokens(command);
    let hit = denylist.iter().find(|d| contains_token_sequence(&tokens, &normalized_command_tokens(d)));
    match hit {
        Some(d) => json!({"ok": true, "allowed": false, "reason": "command_denied", "matched": d}),
        None => json!({"ok": true, "allowed": true, "reason": "ok", "require_approval": cfg.get("require_approval").cloned().unwrap_or(json!([]))}),
    }
}

/// Normalize a command into lowercase tokens: split on any whitespace
/// (spaces, tabs, newlines) and expand combined short flags (`-rf` -> `-r`,
/// `-f`) so the same dangerous command written with different spacing or flag
/// grouping still matches a denylist entry.
fn normalized_command_tokens(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in command.to_ascii_lowercase().split_whitespace() {
        if token.len() > 2 && token.starts_with('-') && !token.starts_with("--")
            && token[1..].chars().all(|c| c.is_ascii_alphabetic())
        {
            for c in token[1..].chars() {
                out.push(format!("-{c}"));
            }
        } else {
            out.push(token.to_string());
        }
    }
    out
}

/// True only when `needle` appears as a contiguous token subsequence of
/// `haystack` (token-level, not substring, matching).
fn contains_token_sequence(haystack: &[String], needle: &[String]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    (0..=haystack.len() - needle.len())
        .any(|i| haystack[i..i + needle.len()] == needle[..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_are_complete() {
        let v = list();
        assert_eq!(v["ok"], true);
        let settings = v["settings"].as_object().unwrap();
        for d in DOMAINS { assert!(settings.contains_key(*d), "missing domain {d}"); }
    }

    #[test]
    fn secrets_are_masked() {
        let cfg = json!({"api_key":"sk-secret-123","base_url":"https://x","nested":{"token":"abc"}});
        let clean = sanitize("media", &cfg);
        assert_eq!(clean["api_key"], "********");
        assert_eq!(clean["nested"]["token"], "********");
        assert_eq!(clean["base_url"], "https://x");
    }

    #[test]
    fn channel_secrets_are_masked_in_both_shapes() {
        // New object shape keyed by kind.
        let object_cfg = json!({"channels": {
            "feishu": {"app_id": "cli_a", "app_secret": "fs-secret"},
            "dingtalk": {"app_key": "dt-key", "app_secret": "dt-secret"},
            "qq": {"app_id": "1020", "secret": "qq-secret"},
            "wechat": {"token": "wx-token", "account_id": "12345"}
        }});
        let clean = sanitize("channels", &object_cfg);
        let ch = &clean["channels"];
        assert_eq!(ch["feishu"]["app_id"], "cli_a");
        assert_eq!(ch["feishu"]["app_secret"], "********");
        assert_eq!(ch["dingtalk"]["app_key"], "********");
        assert_eq!(ch["dingtalk"]["app_secret"], "********");
        assert_eq!(ch["qq"]["app_id"], "1020");
        assert_eq!(ch["qq"]["secret"], "********");
        assert_eq!(ch["wechat"]["token"], "********");
        assert_eq!(ch["wechat"]["account_id"], "12345");

        // Legacy array shape (entries carry a `kind`).
        let array_cfg = json!({"channels": [
            {"kind": "wecom", "bot_id": "bot-a", "secret": "wc-secret", "ws_url": "wss://x"}
        ]});
        let clean = sanitize("channels", &array_cfg);
        assert_eq!(clean["channels"][0]["secret"], "********");
        assert_eq!(clean["channels"][0]["bot_id"], "bot-a");
        assert_eq!(clean["channels"][0]["ws_url"], "wss://x");

        // Empty values stay empty rather than becoming a mask sentinel.
        let empty = sanitize("channels", &json!({"channels": {"qq": {"secret": ""}}}));
        assert_eq!(empty["channels"]["qq"]["secret"], "");
    }

    #[test]
    fn guardrail_denies_dangerous_command() {
        let r = check_command("sudo rm -rf /");
        assert_eq!(r["allowed"], false);
        assert_eq!(r["reason"], "command_denied");
        assert_eq!(check_command("git status")["allowed"], true);
    }

    #[test]
    fn probe_rejects_bad_url() {
        assert_eq!(probe("")["reachable"], false);
        assert_eq!(probe("ftp://x")["reachable"], false);
        // H4: loopback / private / literal-IP targets must be refused.
        for bad in [
            "http://127.0.0.1:22",
            "https://127.0.0.1",
            "http://localhost:8080",
            "http://10.0.0.5",
            "http://172.16.0.1",
            "http://192.168.1.1",
            "http://169.254.169.254/latest/meta-data",
            "http://0.0.0.0",
            "https://[::1]",
        ] {
            let r = probe(bad);
            assert_eq!(r["reachable"], false, "probe must reject {bad}");
            assert_eq!(r["message"], "地址不在允许范围");
        }
    }

    #[test]
    fn is_safe_external_url_allowlist() {
        for good in [
            "https://example.com/skill.zip",
            "https://codeload.github.com/o/r/zip/HEAD",
            "https://raw.githubusercontent.com/o/r/main/SKILL.md",
            "http://github.com/o/r",
            "http://raw.githubusercontent.com/o/r/main/SKILL.md",
            "http://codeload.github.com/o/r/zip/HEAD",
        ] {
            assert!(is_safe_external_url(good), "should allow {good}");
        }
        for bad in [
            "http://example.com/x.zip",
            "http://127.0.0.1:22",
            "https://127.0.0.1",
            "http://localhost:8080",
            "https://10.1.2.3",
            "https://172.31.255.254",
            "https://192.168.0.1",
            "https://169.254.169.254",
            "https://0.0.0.0",
            "https://[::1]",
            "https://2130706433",
            "https://0x7f000001",
            "https://010.0.0.1",
            "https://213.070.643.3",
            // Reserved local suffixes from the strict custom-MCP check.
            "https://intranet.local/x",
            "https://corp.internal/x",
            "https://box.localdomain/x",
            "https://gw.home.arpa/x",
            // A public host must be a FQDN with an alphabetic TLD.
            "https://singlelabel",
            "https://foo.123",
            "https://github.com@127.0.0.1/x",
            "file:///etc/passwd",
            "ftp://example.com",
        ] {
            assert!(!is_safe_external_url(bad), "should reject {bad}");
        }
    }

    #[test]
    fn is_safe_external_url_rejects_parser_differential() {
        // Regression: a raw `\` in the authority terminates it for ureq/url
        // (WHATWG) BEFORE userinfo parsing. The naive old guard instead took
        // everything after the last `@` as the host, so it saw a public host
        // while the real connection went to the private address before `\`.
        // Every payload below must be rejected by the shared guard.
        for bad in [
            "https://127.0.0.1\\@github.com/",
            "http://127.0.0.1\\@github.com:8080/admin",
            "https://169.254.169.254\\@github.com/latest/meta-data/",
            "https://10.0.0.5\\@example.com/",
            "https://metadata.google.internal\\@example.com/",
            "http://[::1]\\@github.com/",
        ] {
            assert!(
                !is_safe_external_url(bad),
                "backslash parser-differential bypass must be rejected: {bad}"
            );
        }

        // userinfo is rejected in depth even without a backslash. The old
        // guard allowed this and actually connected to github.com (not an
        // SSRF on its own), but userinfo is a standard obfuscation vector.
        assert!(!is_safe_external_url("https://127.0.0.1@github.com/"));

        // Public URLs with neither a backslash nor userinfo stay allowed.
        assert!(is_safe_external_url("https://example.com/a/b"));
        assert!(is_safe_external_url("http://github.com/o/r"));
    }

    #[test]
    fn http_plaintext_allowlist_env() {
        // GitHub stays accepted without any env configuration (skill importer).
        assert!(is_safe_external_url("http://github.com/o/r"));
        // An unrelated public http host stays rejected by default.
        assert!(!is_safe_external_url("http://allow.example.org/mcp"));

        static ENV_LOCK: Mutex<()> = Mutex::new(());
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct EnvGuard(Option<std::ffi::OsString>);
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("OCTOP_MCP_HTTP_ALLOW", v),
                    None => std::env::remove_var("OCTOP_MCP_HTTP_ALLOW"),
                }
            }
        }
        let _env = EnvGuard(std::env::var_os("OCTOP_MCP_HTTP_ALLOW"));
        std::env::set_var("OCTOP_MCP_HTTP_ALLOW", " allow.example.org, github.com ");
        assert!(is_safe_external_url("http://allow.example.org/mcp"));
        assert!(is_safe_external_url("http://sub.allow.example.org/mcp"));
        assert!(!is_safe_external_url("http://not-example.org/mcp"));
        // The env allowlist never bypasses the strict public-host check.
        assert!(!is_safe_external_url("http://allow.example.org.local/mcp"));
    }

    #[test]
    fn guardrail_denies_whitespace_and_flag_variants() {
        assert_eq!(check_command("rm\t-rf\t/")["allowed"], false);
        assert_eq!(check_command("rm  -rf  /")["allowed"], false);
        assert_eq!(check_command("rm -r -f /")["allowed"], false);
        assert_eq!(check_command("git status")["allowed"], true);
    }

    #[test]
    fn list_masks_secrets_after_put() {
        // H2: PUT a credential then confirm the bulk list never echoes it.
        use crate::personal::TEST_HOME_LOCK;
        struct EnvGuard(&'static str, Option<std::ffi::OsString>);
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                match &self.1 {
                    Some(v) => std::env::set_var(self.0, v),
                    None => std::env::remove_var(self.0),
                }
            }
        }
        let _lock = TEST_HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("octop-integ-list-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&root);
        let _g1 = EnvGuard("FERRIOCTO_HOME", std::env::var_os("FERRIOCTO_HOME"));
        let _g2 = EnvGuard("OCTOP_HOME", std::env::var_os("OCTOP_HOME"));
        std::env::set_var("FERRIOCTO_HOME", &root);
        std::env::set_var("OCTOP_HOME", &root);

        let put_result = put("media", &json!({"api_key": "sk-SECRET123", "enabled": true}));
        assert_eq!(put_result["ok"], true);
        let listed = list();
        assert_eq!(listed["ok"], true);
        assert!(
            !listed.to_string().contains("sk-SECRET123"),
            "plaintext secret leaked in list(): {listed}"
        );
        assert_eq!(listed["settings"]["media"]["api_key"], "********");
        drop(_g1);
        drop(_g2);
        let _ = std::fs::remove_dir_all(&root);
    }
}
