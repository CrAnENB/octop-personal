//! Provider rows, `extra_json` helpers and active-model settings
//! (`octop.infra.agents.providers.store` + `octop.infra.db.repos.providers` +
//! `octop.infra.db.repos.settings`).

use super::flags::{is_embedding_provider, is_rerank_model, py_truthy};
use super::presets::preset_provider_keys;
use crate::crypto::fernet::{decrypt_str, encrypt_str, PURPOSE_PROVIDER};
use crate::crypto::now_ts;
use crate::db::Database;
use crate::pyjson;
use rusqlite::{params, OptionalExtension};
use serde_json::{Map, Value};
use std::collections::HashSet;

pub const PROVIDER_DISPLAY_NAME_MAX_LENGTH: usize = 100;
pub const ACTIVE_MODEL_KEY: &str = "active_model";

/// One `providers` row; `api_key` is already unsealed.
#[derive(Debug, Clone)]
pub struct ProviderRow {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub extra_json: Option<String>,
    pub models_json: Option<String>,
    pub note: Option<String>,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

impl ProviderRow {
    /// Return the models list from `models_json`.
    pub fn get_models(&self) -> Vec<Value> {
        let Some(raw) = self.models_json.as_deref() else {
            return Vec::new();
        };
        match serde_json::from_str::<Value>(raw) {
            Ok(Value::Array(items)) => items,
            _ => Vec::new(),
        }
    }

    pub fn extra(&self) -> Map<String, Value> {
        parse_provider_extra(self.extra_json.as_deref())
    }
}

fn parse_extra_string(raw: Option<&str>) -> Map<String, Value> {
    let Some(text) = raw else {
        return Map::new();
    };
    if !text.contains(|c: char| !c.is_whitespace()) {
        return Map::new();
    }
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// Return the provider `extra_json` object, or `{}` when missing / invalid.
pub fn parse_provider_extra(raw: Option<&str>) -> Map<String, Value> {
    parse_extra_string(raw)
}

/// Validate and normalize an optional provider `display_name`.
pub fn validate_provider_display_name(display_name: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = display_name else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Ok(None);
    }
    if raw
        .chars()
        .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
    {
        return Err("display_name must not contain control characters".into());
    }
    let cleaned = raw.trim();
    if cleaned.is_empty() {
        return Err("display_name must not be whitespace-only".into());
    }
    if cleaned.chars().count() > PROVIDER_DISPLAY_NAME_MAX_LENGTH {
        return Err(format!(
            "display_name must be at most {PROVIDER_DISPLAY_NAME_MAX_LENGTH} characters"
        ));
    }
    Ok(Some(cleaned.to_string()))
}

/// Optional user-editable display label stored in `extra_json`.
pub fn resolve_provider_display_name(extra: Option<&Map<String, Value>>) -> Option<String> {
    let extra = extra?;
    let raw = extra.get("display_name")?.as_str()?;
    validate_provider_display_name(Some(raw)).ok().flatten()
}

/// Validate and normalize `display_name` if present inside `extra_json`.
///
/// Returns `(sanitized_extra_json, has_display_name_key)`.
pub fn sanitize_provider_extra_json_display_name(
    extra_json: Option<&str>,
) -> Result<(Option<String>, bool), String> {
    let Some(raw) = extra_json else {
        return Ok((None, false));
    };
    if raw.trim().is_empty() {
        return Ok((Some(raw.to_string()), false));
    }
    let parsed: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(_) => return Ok((Some(raw.to_string()), false)),
    };
    let Value::Object(mut map) = parsed else {
        return Ok((Some(raw.to_string()), false));
    };
    if !map.contains_key("display_name") {
        return Ok((Some(raw.to_string()), false));
    }
    let cleaned = match map.get("display_name") {
        Some(Value::String(s)) => validate_provider_display_name(Some(s))?,
        Some(Value::Null) => None,
        Some(_) => return Err("display_name must be a string".into()),
        None => None,
    };
    match cleaned {
        Some(text) => {
            map.insert("display_name".into(), Value::String(text));
        }
        None => {
            map.remove("display_name");
        }
    }
    if map.is_empty() {
        Ok((None, true))
    } else {
        Ok((Some(pyjson::dumps(&Value::Object(map))), true))
    }
}

