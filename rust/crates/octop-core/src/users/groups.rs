//! User groups and per-resource group visibility.
//!
//! Mirrors `octop.infra.users.groups` plus the `user_group`,
//! `user_group_member` and `resource_group_grant` repositories.

use crate::crypto::now_ts;
use crate::db::Database;
use crate::errors::OctopError;
use crate::errors_codes as codes;
use crate::ulid::new_short_id;
use rusqlite::{params, OptionalExtension, Row};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const RESOURCE_SKILL_PACKAGE: &str = "skill_package";
pub const RESOURCE_KNOWLEDGE_BASE: &str = "knowledge_base";
pub const RESOURCE_CONNECTOR: &str = "connector";
pub const RESOURCE_MODEL: &str = "model";
pub const RESOURCE_STORAGE_BACKEND: &str = "storage_backend";
pub const RESOURCE_PLUGIN: &str = "plugin";
pub const RESOURCE_BRIDGE: &str = "bridge";
pub const RESOURCE_EXPERT: &str = "expert";
pub const CONNECTOR_FEATURE_KEY: &str = "feature";
pub const STORAGE_FEATURE_KEY: &str = "feature";

pub const RESOURCE_TYPES: [&str; 8] = [
    RESOURCE_SKILL_PACKAGE,
    RESOURCE_KNOWLEDGE_BASE,
    RESOURCE_CONNECTOR,
    RESOURCE_MODEL,
    RESOURCE_STORAGE_BACKEND,
    RESOURCE_PLUGIN,
    RESOURCE_BRIDGE,
    RESOURCE_EXPERT,
];

pub const VISIBILITY_ALL: &str = "all";
pub const VISIBILITY_GROUPS: &str = "groups";
pub const VISIBILITY_OWNER: &str = "owner";

pub const CATALOG_KEYS: [&str; 6] = [
    "users",
    "skill_packages",
    "knowledge_bases",
    "connectors",
    "providers",
    "storage_backends",
];

fn internal(e: impl std::fmt::Display) -> OctopError {
    OctopError::new(codes::INTERNAL_ERROR, e.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserGroupRow {
    pub id: i64,
    pub user_group_id: String,
    pub name: String,
    pub description: Option<String>,
    pub enabled: bool,
    pub avatar_icon: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl UserGroupRow {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        let raw_description: Option<String> = row.get("description")?;
        let description = raw_description
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let raw_icon: Option<String> = row.get("avatar_icon")?;
        let avatar_icon = raw_icon
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let enabled: i64 = row.get("enabled")?;
        Ok(UserGroupRow {
            id: row.get("id")?,
            user_group_id: row.get("user_group_id")?,
            name: row.get("name")?,
            description,
            enabled: enabled != 0,
            avatar_icon,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
        })
    }
}

/// Write errors carrying enough information to map unique conflicts to the
/// public error codes (`USER_GROUP_ID_TAKEN` / `FORBIDDEN 409`).
#[derive(Debug)]
pub enum GroupWriteError {
    Octop(OctopError),
    Db(rusqlite::Error),
    IdTaken,
    NameTaken,
}

impl From<rusqlite::Error> for GroupWriteError {
    fn from(err: rusqlite::Error) -> Self {
        let text = err.to_string();
        let lower = text.to_lowercase();
        if lower.contains("unique") || lower.contains("constraint failed") {
            if lower.contains("user_group_id") {
                return GroupWriteError::IdTaken;
            }
            if lower.contains("name") {
                return GroupWriteError::NameTaken;
            }
        }
        if lower.contains("unique") {
            return GroupWriteError::NameTaken;
        }
        GroupWriteError::Db(err)
    }
}

impl From<GroupWriteError> for OctopError {
    fn from(err: GroupWriteError) -> Self {
        match err {
            GroupWriteError::Octop(e) => e,
            GroupWriteError::Db(e) => internal(e),
            GroupWriteError::IdTaken => {
                OctopError::new(codes::USER_GROUP_ID_TAKEN, "user group id already exists")
            }
            GroupWriteError::NameTaken => OctopError::with_status(
                codes::FORBIDDEN,
                "user group name is already in use",
                409,
            ),
        }
    }
}

/// `_clean_name` (pydantic `min_length=1, max_length=64` is enforced by the
/// route's body validation, same as the other routers).
pub fn clean_name(raw: &str) -> Result<String, OctopError> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(OctopError::with_status(
            codes::FORBIDDEN,
            "user group name is required",
            400,
        ));
    }
    Ok(name.to_string())
}

