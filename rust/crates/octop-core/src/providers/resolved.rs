//! Resolved model list across enabled providers (`octop.infra.agents.providers.resolved`).

use super::flags::{is_chat_eligible_model, py_truthy};
use super::reasoning::reasoning_capability;
use super::store::{resolve_provider_display_name, ProviderRow};
use serde_json::{json, Value};

fn or_second(first: Option<&Value>, second: Option<&Value>) -> Value {
    match first {
        Some(v) if py_truthy(Some(v), false) => v.clone(),
        _ => second.cloned().unwrap_or(Value::Null),
    }
}

/// Return chat-eligible enabled models for providers with credentials.
pub fn list_resolved_models(providers: &[ProviderRow]) -> Vec<Value> {
    let mut resolved = Vec::new();
    for provider in providers {
        if !provider.enabled || provider.api_key.as_deref().unwrap_or("").is_empty() {
            continue;
        }
        let provider_name = provider.name.as_str();
        let provider_api_key = provider.api_key.as_deref().filter(|s| !s.is_empty());
        let extra = provider.extra();
        let provider_display_name = resolve_provider_display_name(Some(&extra));
        let models = provider.get_models();
        if super::flags::is_embedding_provider(
            Some(provider_name),
            provider_api_key,
            Some(&extra),
            &models,
        ) {
            continue;
        }
        for m in &models {
            if !is_chat_eligible_model(m, Some(provider_name), provider_api_key) {
                continue;
            }
            let model_id = m.get("id").and_then(Value::as_str).unwrap_or("");
            let window = or_second(m.get("context_window"), m.get("max_input_tokens"));
            let max_input = or_second(m.get("max_input_tokens"), Some(&window));
            let max_output = or_second(m.get("max_output_tokens"), m.get("max_tokens"));
            let capability = reasoning_capability(m, provider.base_url.as_deref());
            let input = match m.get("input") {
                Some(v) if py_truthy(Some(v), false) => v.clone(),
                _ => json!(["text"]),
            };
            let name = match m.get("name") {
                Some(v) if py_truthy(Some(v), false) => v.clone(),
                _ => json!(model_id),
            };
            resolved.push(json!({
                "provider_id": provider.id,
                "provider_name": provider.name,
                "provider_display_name": provider_display_name,
                "provider_kind": provider.kind,
                "model": model_id,
                "name": name,
                "input": input,
                "reasoning": capability.is_some(),
                "reasoning_config": capability,
                "context_window": window,
                "max_tokens": max_output,
                "max_output_tokens": max_output,
                "max_input_tokens": max_input,
            }));
        }
    }
    resolved
}