fn map_from_extra(extra_json: Option<&str>) -> Map<String, Value> {
    parse_extra_string(extra_json)
}

fn dumps_or_none(map: Map<String, Value>) -> Option<String> {
    if map.is_empty() {
        None
    } else {
        Some(pyjson::dumps(&Value::Object(map)))
    }
}

/// Write `stream_usage` into `extra_json`; `None` leaves the blob unchanged.
pub fn merge_stream_usage_extra(extra_json: Option<&str>, stream_usage: Option<bool>) -> Option<String> {
    let Some(flag) = stream_usage else {
        return extra_json.map(str::to_string);
    };
    let mut extra = map_from_extra(extra_json);
    extra.insert("stream_usage".into(), Value::Bool(flag));
    Some(pyjson::dumps(&Value::Object(extra)))
}

/// Write or clear the connection-test model inside `extra_json`.
pub fn merge_default_model_extra(extra_json: Option<&str>, model: Option<&str>) -> Option<String> {
    let mut extra = map_from_extra(extra_json);
    let cleaned = model.unwrap_or("").trim();
    if !cleaned.is_empty() {
        extra.insert("default_model".into(), Value::String(cleaned.to_string()));
    } else {
        extra.remove("default_model");
    }
    dumps_or_none(extra)
}

/// Write or clear `display_name` inside `extra_json`.
pub fn merge_provider_display_name_extra(
    extra_json: Option<&str>,
    display_name: Option<&str>,
) -> Result<Option<String>, String> {
    let cleaned = validate_provider_display_name(display_name)?;
    let mut extra = map_from_extra(extra_json);
    match cleaned {
        Some(text) => {
            extra.insert("display_name".into(), Value::String(text));
        }
        None => {
            extra.remove("display_name");
        }
    }
    Ok(dumps_or_none(extra))
}

/// Write `purpose` (`chat` / `embedding`) into `extra_json`.
pub fn merge_provider_purpose_extra(extra_json: Option<&str>, purpose: Option<&str>) -> Option<String> {
    let Some(purpose) = purpose else {
        return extra_json.map(str::to_string);
    };
    let normalized = purpose.trim().to_lowercase();
    if normalized != "chat" && normalized != "embedding" {
        return extra_json.map(str::to_string);
    }
    let mut extra = map_from_extra(extra_json);
    extra.insert("purpose".into(), Value::String(normalized));
    Some(pyjson::dumps(&Value::Object(extra)))
}

/// Whether ChatOpenAI should send `stream_options.include_usage`.
pub fn resolve_provider_stream_usage(
    provider_name: Option<&str>,
    extra: Option<&Map<String, Value>>,
) -> bool {
    if let Some(extra) = extra {
        if extra.contains_key("stream_usage") {
            return py_truthy(extra.get("stream_usage"), false);
        }
    }
    match provider_name {
        Some(name) => {
            let lower = name.trim().to_lowercase();
            !lower.is_empty() && preset_provider_keys().contains(&lower)
        }
        None => false,
    }
}

/// Return the UI purpose for a provider: `embedding` or `chat`.
pub fn resolve_provider_purpose(
    provider_name: Option<&str>,
    provider_api_key: Option<&str>,
    extra: Option<&Map<String, Value>>,
    models: &[Value],
) -> &'static str {
    if is_embedding_provider(provider_name, provider_api_key, extra, models) {
        "embedding"
    } else {
        "chat"
    }
}

/// Mark models in an embedding service while preserving its rerankers.
pub fn stamp_embedding_models(models: &[Value]) -> Vec<Value> {
    models
        .iter()
        .map(|model| {
            let Some(map) = model.as_object() else {
                return model.clone();
            };
            let mut entry = map.clone();
            if is_rerank_model(model) {
                entry.remove("embedding");
                entry.insert("task".into(), Value::String("rerank".into()));
            } else {
                entry.insert("embedding".into(), Value::Bool(true));
                entry.insert("task".into(), Value::String("embedding".into()));
            }
            Value::Object(entry)
        })
        .collect()
}

// ── sealed API key helpers (SealedProviderRepo) ─────────────────────────────

