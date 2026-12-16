//! Reasoning capability normalisation (`octop.infra.agents.providers.reasoning`).

use super::flags::py_truthy;
use serde_json::{json, Map, Value};

pub const REASONING_MODES: [&str; 3] = ["auto", "enabled", "disabled"];
pub const REASONING_ADAPTERS: [&str; 8] = [
    "status_only",
    "thinking",
    "thinking_nested_effort",
    "openai_reasoning_effort",
    "anthropic_adaptive",
    "anthropic_budget",
    "dashscope",
    "openrouter",
];
pub const EFFORT_TYPES: [&str; 2] = ["enum", "token_budget"];
pub const TOKEN_PLAN_REASONING_MODELS: [&str; 8] = [
    "tc-code-latest",
    "minimax-m2.5",
    "minimax-m2.7",
    "glm-5",
    "glm-5.1",
    "kimi-k2.5",
    "deepseek-v4-flash-202605",
    "deepseek-v4-pro-202606",
];

fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    items
        .iter()
        .map(|item| py_str(item).trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

fn legacy_adapter(model_id: &str, base_url: Option<&str>) -> String {
    let url = base_url.unwrap_or("").to_lowercase();
    if url.contains("openrouter.ai") {
        return "openrouter".into();
    }
    if url.contains("dashscope") || url.contains("maas.aliyuncs.com") {
        return "dashscope".into();
    }
    if model_id.starts_with("deepseek-v4-")
        && (url.contains("lkeap.cloud.tencent.com") || url.contains("tencentmaas.com"))
    {
        return "thinking_nested_effort".into();
    }
    if ["deepseek.com", "bigmodel.cn", "z.ai", "moonshot"]
        .iter()
        .any(|host| url.contains(host))
    {
        return "thinking".into();
    }
    if [
        "openai.com",
        "generativelanguage.googleapis.com",
        "groq.com",
    ]
    .iter()
    .any(|host| url.contains(host))
    {
        return "openai_reasoning_effort".into();
    }
    "thinking".into()
}

fn raw_or_blank(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.trim().to_lowercase(),
        Some(other) => py_str(other).trim().to_lowercase(),
    }
}

/// Return a stable capability shape, accepting legacy model metadata.
pub fn reasoning_capability(model: &Value, base_url: Option<&str>) -> Option<Value> {
    let model_id = model
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let legacy = model.get("reasoning") == Some(&Value::Bool(true));
    let options = model.get("options");
    let thinking_option = options.and_then(|o| o.get("thinking"));
    let thinking_is_object = thinking_option.map(Value::is_object).unwrap_or(false);
    let known_token_plan_model = TOKEN_PLAN_REASONING_MODELS.contains(&model_id.as_str());

    let synthesized = !matches!(model.get("reasoning_config"), Some(Value::Object(_)));
    let mut raw: Map<String, Value> = match model.get("reasoning_config") {
        Some(Value::Object(map)) => map.clone(),
        _ => {
            if !legacy && !thinking_is_object && !known_token_plan_model {
                return None;
            }
            let default_mode = if thinking_is_object {
                thinking_option
                    .and_then(|t| t.get("type"))
                    .cloned()
                    .unwrap_or_else(|| Value::String("enabled".into()))
            } else if known_token_plan_model {
                Value::String("enabled".into())
            } else {
                Value::String("auto".into())
            };
            let mut map = Map::new();
            map.insert("default_mode".into(), default_mode);
            map.insert(
                "adapter".into(),
                Value::String(legacy_adapter(&model_id, base_url)),
            );
            map
        }
    };

    if synthesized {
        if model_id == "minimax-m2.5" || model_id == "minimax-m2.7" {
            raw.insert("toggle".into(), Value::Bool(false));
            raw.insert("default_mode".into(), Value::String("enabled".into()));
            raw.insert("adapter".into(), Value::String("status_only".into()));
        }
        if model_id.starts_with("deepseek-v4-") {
            raw.insert("efforts".into(), json!(["high", "max"]));
            let base = base_url.unwrap_or("").to_lowercase();
            let adapter =
                if base.contains("lkeap.cloud.tencent.com") || base.contains("tencentmaas.com") {
                    "thinking_nested_effort"
                } else {
                    "thinking"
                };
            raw.insert("adapter".into(), Value::String(adapter.into()));
        }
    }

    if let Some(supported) = raw.get("supported") {
        if supported != &Value::Bool(true) {
            return None;
        }
    }
    let mut mode = raw_or_blank(raw.get("default_mode"));
    if mode.is_empty() {
        mode = "auto".into();
    }
    if !REASONING_MODES.contains(&mode.as_str()) {
        mode = "auto".into();
    }
    let mut efforts: Vec<String> = Vec::new();
    for item in string_list(raw.get("efforts")) {
        if !efforts.contains(&item) {
            efforts.push(item);
        }
    }
    let mut default_effort = raw_or_blank(raw.get("default_effort"));
    if default_effort.is_empty() || !efforts.contains(&default_effort) {
        default_effort = String::new();
    }
    let mut adapter = raw_or_blank(raw.get("adapter"));
    if adapter.is_empty() {
        adapter = if raw.get("effort_parameter").and_then(Value::as_str) == Some("thinking") {
            "thinking_nested_effort".into()
        } else {
            legacy_adapter(&model_id, base_url)
        };
    }
    if !REASONING_ADAPTERS.contains(&adapter.as_str()) {
        adapter = "status_only".into();
    }
    let mut effort_type = raw_or_blank(raw.get("effort_type"));
    if effort_type.is_empty() {
        effort_type = "enum".into();
    }
    if !EFFORT_TYPES.contains(&effort_type.as_str()) {
        effort_type = "enum".into();
    }
    let mut toggle = py_truthy(raw.get("toggle"), true);
    if adapter == "status_only" {
        toggle = false;
        mode = "enabled".into();
        efforts.clear();
        default_effort.clear();
    }
    Some(json!({
        "supported": true,
        "toggle": toggle,
        "default_mode": mode,
        "efforts": efforts,
        "default_effort": if default_effort.is_empty() { Value::Null } else { Value::String(default_effort) },
        "effort_type": effort_type,
        "adapter": adapter,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_reasoning_flag_normalises() {
        let model = json!({"id": "deepseek-v4-pro", "reasoning": true});
        let cap = reasoning_capability(&model, Some("https://api.deepseek.com/v1")).unwrap();
        assert_eq!(cap["adapter"], "thinking");
        assert_eq!(cap["default_mode"], "auto");
        assert_eq!(cap["efforts"], json!(["high", "max"]));
    }

    #[test]
    fn explicit_config_is_clamped() {
        let model = json!({
            "id": "gpt-5.2",
            "reasoning_config": {
                "supported": true,
                "adapter": "weird",
                "default_mode": "bogus",
                "efforts": ["High", "high", "low"],
                "default_effort": "medium"
            }
        });
        let cap = reasoning_capability(&model, None).unwrap();
        assert_eq!(cap["adapter"], "status_only");
        assert_eq!(cap["default_mode"], "enabled");
        assert_eq!(cap["efforts"], json!([]));
        assert_eq!(cap["toggle"], false);
    }

    #[test]
    fn unsupported_returns_none() {
        assert!(reasoning_capability(&json!({"id": "x", "reasoning_config": {"supported": false}}), None).is_none());
        assert!(reasoning_capability(&json!({"id": "x"}), None).is_none());
    }
}
