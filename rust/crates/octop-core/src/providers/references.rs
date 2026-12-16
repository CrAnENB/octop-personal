//! Persisted selections that still name a provider
//! (`octop.infra.agents.providers.references`).

use super::store::{get_active_model, get_setting};
use crate::db::Database;
use crate::errors::{OctopError, PROVIDER_REFERENCED};
use crate::i18n;
use crate::users::preferences::{
    get_preferred_model_from_json, merge_model_preferences_json,
};
use crate::users::repo::UserRepo;
use serde_json::{json, Map, Value};

/// One stored selection that still points at a provider.
#[derive(Debug, Clone, Default)]
pub struct ProviderReference {
    pub kind: String,
    pub name: String,
    pub agent_id: String,
    pub thread_id: String,
    pub model: String,
    pub provider_id: String,
}

impl ProviderReference {
    fn new(kind: &str) -> Self {
        ProviderReference {
            kind: kind.to_string(),
            ..Default::default()
        }
    }

    pub fn as_dict(&self) -> Map<String, Value> {
        let mut data = Map::new();
        data.insert("kind".into(), json!(self.kind));
        for (key, value) in [
            ("name", &self.name),
            ("agent_id", &self.agent_id),
            ("thread_id", &self.thread_id),
            ("model", &self.model),
            ("provider_id", &self.provider_id),
        ] {
            if !value.is_empty() {
                data.insert(key.into(), json!(value));
            }
        }
        data
    }
}

fn uses_named_provider(reference: Option<&str>, provider_name: &str) -> bool {
    let text = reference.unwrap_or("").trim();
    if text.is_empty() || provider_name.is_empty() {
        return false;
    }
    if text == provider_name {
        return true;
    }
    text.starts_with(&format!("{provider_name}/"))
}

fn is_true(value: Option<&str>) -> bool {
    let Some(raw) = value else {
        return false;
    };
    let text = raw.trim();
    if text.eq_ignore_ascii_case("true") {
        return true;
    }
    matches!(serde_json::from_str::<Value>(text), Ok(Value::Bool(true)))
}

fn config_json(raw: Option<&str>) -> Map<String, Value> {
    let raw = raw.unwrap_or("{}");
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

fn setting(db: &Database, key: &str) -> String {
    get_setting(db, key).unwrap_or_default().trim().to_string()
}

fn normalize_aux_model_ref(value: Option<&Value>) -> Option<String> {
    let Value::String(raw) = value? else {
        return None;
    };
    let reference = raw.trim();
    if reference.is_empty() || reference.eq_ignore_ascii_case("auto") {
        return None;
    }
    Some(reference.to_string())
}

fn infer_aux_model_mode(memory: &Map<String, Value>) -> &'static str {
    match memory.get("aux_model_mode").and_then(Value::as_str) {
        Some("inherit") => "inherit",
        Some("custom") => "custom",
        _ => {
            if normalize_aux_model_ref(memory.get("aux_model")).is_some() {
                "custom"
            } else {
                "inherit"
            }
        }
    }
}

fn collect_knowledge_slots(db: &Database, provider_id: &str, refs: &mut Vec<ProviderReference>) {
    let embedding_backend = {
        let raw = setting(db, "knowledge_embedding_backend");
        if raw.is_empty() { "onnx".to_string() } else { raw }
    };
    let embedding_provider = setting(db, "knowledge_embedding_provider_id");
    if is_true(Some(&setting(db, "knowledge_bases_enabled")))
        && embedding_backend == "remote"
        && embedding_provider == provider_id
    {
        let mut r = ProviderReference::new("knowledge_embedding");
        r.provider_id = provider_id.to_string();
        r.model = setting(db, "knowledge_embedding_model");
        refs.push(r);
    }
    let ocr_backend = {
        let raw = setting(db, "knowledge_ocr_backend");
        if raw.is_empty() { "onnx".to_string() } else { raw }
    };
    let ocr_provider = setting(db, "knowledge_ocr_provider_id");
    if is_true(Some(&setting(db, "knowledge_ocr_enabled")))
        && ocr_backend == "remote"
        && ocr_provider == provider_id
    {
        let mut r = ProviderReference::new("knowledge_ocr");
        r.provider_id = provider_id.to_string();
        r.model = setting(db, "knowledge_ocr_model");
        refs.push(r);
    }
    let rerank_provider = setting(db, "knowledge_rerank_provider_id");
    if is_true(Some(&setting(db, "knowledge_rerank_enabled"))) && rerank_provider == provider_id {
        let mut r = ProviderReference::new("knowledge_rerank");
        r.provider_id = provider_id.to_string();
        r.model = setting(db, "knowledge_rerank_model");
        refs.push(r);
    }
    let graph_provider = setting(db, "knowledge_graph_provider_id");
    if is_true(Some(&setting(db, "knowledge_graph_enabled"))) && graph_provider == provider_id {
        let mut r = ProviderReference::new("knowledge_graph");
        r.provider_id = provider_id.to_string();
        r.model = setting(db, "knowledge_graph_model");
        refs.push(r);
    }
}