fn seal_key(db: &Database, plain: Option<&str>) -> rusqlite::Result<Option<String>> {
    let Some(text) = plain else {
        return Ok(None);
    };
    let token = encrypt_str(db, PURPOSE_PROVIDER, text)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    Ok(Some(String::from_utf8(token).unwrap_or_default()))
}

/// Decrypt a stored key; legacy plaintext is returned as-is.
pub fn open_key(db: &Database, stored: Option<&str>) -> Option<String> {
    let stored = stored?;
    if stored.is_empty() {
        return Some(stored.to_string());
    }
    match decrypt_str(db, PURPOSE_PROVIDER, stored.as_bytes()) {
        Ok(plain) => Some(plain),
        Err(_) => Some(stored.to_string()),
    }
}

fn map_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProviderRow> {
    Ok(ProviderRow {
        id: r.get(0)?,
        name: r.get(1)?,
        kind: r.get(2)?,
        base_url: r.get(3)?,
        api_key: r.get(4)?,
        extra_json: r.get(5)?,
        models_json: r.get(6)?,
        note: r.get(7)?,
        enabled: r.get::<_, i64>(8)? != 0,
        created_at: r.get(9)?,
        updated_at: r.get(10)?,
    })
}

fn open_row(db: &Database, mut row: ProviderRow) -> ProviderRow {
    row.api_key = open_key(db, row.api_key.as_deref());
    row
}

fn query_row(db: &Database, sql: &str, id: i64) -> rusqlite::Result<Option<ProviderRow>> {
    let row = db.with_conn(|conn| conn.query_row(sql, params![id], map_row).optional())?;
    Ok(row.map(|r| open_row(db, r)))
}

const SELECT_COLS: &str = "id, name, kind, base_url, api_key, extra_json, models_json, note, enabled, created_at, updated_at";

pub fn get(db: &Database, provider_id: i64) -> rusqlite::Result<Option<ProviderRow>> {
    query_row(
        db,
        &format!("SELECT {SELECT_COLS} FROM providers WHERE id = ?1"),
        provider_id,
    )
}

pub fn get_by_name(db: &Database, name: &str) -> rusqlite::Result<Option<ProviderRow>> {
    let row = db.with_conn(|conn| {
        conn.query_row(
            &format!("SELECT {SELECT_COLS} FROM providers WHERE name = ?1"),
            params![name],
            map_row,
        )
        .optional()
    })?;
    Ok(row.map(|r| open_row(db, r)))
}

pub fn list_all(db: &Database) -> rusqlite::Result<Vec<ProviderRow>> {
    let rows = db.with_conn(|conn| {
        let mut stmt = conn.prepare(&format!(
            "SELECT {SELECT_COLS} FROM providers ORDER BY name"
        ))?;
        let rows = stmt
            .query_map([], map_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })?;
    Ok(rows
        .into_iter()
        .map(|r| open_row(db, r))
        .collect())
}

pub struct NewProvider<'a> {
    pub name: &'a str,
    pub kind: &'a str,
    pub base_url: Option<&'a str>,
    pub api_key: Option<&'a str>,
    pub extra_json: Option<&'a str>,
    pub models_json: Option<&'a str>,
    pub note: Option<&'a str>,
}

pub fn create(db: &Database, new: NewProvider<'_>) -> rusqlite::Result<i64> {
    let sealed = seal_key(db, new.api_key)?;
    let ts = now_ts();
    db.with_tx(|tx| {
        tx.execute(
            "INSERT INTO providers(name, kind, base_url, api_key, extra_json, models_json, note, enabled, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, ?8, ?9)",
            params![
                new.name,
                new.kind,
                new.base_url,
                sealed,
                new.extra_json,
                new.models_json,
                new.note,
                ts,
                ts
            ],
        )?;
        Ok(tx.last_insert_rowid())
    })
}

/// `None` leaves a column unchanged; `Some(None)` clears it; `Some(Some(v))` sets it.
#[derive(Debug, Default)]
pub struct ProviderUpdate {
    pub kind: Option<Option<String>>,
    pub base_url: Option<Option<String>>,
    pub api_key: Option<Option<String>>,
    pub extra_json: Option<Option<String>>,
    pub models_json: Option<Option<String>>,
    pub note: Option<Option<String>>,
    pub enabled: Option<bool>,
}

