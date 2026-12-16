//! Provider presets (`octop.infra.agents.providers.presets` + octop-harness 1.0.15).
//!
//! Mirrors the upstream Python loader: the bundled `provider_template.json`
//! from octop-harness is merged with host-owned entries (Sign in with ChatGPT,
//! Magpie, local ONNX, embedding-only cloud presets) and per-model reasoning
//! capability profiles. `~/.octop-harness/providers_template.json` overrides the
//! bundled catalog when present, exactly like the Python implementation.

use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::OnceLock;

const TEMPLATE_JSON: &str = include_str!("../../assets/provider_template.json");

pub const CODEX_PROVIDER_NAME: &str = "openai-codex";
pub const MAGPIE_PRESET_ID: &str = "magpie";
pub const MAGPIE_PRESET_NAME: &str = "Magpie";
pub const MAGPIE_INTEGRATION: &str = "magpie";
pub const MAGPIE_DEFAULT_BASE_URL: &str = "http://127.0.0.1:3425/v1";
pub const MAGPIE_LOCAL_API_KEY: &str = "magpie-octop";

pub const ONNX_PRESET_MODEL_IDS: [&str; 3] = [
    "BAAI/bge-small-zh-v1.5",
    "jinaai/jina-embeddings-v2-base-zh",
    "intfloat/multilingual-e5-large",
];

fn non_empty_str(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Serialize one bundled model preset the same way `octop_harness.providers.api`
/// does (`max_input_tokens` / `context_window` are back-filled and zeroes become
/// `null`; `input` is omitted for text-only models).
fn serialize_model_preset(raw: &Value) -> Value {
    let id = raw.get("id").and_then(Value::as_str).unwrap_or("").to_string();
    let name = raw
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&id)
        .to_string();
    let mut max_input = raw.get("max_input_tokens").and_then(Value::as_u64).unwrap_or(0);
    let mut context = raw.get("context_window").and_then(Value::as_u64).unwrap_or(0);
    let max_output = raw.get("max_output_tokens").and_then(Value::as_u64).unwrap_or(0);
    if max_input == 0 && context > 0 {
        max_input = context;
    }
    if context == 0 && max_input > 0 {
        context = max_input;
    }
    let effective_context = if context > 0 { context } else { max_input };

    let mut entry = Map::new();
    entry.insert("id".into(), json!(id));
    entry.insert("name".into(), json!(name));
    entry.insert(
        "max_input_tokens".into(),
        if max_input > 0 { json!(max_input) } else { Value::Null },
    );
    entry.insert(
        "context_window".into(),
        if effective_context > 0 {
            json!(effective_context)
        } else {
            Value::Null
        },
    );
    entry.insert(
        "max_output_tokens".into(),
        if max_output > 0 { json!(max_output) } else { Value::Null },
    );
    if let Some(input) = raw.get("input").and_then(Value::as_array) {
        let modalities: Vec<Value> = input
            .iter()
            .filter_map(Value::as_str)
            .filter(|m| matches!(*m, "text" | "image" | "audio" | "video"))
            .map(|m| json!(m))
            .collect();
        if !modalities.is_empty() && !(modalities.len() == 1 && modalities[0] == "text") {
            entry.insert("input".into(), Value::Array(modalities));
        }
    }
    if raw.get("reasoning").and_then(Value::as_bool) == Some(true) {
        entry.insert("reasoning".into(), json!(true));
    }
    Value::Object(entry)
}

fn serialize_provider_preset(raw: &Value) -> Value {
    let id = raw.get("id").and_then(Value::as_str).unwrap_or("").to_string();
    let models: Vec<Value> = raw
        .get("models")
        .and_then(Value::as_array)
        .map(|items| items.iter().map(serialize_model_preset).collect())
        .unwrap_or_default();
    let logo_id = non_empty_str(raw, "logo")
        .map(|logo| {
            let stem = logo.rsplit_once('.').map(|(s, _)| s).unwrap_or(&logo);
            stem.to_string()
        })
        .unwrap_or_else(|| id.clone());
    let mut entry = Map::new();
    entry.insert("id".into(), json!(id));
    entry.insert(
        "name".into(),
        json!(raw.get("name").and_then(Value::as_str).unwrap_or("")),
    );
    entry.insert(
        "base_url".into(),
        json!(raw.get("base_url").and_then(Value::as_str).unwrap_or("")),
    );
    entry.insert(
        "protocol".into(),
        json!(raw.get("protocol").and_then(Value::as_str).unwrap_or("openai")),
    );
    entry.insert(
        "api_key_prefix".into(),
        json!(raw.get("api_key_prefix").and_then(Value::as_str).unwrap_or("")),
    );
    entry.insert("models".into(), Value::Array(models));
    entry.insert("logo_id".into(), json!(logo_id));
    if let Some(vendor) = non_empty_str(raw, "vendor") {
        entry.insert("vendor".into(), json!(vendor));
        entry.insert("provider_group".into(), json!(vendor));
    }
    if let Some(vendor_name) = non_empty_str(raw, "vendor_name") {
        entry.insert("vendor_name".into(), json!(vendor_name));
        entry.insert("provider_group_name".into(), json!(vendor_name));
    }
    if let Some(variant) = non_empty_str(raw, "variant") {
        entry.insert("variant".into(), json!(variant));
        entry.insert("provider_variant".into(), json!(variant));
    }
    Value::Object(entry)
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
}

