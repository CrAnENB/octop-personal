//! Process-level settings, global env vars and localized labels.
//!
//! Mirrors `octop.api.routers.{envs,i18n,settings}` (timezone / upload /
//! capabilities subset).

use crate::error::{locale_from_headers, ApiError};
use crate::state::AppState;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::{Extension, Json};
use octop_core::envfile;
use octop_core::errors::OctopError;
use octop_core::errors_codes as codes;
use octop_core::i18n;
use octop_core::users::identity::User;
use octop_core::users::permissions;
use serde_json::{json, Value};
use std::sync::Arc;

fn internal(e: impl std::fmt::Display) -> OctopError {
    OctopError::new(codes::INTERNAL_ERROR, e.to_string())
}

fn py_repr(value: &str) -> String {
    permissions::py_repr_str(value)
}

// ───────────────────────────── global env vars ─────────────────────────────

const CAPTCHA_SECRET_KEYS: &[&str] = &["OCTOP_CAPTCHA_SECRET", "OCTOP_CAPTCHA_CAM_SECRET_KEY"];
const SECRET_SENTINEL: &str = "********";

fn valid_env_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn redact_env_items(items: Vec<Value>) -> Vec<Value> {
    items
        .into_iter()
        .map(|item| match item {
            Value::Object(mut map) => {
                let key = map.get("key").and_then(|v| v.as_str()).unwrap_or("");
                if CAPTCHA_SECRET_KEYS.contains(&key) {
                    map.insert("value".into(), Value::String(SECRET_SENTINEL.to_string()));
                }
                Value::Object(map)
            }
            other => other,
        })
        .collect()
}

fn restore_secret_sentinel(cleaned: &mut Vec<(String, String)>, previous: &[(String, String)]) {
    for key in CAPTCHA_SECRET_KEYS {
        let Some(pos) = cleaned.iter().position(|(k, _)| k == key) else {
            continue;
        };
        if cleaned[pos].1 != SECRET_SENTINEL {
            continue;
        }
        match previous.iter().find(|(k, _)| k == key) {
            Some((_, prev)) => cleaned[pos].1 = prev.clone(),
            None => {
                cleaned.remove(pos);
            }
        }
    }
}

pub async fn list_envs(
    State(state): State<Arc<AppState>>,
    Extension(_actor): Extension<User>,
    _headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let path = envfile::env_file_path(&state.root);
    let items = redact_env_items(envfile::list_env_items(&path));
    Ok(Json(Value::Array(items)))
}

pub async fn save_envs(
    State(state): State<Arc<AppState>>,
    Extension(_actor): Extension<User>,
    headers: HeaderMap,
    payload: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let err = |e: OctopError| ApiError::octop(&e, &headers);
    let Json(raw) = payload.map_err(|e| ApiError::validation(e.body_text()))?;
    let obj = raw
        .as_object()
        .ok_or_else(|| ApiError::validation("body must be an object"))?;
    let desktop = envfile::desktop_shell_enabled();
    let mut cleaned: Vec<(String, String)> = Vec::new();
    for (key, value) in obj {
        let k = key.trim();
        if k.is_empty() {
            return Err(err(OctopError::new(
                codes::SLASH_BAD_ARGS,
                "env key cannot be empty",
            )));
        }
        if !valid_env_key(k) {
            return Err(err(OctopError::new(
                codes::SLASH_BAD_ARGS,
                format!("invalid env key: {}", py_repr(k)),
            )));
        }
        if envfile::shell_owned_env_key(k, desktop) {
            return Err(err(OctopError::new(
                codes::SLASH_BAD_ARGS,
                format!("env key is shell-owned and read-only: {}", py_repr(k)),
            )));
        }
        let Value::String(text) = value else {
            return Err(ApiError::validation("env values must be strings"));
        };
        cleaned.push((k.to_string(), text.clone()));
    }
    let path = envfile::env_file_path(&state.root);
    let previous = envfile::load_env_file(&path);
    restore_secret_sentinel(&mut cleaned, &previous);
    envfile::save_env_file(&path, &cleaned).map_err(|e| err(internal(e)))?;
    envfile::apply_env_file_replace(&path, &previous);
    let items = redact_env_items(envfile::list_env_items(&path));
    Ok(Json(Value::Array(items)))
}

pub async fn delete_env(
    State(state): State<Arc<AppState>>,
    Extension(_actor): Extension<User>,
    headers: HeaderMap,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let err = |e: OctopError| ApiError::octop(&e, &headers);
    let k = key.trim().to_string();
    if !valid_env_key(&k) {
        return Err(err(OctopError::new(
            codes::SLASH_BAD_ARGS,
            format!("invalid env key: {}", py_repr(&k)),
        )));
    }
    let desktop = envfile::desktop_shell_enabled();
    if envfile::shell_owned_env_key(&k, desktop) {
        return Err(err(OctopError::new(
            codes::SLASH_BAD_ARGS,
            format!("env key is shell-owned and read-only: {}", py_repr(&k)),
        )));
    }
    let path = envfile::env_file_path(&state.root);
    let previous = envfile::load_env_file(&path);
    let values: Vec<(String, String)> = previous
        .iter()
        .filter(|(existing, _)| existing != &k)
        .cloned()
        .collect();
    envfile::save_env_file(&path, &values).map_err(|e| err(internal(e)))?;
    envfile::apply_env_file_replace(&path, &previous);
    let items = redact_env_items(envfile::list_env_items(&path));
    Ok(Json(Value::Array(items)))
}

// ───────────────────────────── localized labels ─────────────────────────────

pub async fn tool_labels(headers: HeaderMap) -> Json<Value> {
    let loc = locale_from_headers(&headers);
    let labels = i18n::all_tool_labels(loc.as_str());
    Json(json!({
        "locale": loc.as_str(),
        "labels": Value::Object(labels),
    }))
}

pub async fn skill_labels(headers: HeaderMap) -> Json<Value> {
    let loc = locale_from_headers(&headers);
    let labels = i18n::all_skill_labels(loc.as_str());
    Json(json!({
        "locale": loc.as_str(),
        "labels": Value::Object(labels),
    }))
}

// ───────────────────────────── settings subset ─────────────────────────────

pub async fn timezone_settings(
    State(state): State<Arc<AppState>>,
    Extension(_user): Extension<User>,
) -> Json<Value> {
    Json(json!({"timezone": state.config.default_timezone}))
}

pub async fn upload_settings(
    State(state): State<Arc<AppState>>,
    Extension(_user): Extension<User>,
) -> Json<Value> {
    Json(json!({
        "max_upload_mb": state.config.max_upload_mb,
        "max_upload_bytes": state.config.max_upload_bytes(),
    }))
}

pub async fn capabilities(
    State(state): State<Arc<AppState>>,
    Extension(_user): Extension<User>,
) -> Json<Value> {
    let mobile = &state.config.capabilities.mobile;
    Json(json!({
        "mobile": {
            "enabled": mobile.enabled,
            "backend": mobile.backend,
        }
    }))
}