fn sql_text(v: Option<String>) -> rusqlite::types::Value {
    match v {
        Some(s) => rusqlite::types::Value::Text(s),
        None => rusqlite::types::Value::Null,
    }
}

pub fn update(db: &Database, provider_id: i64, upd: ProviderUpdate) -> rusqlite::Result<()> {
    let mut fields: Vec<&str> = Vec::new();
    let mut values: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(v) = upd.kind {
        fields.push("kind = ?");
        values.push(sql_text(v));
    }
    if let Some(v) = upd.base_url {
        fields.push("base_url = ?");
        values.push(sql_text(v));
    }
    if let Some(v) = upd.api_key {
        fields.push("api_key = ?");
        values.push(sql_text(seal_key(db, v.as_deref())?));
    }
    if let Some(v) = upd.extra_json {
        fields.push("extra_json = ?");
        values.push(sql_text(v));
    }
    if let Some(v) = upd.models_json {
        fields.push("models_json = ?");
        values.push(sql_text(v));
    }
    if let Some(v) = upd.note {
        fields.push("note = ?");
        values.push(sql_text(v));
    }
    if let Some(enabled) = upd.enabled {
        fields.push("enabled = ?");
        values.push(rusqlite::types::Value::Integer(if enabled { 1 } else { 0 }));
    }
    if fields.is_empty() {
        return Ok(());
    }
    fields.push("updated_at = ?");
    values.push(rusqlite::types::Value::Integer(now_ts()));
    values.push(rusqlite::types::Value::Integer(provider_id));
    let sql = format!("UPDATE providers SET {} WHERE id = ?", fields.join(", "));
    db.with_tx(|tx| {
        tx.execute(&sql, rusqlite::params_from_iter(values.iter()))?;
        Ok(())
    })
}

pub fn delete(db: &Database, provider_id: i64) -> rusqlite::Result<()> {
    db.with_tx(|tx| {
        tx.execute(
            "DELETE FROM providers WHERE id = ?1",
            params![provider_id],
        )?;
        Ok(())
    })
}

/// `GROUP BY`-free single-row helpers for the settings KV table.
pub fn get_setting(db: &Database, key: &str) -> Option<String> {
    db.with_conn(|conn| {
        conn.query_row(
            "SELECT value FROM settings WHERE key = ?1",
            params![key],
            |r| r.get::<_, String>(0),
        )
        .optional()
    })
    .ok()
    .flatten()
}