/// `_clean_description`.
pub fn clean_description(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// `_clean_user_group_id`: `None` lets the server allocate a short id.
pub fn clean_user_group_id(raw: Option<&str>) -> Result<Option<String>, OctopError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let group_id = raw.trim();
    if group_id.is_empty() {
        return Ok(None);
    }
    if !valid_user_group_id(group_id) {
        return Err(OctopError::new(
            codes::USER_GROUP_ID_INVALID,
            "group id must be 3-64 chars of letters/digits/underscore/hyphen, \
             starting and ending with a letter or digit",
        ));
    }
    Ok(Some(group_id.to_string()))
}

fn valid_user_group_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if !(3..=64).contains(&bytes.len()) {
        return false;
    }
    let alnum = |b: u8| b.is_ascii_alphanumeric();
    if !alnum(bytes[0]) || !alnum(bytes[bytes.len() - 1]) {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

pub fn list_all(db: &Database) -> rusqlite::Result<Vec<UserGroupRow>> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare("SELECT * FROM user_group ORDER BY name")?;
        let rows = stmt
            .query_map([], UserGroupRow::from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
}

pub fn get(db: &Database, user_group_id: &str) -> rusqlite::Result<Option<UserGroupRow>> {
    db.with_conn(|conn| {
        conn.query_row(
            "SELECT * FROM user_group WHERE user_group_id = ?1",
            params![user_group_id],
            UserGroupRow::from_row,
        )
        .optional()
    })
}

pub fn get_by_name(db: &Database, name: &str) -> rusqlite::Result<Option<UserGroupRow>> {
    db.with_conn(|conn| {
        conn.query_row(
            "SELECT * FROM user_group WHERE name = ?1",
            params![name],
            UserGroupRow::from_row,
        )
        .optional()
    })
}

/// `UserGroupRepo.create`.
pub fn create(
    db: &Database,
    name: &str,
    description: Option<&str>,
    enabled: bool,
    avatar_icon: Option<&str>,
    user_group_id: Option<&str>,
) -> Result<UserGroupRow, GroupWriteError> {
    let ts = now_ts();
    let group_id = match user_group_id {
        Some(id) if !id.is_empty() => id.to_string(),
        _ => {
            let mut allocated = String::new();
            for _ in 0..8 {
                let candidate = new_short_id(6);
                if get(db, &candidate).map_err(GroupWriteError::from)?.is_none() {
                    allocated = candidate;
                    break;
                }
            }
            if allocated.is_empty() {
                return Err(GroupWriteError::Octop(internal(
                    "failed to allocate unique user_group_id",
                )));
            }
            allocated
        }
    };
    db.with_tx(|tx| {
        tx.execute(
            "INSERT INTO user_group(\
             user_group_id, name, description, enabled, avatar_icon, created_at, updated_at\
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            params![group_id, name, description, enabled as i64, avatar_icon, ts],
        )?;
        Ok(())
    })
    .map_err(GroupWriteError::from)?;
    get(db, &group_id)
        .map_err(GroupWriteError::from)?
        .ok_or_else(|| GroupWriteError::Octop(internal(format!("user group insert failed: {group_id}"))))
}

/// Patch fields; `None` means "leave unchanged" for `name`/`enabled`, while
/// `Some(None)` clears a nullable text column.
#[derive(Debug, Default)]
pub struct UserGroupUpdate<'a> {
    pub name: Option<&'a str>,
    pub description: Option<Option<&'a str>>,
    pub enabled: Option<bool>,
    pub avatar_icon: Option<Option<&'a str>>,
}

