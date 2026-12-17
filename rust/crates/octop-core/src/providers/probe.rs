//! Provider connectivity probes (`octop.infra.agents.providers.probe` +
//! `model_discovery`), implemented over blocking `ureq` HTTP calls.
//!
//! The Python implementation goes through `httpx` + `octop_harness` chat models
//! and localises stream errors through `octop.i18n.domains.stream`. The Rust
//! port talks OpenAI-compatible HTTP directly (chat completions / responses /
//! embeddings / model listing) and returns raw upstream error text.

use super::flags::is_embedding_model;
use super::store::{parse_provider_extra, ProviderRow};
use crate::personal::StreamDelta;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::time::{Duration, Instant};

const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
const FETCH_MODELS_TIMEOUT_S: u64 = 30;
/// Chat completions (reasoning models can think for minutes) get their own
/// budget instead of reusing the 30s metadata-fetch timeout.
const CHAT_TIMEOUT_S: u64 = 180;
const EMBEDDING_PROBE_TEXT: &str = "ping";

/// `KIND_TO_PROTOCOL` mapping.
pub fn kind_to_protocol(kind: &str) -> &str {
    match kind {
        "openai" => "openai",
        "anthropic" => "anthropic",
        "ollama" => "openai",
        "azure" => "openai",
        "gemini" => "openai",
        _ => kind,
    }
}

fn agent() -> ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT
        .get_or_init(|| {
            ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(FETCH_MODELS_TIMEOUT_S))
                .build()
        })
        .clone()
}

fn chat_agent() -> ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT
        .get_or_init(|| {
            ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(15))
                .timeout(Duration::from_secs(CHAT_TIMEOUT_S))
                .build()
        })
        .clone()
}

fn extra_headers(extra: &Map<String, Value>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(Value::Object(headers)) = extra.get("headers") {
        for (k, v) in headers {
            if let Some(text) = v.as_str() {
                out.push((k.clone(), text.to_string()));
            }
        }
    }
    out
}