/// Bundled harness templates, or the user override when present.
fn load_templates() -> Vec<Value> {
    if let Some(home) = home_dir() {
        let user = home.join(".octop-harness").join("providers_template.json");
        if user.is_file() {
            if let Ok(text) = std::fs::read_to_string(&user) {
                if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&text) {
                    return items.iter().map(serialize_provider_preset).collect();
                }
            }
        }
    }
    match serde_json::from_str::<Value>(TEMPLATE_JSON) {
        Ok(Value::Array(items)) => items.iter().map(serialize_provider_preset).collect(),
        _ => Vec::new(),
    }
}

fn build(
    adapter: &str,
    toggle: bool,
    default_mode: &str,
    efforts: &[&str],
    default_effort: Option<&str>,
) -> Option<Value> {
    let mut obj = Map::new();
    obj.insert("supported".into(), json!(true));
    obj.insert("adapter".into(), json!(adapter));
    obj.insert("toggle".into(), json!(toggle));
    obj.insert("default_mode".into(), json!(default_mode));
    if !efforts.is_empty() {
        obj.insert("efforts".into(), json!(efforts));
    }
    if let Some(effort) = default_effort {
        obj.insert("default_effort".into(), json!(effort));
    }
    Some(Value::Object(obj))
}

/// Per-model reasoning capability for bundled presets (`presets.py::_reasoning_profile`).
pub fn reasoning_profile(provider_id: &str, model_id: &str) -> Option<Value> {
    let provider = provider_id.to_ascii_lowercase();
    let model = model_id.to_ascii_lowercase();
    let enum_efforts = ["low", "medium", "high"];

    if (provider == "openai" || provider == "openai-codex")
        && (model.starts_with("gpt-5") || model == "o3" || model == "o4-mini")
    {
        let mut efforts: Vec<&str> = if model == "o3" || model == "o4-mini" {
            enum_efforts.to_vec()
        } else {
            vec!["minimal", "low", "medium", "high"]
        };
        if model.starts_with("gpt-5.4") || model.starts_with("gpt-5.5") {
            efforts.push("xhigh");
        }
        let can_disable = model.starts_with("gpt-5.2")
            || model.starts_with("gpt-5.4")
            || model.starts_with("gpt-5.5");
        return build(
            "openai_reasoning_effort",
            can_disable,
            if can_disable { "auto" } else { "enabled" },
            &efforts,
            Some("medium"),
        );
    }

    if provider == "anthropic"
        && (model.starts_with("claude-sonnet-4") || model.starts_with("claude-opus-4"))
    {
        let mut profile = build(
            "anthropic_budget",
            true,
            "auto",
            &["1024", "4096", "8192", "16384"],
            Some("4096"),
        )?;
        if let Some(obj) = profile.as_object_mut() {
            obj.insert("effort_type".into(), json!("token_budget"));
        }
        return Some(profile);
    }

    if provider == "gemini" && model.starts_with("gemini-") && !model.starts_with("gemini-2.0") {
        let mandatory = model.starts_with("gemini-3") || model == "gemini-2.5-pro";
        return build(
            "openai_reasoning_effort",
            !mandatory,
            if mandatory { "enabled" } else { "auto" },
            &enum_efforts,
            Some(if mandatory { "high" } else { "medium" }),
        );
    }

    if provider == "groq" && model.contains("gpt-oss") {
        return build(
            "openai_reasoning_effort",
            false,
            "enabled",
            &enum_efforts,
            Some("medium"),
        );
    }

    if provider.starts_with("tencent-") {
        if model == "hy4"
            && matches!(
                provider.as_str(),
                "tencent-tokenhub"
                    | "tencent-token-plan"
                    | "tencent-token-plan-enterprise-cn"
                    | "tencent-hy-token-plan"
            )
        {
            return build("thinking", true, "enabled", &[], None);
        }
        if model.starts_with("minimax-") {
            return build("status_only", false, "enabled", &[], None);
        }
        if model.starts_with("deepseek-v4-")
            || model.starts_with("deepseek-v3")
            || model == "deepseek-flash"
        {
            let nested = matches!(
                provider.as_str(),
                "tencent-token-plan" | "tencent-token-plan-enterprise-cn" | "tencent-coding-plan"
            );
            return build(
                if nested {
                    "thinking_nested_effort"
                } else {
                    "thinking"
                },
                true,
                "enabled",
                &["high", "max"],
                Some("high"),
            );
        }
        if model.starts_with("glm-") || model.starts_with("kimi-") || model == "tc-code-latest" {
            return build("thinking", true, "enabled", &[], None);
        }
        if model.starts_with("hy3") || model.starts_with("hy4") {
            return build("status_only", false, "enabled", &[], None);
        }
    }

    if provider == "deepseek" {
        if model == "deepseek-reasoner" {
            return build("status_only", false, "enabled", &[], None);
        }
        if model.starts_with("deepseek-v4-") || model == "deepseek-flash" {
            return build("thinking", true, "auto", &["high", "max"], Some("high"));
        }
    }

    if provider.starts_with("zhipu-") && (model.starts_with("glm-4.7") || model.starts_with("glm-5"))
    {
        return build("thinking", true, "auto", &[], None);
    }

    if provider.starts_with("dashscope") || provider.starts_with("aliyun-") {
        if model.starts_with("minimax-") || model.contains("-thinking-") {
            return build("status_only", false, "enabled", &[], None);
        }
        if model.starts_with("qwen3")
            || model.starts_with("glm-")
            || model.starts_with("kimi-")
            || model.starts_with("deepseek-")
        {
            return build("dashscope", true, "auto", &[], None);
        }
    }

    if provider.starts_with("kimi-")
        && (model == "kimi-k2.5" || model == "kimi-k2.6" || model.contains("thinking"))
    {
        let dedicated = model.contains("thinking");
        return build(
            if dedicated { "status_only" } else { "thinking" },
            !dedicated,
            if dedicated { "enabled" } else { "auto" },
            &[],
            None,
        );
    }

    if provider.starts_with("minimax-") && model.starts_with("minimax-m2") {
        return build("status_only", false, "enabled", &[], None);
    }

    if provider == "openrouter"
        && (model.starts_with("anthropic/claude-") || model.starts_with("google/gemini-2.5"))
    {
        return build("openrouter", true, "auto", &enum_efforts, Some("medium"));
    }

    if provider.starts_with("opencode-") {
        if model.starts_with("minimax-") {
            return build("status_only", false, "enabled", &[], None);
        }
        if model.starts_with("claude-opus-4-6") || model.starts_with("claude-sonnet-4-6") {
            return build(
                "anthropic_adaptive",
                true,
                "auto",
                &["low", "medium", "high", "max"],
                Some("high"),
            );
        }
        if model == "grok-4.5" || model == "glm-5.2" {
            let efforts: Vec<&str> = if model == "glm-5.2" {
                vec!["minimal", "low", "medium", "high", "xhigh", "max"]
            } else {
                enum_efforts.to_vec()
            };
            let toggle = model != "grok-4.5";
            return build(
                "openai_reasoning_effort",
                toggle,
                if toggle { "auto" } else { "enabled" },
                &efforts,
                Some("high"),
            );
        }
        if model.starts_with("deepseek-v4-")
            || model.starts_with("kimi-k")
            || model.starts_with("glm-5.1")
        {
            return build("thinking", true, "auto", &[], None);
        }
    }

    None
}