/// `UserGroupRepo.update` (single UPDATE, `updated_at` bumped when anything changes).
pub fn update(
    db: &Database,
    user_group_id: &str,
    patch: &UserGroupUpdate<'_>,
) -> Result<(), GroupWriteError> {
    let has_change = patch.name.is_some()
        || patch.description.is_some()
        || patch.enabled.is_some()
        || patch.avatar_icon.is_some();
    if !has_change {
        return Ok(());
    }
    db.with_tx(|tx| {
        let existing = tx
            .query_row(
                "SELECT * FROM user_group WHERE user_group_id = ?1",
                params![user_group_id],
                UserGroupRow::from_row,
            )
            .optional()?;
        let Some(existing) = existing else {
            return Ok(());
        };
        let name = patch.name.unwrap_or(&existing.name).to_string();
        let description: Option<String> = match patch.description {
            Some(value) => value.map(|s| s.to_string()),
            None => existing.description.clone(),
        };
        let enabled = patch.enabled.unwrap_or(existing.enabled);
        let avatar_icon: Option<String> = match patch.avatar_icon {
            Some(value) => value.map(|s| s.to_string()),
            None => existing.avatar_icon.clone(),
        };
        tx.execute(
            "UPDATE user_group SET name = ?1, description = ?2, enabled = ?3, \
             avatar_icon = ?4, updated_at = ?5 WHERE user_group_id = ?6",
            params![
                name,
                description,
                enabled as i64,
                avatar_icon,
                now_ts(),
                user_group_id
            ],
        )?;
        Ok(())
    })
    .map_err(GroupWriteError::from)
}

pub fn delete(db: &Database, user_group_id: &str) -> rusqlite::Result<bool> {
    db.with_tx(|tx| {
        let count = tx.execute(
            "DELETE FROM user_group WHERE user_group_id = ?1",
            params![user_group_id],
        )?;
        Ok(count > 0)
    })
}

// ───────────────────────────── members ─────────────────────────────

pub fn user_ids_for_group(db: &Database, user_group_id: &str) -> rusqlite::Result<Vec<i64>> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT user_id FROM user_group_member WHERE user_group_id = ?1 ORDER BY user_id",
        )?;
        let rows = stmt
            .query_map(params![user_group_id], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
}

pub fn user_ids_by_group(db: &Database) -> rusqlite::Result<BTreeMap<String, Vec<i64>>> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT user_group_id, user_id FROM user_group_member ORDER BY user_id",
        )?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut grouped: BTreeMap<String, Vec<i64>> = BTreeMap::new();
        for (group_id, user_id) in rows {
            grouped.entry(group_id).or_default().push(user_id);
        }
        Ok(grouped)
    })
}

pub fn group_ids_for_user(db: &Database, user_id: i64) -> rusqlite::Result<HashSet<String>> {
    db.with_conn(|conn| {
        let mut stmt =
            conn.prepare("SELECT user_group_id FROM user_group_member WHERE user_id = ?1")?;
        let rows = stmt
            .query_map(params![user_id], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<HashSet<_>>>()?;
        Ok(rows)
    })
}

pub fn replace_members(db: &Database, user_group_id: &str, user_ids: &[i64]) -> rusqlite::Result<()> {
    let ts = now_ts();
    db.with_tx(|tx| {
        tx.execute(
            "DELETE FROM user_group_member WHERE user_group_id = ?1",
            params![user_group_id],
        )?;
        for user_id in user_ids {
            tx.execute(
                "INSERT INTO user_group_member(user_group_id, user_id, created_at) \
                 VALUES (?1, ?2, ?3)",
                params![user_group_id, user_id, ts],
            )?;
        }
        Ok(())
    })
}

// ───────────────────────────── grants ─────────────────────────────

pub fn grant_group_ids(
    db: &Database,
    resource_type: &str,
    resource_key: &str,
) -> rusqlite::Result<HashSet<String>> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT user_group_id FROM resource_group_grant \
             WHERE resource_type = ?1 AND resource_key = ?2",
        )?;
        let rows = stmt
            .query_map(params![resource_type, resource_key], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<HashSet<_>>>()?;
        Ok(rows)
    })
}

