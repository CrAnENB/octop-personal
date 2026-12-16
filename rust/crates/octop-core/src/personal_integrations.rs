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
        "channels" => json!({"channels": []}),
        "guardrails" => json!({
            "require_approval": ["shell", "file_delete"],
            "command_denylist": ["rm -rf /", "format c:", "del /f /s /q"],
            "max_shell_timeout_sec": 120,
        }),
        _ => json!({}),
    }
}

pub fn list() -> Value {
    match load_all() {
        Ok(root) => json!({"ok": true, "settings": root, "domains": DOMAINS}),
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
    let secret_keys = ["api_key", "secret_key", "token", "app_secret", "access_token", "password"];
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
            {"kind":"feishu","label":"飞书"},{"kind":"dingtalk","label":"钉钉"},{"kind":"qq","label":"QQ"},
            {"kind":"wechat","label":"微信"},{"kind":"wecom","label":"企业微信"},{"kind":"telegram","label":"Telegram"},
            {"kind":"discord","label":"Discord"},{"kind":"slack","label":"Slack"},{"kind":"whatsapp","label":"WhatsApp"}
        ]}),
        _ => json!({"ok": false, "error": "PRESET_KIND_INVALID", "message": "未知预设类型"}),
    }
}

/// Connection probe: a best-effort GET to the configured base_url. No credentials
/// are uploaded by this probe beyond what the user configured for that endpoint.
pub fn probe(base_url: &str) -> Value {
    let url = base_url.trim();
    if url.is_empty() { return json!({"ok": false, "reachable": false, "message": "未配置服务地址"}); }
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return json!({"ok": false, "reachable": false, "message": "地址须以 http:// 或 https:// 开头"});
    }
    match ureq::get(url).timeout(Duration::from_secs(6)).call() {
        Ok(resp) => json!({"ok": true, "reachable": true, "status": resp.status()}),
        Err(ureq::Error::Status(code, _)) => json!({"ok": true, "reachable": true, "status": code}),
        Err(e) => json!({"ok": false, "reachable": false, "message": e.to_string()}),
    }
}

/// Guardrail check for a planned shell command (upstream `security.py` +
/// `infra/cron/script_policy.py`). Returns whether it is allowed and why.
pub fn check_command(command: &str) -> Value {
    let cfg = load_all().map(|r| r.get("guardrails").cloned().unwrap_or_else(|| defaults("guardrails")))
        .unwrap_or_else(|_| defaults("guardrails"));
    let denylist: Vec<String> = cfg.get("command_denylist").and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let lower = command.to_ascii_lowercase();
    let hit = denylist.iter().find(|d| !d.is_empty() && lower.contains(&d.to_ascii_lowercase()));
    match hit {
        Some(d) => json!({"ok": true, "allowed": false, "reason": "command_denied", "matched": d}),
        None => json!({"ok": true, "allowed": true, "reason": "ok", "require_approval": cfg.get("require_approval").cloned().unwrap_or(json!([]))}),
    }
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
    }
}
