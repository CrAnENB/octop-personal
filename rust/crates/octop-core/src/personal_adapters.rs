//! External capability adapters — personal edition (1.15.0 / follow-up four).
//!
//! The upstream platform integrations (voice TTS/STT, image/video generation,
//! Ollama model management, ONNX embedding, ACP runners, IM channels) all need
//! user-supplied credentials, a native runtime, or a resident gateway process.
//! The personal edition deliberately does NOT bundle platform SDKs, model
//! binaries or a gateway daemon. Instead this module turns the already-persisted
//! `integrations.json` configuration into an honest, inspectable "adapter"
//! surface:
//!
//! * [`describe`] / [`capabilities`] report whether a capability is configured
//!   and whether its credential is present (`credential_set`), with a concrete
//!   reason when it is not.
//! * [`prepare`] builds a *request envelope* (method / URL / headers template /
//!   body template) for an enabled capability. Secrets are never placed in the
//!   envelope — headers carry a `${api_key}` placeholder and a `credential_ref`
//!   pointing at the local config key. The caller (UI or a future adapter) may
//!   inspect or execute the envelope, but this module never issues the call.
//! * [`channel_test`] validates required credential fields per IM kind — a real
//!   local, offline "connection test" preflight, without uploading anything.
//!
//! Everything here is pure Rust over `serde_json::Value`; the envelope builder
//! [`envelope`] takes settings explicitly so unit tests never touch the real
//! `OCTOP_HOME`.

use crate::personal_integrations as integrations;
use serde_json::{json, Value};

/// Capabilities exposed by the adapter layer. The prefix before `.` is the
/// integrations domain that supplies its configuration.
pub const CAPABILITIES: &[&str] = &[
    "voice.tts",
    "voice.stt",
    "media.image",
    "media.video",
    "ollama.models",
    "ollama.pull",
    "onnx.embed",
    "acp.runner",
    "channels.test",
];

/// Runtime categories, used by the UI to explain what is still required.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// Only a user-supplied API credential is missing.
    Credential,
    /// A local executable / daemon must be installed by the user.
    Runtime,
    /// A resident gateway process plus platform credentials is required.
    Gateway,
}

/// Tier for a capability (static, no I/O).
pub fn tier(capability: &str) -> &'static str {
    match capability {
        "voice.tts" | "voice.stt" | "media.image" | "media.video" => "credential",
        "ollama.models" | "ollama.pull" | "onnx.embed" | "acp.runner" => "runtime",
        "channels.test" => "gateway",
        _ => "unknown",
    }
}

fn domain_of(capability: &str) -> &str {
    capability.split('.').next().unwrap_or("")
}

fn settings(domain: &str) -> Value {
    // envelope() branches read `root.get("<domain>")`, i.e. they expect a root
    // keyed by domain name (the same shape the unit tests pass in). Wrap the
    // persisted domain settings under their domain key so the API path matches.
    let v = integrations::get(domain);
    let inner = if v.get("ok").and_then(Value::as_bool) == Some(true) {
        v.get("settings").cloned().unwrap_or_else(|| json!({}))
    } else {
        json!({})
    };
    let mut root = json!({});
    root[domain] = inner;
    root
}

fn str_at<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

fn bool_at(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// A provider is considered to have a credential when either an explicit
/// `api_key_set` flag or a non-empty `api_key` field is present.
fn has_credential(provider: &Value) -> bool {
    bool_at(provider, "api_key_set")
        || !str_at(provider, "api_key").is_empty()
        || bool_at(provider, "token_set")
        || !str_at(provider, "token").is_empty()
}

/// Structural URL check for adapter `base_url` / `service_url` envelopes.
///
/// This is deliberately NOT `personal_integrations::is_safe_external_url`:
/// that helper is an external-network SSRF policy for skill imports and
/// connection probes, whereas adapter endpoints are user-configured local
/// services. Loopback and private addresses (`http://127.0.0.1:11434`,
/// `http://localhost:9000`, ONNX service URLs, ...) are legitimate here and
/// must keep working. We only enforce URL shape: an http(s) scheme, a
/// non-empty authority free of whitespace/control characters and userinfo,
/// so scheme spoofing (`javascript:`, `data:`, `file:`) is rejected.
fn valid_http_url(url: &str) -> bool {
    let url = url.trim();
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty()
        || authority.contains('@')
        || authority.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    true
}

fn not_configured(capability: &str, code: &str, message: &str, hint: &str) -> Value {
    json!({
        "ok": true,
        "capability": capability,
        "tier": tier(capability),
        "configured": false,
        "credential_set": false,
        "reason": code,
        "message": message,
        "hint": hint,
    })
}

fn find_provider<'a>(providers: &'a Value, id: &str) -> Option<&'a Value> {
    providers
        .as_array()
        .and_then(|a| a.iter().find(|p| str_at(p, "id") == id))
}

