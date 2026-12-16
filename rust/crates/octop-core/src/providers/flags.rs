//! Model / provider flags (`octop.infra.agents.providers.model_flags`).

use serde_json::{Map, Value};

const ONNX_PRESET_API_KEY: &str = "onnx";
const ONNX_PRESET_NAMES: [&str; 2] = ["onnx", "onnx (local)"];
const OLLAMA_PRESET_API_KEY: &str = "ollama";
const OLLAMA_PRESET_NAMES: [&str; 2] = ["ollama", "ollama (local)"];
const EMBEDDING_NAME_HINTS: [&str; 4] = ["embed", "bge-", "e5-", "gte-"];
const RERANK_NAME_HINTS: [&str; 1] = ["rerank"];
const VISION_NAME_HINTS: [&str; 6] = ["vision", "-image", "gpt-4o", "gpt-4.1", "claude-3", "gemini"];

fn model_str<'a>(model: &'a Value, key: &str) -> Option<&'a str> {
    model.get(key).and_then(Value::as_str)
}

/// `str(model.get(key) or "").strip().lower()`
fn model_lower(model: &Value, key: &str) -> String {
    match model.get(key) {
        Some(Value::String(s)) => s.trim().to_lowercase(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string().trim().to_lowercase(),
    }
}

/// `True` when this row is the local ONNX embedding preset.
pub fn is_onnx_local_provider(provider_name: Option<&str>, provider_api_key: Option<&str>) -> bool {
    if let Some(key) = provider_api_key {
        if key.trim().to_lowercase() == ONNX_PRESET_API_KEY {
            return true;
        }
    }
    match provider_name {
        Some(name) => ONNX_PRESET_NAMES.contains(&name.trim().to_lowercase().as_str()),
        None => false,
    }
}

/// `True` when this row is the onboard Ollama preset.
pub fn is_ollama_local_provider(
    provider_name: Option<&str>,
    provider_api_key: Option<&str>,
    _provider_base_url: Option<&str>,
) -> bool {
    if is_onnx_local_provider(provider_name, provider_api_key) {
        return false;
    }
    if let Some(key) = provider_api_key {
        if key.trim().to_lowercase() == OLLAMA_PRESET_API_KEY {
            return true;
        }
    }
    match provider_name {
        Some(name) => OLLAMA_PRESET_NAMES.contains(&name.trim().to_lowercase().as_str()),
        None => false,
    }
}

/// `True` for onboard local runtimes (ONNX / Ollama) that must not be deleted.
pub fn is_local_runtime_provider(
    provider_name: Option<&str>,
    provider_api_key: Option<&str>,
    provider_base_url: Option<&str>,
) -> bool {
    is_onnx_local_provider(provider_name, provider_api_key)
        || is_ollama_local_provider(provider_name, provider_api_key, provider_base_url)
}

/// `True` when `model` is a reranker (query/document relevance scoring).
pub fn is_rerank_model(model: &Value) -> bool {
    if model_lower(model, "task") == "rerank" {
        return true;
    }
    let model_id = model_lower(model, "id");
    RERANK_NAME_HINTS.iter().any(|hint| model_id.contains(hint))
}

/// `True` when `model` is embedding-only (not for chat / auto-route).
pub fn is_embedding_model(
    model: &Value,
    embedding_service: bool,
    provider_name: Option<&str>,
    provider_api_key: Option<&str>,
) -> bool {
    if is_rerank_model(model) {
        return false;
    }
    if embedding_service || model.get("embedding") == Some(&Value::Bool(true)) {
        return true;
    }
    if model_lower(model, "task") == "embedding" {
        return true;
    }
    let model_id = model_lower(model, "id");
    if !model_id.is_empty() && EMBEDDING_NAME_HINTS.iter().any(|hint| model_id.contains(hint)) {
        return true;
    }
    is_onnx_local_provider(provider_name, provider_api_key)
}

/// `True` when `model_id` matches a known vision-capable naming convention.
pub fn has_vision_name_hint(model_id: &str) -> bool {
    let lower = model_id.trim().to_lowercase();
    if lower.is_empty() {
        return false;
    }
    if has_vl_token(&lower) {
        return true;
    }
    VISION_NAME_HINTS.iter().any(|hint| lower.contains(hint))
}

/// Python `_VISION_VL_RE = r"(?:^|[-_/])vl(?=$|[-_/\d])"` without lookaround.
fn has_vl_token(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut start = 0usize;
    while let Some(pos) = lower[start..].find("vl") {
        let idx = start + pos;
        let before_ok = idx == 0 || matches!(bytes[idx - 1], b'-' | b'_' | b'/');
        let after = idx + 2;
        let after_ok = after >= bytes.len()
            || matches!(bytes[after], b'-' | b'_' | b'/')
            || bytes[after].is_ascii_digit();
        if before_ok && after_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

/// `True` when a model entry declares or conventionally supports image input.
pub fn is_vision_model(model: &Value) -> bool {
    if let Some(Value::Array(items)) = model.get("input") {
        let modalities: Vec<String> = items
            .iter()
            .filter_map(|v| v.as_str())
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        if !modalities.is_empty() {
            return modalities.iter().any(|m| m == "image");
        }
    }
    has_vision_name_hint(model_str(model, "id").unwrap_or(""))
}

/// `True` when `model` may appear in chat pickers and auto-route candidates.
pub fn is_chat_eligible_model(
    model: &Value,
    provider_name: Option<&str>,
    provider_api_key: Option<&str>,
) -> bool {
    if !py_truthy(model.get("enabled"), true) {
        return false;
    }
    if is_embedding_model(model, false, provider_name, provider_api_key) {
        return false;
    }
    if is_rerank_model(model) {
        return false;
    }
    !model_str(model, "id").unwrap_or("").trim().is_empty()
}

/// Python truthiness for an optional JSON value with a default when absent.
pub fn py_truthy(value: Option<&Value>, default: bool) -> bool {
    match value {
        None => default,
        Some(Value::Null) => default,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}

/// Return `chat` / `embedding` from `extra_json.purpose` when set.
pub fn provider_purpose_from_extra(extra: Option<&Map<String, Value>>) -> Option<&'static str> {
    let extra = extra?;
    let purpose = match extra.get("purpose") {
        Some(Value::String(s)) => s.trim().to_lowercase(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string().trim().to_lowercase(),
    };
    match purpose.as_str() {
        "chat" => Some("chat"),
        "embedding" => Some("embedding"),
        _ => None,
    }
}

/// `True` when this provider belongs on the embedding Models tab.
pub fn is_embedding_provider(
    provider_name: Option<&str>,
    provider_api_key: Option<&str>,
    extra: Option<&Map<String, Value>>,
    models: &[Value],
) -> bool {
    if is_onnx_local_provider(provider_name, provider_api_key) {
        return true;
    }
    if provider_purpose_from_extra(extra) == Some("embedding") {
        return true;
    }
    if models.is_empty() {
        return false;
    }
    models.iter().all(|model| {
        is_embedding_model(model, false, provider_name, provider_api_key)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn embedding_rerank_and_vision_flags() {
        assert!(is_embedding_model(&json!({"id": "text-embedding-3-small"}), false, None, None));
        assert!(is_embedding_model(&json!({"id": "bge-m3"}), false, None, None));
        assert!(!is_embedding_model(&json!({"id": "bge-reranker-v2"}), false, None, None));
        assert!(is_rerank_model(&json!({"id": "anything", "task": "rerank"})));
        assert!(is_chat_eligible_model(&json!({"id": "gpt-4o"}), None, None));
        assert!(!is_chat_eligible_model(&json!({"id": "gpt-4o", "enabled": false}), None, None));
        assert!(has_vision_name_hint("qwen2.5-vl-max"));
        assert!(!has_vision_name_hint("vllm-model"));
        assert!(is_vision_model(&json!({"id": "custom", "input": ["image"]})));
        assert!(!is_vision_model(&json!({"id": "gpt-4o", "input": ["text"]})));
    }
}