/// Return every persisted selection that still uses this provider.
pub fn collect_provider_references(
    db: &Database,
    provider_id: i64,
    provider_name: &str,
) -> rusqlite::Result<Vec<ProviderReference>> {
    let mut refs: Vec<ProviderReference> = Vec::new();
    let pid = provider_id.to_string();
    let agents = db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT agent_id, name, default_model, config_json FROM agents \
             ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })?;
    for (agent_id, name, default_model, config_raw) in agents {
        let agent_name = name.unwrap_or_default();
        let cfg = config_json(config_raw.as_deref());
        if let Some(Value::Array(providers)) = cfg.get("providers") {
            if providers
                .iter()
                .any(|p| p.as_str() == Some(provider_name))
            {
                let mut r = ProviderReference::new("agent_providers");
                r.name = agent_name.clone();
                r.agent_id = agent_id.clone();
                refs.push(r);
            }
        }
        let dm = default_model.unwrap_or_default().trim().to_string();
        if uses_named_provider(Some(&dm), provider_name) {
            let mut r = ProviderReference::new("agent_default_model");
            r.name = agent_name.clone();
            r.agent_id = agent_id.clone();
            r.model = dm;
            refs.push(r);
        }
        if let Some(Value::Object(memory)) = cfg.get("memory") {
            if infer_aux_model_mode(memory) == "custom" {
                let aux = normalize_aux_model_ref(memory.get("aux_model"));
                if uses_named_provider(aux.as_deref(), provider_name) {
                    let mut r = ProviderReference::new("aux_model_agent");
                    r.name = agent_name.clone();
                    r.agent_id = agent_id.clone();
                    r.model = aux.unwrap_or_default();
                    refs.push(r);
                }
            }
        }
    }
    let (active_name, active_model) = get_active_model(db);
    let active_ref = if !active_name.is_empty() && !active_model.is_empty() {
        format!("{active_name}/{active_model}")
    } else {
        String::new()
    };
    if uses_named_provider(Some(&active_ref), provider_name) {
        let mut r = ProviderReference::new("active_model");
        r.model = active_ref;
        refs.push(r);
    }
    // Global memory helper model from settings["memory_global_defaults"].
    let global_aux = get_setting(db, "memory_global_defaults")
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.as_object().and_then(|m| normalize_aux_model_ref(m.get("aux_model"))));
    if uses_named_provider(global_aux.as_deref(), provider_name) {
        let mut r = ProviderReference::new("aux_model_global");
        r.model = global_aux.unwrap_or_default();
        refs.push(r);
    }
    collect_knowledge_slots(db, &pid, &mut refs);
    // Threads that pinned a model.
    let threads = db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT thread_id, title, model_ref FROM threads \
             WHERE model_ref IS NOT NULL AND TRIM(model_ref) != ''",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })?;
    let agent_names = db
        .with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT agent_id, name FROM agents")?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })?
        .into_iter()
        .map(|(id, name)| (id, name.unwrap_or_default()))
        .collect::<std::collections::HashMap<_, _>>();
    for (thread_id, title, model_ref) in threads {
        let reference = model_ref.unwrap_or_default().trim().to_string();
        if thread_id.is_empty() || reference.is_empty() {
            continue;
        }
        if uses_named_provider(Some(&reference), provider_name) {
            let mut r = ProviderReference::new("thread_model");
            let label = title.unwrap_or_default().trim().to_string();
            r.name = if label.is_empty() {
                thread_id.clone()
            } else {
                label
            };
            r.thread_id = thread_id;
            r.model = reference;
            refs.push(r);
        }
    }
    // Proactive-care pinned models.
    let care = db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT agent_id, enabled, model_ref FROM proactive_care_config \
             WHERE model_ref IS NOT NULL AND TRIM(model_ref) != ''",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })?;
    for (agent_id, enabled, model_ref) in care {
        if enabled == 0 {
            continue;
        }
        let reference = model_ref.unwrap_or_default().trim().to_string();
        if agent_id.is_empty() || reference.is_empty() {
            continue;
        }
        if uses_named_provider(Some(&reference), provider_name) {
            let mut r = ProviderReference::new("care_model");
            r.name = agent_names
                .get(&agent_id)
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| agent_id.clone());
            r.agent_id = agent_id;
            r.model = reference;
            refs.push(r);
        }
    }
    Ok(refs)
}