fn model_id_of(model: &Value) -> String {
    model
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Explicit request wins, then the first enabled model, then the first entry.
fn probe_model_id(row: &ProviderRow, model_id: Option<&str>) -> String {
    if let Some(explicit) = model_id {
        return explicit.to_string();
    }
    let models = row.get_models();
    let entries: Vec<&Value> = models
        .iter()
        .filter(|m| !model_id_of(m).is_empty())
        .collect();
    let chosen = entries
        .iter()
        .find(|m| m.get("enabled").map(|v| v != &Value::Bool(false)).unwrap_or(true))
        .or_else(|| entries.first());
    match chosen {
        Some(m) => model_id_of(m),
        None => "gpt-3.5-turbo".to_string(),
    }
}

fn onnx_probe_model_id(row: &ProviderRow, model_id: Option<&str>) -> String {
    if let Some(explicit) = model_id {
        return explicit.to_string();
    }
    let models = row.get_models();
    let entries: Vec<&Value> = models
        .iter()
        .filter(|m| !model_id_of(m).is_empty())
        .collect();
    let chosen = entries
        .iter()
        .find(|m| m.get("enabled").and_then(Value::as_bool).unwrap_or(false))
        .or_else(|| entries.first());
    match chosen {
        Some(m) => model_id_of(m),
        None => String::new(),
    }
}

fn should_probe_embedding(row: &ProviderRow, model_id: &str, embedding: Option<bool>) -> bool {
    if embedding == Some(true) {
        return true;
    }
    let entry = row
        .get_models()
        .into_iter()
        .find(|m| model_id_of(m) == model_id);
    match entry {
        Some(m) => is_embedding_model(
            &m,
            false,
            Some(row.name.as_str()),
            row.api_key.as_deref(),
        ),
        None => false,
    }
}

fn http_error_text(status: u16, method: &str, url: &str, detail: &str) -> String {
    let detail = detail.trim();
    let detail = if detail.chars().count() > 300 {
        let truncated: String = detail.chars().take(300).collect();
        format!("{truncated}…")
    } else {
        detail.to_string()
    };
    let mut error = format!("HTTP {status} {method} {url}");
    if !detail.is_empty() {
        error = format!("{error}: {detail}");
    }
    error
}

fn send_json(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: &Value,
) -> Result<Value, String> {
    send_json_with(agent(), method, url, headers, body)
}

fn send_json_with(
    ag: ureq::Agent,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: &Value,
) -> Result<Value, String> {
    let mut req = match method {
        "POST" => ag.post(url),
        "GET" => ag.get(url),
        other => return Err(format!("unsupported method {other}")),
    };
    for (k, v) in headers {
        req = req.set(k, v);
    }
    let result = if method == "POST" {
        req.send_json(body.clone())
    } else {
        req.call()
    };
    match result {
        Ok(resp) => resp
            .into_json::<Value>()
            .map_err(|_| "response is not valid JSON".to_string()),
        Err(ureq::Error::Status(code, resp)) => {
            let detail = resp.into_string().unwrap_or_default();
            Err(http_error_text(code, method, url, &detail))
        }
        Err(ureq::Error::Transport(t)) => Err(t.to_string()),
    }
}

fn base_root(base_url: Option<&str>, default: &str) -> String {
    let raw = base_url.unwrap_or("").trim().trim_end_matches('/');
    if raw.is_empty() {
        default.to_string()
    } else {
        raw.to_string()
    }
}

fn probe_embedding(row: &ProviderRow, model_id: &str) -> Value {
    let started = Instant::now();
    let root = base_root(row.base_url.as_deref(), DEFAULT_OPENAI_BASE_URL);
    let url = format!("{root}/embeddings");
    let extra = row.extra();
    let mut headers = vec![(
        "Authorization".to_string(),
        format!("Bearer {}", row.api_key.as_deref().unwrap_or("")),
    )];
    headers.extend(extra_headers(&extra));
    let body = json!({"model": model_id, "input": [EMBEDDING_PROBE_TEXT]});
    match send_json("POST", &url, &headers, &body) {
        Err(error) => json!({"ok": false, "error": error}),
        Ok(payload) => {
            let first = payload
                .get("data")
                .and_then(Value::as_array)
                .and_then(|items| items.first());
            let vector = first.and_then(|item| item.get("embedding"));
            match vector {
                Some(Value::Array(items)) if !items.is_empty() => {
                    let latency = started.elapsed().as_millis() as i64;
                    json!({"ok": true, "latency_ms": latency})
                }
                _ => json!({
                    "ok": false,
                    "error": "response is not OpenAI-compatible (expected {data: [{embedding, …}]})"
                }),
            }
        }
    }
}

fn probe_chat(
    row: &ProviderRow,
    model_id: &str,
    api_mode: Option<&str>,
    api_fallback: Option<&str>,
) -> Value {
    let started = Instant::now();
    let protocol = kind_to_protocol(row.kind.as_str());
    let root = base_root(row.base_url.as_deref(), DEFAULT_OPENAI_BASE_URL);
    let extra = row.extra();
    let header_extras = extra_headers(&extra);

    let mut headers: Vec<(String, String)> = Vec::new();
    if protocol == "anthropic" {
        headers.push((
            "x-api-key".to_string(),
            row.api_key.clone().unwrap_or_default(),
        ));
        headers.push(("anthropic-version".to_string(), "2023-06-01".to_string()));
        headers.push(("content-type".to_string(), "application/json".to_string()));
    } else {
        headers.push((
            "Authorization".to_string(),
            format!("Bearer {}", row.api_key.as_deref().unwrap_or("")),
        ));
        headers.push(("content-type".to_string(), "application/json".to_string()));
    }
    headers.extend(header_extras);

    let entry_mode = row
        .get_models()
        .into_iter()
        .find(|m| model_id_of(m) == model_id)
        .and_then(|m| m.get("api_mode").and_then(Value::as_str).map(str::to_string));
    let selected_mode = api_mode
        .map(str::to_string)
        .or(entry_mode)
        .unwrap_or_else(|| "chat_completions".to_string());

    let (primary, body) = if selected_mode == "responses" {
        (
            format!("{root}/responses"),
            json!({"model": model_id, "input": "ping"}),
        )
    } else if protocol == "anthropic" {
        (
            format!("{root}/messages"),
            json!({
                "model": model_id,
                "max_tokens": 1,
                "messages": [{"role": "user", "content": "ping"}]
            }),
        )
    } else {
        (
            format!("{root}/chat/completions"),
            json!({"model": model_id, "messages": [{"role": "user", "content": "ping"}]}),
        )
    };

    let mut fallback_used = false;
    let mut api_mode_used = selected_mode.clone();
    let outcome = match send_json("POST", &primary, &headers, &body) {
        Ok(value) => Ok(value),
        Err(err) if selected_mode == "responses" && api_fallback == Some("chat_completions") => {
            let url = format!("{root}/chat/completions");
            let body =
                json!({"model": model_id, "messages": [{"role": "user", "content": "ping"}]});
            match send_json("POST", &url, &headers, &body) {
                Ok(value) => {
                    fallback_used = true;
                    api_mode_used = "chat_completions".to_string();
                    Ok(value)
                }
                Err(_) => Err(err),
            }
        }
        Err(err) => Err(err),
    };
    match outcome {
        Ok(_) => {
            let latency = started.elapsed().as_millis() as i64;
            json!({
                "ok": true,
                "latency_ms": latency,
                "fallback_used": fallback_used,
                "api_mode_used": api_mode_used,
            })
        }
        Err(error) => json!({"ok": false, "error": error, "model_id": model_id}),
    }
}

/// Probe a provider: chat models get a one-token ping; embedding models POST /embeddings.
pub fn probe_provider_row(
    row: &ProviderRow,
    model_id: Option<&str>,
    api_mode: Option<&str>,
    api_fallback: Option<&str>,
    embedding: Option<bool>,
) -> Value {
    if super::flags::is_onnx_local_provider(Some(row.name.as_str()), row.api_key.as_deref()) {
        let model = onnx_probe_model_id(row, model_id);
        return json!({
            "ok": false,
            "error": "local ONNX probing is not available in the Rust port",
            "model_id": model,
        });
    }
    let mid = probe_model_id(row, model_id);
    if should_probe_embedding(row, &mid, embedding) {
        return probe_embedding(row, &mid);
    }
    probe_chat(row, &mid, api_mode, api_fallback)
}

/// List provider models via OpenAI-compatible `GET {base}/models`.
pub fn fetch_openai_compatible_models(
    base_url: Option<&str>,
    api_key: &str,
    extra_json: Option<&str>,
) -> Value {
    let root = base_root(base_url, DEFAULT_OPENAI_BASE_URL);
    let url = format!("{root}/models");
    let extra = parse_provider_extra(extra_json);
    let mut headers = vec![("Authorization".to_string(), format!("Bearer {api_key}"))];
    headers.extend(extra_headers(&extra));
    match send_json("GET", &url, &headers, &Value::Null) {
        Err(error) => json!({"ok": false, "error": error}),
        Ok(payload) => {
            let Some(data) = payload.get("data").and_then(Value::as_array) else {
                return json!({
                    "ok": false,
                    "error": "response is not OpenAI-compatible (expected {data: [{id, …}]})"
                });
            };
            let mut seen = std::collections::HashSet::new();
            let mut models: Vec<(String, Value)> = Vec::new();
            for item in data {
                let Some(id) = item
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if !seen.insert(id.to_string()) {
                    continue;
                }
                models.push((id.to_string(), json!({"id": id, "name": id})));
            }
            models.sort_by(|a, b| a.0.cmp(&b.0));
            json!({"ok": true, "models": models.into_iter().map(|(_, v)| v).collect::<Vec<_>>()})
        }
    }
}

/// Adapt an OpenAI-shaped chat payload for Anthropic's `/messages` API:
/// system-role messages move to the top-level `system` field and
/// `max_tokens` gets a default (Anthropic requires it).
fn prepare_protocol_payload(payload: &mut Value, protocol: &str) {
    if protocol != "anthropic" {
        return;
    }
    let Some(map) = payload.as_object_mut() else {
        return;
    };
    let mut system_parts: Vec<String> = Vec::new();
    if let Some(items) = map.get_mut("messages").and_then(Value::as_array_mut) {
        items.retain(|item| {
            if item.get("role").and_then(Value::as_str) == Some("system") {
                if let Some(text) = item.get("content").and_then(Value::as_str) {
                    if !text.is_empty() {
                        system_parts.push(text.to_string());
                    }
                }
                return false;
            }
            true
        });
    }
    if !system_parts.is_empty() {
        map.insert("system".into(), Value::String(system_parts.join("\n\n")));
    }
    if map.get("max_tokens").and_then(Value::as_u64).is_none() {
        map.insert("max_tokens".into(), json!(4096));
    }
}

/// Map the personal UI thinking level onto provider-specific request fields.
///
/// - Anthropic protocol: `thinking: {type: enabled, budget_tokens}` (or remove
///   it when disabled); `temperature` is forced to 1 while thinking is on.
/// - OpenAI-compatible: `reasoning_effort` is the common denominator; DashScope
///   also gets `enable_thinking`, and Chinese thinking-style providers
///   (DeepSeek / Zhipu / Moonshot / Kimi / GLM) get a `thinking` object.
pub fn apply_reasoning_payload(
    payload: &mut Value,
    protocol: &str,
    base_url: &str,
    model_id: &str,
    mode: Option<&str>,
    effort: Option<&str>,
) {
    let mode = mode
        .map(|m| m.trim().to_ascii_lowercase())
        .filter(|m| !m.is_empty());
    let effort = effort
        .map(|e| e.trim().to_ascii_lowercase())
        .filter(|e| !e.is_empty() && e != "off");
    let mode = mode.as_deref();
    let effort = effort.as_deref();
    let disabled = mode == Some("disabled");
    let Some(map) = payload.as_object_mut() else {
        return;
    };
    let budget_for = |effort: &str| -> u64 {
        match effort {
            "minimal" => 1024,
            "low" => 2048,
            "medium" => 4096,
            "high" => 8192,
            "xhigh" => 16384,
            "max" => 32000,
            _ => 4096,
        }
    };
    if protocol == "anthropic" {
        map.remove("reasoning_effort");
        if disabled {
            map.remove("thinking");
            return;
        }
        if mode == Some("enabled") || effort.is_some() {
            let budget = budget_for(effort.unwrap_or("medium"));
            let min_max = budget + 1024;
            let current = map.get("max_tokens").and_then(Value::as_u64).unwrap_or(0);
            if current < min_max {
                map.insert("max_tokens".into(), json!(min_max));
            }
            map.insert(
                "thinking".into(),
                json!({"type": "enabled", "budget_tokens": budget}),
            );
            if map.contains_key("temperature") {
                map.insert("temperature".into(), json!(1));
            }
        }
        return;
    }
    let url = base_url.to_ascii_lowercase();
    let mid = model_id.to_ascii_lowercase();
    let dashscope = url.contains("dashscope") || url.contains("aliyuncs");
    let thinking_style = url.contains("deepseek.com")
        || url.contains("bigmodel.cn")
        || url.contains("z.ai")
        || url.contains("moonshot")
        || mid.contains("glm")
        || mid.contains("kimi")
        || mid.contains("deepseek")
        || mid.contains("qwen");
    if disabled {
        map.remove("reasoning_effort");
        if dashscope {
            map.insert("enable_thinking".into(), json!(false));
        } else if thinking_style {
            map.insert("thinking".into(), json!({"type": "disabled"}));
        } else {
            map.insert("reasoning_effort".into(), json!("none"));
        }
        return;
    }
    if let Some(eff) = effort {
        map.insert("reasoning_effort".into(), json!(eff));
        if dashscope {
            map.insert("enable_thinking".into(), json!(true));
        }
        if thinking_style && !dashscope {
            map.insert("thinking".into(), json!({"type": "enabled"}));
        }
    } else if mode == Some("enabled") {
        if dashscope {
            map.insert("enable_thinking".into(), json!(true));
        } else if thinking_style {
            map.insert("thinking".into(), json!({"type": "enabled"}));
        }
    }
}

/// Actually call a third-party OpenAI-compatible model with a chat payload.
///
/// Used by the personal edition's `/api/personal/chat`; unlike
/// [`probe_provider_row`] it forwards the caller's messages instead of a
/// fixed ping, so an added provider is immediately usable.
pub fn chat_completions(row: &ProviderRow, model_id: &str, body: &Value) -> Value {
    let started = Instant::now();
    let protocol = kind_to_protocol(&row.kind);
    let root = base_root(row.base_url.as_deref(), DEFAULT_OPENAI_BASE_URL);
    let url = if protocol == "anthropic" {
        format!("{root}/messages")
    } else {
        format!("{root}/chat/completions")
    };
    let mut payload = body.clone();
    if let Some(map) = payload.as_object_mut() {
        map.insert("model".into(), Value::String(model_id.to_string()));
        map.insert("stream".into(), Value::Bool(false));
    }
    prepare_protocol_payload(&mut payload, protocol);
    let extra = row.extra();
    let mut headers: Vec<(String, String)> = if protocol == "anthropic" {
        vec![
            (
                "x-api-key".to_string(),
                row.api_key.clone().unwrap_or_default(),
            ),
            ("anthropic-version".to_string(), "2023-06-01".to_string()),
        ]
    } else {
        vec![(
            "Authorization".to_string(),
            format!("Bearer {}", row.api_key.as_deref().unwrap_or("")),
        )]
    };
    headers.push(("content-type".to_string(), "application/json".to_string()));
    headers.extend(extra_headers(&extra));
    match send_json_with(chat_agent(), "POST", &url, &headers, &payload) {
        Err(error) => json!({"ok": false, "error": error}),
        Ok(response) => json!({
            "ok": true,
            "source": "third-party",
            "provider": row.name,
            "model": model_id,
            "latency_ms": started.elapsed().as_millis() as i64,
            "response": response,
        }),
    }
}

/// Pull the assistant text out of a non-streaming response.
pub fn response_text(response: &Value, protocol: &str) -> String {
    if protocol == "anthropic" {
        if let Some(items) = response.get("content").and_then(Value::as_array) {
            return items
                .iter()
                .filter_map(|item| item.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("");
        }
    }
    if let Some(s) = response
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
    {
        return s.to_string();
    }
    if let Some(parts) = response
        .pointer("/choices/0/message/content")
        .and_then(Value::as_array)
    {
        return parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("");
    }
    String::new()
}

/// Deltas carried by one streaming SSE frame (OpenAI + Anthropic shapes):
/// the visible answer text plus any reasoning/thinking text.
fn stream_delta(frame: &Value) -> (String, String) {
    let mut content = String::new();
    let mut reasoning = String::new();
    if let Some(choices) = frame.get("choices").and_then(Value::as_array) {
        for choice in choices {
            if let Some(delta) = choice.get("delta") {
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
    match frame.get("type").and_then(Value::as_str) {
        Some("content_block_delta") => {
            if let Some(s) = frame.pointer("/delta/text").and_then(Value::as_str) {
                content.push_str(s);
            }
            if let Some(s) = frame.pointer("/delta/thinking").and_then(Value::as_str) {
                reasoning.push_str(s);
            }
        }
        // Some gateways send answers as top-level content frames.
        Some("content") | None => {
            if let Some(s) = frame.get("content").and_then(Value::as_str) {
                content.push_str(s);
            }
        }
        _ => {}
    }
    (content, reasoning)
}

/// Pull `usage` out of one streaming frame (OpenAI final chunk or Anthropic
/// `message_delta`).
fn frame_usage(frame: &Value) -> Option<Value> {
    if let Some(u) = frame.get("usage").filter(|v| v.is_object()) {
        return Some(u.clone());
    }
    frame
        .pointer("/message/usage")
        .filter(|v| v.is_object())
        .cloned()
}

/// Pull reasoning text out of a non-streaming response envelope.
pub fn response_reasoning(response: &Value, protocol: &str) -> String {
    let mut out = String::new();
    if let Some(choices) = response.get("choices").and_then(Value::as_array) {
        for choice in choices {
            if let Some(msg) = choice.get("message") {
                for key in ["reasoning_content", "reasoning", "thinking"] {
                    if let Some(s) = msg.get(key).and_then(Value::as_str) {
                        out.push_str(s);
                    }
                }
            }
        }
    }
    if out.is_empty() {
        for key in ["reasoning_content", "reasoning"] {
            if let Some(s) = response.get(key).and_then(Value::as_str) {
                out.push_str(s);
            }
        }
    }
    if out.is_empty() && protocol == "anthropic" {
        if let Some(items) = response.get("content").and_then(Value::as_array) {
            for item in items {
                if item.get("type").and_then(Value::as_str) == Some("thinking") {
                    if let Some(s) = item.get("thinking").and_then(Value::as_str) {
                        out.push_str(s);
                    }
                }
            }
        }
    }
    out
}

/// Upper bound on streamed tool-call slots (`index`), shared with the official
/// channel's merge, so a malformed stream cannot force unbounded allocation.
const MAX_TOOL_CALL_SLOTS: usize = 64;
const MAX_TOOL_CALL_ARGS_CHARS: usize = 64 * 1024;

/// Accumulate OpenAI-style streamed `tool_calls` fragments into whole calls.
fn merge_stream_tool_calls(acc: &mut Vec<Value>, frame: &Value) {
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

/// Streaming variant of [`chat_completions`]: asks the provider for
/// `stream: true` and forwards text deltas as frames arrive. Returns the same
/// envelope as [`chat_completions`] (plus `streamed`); callers fall back to
/// the non-streaming call when this reports `ok: false`.
pub fn chat_completions_stream(
    row: &ProviderRow,
    model_id: &str,
    body: &Value,
    on_delta: &mut dyn FnMut(StreamDelta<'_>) -> bool,
) -> Value {
    use std::io::{BufRead, BufReader};

    let started = Instant::now();
    let protocol = kind_to_protocol(&row.kind);
    let root = base_root(row.base_url.as_deref(), DEFAULT_OPENAI_BASE_URL);
    let url = if protocol == "anthropic" {
        format!("{root}/messages")
    } else {
        format!("{root}/chat/completions")
    };
    let mut payload = body.clone();
    if let Some(map) = payload.as_object_mut() {
        map.insert("model".into(), Value::String(model_id.to_string()));
        map.insert("stream".into(), Value::Bool(true));
    }
    prepare_protocol_payload(&mut payload, protocol);
    let extra = row.extra();
    let mut headers: Vec<(String, String)> = if protocol == "anthropic" {
        vec![
            (
                "x-api-key".to_string(),
                row.api_key.clone().unwrap_or_default(),
            ),
            ("anthropic-version".to_string(), "2023-06-01".to_string()),
        ]
    } else {
        vec![(
            "Authorization".to_string(),
            format!("Bearer {}", row.api_key.as_deref().unwrap_or("")),
        )]
    };
    headers.push(("content-type".to_string(), "application/json".to_string()));
    headers.extend(extra_headers(&extra));

    let ag = chat_agent();
    let mut req = ag.post(&url);
    for (k, v) in &headers {
        req = req.set(k, v);
    }
    let resp = match req.send_json(payload) {
        Ok(resp) => resp,
        Err(ureq::Error::Status(code, resp)) => {
            let detail = resp.into_string().unwrap_or_default();
            return json!({"ok": false, "error": http_error_text(code, "POST", &url, &detail)});
        }
        Err(ureq::Error::Transport(t)) => return json!({"ok": false, "error": t.to_string()}),
    };

    let content_type = resp
        .header("content-type")
        .unwrap_or("")
        .to_ascii_lowercase();
    if !content_type.contains("text/event-stream") {
        // Provider ignored `stream: true` and answered with plain JSON.
        let response: Value = match resp.into_json::<Value>() {
            Ok(v) => v,
            Err(_) => return json!({"ok": false, "error": "response is not valid JSON"}),
        };
        let text = response_text(&response, protocol);
        if !text.is_empty() {
            let _ = on_delta(StreamDelta::Content(&text));
        }
        return json!({
            "ok": true,
            "source": "third-party",
            "provider": row.name,
            "model": model_id,
            "latency_ms": started.elapsed().as_millis() as i64,
            "streamed": false,
            "response": response,
        });
    }

    let mut full = String::new();
    let mut reasoning = String::new();
    let mut usage = Value::Null;
    let mut frames: i64 = 0;
    // Streamed tool_calls arrive in pieces exactly like the official channel:
    // `id`/`name` once, `arguments` split across frames, each with an `index`.
    let mut tool_calls: Vec<Value> = Vec::new();
    let mut finish_reason = "stop".to_string();
    for line in BufReader::new(resp.into_reader()).lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                if frames == 0 {
                    return json!({"ok": false, "error": e.to_string()});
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
        if let Some(u) = frame_usage(&frame) {
            usage = u;
        }
        merge_stream_tool_calls(&mut tool_calls, &frame);
        if let Some(reason) = frame.pointer("/choices/0/finish_reason").and_then(Value::as_str) {
            if !reason.is_empty() {
                finish_reason = reason.to_string();
            }
        }
        frames += 1;
        if let Some(err) = frame.get("error") {
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("upstream stream error");
            if frames == 1 && full.is_empty() {
                return json!({"ok": false, "error": msg});
            }
            break;
        }
        let (delta, think) = stream_delta(&frame);
        if !think.is_empty() {
            reasoning.push_str(&think);
            if !on_delta(StreamDelta::Reasoning(&think)) {
                break;
            }
        }
        if !delta.is_empty() {
            full.push_str(&delta);
            if !on_delta(StreamDelta::Content(&delta)) {
                break;
            }
        }
    }
    let mut message = json!({"role": "assistant", "content": full});
    if !tool_calls.is_empty() {
        message["tool_calls"] = json!(tool_calls);
    }
    let mut response = json!({
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": finish_reason
        }],
        "usage": usage,
    });
    if !reasoning.is_empty() {
        if let Some(map) = response.as_object_mut() {
            map.insert("reasoning_content".into(), Value::String(reasoning));
        }
    }
    json!({
        "ok": true,
        "source": "third-party",
        "provider": row.name,
        "model": model_id,
        "latency_ms": started.elapsed().as_millis() as i64,
        "streamed": true,
        "response": response,
    })
}

/// Extra headers helper used by the API layer (`provider_headers`).
pub fn provider_headers_map(extra: Option<&str>) -> HashMap<String, String> {
    let map = parse_provider_extra(extra);
    extra_headers(&map).into_iter().collect()
}

/// Probe `GET /api/hello` on the Octop host for a local Magpie gateway.
///
/// Returns `(available, version)`; failures are `(false, None)`.
pub fn discover_local_magpie() -> (bool, Option<String>) {
    let ag = ureq::AgentBuilder::new()
        .timeout(Duration::from_millis(1000))
        .redirects(0)
        .build();
    match ag.get("http://127.0.0.1:3425/api/hello").call() {
        Ok(resp) => match resp.into_json::<Value>() {
            Ok(Value::Object(map))
                if map.get("name").and_then(Value::as_str) == Some(super::presets::MAGPIE_INTEGRATION) =>
            {
                let version = map
                    .get("version")
                    .filter(|v| !v.is_null())
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                (true, version)
            }
            _ => (false, None),
        },
        Err(_) => (false, None),
    }
}

#[cfg(test)]
mod stream_tool_call_tests {
    use super::*;

    #[test]
    fn merge_stream_tool_calls_ignores_absurd_index_and_caps_arguments() {
        let mut acc: Vec<Value> = Vec::new();
        // A hostile `index` must not allocate a huge vector.
        merge_stream_tool_calls(&mut acc, &json!({"choices": [{"delta": {"tool_calls": [{
            "index": 100000, "id": "bad", "function": {"name": "x", "arguments": "{}"}
        }]}}]}));
        assert!(acc.is_empty(), "out-of-range index must be ignored");

        // Arguments are capped so one call cannot grow without bound.
        let chunk = "a".repeat(4096);
        for _ in 0..40 {
            merge_stream_tool_calls(&mut acc, &json!({"choices": [{"delta": {"tool_calls": [{
                "index": 0, "function": {"arguments": chunk}
            }]}}]}));
        }
        let len = acc[0]["function"]["arguments"].as_str().unwrap().len();
        assert!(len <= MAX_TOOL_CALL_ARGS_CHARS, "arguments must stay capped: {len}");
        assert!(len > 0);
    }

    #[test]
    fn merge_stream_tool_calls_keeps_split_arguments_and_indices() {
        let mut acc: Vec<Value> = Vec::new();
        for frame in [
            json!({"choices": [{"delta": {"tool_calls": [{
                "index": 0, "id": "call_1", "type": "function",
                "function": {"name": "web_fetch", "arguments": "{\"url\":"}
            }]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{
                "index": 0, "function": {"arguments": "\"https://example.com\"}"}
            }]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{
                "index": 1, "id": "call_2", "function": {"name": "ls", "arguments": "{}"}
            }]}}]}),
        ] {
            merge_stream_tool_calls(&mut acc, &frame);
        }
        assert_eq!(acc.len(), 2);
        assert_eq!(acc[0]["function"]["name"], "web_fetch");
        assert_eq!(acc[0]["function"]["arguments"], "{\"url\":\"https://example.com\"}");
        assert_eq!(acc[1]["id"], "call_2");
    }
}