fn enabled_group_ids(db: &Database) -> rusqlite::Result<HashSet<String>> {
    db.with_conn(|conn| {
        let mut stmt =
            conn.prepare("SELECT user_group_id FROM user_group WHERE enabled = 1")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<HashSet<_>>>()?;
        Ok(rows)
    })
}

/// `GroupAccess.allows`: an un-granted resource stays visible to everyone;
/// grant rows narrow the audience to active groups the user belongs to.
pub fn allows(
    db: &Database,
    user_id: i64,
    is_admin: bool,
    resource_type: &str,
    resource_key: &str,
    is_owner: bool,
) -> rusqlite::Result<bool> {
    if is_admin || is_owner {
        return Ok(true);
    }
    let granted = grant_group_ids(db, resource_type, resource_key)?;
    if granted.is_empty() {
        return Ok(true);
    }
    let active = enabled_group_ids(db)?;
    let active_granted: HashSet<&String> = granted.intersection(&active).collect();
    if active_granted.is_empty() {
        return Ok(false);
    }
    let member_groups = group_ids_for_user(db, user_id)?;
    Ok(active_granted
        .iter()
        .any(|group_id| member_groups.contains(*group_id)))
}

/// `model_ref_allowed`: blank refs, `auto`, and refs without a provider prefix
/// are never group-restricted.
pub fn model_ref_allowed(
    db: &Database,
    user_id: i64,
    is_admin: bool,
    model_ref: Option<&str>,
) -> rusqlite::Result<bool> {
    let raw = model_ref.unwrap_or("");
    let reference = raw.trim();
    if reference.is_empty()
        || reference.eq_ignore_ascii_case("auto")
        || !reference.contains('/')
    {
        return Ok(true);
    }
    allows(
        db,
        user_id,
        is_admin,
        RESOURCE_MODEL,
        reference,
        false,
    )
}

/// `GroupAccess.validate_visibility`.
pub fn validate_visibility(
    db: &Database,
    visibility: &str,
    group_ids: Option<&[String]>,
) -> Result<Vec<String>, OctopError> {
    if visibility == VISIBILITY_ALL || visibility == VISIBILITY_OWNER {
        return Ok(Vec::new());
    }
    if visibility != VISIBILITY_GROUPS {
        return Err(OctopError::with_status(
            codes::FORBIDDEN,
            "unknown visibility",
            400,
        ));
    }
    let mut cleaned = Vec::new();
    let mut seen = HashSet::new();
    for raw in group_ids.unwrap_or(&[]) {
        let group_id = raw.trim();
        if group_id.is_empty() || !seen.insert(group_id.to_string()) {
            continue;
        }
        cleaned.push(group_id.to_string());
    }
    if cleaned.is_empty() {
        return Err(OctopError::with_status(
            codes::FORBIDDEN,
            "choose at least one user group",
            400,
        ));
    }
    for group_id in &cleaned {
        if get(db, group_id).map_err(internal)?.is_none() {
            return Err(OctopError::new(codes::NOT_FOUND, "user group not found"));
        }
    }
    Ok(cleaned)
}

/// `GroupAccess.set_visibility`.
pub fn set_visibility(
    db: &Database,
    resource_type: &str,
    resource_key: &str,
    visibility: &str,
    group_ids: Option<&[String]>,
) -> Result<(), OctopError> {
    if !RESOURCE_TYPES.contains(&resource_type) {
        return Err(OctopError::with_status(
            codes::FORBIDDEN,
            "unknown resource type",
            400,
        ));
    }
    let cleaned = validate_visibility(db, visibility, group_ids)?;
    db.with_tx(|tx| {
        tx.execute(
            "DELETE FROM resource_group_grant WHERE resource_type = ?1 AND resource_key = ?2",
            params![resource_type, resource_key],
        )?;
        if visibility == VISIBILITY_GROUPS {
            for group_id in &cleaned {
                tx.execute(
                    "INSERT INTO resource_group_grant(resource_type, resource_key, user_group_id) \
                     VALUES (?1, ?2, ?3)",
                    params![resource_type, resource_key, group_id],
                )?;
            }
        }
        Ok(())
    })
    .map_err(internal)
}