fn embedding_model(model_id: &str, name: &str) -> Value {
    json!({
        "id": model_id,
        "name": name,
        "enabled": true,
        "embedding": true,
        "task": "embedding",
        "input": ["text"],
    })
}

pub fn magpie_preset() -> Value {
    json!({
        "id": MAGPIE_PRESET_ID,
        "name": MAGPIE_PRESET_NAME,
        "base_url": MAGPIE_DEFAULT_BASE_URL,
        "protocol": "openai",
        "api_key_prefix": "",
        "default_api_key": MAGPIE_LOCAL_API_KEY,
        "integration": MAGPIE_INTEGRATION,
        "models": [],
        "logo_id": MAGPIE_PRESET_ID,
    })
}

fn codex_preset() -> Value {
    json!({
        "id": CODEX_PROVIDER_NAME,
        "name": "OpenAI (ChatGPT)",
        "base_url": "https://api.openai.com/v1",
        "protocol": "openai",
        "api_key_prefix": "",
        "auth_method": "codex_oauth",
        "models": [],
        "logo_id": "openai",
    })
}

fn onnx_preset() -> Value {
    let models: Vec<Value> = ONNX_PRESET_MODEL_IDS
        .iter()
        .map(|id| {
            json!({
                "id": id,
                "name": id,
                "enabled": false,
                "embedding": true,
                "task": "embedding",
                "input": ["text"],
            })
        })
        .collect();
    json!({
        "id": "onnx",
        "name": "ONNX (Local)",
        "base_url": "",
        "protocol": "openai",
        "api_key_prefix": "",
        "purpose": "embedding",
        "models": models,
        "logo_id": "onnx",
    })
}

