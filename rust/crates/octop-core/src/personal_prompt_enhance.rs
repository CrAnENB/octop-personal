//! Settings for the "prompt enhancement" (AI 润色/增强提示词) model.
//!
//! WorkBuddy uses a dedicated lightweight variant model for prompt polishing
//! (`settings.json` → `variantModels.lite`). The personal edition keeps the
//! same idea in `<OCTOP_HOME>/prompt-enhance.json`: a separately selectable
//! model plus its own generation parameters, independent of the chat model.

use serde_json::{json, Value};
use std::path::PathBuf;

const CONFIG_FILE: &str = "prompt-enhance.json";
const MAX_INSTRUCTION: usize = 8000;

fn config_file() -> PathBuf {
    crate::personal::personal_root().join(CONFIG_FILE)
}

fn defaults() -> Value {
    json!({
        "enabled": true,
        "model": "",          // empty = follow the currently selected chat model
        "temperature": null,
        "max_tokens": 1024,
        "system_prompt": "",
        "timeout": 60,
        "source": "default",
    })
}

/// Merged settings (never fails: a corrupt file falls back to defaults).
pub fn settings() -> Value {
    let mut out = defaults();
    let raw = match std::fs::read_to_string(config_file()) {
        Ok(v) => v,
        Err(_) => return out,
    };
    if let Some(Value::Object(map)) = serde_json::from_str::<Value>(&raw).ok() {
        if let Some(base) = out.as_object_mut() {
            for (k, v) in map {
                base.insert(k, v);
            }
        }
    }
    out
}

fn number_in(v: Option<&Value>, lo: f64, hi: f64) -> Option<f64> {
    let n = v.and_then(Value::as_f64)?;
    (n >= lo && n <= hi).then_some(n)
}

/// Persist a validated settings object. Only known keys are stored.
pub fn save(body: &Value) -> Result<Value, String> {
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if model.len() > 200 || model.chars().any(|c| c.is_control()) {
        return Err("model 不合法".into());
    }
    if let Some(t) = body.get("temperature") {
        if !t.is_null() && number_in(Some(t), 0.0, 2.0).is_none() {
            return Err("temperature 需在 0~2 之间".into());
        }
    }
    let max_tokens = match body.get("max_tokens") {
        None | Some(Value::Null) => 1024,
        Some(v) => match number_in(Some(v), 1.0, 16384.0) {
            Some(n) => n as u64,
            None => return Err("max_tokens 需在 1~16384 之间".into()),
        },
    };
    let timeout = match body.get("timeout") {
        None | Some(Value::Null) => 60,
        Some(v) => match number_in(Some(v), 5.0, 300.0) {
            Some(n) => n as u64,
            None => return Err("timeout 需在 5~300 秒之间".into()),
        },
    };
    let system_prompt = body
        .get("system_prompt")
        .and_then(Value::as_str)
        .unwrap_or("");
    if system_prompt.chars().count() > MAX_INSTRUCTION {
        return Err("增强指令过长".into());
    }
    let out = json!({
        "enabled": body.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        "model": model,
        "temperature": body.get("temperature").cloned().unwrap_or(Value::Null),
        "max_tokens": max_tokens,
        "system_prompt": system_prompt,
        "timeout": timeout,
        "source": "user",
    });
    let path = config_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, out.to_string()).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Effective parameters for one enhancement call. Request-body `model` wins
/// only when no dedicated model is configured (backwards compatible).
pub fn effective(requested: Option<&str>) -> Value {
    let s = settings();
    let configured = s.get("model").and_then(Value::as_str).unwrap_or("").trim();
    let enabled = s.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let model = if enabled && !configured.is_empty() {
        configured.to_string()
    } else {
        requested.unwrap_or("").trim().to_string()
    };
    json!({
        "enabled": enabled,
        "model": model,
        "temperature": s.get("temperature").cloned().unwrap_or(Value::Null),
        "max_tokens": s.get("max_tokens").cloned().unwrap_or_else(|| json!(1024)),
        "system_prompt": s.get("system_prompt").and_then(Value::as_str).unwrap_or(""),
        "timeout": s.get("timeout").cloned().unwrap_or_else(|| json!(60)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::personal::TEST_HOME_LOCK;
    use serde_json::json;

    #[test]
    fn save_validate_and_defaults_roundtrip() {
        let _g = TEST_HOME_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!("octop-pe-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::env::set_var("OCTOP_HOME", &tmp);
        assert_eq!(settings().get("model").and_then(Value::as_str), Some(""));
        assert!(save(&json!({"model": "official/gpt-x", "temperature": 0.3, "max_tokens": 2048})).is_ok());
        let s = settings();
        assert_eq!(s.get("model").and_then(Value::as_str), Some("official/gpt-x"));
        assert_eq!(s.get("max_tokens").and_then(Value::as_u64), Some(2048));
        assert_eq!(effective(Some("official/other")).get("model").and_then(Value::as_str), Some("official/gpt-x"));
        assert!(save(&json!({"temperature": 9})).is_err());
        assert!(save(&json!({"max_tokens": 99999})).is_err());
        assert!(save(&json!({"model": "p/m", "timeout": 3})).is_err());
        std::env::remove_var("OCTOP_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