/// `GroupAccess.visibility(..., shared=None)`: `all` when no grant rows exist,
/// otherwise `groups` with the sorted granted group ids.
pub fn visibility_for(
    db: &Database,
    resource_type: &str,
    resource_key: &str,
) -> rusqlite::Result<Value> {
    let mut group_ids: Vec<String> = grant_group_ids(db, resource_type, resource_key)?
        .into_iter()
        .collect();
    group_ids.sort();
    if group_ids.is_empty() {
        return Ok(json!({"visibility": VISIBILITY_ALL, "group_ids": []}));
    }
    Ok(json!({"visibility": VISIBILITY_GROUPS, "group_ids": group_ids}))
}

/// `GroupAccess.clear`: drop every grant row for one resource.
pub fn clear_grants(db: &Database, resource_type: &str, resource_key: &str) -> rusqlite::Result<()> {
    db.with_tx(|tx| {
        tx.execute(
            "DELETE FROM resource_group_grant WHERE resource_type = ?1 AND resource_key = ?2",
            params![resource_type, resource_key],
        )?;
        Ok(())
    })
}

/// `resource_group_grant_repo.delete_prefix`: drop grants matching `prefix`
/// exactly or `prefix/...`.
pub fn delete_grants_prefix(
    db: &Database,
    resource_type: &str,
    prefix: &str,
) -> rusqlite::Result<()> {
    let needle = format!("{prefix}/%");
    db.with_tx(|tx| {
        tx.execute(
            "DELETE FROM resource_group_grant WHERE resource_type = ?1 \
             AND (resource_key = ?2 OR resource_key LIKE ?3)",
            params![resource_type, prefix, needle],
        )?;
        Ok(())
    })
}

// ───────────────────────────── access summary ─────────────────────────────

pub fn empty_group_access() -> Value {
    json!({
        "connectors": [],
        "storage": [],
        "models": [],
        "plugins": [],
        "skill_packages": [],
        "knowledge_bases": [],
        "bridges": [],
        "experts": [],
    })
}

fn audience_rank(audience: &str) -> u8 {
    match audience {
        "groups" => 0,
        "all" => 1,
        "creator" => 2,
        "owner" => 3,
        _ => 9,
    }
}

fn access_item(key: &str, label: &str, audience: &str, missing: bool) -> Value {
    json!({
        "key": key,
        "label": label,
        "missing": missing,
        "audience": audience,
    })
}

#[allow(clippy::too_many_arguments)]
fn resource_items(
    catalog: &[(String, String)],
    private: &[(String, String)],
    private_audience: &str,
    known: &HashSet<String>,
    grants: &HashMap<String, HashSet<String>>,
    group_id: &str,
) -> Vec<Value> {
    let mut items: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (key, label) in catalog {
        let granted = grants.get(key);
        let audience = match granted {
            None => "all",
            Some(groups) if groups.contains(group_id) => "groups",
            Some(_) => continue,
        };
        seen.insert(key.clone());
        items.push(access_item(key, label, audience, false));
    }
    for (key, label) in private {
        if seen.contains(key) {
            continue;
        }
        seen.insert(key.clone());
        items.push(access_item(key, label, private_audience, false));
    }
    for (key, groups) in grants {
        if seen.contains(key) || known.contains(key) || !groups.contains(group_id) {
            continue;
        }
        seen.insert(key.clone());
        items.push(access_item(key, key, "groups", true));
    }
    items.sort_by(|a, b| {
        let a_aud = a["audience"].as_str().unwrap_or("");
        let b_aud = b["audience"].as_str().unwrap_or("");
        let a_label = a["label"].as_str().unwrap_or("").to_lowercase();
        let b_label = b["label"].as_str().unwrap_or("").to_lowercase();
        (audience_rank(a_aud), a_label).cmp(&(audience_rank(b_aud), b_label))
    });
    items
}