fn embedding_cloud_presets() -> Vec<Value> {
    vec![
        json!({
            "id": "siliconflow-embedding-cn",
            "name": "SiliconFlow",
            "base_url": "https://api.siliconflow.cn/v1",
            "protocol": "openai",
            "api_key_prefix": "sk-",
            "purpose": "embedding",
            "vendor": "siliconflow",
            "vendor_name": "SiliconFlow",
            "variant": "embedding",
            "provider_group": "siliconflow",
            "provider_group_name": "SiliconFlow",
            "provider_variant": "embedding",
            "logo_id": "silicon",
            "models": [
                embedding_model("Qwen/Qwen3-Embedding-8B", "Qwen3-Embedding-8B"),
                embedding_model("Qwen/Qwen3-Embedding-4B", "Qwen3-Embedding-4B"),
                embedding_model("Qwen/Qwen3-Embedding-0.6B", "Qwen3-Embedding-0.6B"),
                embedding_model("BAAI/bge-m3", "BGE-M3"),
            ],
        }),
        json!({
            "id": "dashscope-embedding",
            "name": "DashScope",
            "base_url": "https://dashscope.aliyuncs.com/compatible-mode/v1",
            "protocol": "openai",
            "api_key_prefix": "sk-",
            "purpose": "embedding",
            "vendor": "aliyun",
            "vendor_name": "Aliyun",
            "variant": "embedding",
            "provider_group": "aliyun",
            "provider_group_name": "Aliyun",
            "provider_variant": "embedding",
            "logo_id": "dashscope",
            "models": [
                embedding_model("qwen3.7-text-embedding", "qwen3.7-text-embedding"),
                embedding_model("qwen3.7-text-embedding-flash", "qwen3.7-text-embedding-flash"),
                embedding_model("text-embedding-v4", "text-embedding-v4"),
            ],
        }),
    ]
}

/// Built-in provider presets available to the dashboard / model market.
pub fn load_provider_presets() -> Vec<Value> {
    let mut out = load_templates();
    let has_id = |items: &[Value], id: &str| {
        items
            .iter()
            .any(|p| p.get("id").and_then(Value::as_str) == Some(id))
    };

    if !has_id(&out, CODEX_PROVIDER_NAME) {
        out.insert(0, codex_preset());
    }
    if !has_id(&out, "onnx") {
        let onnx = onnx_preset();
        let insert_at = out
            .iter()
            .position(|p| p.get("id").and_then(Value::as_str) == Some("ollama"))
            .map(|i| i + 1)
            .unwrap_or(out.len());
        out.insert(insert_at, onnx);
    }
    if !has_id(&out, MAGPIE_PRESET_ID) {
        out.insert(0, magpie_preset());
    }
    let has_cloud_embedding = out.iter().any(|p| {
        p.get("purpose").and_then(Value::as_str) == Some("embedding")
            && p.get("id").and_then(Value::as_str) != Some("onnx")
    });
    if !has_cloud_embedding {
        out.extend(embedding_cloud_presets());
    }

    for preset in out.iter_mut() {
        let provider_id = preset
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let Some(Value::Array(mut models)) = preset.get_mut("models").map(Value::take) else {
            continue;
        };
        for model in models.iter_mut() {
            let model_id = model
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if let Some(profile) = reasoning_profile(&provider_id, &model_id) {
                if let Some(obj) = model.as_object_mut() {
                    obj.insert("reasoning".into(), json!(true));
                    obj.insert("reasoning_config".into(), profile);
                }
            }
        }
        if let Some(obj) = preset.as_object_mut() {
            obj.insert("models".into(), Value::Array(models));
        }
    }

    // The host owns OAuth binding; bundled templates cannot claim which models
    // an account can use.
    for preset in out.iter_mut() {
        if preset.get("id").and_then(Value::as_str) == Some(CODEX_PROVIDER_NAME) {
            if let Some(obj) = preset.as_object_mut() {
                obj.insert("models".into(), json!([]));
            }
        }
    }
    out
}

/// Lowercased bundled preset ids and display names (drives `stream_usage` defaults).
pub fn preset_provider_keys() -> &'static HashSet<String> {
    static KEYS: OnceLock<HashSet<String>> = OnceLock::new();
    KEYS.get_or_init(|| {
        let mut keys = HashSet::new();
        for preset in load_provider_presets() {
            for field in ["id", "name"] {
                if let Some(raw) = preset.get(field).and_then(Value::as_str) {
                    let trimmed = raw.trim();
                    if !trimmed.is_empty() {
                        keys.insert(trimmed.to_lowercase());
                    }
                }
            }
        }
        keys
    })
}