fn join_url(base: &str, path: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), path.trim_start_matches('/'))
}

/// Build the adapter envelope for a capability from an explicit settings root.
///
/// This is a pure function: no filesystem, no network, no credentials leak.
/// `params` supplies call-specific values (prompt/model/text) that are copied
/// into the body template; secrets always remain as placeholders.
pub fn envelope(capability: &str, root: &Value, params: &Value) -> Value {
    match capability {
        "voice.tts" | "voice.stt" => {
            let voice = root.get("voice").cloned().unwrap_or_else(|| json!({}));
            let is_tts = capability == "voice.tts";
            let active_key = if is_tts { "tts" } else { "stt" };
            let empty_active = json!({});
            let active = str_at(voice.get("active").unwrap_or(&empty_active), active_key).to_string();
            if active.is_empty() {
                return not_configured(
                    capability,
                    "PROVIDER_NOT_SELECTED",
                    if is_tts { "未选择 TTS 供应商" } else { "未选择 STT 供应商" },
                    "请在「设置 → 集成 → 语音」中选择并配置供应商。",
                );
            }
            let empty_providers = json!([]);
            let providers = voice.get("providers").unwrap_or(&empty_providers);
            let Some(provider) = find_provider(providers, &active) else {
                return not_configured(
                    capability,
                    "PROVIDER_NOT_FOUND",
                    "所选语音供应商没有对应配置",
                    "请重新配置该供应商的端点。",
                );
            };
            let base = str_at(provider, "base_url");
            if !valid_http_url(base) {
                return not_configured(
                    capability,
                    "BASE_URL_INVALID",
                    "语音供应商端点未配置或不是 http(s) 地址",
                    "请填写供应商的 API 基址。",
                );
            }
            let model = {
                let p = str_at(params, "model");
                if p.is_empty() { str_at(provider, "model") } else { p }
            };
            let credential_set = has_credential(provider);
            let (method, path, body) = if is_tts {
                (
                    "POST",
                    "/audio/speech",
                    json!({
                        "model": model,
                        "input": str_at(params, "text"),
                        "voice": {
                            "provided": str_at(params, "voice"),
                            "note": "具体 voice 参数由供应商决定"
                        }
                    }),
                )
            } else {
                (
                    "POST",
                    "/audio/transcriptions",
                    json!({
                        "model": model,
                        "input": "multipart: file=<audio>",
                        "note": "音频以 multipart 上传，此处为结构模板"
                    }),
                )
            };
            json!({
                "ok": true,
                "capability": capability,
                "tier": tier(capability),
                "configured": true,
                "credential_set": credential_set,
                "method": method,
                "url": join_url(base, path),
                "headers": {
                    "Authorization": "Bearer ${api_key}",
                    "Content-Type": if is_tts { "application/json" } else { "multipart/form-data" }
                },
                "body": body,
                "credential_ref": format!("voice.providers.{}.api_key", active),
                "message": if credential_set {
                    "端点与凭证就绪；本模块只构造请求信封，不发起调用。"
                } else {
                    "端点已配置但缺少凭证，调用前请先设置 API Key。"
                },
            })
        }
        "media.image" | "media.video" => {
            let media = root.get("media").cloned().unwrap_or_else(|| json!({}));
            if !bool_at(&media, "enabled") {
                return not_configured(
                    capability,
                    "MEDIA_DISABLED",
                    "媒体生成未启用",
                    "请在「设置 → 集成 → 媒体」启用并配置供应商。",
                );
            }
            let key = if capability == "media.image" {
                "default_image_provider"
            } else {
                "default_video_provider"
            };
            let active = str_at(&media, key);
            if active.is_empty() {
                return not_configured(
                    capability,
                    "PROVIDER_NOT_SELECTED",
                    if capability == "media.image" { "未选择默认生图供应商" } else { "未选择默认生视频供应商" },
                    "请选择一个默认供应商。",
                );
            }
            let empty_providers = json!([]);
            let providers = media.get("providers").unwrap_or(&empty_providers);
            let Some(provider) = find_provider(providers, active) else {
                return not_configured(
                    capability,
                    "PROVIDER_NOT_FOUND",
                    "所选媒体供应商没有对应配置",
                    "请重新配置该供应商。",
                );
            };
            let base = str_at(provider, "base_url");
            if !valid_http_url(base) {
                return not_configured(
                    capability,
                    "BASE_URL_INVALID",
                    "媒体供应商端点无效",
                    "请填写 http(s) 形式的 API 基址。",
                );
            }
            let model = {
                let p = str_at(params, "model");
                if p.is_empty() { str_at(provider, "model") } else { p }
            };
            let credential_set = has_credential(provider);
            let (path, body) = if capability == "media.image" {
                (
                    "/images/generations",
                    json!({
                        "model": model,
                        "prompt": str_at(params, "prompt"),
                        "n": 1,
                        "size": str_at(params, "size")
                    }),
                )
            } else {
                (
                    "/videos/generations",
                    json!({
                        "model": model,
                        "prompt": str_at(params, "prompt"),
                        "note": "视频生成为异步任务，返回任务 ID 后需轮询"
                    }),
                )
            };
            json!({
                "ok": true,
                "capability": capability,
                "tier": tier(capability),
                "configured": true,
                "credential_set": credential_set,
                "method": "POST",
                "url": join_url(base, path),
                "headers": {"Authorization": "Bearer ${api_key}", "Content-Type": "application/json"},
                "body": body,
                "credential_ref": format!("media.providers.{}.api_key", active),
                "message": "请求信封已构造；本模块不发起生图/生视频调用。",
            })
        }
        "ollama.models" | "ollama.pull" => {
            let ollama = root.get("ollama").cloned().unwrap_or_else(|| json!({}));
            let base = str_at(&ollama, "base_url");
            if base.is_empty() || !valid_http_url(base) {
                return not_configured(
                    capability,
                    "BASE_URL_INVALID",
                    "Ollama 服务地址无效",
                    "默认地址为 http://127.0.0.1:11434，请确认本机已安装并启动 Ollama。",
                );
            }
            let (method, path, body) = if capability == "ollama.models" {
                ("GET", "/api/tags", Value::Null)
            } else {
                let name = str_at(params, "model");
                if name.is_empty() {
                    return not_configured(
                        capability,
                        "MODEL_REQUIRED",
                        "拉取模型需要提供 model 参数",
                        "例如 model=llama3.2。",
                    );
                }
                ("POST", "/api/pull", json!({"name": name, "stream": false}))
            };
            json!({
                "ok": true,
                "capability": capability,
                "tier": tier(capability),
                "configured": true,
                "credential_set": true,
                "runtime_required": "ollama",
                "method": method,
                "url": join_url(base, path),
                "headers": {"Content-Type": "application/json"},
                "body": body,
                "message": "Ollama 为本地服务，无需云端凭证；需用户自行安装守护进程。",
            })
        }
        "onnx.embed" => {
            let onnx = root.get("onnx").cloned().unwrap_or_else(|| json!({}));
            let service = str_at(&onnx, "service_url");
            if service.is_empty() || !valid_http_url(service) {
                return not_configured(
                    capability,
                    "SERVICE_URL_INVALID",
                    "未配置 ONNX 向量服务地址",
                    "可填入本地或自托管的 /v1/embeddings 兼容端点；未配置时知识库使用 BM25 关键词检索。",
                );
            }
            json!({
                "ok": true,
                "capability": capability,
                "tier": tier(capability),
                "configured": true,
                "credential_set": has_credential(&onnx),
                "method": "POST",
                "url": join_url(service, "/v1/embeddings"),
                "headers": {"Content-Type": "application/json"},
                "body": json!({
                    "model": str_at(&onnx, "model"),
                    "input": params.get("input").cloned().unwrap_or_else(|| json!([]))
                }),
                "message": "向量端点已配置；未配置时知识库自动回退 BM25，不阻塞检索。",
            })
        }
        "acp.runner" => {
            let acp = root.get("acp").cloned().unwrap_or_else(|| json!({}));
            let empty_runners = json!({});
            let runners = acp.get("runners").unwrap_or(&empty_runners);
            let name = str_at(params, "runner").to_string();
            if name.is_empty() {
                return not_configured(
                    capability,
                    "RUNNER_REQUIRED",
                    "需要提供 runner 名称",
                    "例如 runner=claude-code。",
                );
            }
            let Some(runner) = runners.get(&name) else {
                return not_configured(
                    capability,
                    "RUNNER_NOT_FOUND",
                    "未配置该 ACP runner",
                    "请在「设置 → 集成 → ACP」添加 runner 的可执行文件路径。",
                );
            };
            let command = str_at(runner, "command");
            if command.is_empty() {
                return not_configured(
                    capability,
                    "COMMAND_EMPTY",
                    "runner 未配置可执行命令",
                    "请填写本机可执行文件路径。",
                );
            }
            json!({
                "ok": true,
                "capability": capability,
                "tier": tier(capability),
                "configured": true,
                "credential_set": has_credential(runner),
                "method": "local-process",
                "command": command,
                "args": runner.get("args").cloned().unwrap_or_else(|| json!([])),
                "message": "ACP 会话需外部 CLI 进程；本模块只提供配置与调用信封，不启动子进程。",
            })
        }
        "channels.test" => channel_test_envelope(root, params),
        _ => json!({
            "ok": false,
            "capability": capability,
            "error": "CAPABILITY_UNKNOWN",
            "message": "未知能力",
        }),
    }
}