fn provider_label(name: &str, extra_json: Option<&str>) -> String {
    if let Some(extra) = extra_json {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(extra) {
            if let Some(Value::String(display)) = map.get("display_name") {
                let trimmed = display.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            }
        }
    }
    name.to_string()
}

type ModelCatalog = (Vec<(String, String)>, HashSet<String>);
type NamedSplit = (Vec<(String, String)>, Vec<(String, String)>, HashSet<String>);
type GrantMap = HashMap<String, HashMap<String, HashSet<String>>>;

fn model_catalog(db: &Database) -> rusqlite::Result<ModelCatalog> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT name, enabled, extra_json, models_json FROM providers ORDER BY id",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut labels: Vec<(String, String)> = Vec::new();
        let mut usable: HashSet<String> = HashSet::new();
        for (provider_name, enabled, extra_json, models_json) in rows {
            let provider_on = enabled != 0;
            let provider_display = provider_label(&provider_name, extra_json.as_deref());
            let models = models_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .unwrap_or(Value::Null);
            let Value::Array(items) = models else {
                continue;
            };
            for model in items {
                let Value::Object(model) = model else {
                    continue;
                };
                let model_id = model
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if model_id.is_empty() {
                    continue;
                }
                let name = model
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let name = if name.is_empty() {
                    model_id.clone()
                } else {
                    name
                };
                let key = format!("{provider_name}/{model_id}");
                labels.push((key.clone(), format!("{name} · {provider_display}")));
                if provider_on && model.get("enabled") != Some(&Value::Bool(false)) {
                    usable.insert(key);
                }
            }
        }
        Ok((labels, usable))
    })
}

struct NamedRow {
    key: String,
    name: String,
    shared: bool,
}

