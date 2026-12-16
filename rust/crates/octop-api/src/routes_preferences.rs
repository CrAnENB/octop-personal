//! Per-user preferences (`/api/preferences`).
//!
//! Mirrors `octop.api.routers.preferences`.

use crate::error::ApiError;
use crate::state::AppState;
use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::{Extension, Json};
use octop_core::config;
use octop_core::errors::OctopError;
use octop_core::errors_codes as codes;
use octop_core::locale::normalize_locale;
use octop_core::users::identity::User;
use octop_core::users::preferences::{self, ModelReasoningPreference, MAX_REMOTE_BROWSER_BOOKMARKS};
use octop_core::users::repo::{UserRepo, UserRow};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

const FIELDS: [&str; 7] = [
    "locale",
    "remote_browser_bookmarks",
    "preferred_model",
    "model_reasoning",
    "timezone",
    "sidebar_nav",
    "onboarding_completed",
];

fn response(row: &UserRow) -> Result<Value, OctopError> {
    let raw: Option<&str> = if row.preferences_json.trim().is_empty() {
        None
    } else {
        Some(row.preferences_json.as_str())
    };
    let bookmarks = preferences::get_remote_browser_bookmarks_from_json(raw)?;
    let bookmarks_json: Vec<Value> = bookmarks
        .iter()
        .map(|b| json!({"url": b.url, "title": b.title}))
        .collect();
    let mut reasoning = Map::new();
    for (r, pref) in preferences::get_model_reasoning_from_json(raw) {
        reasoning.insert(
            r,
            json!({"mode": pref.mode, "effort": pref.effort}),
        );
    }
    let data = preferences::parse_preferences_json(raw);
    let timezone = data
        .get(preferences::PREFERENCES_KEY_TIMEZONE)
        .cloned()
        .unwrap_or(Value::Null);
    let sidebar_nav = preferences::get_sidebar_nav_from_json(raw).unwrap_or(Value::Null);
    Ok(json!({
        "locale": normalize_locale(Some(row.locale.as_str())).as_str(),
        "remote_browser_bookmarks": bookmarks_json,
        "preferred_model": preferences::get_preferred_model_from_json(raw),
        "model_reasoning": Value::Object(reasoning),
        "timezone": timezone,
        "sidebar_nav": sidebar_nav,
        "onboarding_completed": preferences::get_onboarding_completed_from_json(raw),
    }))
}

fn parse_reasoning(value: &Value) -> Result<BTreeMap<String, ModelReasoningPreference>, ApiError> {
    let obj = value
        .as_object()
        .ok_or_else(|| ApiError::validation("model_reasoning must be an object"))?;
    let mut out = BTreeMap::new();
    for (k, val) in obj {
        let item = val
            .as_object()
            .ok_or_else(|| ApiError::validation("model_reasoning entries must be objects"))?;
        let mode = match item.get("mode") {
            None => "auto".to_string(),
            Some(Value::String(s))
                if matches!(s.as_str(), "auto" | "enabled" | "disabled") =>
            {
                s.clone()
            }
            _ => {
                return Err(ApiError::validation(
                    "model_reasoning mode must be auto, enabled or disabled",
                ))
            }
        };
        let effort = match item.get("effort") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => return Err(ApiError::validation("model_reasoning effort must be a string")),
        };
        out.insert(k.clone(), ModelReasoningPreference { mode, effort });
    }
    Ok(out)
}

fn parse_bookmarks(value: &Value) -> Result<Vec<Value>, ApiError> {
    let items = value
        .as_array()
        .ok_or_else(|| ApiError::validation("remote_browser_bookmarks must be an array"))?;
    if items.len() > MAX_REMOTE_BROWSER_BOOKMARKS {
        return Err(ApiError::validation(format!(
            "remote_browser_bookmarks must have at most {MAX_REMOTE_BROWSER_BOOKMARKS} items"
        )));
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let obj = item
            .as_object()
            .ok_or_else(|| ApiError::validation("bookmark entries must be objects"))?;
        let url = match obj.get("url") {
            Some(Value::String(s)) => s.clone(),
            _ => return Err(ApiError::validation("bookmark url must be a string")),
        };
        let title = match obj.get("title") {
            Some(Value::String(s)) => s.clone(),
            _ => return Err(ApiError::validation("bookmark title must be a string")),
        };
        out.push(json!({"url": url, "title": title}));
    }
    Ok(out)
}

pub async fn get_preferences(
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<User>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let repo = UserRepo::new(&state.db);
    let row = repo
        .get(user.id)
        .map_err(|e| ApiError::octop(&OctopError::new(codes::INTERNAL_ERROR, e.to_string()), &headers))?
        .ok_or_else(|| {
            ApiError::octop(&OctopError::new(codes::NOT_FOUND, "user not found"), &headers)
        })?;
    let body = response(&row).map_err(|e| ApiError::octop(&e, &headers))?;
    Ok(Json(body))
}