/// Required credential fields per IM kind (offline preflight only).
/// The schema lives in `channels_gateway` so config presets and preflight
/// can never drift apart.
fn required_fields(kind: &str) -> Vec<&'static str> {
    crate::channels_gateway::credential_spec(kind)
        .into_iter()
        .map(|f| f.key)
        .collect()
}

fn channel_test_envelope(root: &Value, params: &Value) -> Value {
    let kind = str_at(params, "kind");
    let known = integrations::presets("channels");
    let is_known = known.get("kinds").and_then(Value::as_array)
        .map(|a| a.iter().any(|k| str_at(k, "kind") == kind))
        .unwrap_or(false);
    if !is_known {
        return json!({
            "ok": false,
            "capability": "channels.test",
            "error": "CHANNEL_KIND_INVALID",
            "message": "未知 IM 通道类型",
        });
    }
    // Prefer explicit params credentials, else look them up in the channels
    // domain. Current config stores an object keyed by kind; the legacy array
    // shape (entries carrying `kind`) stays readable for existing installs.
    let channels = root.get("channels").cloned().unwrap_or_else(|| json!({}));
    let entries = channels.get("channels");
    let config_key = crate::channels_gateway::canonical_kind(kind).unwrap_or(kind);
    let stored_obj = entries
        .and_then(|e| e.get(config_key))
        .filter(|v| v.is_object())
        .cloned();
    let stored_array = entries
        .and_then(Value::as_array)
        .and_then(|a| {
            a.iter().find(|c| {
                str_at(c, "kind") == kind
                    || crate::channels_gateway::canonical_kind(&str_at(c, "kind"))
                        == crate::channels_gateway::canonical_kind(kind)
            })
        })
        .cloned();
    let stored = stored_obj.or(stored_array);
    let creds = params.get("credentials").and_then(Value::as_object)
        .filter(|m| !m.is_empty())
        .map(|m| Value::Object(m.clone()))
        .or(stored)
        .unwrap_or_else(|| json!({}));
    let required = required_fields(kind);
    let missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|f| str_at(&creds, f).is_empty())
        .collect();
    let valid = missing.is_empty();
    json!({
        "ok": true,
        "capability": "channels.test",
        "tier": tier("channels.test"),
        "kind": kind,
        "configured": valid,
        "credential_set": valid,
        "valid": valid,
        "required_fields": required,
        "missing_fields": missing,
        "message": if valid {
            "凭证字段齐全。可在 IM 通道页启动常驻连接。"
        } else {
            "凭证字段缺失，无法进行连接测试。"
        },
    })
}