/// Drop user chat preferences that name this provider. Other preferences stay.
pub fn clear_preferred_models_for_provider(
    db: &Database,
    provider_name: &str,
) -> rusqlite::Result<()> {
    if provider_name.is_empty() {
        return Ok(());
    }
    let repo = UserRepo::new(db);
    let users = repo.list(true)?;
    for row in users {
        let preferred = get_preferred_model_from_json(Some(row.preferences_json.as_str()));
        if !uses_named_provider(preferred.as_deref(), provider_name) {
            continue;
        }
        let merged = merge_model_preferences_json(
            Some(row.preferences_json.as_str()),
            Some(None),
            None,
        )
        .map_err(|e| {
            rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(e.message)))
        })?;
        repo.set_preferences_json(row.id, &merged)?;
    }
    Ok(())
}

/// One sentence naming the selection and the screen that can change it.
pub fn describe_provider_reference(reference: &ProviderReference, locale: &str) -> String {
    let model = if reference.model.is_empty() {
        "—"
    } else {
        reference.model.as_str()
    };
    let name = if !reference.name.is_empty() {
        reference.name.as_str()
    } else if !reference.agent_id.is_empty() {
        reference.agent_id.as_str()
    } else if !reference.thread_id.is_empty() {
        reference.thread_id.as_str()
    } else {
        "—"
    };
    let provider_id = if reference.provider_id.is_empty() {
        "—"
    } else {
        reference.provider_id.as_str()
    };
    let key = format!("providerReference.{}", reference.kind);
    let kwargs = vec![
        ("name".to_string(), name.to_string()),
        ("model".to_string(), model.to_string()),
        ("provider_id".to_string(), provider_id.to_string()),
    ];
    i18n::tr(&key, locale, &kwargs).unwrap_or(key)
}

/// 409 carrying the same sentences the delete dialog and the CLI print.
pub fn provider_in_use_error(refs: &[ProviderReference], locale: &str) -> OctopError {
    let mut described: Vec<Value> = Vec::new();
    for reference in refs {
        let mut item = reference.as_dict();
        item.insert(
            "text".into(),
            json!(describe_provider_reference(reference, locale)),
        );
        described.push(Value::Object(item));
    }
    let summary = i18n::tr("errors.PROVIDER_REFERENCED", locale, &[])
        .unwrap_or_else(|_| "Provider is in use and cannot be removed.".to_string());
    let lines: Vec<String> = described
        .iter()
        .map(|item| {
            format!(
                "- {}",
                item.get("text").and_then(Value::as_str).unwrap_or("")
            )
        })
        .collect();
    let guide = format!("{summary}\n{}", lines.join("\n"));
    let mut details = Map::new();
    details.insert("references".into(), Value::Array(described));
    OctopError::new(PROVIDER_REFERENCED, guide).with_details(details)
}