fn named_rows(db: &Database, sql: &str) -> rusqlite::Result<Vec<NamedRow>> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(NamedRow {
                    key: r.get::<_, String>(0)?,
                    name: r.get::<_, String>(1)?,
                    shared: r.get::<_, i64>(2)? != 0,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
}

/// `group_access_by_group`: what each group can use, per resource category.
pub fn group_access_by_group(db: &Database) -> rusqlite::Result<Map<String, Value>> {
    let (model_labels, usable_models) = model_catalog(db)?;
    let package_rows = named_rows(db, "SELECT id, name, shared FROM skill_packages")?;
    let base_rows = named_rows(db, "SELECT id, name, shared FROM knowledge_bases")?;
    let connector_rows = named_rows(
        db,
        "SELECT instance_id, display_name, shared FROM connectors WHERE kind != 'custom-mcp'",
    )?;
    let bridge_rows =
        named_rows(db, "SELECT connection_id, display_name, shared FROM bridge_connections")?;
    let agent_rows = named_rows(db, "SELECT agent_id, name, is_shared FROM agents")?;
    let storage_rows: Vec<(String, String)> = db.with_conn(|conn| {
        let mut stmt = conn.prepare("SELECT name FROM storage_backends")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows.into_iter().map(|name| (name.clone(), name)).collect())
    })?;

    let mut grants: GrantMap = HashMap::new();
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT user_group_id, resource_type, resource_key FROM resource_group_grant \
             ORDER BY resource_type, resource_key",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (group_id, resource_type, resource_key) in rows {
            if (resource_type == RESOURCE_CONNECTOR && resource_key == CONNECTOR_FEATURE_KEY)
                || (resource_type == RESOURCE_STORAGE_BACKEND
                    && resource_key == STORAGE_FEATURE_KEY)
            {
                continue;
            }
            grants
                .entry(resource_type)
                .or_default()
                .entry(resource_key)
                .or_default()
                .insert(group_id);
        }
        Ok(())
    })?;
    let empty: HashMap<String, HashSet<String>> = HashMap::new();
    let grant_map = |resource_type: &str| -> &HashMap<String, HashSet<String>> {
        grants.get(resource_type).unwrap_or(&empty)
    };

    let split = |rows: &[NamedRow]| -> NamedSplit {
        let mut shared = Vec::new();
        let mut private = Vec::new();
        let mut known = HashSet::new();
        for row in rows {
            known.insert(row.key.clone());
            if row.shared {
                shared.push((row.key.clone(), row.name.clone()));
            } else {
                private.push((row.key.clone(), row.name.clone()));
            }
        }
        (shared, private, known)
    };

    let (shared_packages, private_packages, known_packages) = split(&package_rows);
    let (shared_bases, private_bases, known_bases) = split(&base_rows);
    let (shared_connectors, private_connectors, known_connectors) = split(&connector_rows);
    let (shared_bridges, private_bridges, known_bridges) = split(&bridge_rows);
    let (shared_experts, private_experts, known_experts) = split(&agent_rows);

    let storage_catalog = storage_rows;
    let known_storage: HashSet<String> = storage_catalog.iter().map(|(k, _)| k.clone()).collect();
    let plugin_grants = grant_map(RESOURCE_PLUGIN);
    let plugin_catalog: Vec<(String, String)> = plugin_grants
        .keys()
        .map(|key| (key.clone(), key.clone()))
        .collect();
    let known_plugins: HashSet<String> = plugin_catalog.iter().map(|(k, _)| k.clone()).collect();
    let model_catalog_usable: Vec<(String, String)> = model_labels
        .iter()
        .filter(|(key, _)| usable_models.contains(key))
        .cloned()
        .collect();
    let known_models: HashSet<String> = model_labels.iter().map(|(k, _)| k.clone()).collect();

    let mut out = Map::new();
    for group in list_all(db)? {
        let group_id = group.user_group_id.as_str();
        let mut summary = Map::new();
        summary.insert(
            "connectors".into(),
            Value::Array(resource_items(
                &shared_connectors,
                &private_connectors,
                "owner",
                &known_connectors,
                grant_map(RESOURCE_CONNECTOR),
                group_id,
            )),
        );
        summary.insert(
            "storage".into(),
            Value::Array(resource_items(
                &storage_catalog,
                &[],
                "owner",
                &known_storage,
                grant_map(RESOURCE_STORAGE_BACKEND),
                group_id,
            )),
        );
        summary.insert(
            "models".into(),
            Value::Array(resource_items(
                &model_catalog_usable,
                &[],
                "owner",
                &known_models,
                grant_map(RESOURCE_MODEL),
                group_id,
            )),
        );
        summary.insert(
            "plugins".into(),
            Value::Array(resource_items(
                &plugin_catalog,
                &[],
                "owner",
                &known_plugins,
                grant_map(RESOURCE_PLUGIN),
                group_id,
            )),
        );
        summary.insert(
            "skill_packages".into(),
            Value::Array(resource_items(
                &shared_packages,
                &private_packages,
                "creator",
                &known_packages,
                grant_map(RESOURCE_SKILL_PACKAGE),
                group_id,
            )),
        );
        summary.insert(
            "knowledge_bases".into(),
            Value::Array(resource_items(
                &shared_bases,
                &private_bases,
                "owner",
                &known_bases,
                grant_map(RESOURCE_KNOWLEDGE_BASE),
                group_id,
            )),
        );
        summary.insert(
            "bridges".into(),
            Value::Array(resource_items(
                &shared_bridges,
                &private_bridges,
                "owner",
                &known_bridges,
                grant_map(RESOURCE_BRIDGE),
                group_id,
            )),
        );
        summary.insert(
            "experts".into(),
            Value::Array(resource_items(
                &shared_experts,
                &private_experts,
                "owner",
                &known_experts,
                grant_map(RESOURCE_EXPERT),
                group_id,
            )),
        );
        out.insert(group_id.to_string(), Value::Object(summary));
    }
    Ok(out)
}