pub async fn patch_preferences(
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<User>,
    headers: HeaderMap,
    payload: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let err = |e: OctopError| ApiError::octop(&e, &headers);
    let Json(raw) = payload.map_err(|e| ApiError::validation(e.body_text()))?;
    let obj = raw
        .as_object()
        .ok_or_else(|| ApiError::validation("body must be an object"))?;
    if !FIELDS.iter().any(|f| obj.contains_key(*f)) {
        return Err(ApiError::validation(
            "at least one preference field is required",
        ));
    }
    let repo = UserRepo::new(&state.db);
    let load = |repo: &UserRepo<'_>| -> Result<UserRow, ApiError> {
        repo.get(user.id)
            .ok()
            .flatten()
            .ok_or_else(|| err(OctopError::new(codes::NOT_FOUND, "user not found")))
    };
    let db_err = |e: rusqlite::Error| err(OctopError::new(codes::INTERNAL_ERROR, e.to_string()));

    // Validate field types up front (pydantic model validation → 422).
    let locale_value = match obj.get("locale") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err(ApiError::validation("locale must be a string")),
    };
    let bookmarks_items = match obj.get("remote_browser_bookmarks") {
        None | Some(Value::Null) => None,
        Some(v) => Some(parse_bookmarks(v)?),
    };
    let preferred_present = obj.contains_key("preferred_model");
    let preferred_value = match obj.get("preferred_model") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err(ApiError::validation("preferred_model must be a string")),
    };
    let reasoning_value = match obj.get("model_reasoning") {
        None | Some(Value::Null) => None,
        Some(v) => Some(parse_reasoning(v)?),
    };
    let timezone_present = obj.contains_key("timezone");
    let timezone_value = match obj.get("timezone") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err(ApiError::validation("timezone must be a string")),
    };
    let sidebar_present = obj.contains_key("sidebar_nav");
    let sidebar_value = match obj.get("sidebar_nav") {
        None | Some(Value::Null) => None,
        Some(v) if v.is_object() => Some(v.clone()),
        Some(_) => return Err(ApiError::validation("sidebar_nav must be an object")),
    };
    let onboarding_value = match obj.get("onboarding_completed") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return Err(ApiError::validation("onboarding_completed must be a boolean")),
    };

    // 1. locale
    if let Some(locale) = locale_value {
        let loc = normalize_locale(Some(&locale)).as_str();
        repo.set_locale(user.id, loc).map_err(db_err)?;
    }

    // 2. remote_browser_bookmarks
    if let Some(items) = bookmarks_items {
        let bookmarks =
            preferences::validate_remote_browser_bookmarks(&items).map_err(err)?;
        let row = load(&repo)?;
        let merged =
            preferences::merge_preferences_json(Some(&row.preferences_json), &bookmarks);
        repo.set_preferences_json(user.id, &merged).map_err(db_err)?;
    }

    // 3. preferred_model / model_reasoning
    if preferred_present || reasoning_value.is_some() {
        if let Some(preferred) = preferred_value.as_deref() {
            let usable = octop_core::providers::store::is_model_ref_usable(&state.db, preferred)
                .map_err(db_err)?;
            if !usable {
                return Err(err(OctopError::new(
                    codes::SLASH_BAD_ARGS,
                    "preferred_model must reference an enabled model",
                )));
            }
            let allowed = octop_core::users::groups::model_ref_allowed(
                &state.db,
                user.id,
                user.is_admin(),
                Some(preferred),
            )
            .map_err(db_err)?;
            if !allowed {
                return Err(err(OctopError::new(
                    codes::RESOURCE_NOT_ALLOWED,
                    "resource is not visible to this user",
                )));
            }
        }
        let preferred_arg = if preferred_present {
            Some(preferred_value.as_deref())
        } else {
            None
        };
        let row = load(&repo)?;
        let merged = preferences::merge_model_preferences_json(
            Some(&row.preferences_json),
            preferred_arg,
            reasoning_value.as_ref(),
        )
        .map_err(err)?;
        repo.set_preferences_json(user.id, &merged).map_err(db_err)?;
    }

    // 4. timezone
    if timezone_present {
        let row = load(&repo)?;
        let mut data = preferences::parse_preferences_json(Some(&row.preferences_json));
        match timezone_value {
            Some(raw_tz) => {
                let trimmed = raw_tz.trim();
                if trimmed.is_empty() {
                    return Err(err(OctopError::new(
                        codes::SLASH_BAD_ARGS,
                        "timezone cannot be empty",
                    )));
                }
                if !config::is_valid_timezone(trimmed) {
                    return Err(err(OctopError::new(
                        codes::SLASH_BAD_ARGS,
                        "timezone must be a valid IANA timezone",
                    )));
                }
                data.insert(
                    preferences::PREFERENCES_KEY_TIMEZONE.into(),
                    Value::String(trimmed.to_string()),
                );
            }
            None => {
                data.remove(preferences::PREFERENCES_KEY_TIMEZONE);
            }
        }
        repo.set_preferences_json(user.id, &Value::Object(data).to_string())
            .map_err(db_err)?;
    }

    // 5. sidebar_nav
    if sidebar_present {
        let row = load(&repo)?;
        let merged = preferences::merge_sidebar_nav_json(
            Some(&row.preferences_json),
            sidebar_value.as_ref(),
        )
        .map_err(err)?;
        repo.set_preferences_json(user.id, &merged).map_err(db_err)?;
    }

    // 6. onboarding_completed
    if let Some(completed) = onboarding_value {
        let row = load(&repo)?;
        let merged =
            preferences::merge_onboarding_completed_json(Some(&row.preferences_json), completed);
        repo.set_preferences_json(user.id, &merged).map_err(db_err)?;
    }

    let row = load(&repo)?;
    let body = response(&row).map_err(err)?;
    Ok(Json(body))
}