pub fn set_setting(db: &Database, key: &str, value: &str) -> rusqlite::Result<()> {
    db.with_tx(|tx| {
        tx.execute(
            "INSERT INTO settings(key, value) VALUES(?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    })
}

pub fn delete_setting(db: &Database, key: &str) -> rusqlite::Result<()> {
    db.with_tx(|tx| {
        tx.execute("DELETE FROM settings WHERE key = ?1", params![key])?;
        Ok(())
    })
}

/// Return `(provider_name, model_id)`; empty strings if not set.
pub fn get_active_model(db: &Database) -> (String, String) {
    let raw = get_setting(db, ACTIVE_MODEL_KEY).unwrap_or_default();
    match raw.split_once('/') {
        Some((name, model)) => (name.to_string(), model.to_string()),
        None => (raw, String::new()),
    }
}

pub fn set_active_model(db: &Database, provider_name: &str, model_id: &str) -> rusqlite::Result<()> {
    set_setting(db, ACTIVE_MODEL_KEY, &format!("{provider_name}/{model_id}"))
}

/// Return `provider/model` refs for chat-eligible enabled entries.
pub fn enabled_model_refs(
    provider_name: &str,
    models: &[Value],
    provider_api_key: Option<&str>,
) -> HashSet<String> {
    let mut refs = HashSet::new();
    for model in models {
        if !super::flags::is_chat_eligible_model(model, Some(provider_name), provider_api_key) {
            continue;
        }
        let model_id = model
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if model_id.is_empty() {
            continue;
        }
        refs.insert(format!("{provider_name}/{model_id}"));
    }
    refs
}

/// `ProviderStore.is_model_ref_usable`: `provider/model` must point at a
/// chat-eligible model on an enabled provider with credentials and base URL.
pub fn is_model_ref_usable(db: &Database, reference: &str) -> rusqlite::Result<bool> {
    let reference = reference.trim();
    if reference.is_empty() || reference.eq_ignore_ascii_case("auto") || !reference.contains('/') {
        return Ok(false);
    }
    let (provider_name, model_id) = reference.split_once('/').unwrap_or(("", ""));
    if provider_name.is_empty() || model_id.is_empty() {
        return Ok(false);
    }
    let Some(row) = get_by_name(db, provider_name)? else {
        return Ok(false);
    };
    if !row.enabled
        || row.api_key.as_deref().unwrap_or("").is_empty()
        || row.base_url.as_deref().unwrap_or("").is_empty()
    {
        return Ok(false);
    }
    for model in row.get_models() {
        if model.get("id").and_then(Value::as_str) != Some(model_id) {
            continue;
        }
        return Ok(super::flags::is_chat_eligible_model(
            &model,
            Some(provider_name),
            row.api_key.as_deref(),
        ));
    }
    Ok(false)
}

/// Clear agent / active-model pins for `provider_name` missing from `models`.
pub fn clear_stale_pins_for_provider(
    db: &Database,
    provider_name: &str,
    models: &[Value],
) -> rusqlite::Result<Vec<String>> {
    let valid = enabled_model_refs(provider_name, models, None);
    let prefix = format!("{provider_name}/");
    let rows = db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT agent_id, default_model FROM agents ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })?;
    let mut cleared = Vec::new();
    for (agent_id, default_model) in rows {
        let dm = default_model.unwrap_or_default();
        let dm = dm.trim().to_string();
        if !dm.starts_with(&prefix) || valid.contains(&dm) {
            continue;
        }
        db.with_tx(|tx| {
            tx.execute(
                "UPDATE agents SET default_model = NULL, updated_at = ?1 WHERE agent_id = ?2",
                params![now_ts(), agent_id],
            )?;
            Ok(())
        })?;
        cleared.push(agent_id);
    }
    let (active_name, active_model) = get_active_model(db);
    if active_name == provider_name && !active_model.is_empty() {
        let reference = format!("{active_name}/{active_model}");
        if !valid.contains(&reference) {
            delete_setting(db, ACTIVE_MODEL_KEY)?;
        }
    }
    Ok(cleared)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn display_name_rules() {
        assert_eq!(validate_provider_display_name(None).unwrap(), None);
        assert_eq!(validate_provider_display_name(Some("")).unwrap(), None);
        assert_eq!(
            validate_provider_display_name(Some("  My Provider  ")).unwrap(),
            Some("My Provider".to_string())
        );
        assert!(validate_provider_display_name(Some("   ")).is_err());
        assert!(validate_provider_display_name(Some("a\nb")).is_err());
        assert!(validate_provider_display_name(Some(&"x".repeat(101))).is_err());
    }

    #[test]
    fn extra_merges_round_trip() {
        let base = merge_provider_display_name_extra(None, Some("  Label ")).unwrap();
        assert_eq!(base.as_deref(), Some(r#"{"display_name": "Label"}"#));
        let with_flag = merge_stream_usage_extra(base.as_deref(), Some(false));
        let map: Value = serde_json::from_str(with_flag.as_deref().unwrap()).unwrap();
        assert_eq!(map["display_name"], "Label");
        assert_eq!(map["stream_usage"], false);
        let cleared = merge_default_model_extra(Some(r#"{"default_model":"gpt-4o","x":1}"#), None);
        let map: Value = serde_json::from_str(cleared.as_deref().unwrap()).unwrap();
        assert!(map.get("default_model").is_none());
        assert_eq!(map["x"], 1);
    }

    #[test]
    fn stamp_embedding_models_preserves_rerankers() {
        let stamped = stamp_embedding_models(&[
            json!({"id": "bge-m3"}),
            json!({"id": "bge-reranker-v2", "embedding": true}),
        ]);
        assert_eq!(stamped[0]["task"], "embedding");
        assert_eq!(stamped[0]["embedding"], true);
        assert_eq!(stamped[1]["task"], "rerank");
        assert!(stamped[1].get("embedding").is_none());
    }
}