/// Validate credential fields for an IM channel without any network call.
pub fn channel_test(kind: &str, credentials: &Value) -> Value {
    let mut root = json!({});
    root["channels"] = json!({"channels": {}});
    channel_test_envelope(
        &root,
        &json!({"kind": kind, "credentials": credentials}),
    )
}

/// Status report for a single capability, reading the persisted config.
pub fn describe(capability: &str) -> Value {
    if !CAPABILITIES.contains(&capability) {
        return json!({
            "ok": false,
            "error": "CAPABILITY_UNKNOWN",
            "message": "未知能力",
        });
    }
    let cfg = settings(domain_of(capability));
    envelope(capability, &cfg, &json!({}))
}

/// Build a request envelope for an enabled capability with call parameters.
pub fn prepare(capability: &str, params: &Value) -> Value {
    if !CAPABILITIES.contains(&capability) {
        return json!({
            "ok": false,
            "error": "CAPABILITY_UNKNOWN",
            "message": "未知能力",
        });
    }
    let cfg = settings(domain_of(capability));
    envelope(capability, &cfg, params)
}

/// Overview of all adapter capabilities and their current configuration state.
pub fn capabilities() -> Value {
    let mut domains: std::collections::BTreeMap<&str, Value> = std::collections::BTreeMap::new();
    for cap in CAPABILITIES {
        let d = domain_of(cap);
        if !domains.contains_key(d) {
            domains.insert(d, settings(d));
        }
    }
    let items: Vec<Value> = CAPABILITIES
        .iter()
        .map(|cap| {
            let cfg = domains.get(domain_of(cap)).cloned().unwrap_or_else(|| json!({}));
            let e = envelope(cap, &cfg, &json!({}));
            json!({
                "id": *cap,
                "tier": tier(cap),
                "configured": e.get("configured").and_then(Value::as_bool).unwrap_or(false),
                "credential_set": e.get("credential_set").and_then(Value::as_bool).unwrap_or(false),
                "reason": e.get("reason").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    json!({"ok": true, "capabilities": items})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_cover_all_domains() {
        let v = capabilities();
        let items = v.get("capabilities").and_then(Value::as_array).unwrap();
        assert_eq!(items.len(), CAPABILITIES.len());
        for item in items {
            assert!(item.get("configured").and_then(Value::as_bool).is_some());
            assert!(matches!(
                item.get("tier").and_then(Value::as_str),
                Some("credential") | Some("runtime") | Some("gateway")
            ));
        }
    }

    #[test]
    fn valid_http_url_keeps_local_endpoints_and_rejects_spoofing() {
        // Local / loopback endpoints are legitimate adapter configuration.
        for good in [
            "http://127.0.0.1:11434",
            "http://localhost:9000",
            "https://api.example.com",
            "https://api.openai.com/v1/",
            "HTTP://127.0.0.1:11434/api/tags",
        ] {
            assert!(valid_http_url(good), "should allow {good}");
        }
        // Reject scheme spoofing, userinfo and whitespace in the authority.
        for bad in [
            "ftp://x",
            "javascript:alert(1)",
            "data:text/html;base64,AAAA",
            "file:///etc/passwd",
            "http://user@evil",
            "http://a b",
            "http://",
            "https://exa\nmple.com",
        ] {
            assert!(!valid_http_url(bad), "should reject {bad}");
        }
    }

    #[test]
    fn voice_tts_unconfigured_without_active_provider() {
        let e = envelope("voice.tts", &json!({}), &json!({}));
        assert_eq!(e.get("configured").and_then(Value::as_bool), Some(false));
        assert_eq!(e.get("reason").and_then(Value::as_str), Some("PROVIDER_NOT_SELECTED"));
        assert_eq!(e.get("tier").and_then(Value::as_str), Some("credential"));
    }

    #[test]
    fn voice_tts_envelope_hides_secret_and_uses_placeholder() {
        let root = json!({"voice": {
            "active": {"tts": "openai", "stt": ""},
            "providers": [{
                "id": "openai",
                "base_url": "https://api.openai.com/v1/",
                "model": "tts-1",
                "api_key": "sk-SUPER-SECRET-DO-NOT-LEAK"
            }]
        }});
        let e = envelope("voice.tts", &root, &json!({"text": "你好"}));
        assert_eq!(e.get("configured").and_then(Value::as_bool), Some(true));
        assert_eq!(e.get("credential_set").and_then(Value::as_bool), Some(true));
        assert_eq!(
            e.get("url").and_then(Value::as_str),
            Some("https://api.openai.com/v1/audio/speech")
        );
        assert_eq!(e["headers"]["Authorization"], json!("Bearer ${api_key}"));
        assert_eq!(
            e.get("credential_ref").and_then(Value::as_str),
            Some("voice.providers.openai.api_key")
        );
        // The secret must never appear anywhere in the envelope.
        assert!(!e.to_string().contains("SUPER-SECRET"));
    }

    #[test]
    fn media_image_requires_enabled_flag() {
        let root = json!({"media": {
            "enabled": false,
            "providers": [{"id": "openai", "base_url": "https://api.openai.com/v1"}],
            "default_image_provider": "openai"
        }});
        let e = envelope("media.image", &root, &json!({"prompt": "a cat"}));
        assert_eq!(e.get("reason").and_then(Value::as_str), Some("MEDIA_DISABLED"));
    }

    #[test]
    fn ollama_models_uses_local_default_and_needs_no_credential() {
        let root = json!({"ollama": {"enabled": true, "base_url": "http://127.0.0.1:11434"}});
        let e = envelope("ollama.models", &root, &json!({}));
        assert_eq!(e.get("configured").and_then(Value::as_bool), Some(true));
        assert_eq!(e.get("method").and_then(Value::as_str), Some("GET"));
        assert_eq!(e.get("url").and_then(Value::as_str), Some("http://127.0.0.1:11434/api/tags"));
        assert_eq!(e.get("tier").and_then(Value::as_str), Some("runtime"));
    }

    #[test]
    fn onnx_embed_degrades_when_service_missing() {
        let e = envelope("onnx.embed", &json!({}), &json!({}));
        assert_eq!(e.get("reason").and_then(Value::as_str), Some("SERVICE_URL_INVALID"));
        assert_eq!(e.get("configured").and_then(Value::as_bool), Some(false));
    }

    #[test]
    fn channel_test_validates_required_fields() {
        let missing = channel_test("feishu", &json!({"app_id": "cli_x"}));
        assert_eq!(missing.get("valid").and_then(Value::as_bool), Some(false));
        let miss = missing.get("missing_fields").and_then(Value::as_array).unwrap();
        assert_eq!(miss.len(), 1);
        assert_eq!(miss[0], json!("app_secret"));

        let ok = channel_test("qq", &json!({"app_id": "1020", "secret": "cs"}));
        assert_eq!(ok.get("valid").and_then(Value::as_bool), Some(true));

        let unknown = channel_test("myspace", &json!({}));
        assert_eq!(unknown.get("error").and_then(Value::as_str), Some("CHANNEL_KIND_INVALID"));
    }

    #[test]
    fn channel_test_reads_stored_credentials_in_both_shapes() {
        let object_root = json!({"channels": {"channels": {
            "wechat": {"token": "wx-token", "account_id": "12345"}
        }}});
        let r = channel_test_envelope(
            &object_root,
            &json!({"kind": "wechat", "credentials": {}}),
        );
        assert_eq!(r["valid"], true);
        assert_eq!(r["required_fields"], json!(["token", "account_id"]));

        let array_root = json!({"channels": {"channels": [
            {"kind": "dingtalk", "app_key": "key", "app_secret": "sec"}
        ]}});
        let r = channel_test_envelope(
            &array_root,
            &json!({"kind": "dingtalk", "credentials": {}}),
        );
        assert_eq!(r["valid"], true);
        assert_eq!(r["required_fields"], json!(["app_key", "app_secret"]));
    }

    #[test]
    fn tier_matches_expectations() {
        assert_eq!(tier("voice.tts"), "credential");
        assert_eq!(tier("ollama.pull"), "runtime");
        assert_eq!(tier("channels.test"), "gateway");
        assert_eq!(tier("bogus"), "unknown");
    }
}
