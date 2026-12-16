//! Role templates (`user_role` table) and role-template synchronization.
//!
//! Mirrors `octop.infra.db.repos.user_roles` and the role-template half of
//! `octop.infra.users.manager` (`update_role_template_and_sync`).

use crate::crypto::now_ts;
use crate::db::Database;
use crate::errors::OctopError;
use crate::errors_codes as codes;
use crate::pyjson;
use crate::ulid;
use crate::users::permissions;
use crate::users::policies::{
    self, PolicyAudits, PolicyUpdates, POLICY_ALLOWED_BACKEND_TYPES,
    POLICY_DEFAULT_BACKEND_TYPE, POLICY_MAX_AGENTS, POLICY_TOKEN_QUOTA,
    POLICY_WORKSPACE_ROOT_DIR,
};
use crate::users::repo;
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};

pub const ADMIN_USER_ROLE_ID: &str = "admin";
pub const SEEDED_USER_ROLE_ID: &str = "user";
pub const BUILTIN_USER_ROLE_IDS: &[&str] = &[ADMIN_USER_ROLE_ID, SEEDED_USER_ROLE_ID];

const KNOWN_POLICIES: &[&str] = &[
    POLICY_WORKSPACE_ROOT_DIR,
    POLICY_TOKEN_QUOTA,
    POLICY_MAX_AGENTS,
    POLICY_ALLOWED_BACKEND_TYPES,
    POLICY_DEFAULT_BACKEND_TYPE,
];

fn internal(e: impl std::fmt::Display) -> OctopError {
    OctopError::new(codes::INTERNAL_ERROR, e.to_string())
}

fn forbidden_400(message: impl Into<String>) -> OctopError {
    OctopError::with_status(codes::FORBIDDEN, message, 400)
}

fn id_taken() -> OctopError {
    OctopError::with_status(codes::USER_ROLE_ID_TAKEN, "role id already exists", 409)
}

fn name_taken() -> OctopError {
    OctopError::with_status(codes::FORBIDDEN, "role name already exists", 409)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRoleRow {
    pub id: i64,
    pub user_role_id: String,
    pub user_role_name: String,
    pub description: Option<String>,
    pub permissions: Vec<String>,
    pub policies: Vec<(String, String)>,
    pub created_at: i64,
    pub updated_at: i64,
    pub avatar_icon: Option<String>,
}

impl UserRoleRow {
    pub fn is_admin(&self) -> bool {
        self.user_role_id == ADMIN_USER_ROLE_ID
    }

    pub fn policy_value(&self, name: &str) -> Option<&str> {
        self.policies
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

fn parse_string_list(raw: Option<&str>) -> Vec<String> {
    let Some(text) = raw else {
        return Vec::new();
    };
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Array(items)) => items
            .into_iter()
            .map(|v| match v {
                Value::String(s) => s,
                other => other.to_string(),
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// `parse_policies`: enabled policy pairs from the stored JSON array.
/// Missing/blank names or values are skipped; the first occurrence wins.
pub fn parse_policies(raw: Option<&str>) -> Vec<(String, String)> {
    let Some(text) = raw else {
        return Vec::new();
    };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let mut out: Vec<(String, String)> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for item in items {
        let Value::Object(map) = item else {
            continue;
        };
        let name = match map.get("name") {
            Some(Value::String(s)) => s.trim().to_string(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string().trim().to_string(),
        };
        if name.is_empty() || name == "null" {
            continue;
        }
        let value = match map.get("value") {
            Some(Value::Null) | None => String::new(),
            Some(Value::String(s)) => s.trim().to_string(),
            Some(other) => other.to_string().trim().to_string(),
        };
        if value.is_empty() || seen.contains(&name) {
            continue;
        }
        seen.insert(name.clone());
        out.push((name, value));
    }
    out
}

/// `dump_policies`: `json.dumps([{"name": ..., "value": ...}], ensure_ascii=False)`.
pub fn dump_policies(policies: &[(String, String)]) -> String {
    let payload: Vec<Value> = policies
        .iter()
        .filter(|(name, value)| !name.is_empty() && !value.is_empty())
        .map(|(name, value)| json!({"name": name, "value": value}))
        .collect();
    pyjson::dumps(&Value::Array(payload))
}

fn dump_permissions(permissions: &[String]) -> String {
    pyjson::dumps(&json!(permissions))
}

fn row_from(r: &Row<'_>) -> rusqlite::Result<UserRoleRow> {
    let description: Option<String> = r.get("description")?;
    let permissions: Option<String> = r.get("permissions")?;
    let policies: Option<String> = r.get("policies")?;
    let avatar_icon: Option<String> = r.get("avatar_icon")?;
    Ok(UserRoleRow {
        id: r.get("id")?,
        user_role_id: r.get("user_role_id")?,
        user_role_name: r.get("user_role_name")?,
        description: description
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        permissions: parse_string_list(permissions.as_deref()),
        policies: parse_policies(policies.as_deref()),
        created_at: r.get("created_at")?,
        updated_at: r.get("updated_at")?,
        avatar_icon: avatar_icon
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
    })
}

fn get_on(conn: &Connection, role_id: &str) -> rusqlite::Result<Option<UserRoleRow>> {
    conn.query_row(
        "SELECT * FROM user_role WHERE user_role_id = ?1",
        params![role_id],
        row_from,
    )
    .optional()
}

/// `UserRoleRepo.get`.
pub fn get(db: &Database, role_id: &str) -> rusqlite::Result<Option<UserRoleRow>> {
    db.with_conn(|conn| get_on(conn, role_id))
}

/// `UserRoleRepo.get_by_name`.
pub fn get_by_name(db: &Database, name: &str) -> rusqlite::Result<Option<UserRoleRow>> {
    db.with_conn(|conn| {
        conn.query_row(
            "SELECT * FROM user_role WHERE user_role_name = ?1",
            params![name],
            row_from,
        )
        .optional()
    })
}

/// `UserRoleRepo.list_all`: built-ins first, then by name and id.
pub fn list_all(db: &Database) -> rusqlite::Result<Vec<UserRoleRow>> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT * FROM user_role ORDER BY \
             CASE user_role_id WHEN 'admin' THEN 0 WHEN 'user' THEN 1 ELSE 2 END, \
             user_role_name, id",
        )?;
        let rows = stmt.query_map([], row_from)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
}

#[derive(Debug)]
enum RoleWriteError {
    Octop(OctopError),
    Db(rusqlite::Error),
    IdTaken,
    NameTaken,
}

impl From<rusqlite::Error> for RoleWriteError {
    fn from(err: rusqlite::Error) -> Self {
        if is_unique_violation(&err) {
            let text = err.to_string().to_lowercase();
            if text.contains("user_role_id") {
                return RoleWriteError::IdTaken;
            }
            return RoleWriteError::NameTaken;
        }
        RoleWriteError::Db(err)
    }
}

impl From<OctopError> for RoleWriteError {
    fn from(err: OctopError) -> Self {
        RoleWriteError::Octop(err)
    }
}

impl From<RoleWriteError> for OctopError {
    fn from(err: RoleWriteError) -> Self {
        match err {
            RoleWriteError::Octop(e) => e,
            RoleWriteError::Db(e) => internal(e),
            RoleWriteError::IdTaken => id_taken(),
            RoleWriteError::NameTaken => name_taken(),
        }
    }
}

fn is_unique_violation(err: &rusqlite::Error) -> bool {
    match err {
        rusqlite::Error::SqliteFailure(e, msg) => {
            e.code == rusqlite::ErrorCode::ConstraintViolation
                && msg
                    .as_deref()
                    .map(|m| m.to_lowercase().contains("unique"))
                    .unwrap_or(false)
        }
        _ => false,
    }
}

pub struct NewRole<'a> {
    pub user_role_id: Option<&'a str>,
    pub user_role_name: &'a str,
    pub description: Option<&'a str>,
    pub permissions: &'a [String],
    pub policies: &'a [(String, String)],
}

/// `UserRoleRepo.create`: `user_role_id` is caller-supplied or a fresh ULID.
pub fn create_role(db: &Database, new: NewRole<'_>) -> Result<UserRoleRow, OctopError> {
    let public_id = match new.user_role_id {
        Some(id) => {
            if get(db, id).map_err(internal)?.is_some() {
                return Err(id_taken());
            }
            id.to_string()
        }
        None => ulid::new_ulid(),
    };
    let ts = now_ts();
    let permissions_json = dump_permissions(new.permissions);
    let policies_json = dump_policies(new.policies);
    let insert = || -> Result<(), RoleWriteError> {
        db.with_tx_result(|tx| {
            tx.execute(
                "INSERT INTO user_role(user_role_id, user_role_name, description, permissions, \
                 policies, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                params![
                    public_id,
                    new.user_role_name,
                    new.description,
                    permissions_json,
                    policies_json,
                    ts
                ],
            )?;
            Ok(())
        })
    };
    insert().map_err(OctopError::from)?;
    get(db, &public_id)
        .map_err(internal)?
        .ok_or_else(|| internal("role row missing after insert"))
}

struct RoleUpdateFields<'a> {
    description: Option<Option<&'a str>>,
    permissions: Option<&'a [String]>,
    policies: Option<&'a [(String, String)]>,
    avatar_icon: Option<Option<&'a str>>,
}

fn update_on(
    conn: &Connection,
    role_id: &str,
    user_role_name: Option<&str>,
    fields: &RoleUpdateFields<'_>,
) -> Result<Option<UserRoleRow>, RoleWriteError> {
    let Some(current) = get_on(conn, role_id)? else {
        return Ok(None);
    };
    let mut sets: Vec<&str> = Vec::new();
    let mut owned_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    if let Some(name) = user_role_name {
        sets.push("user_role_name = ?");
        owned_params.push(Box::new(name.to_string()));
    }
    if let Some(desc) = fields.description {
        sets.push("description = ?");
        owned_params.push(Box::new(desc.map(|s| s.to_string())));
    }
    if let Some(perms) = fields.permissions {
        sets.push("permissions = ?");
        owned_params.push(Box::new(dump_permissions(perms)));
    }
    if let Some(policies) = fields.policies {
        sets.push("policies = ?");
        owned_params.push(Box::new(dump_policies(policies)));
    }
    if let Some(icon) = fields.avatar_icon {
        sets.push("avatar_icon = ?");
        owned_params.push(Box::new(icon.map(|s| s.to_string())));
    }
    if sets.is_empty() {
        return Ok(Some(current));
    }
    sets.push("updated_at = ?");
    let ts = now_ts();
    owned_params.push(Box::new(ts));
    owned_params.push(Box::new(role_id.to_string()));
    let sql = format!("UPDATE user_role SET {} WHERE user_role_id = ?", sets.join(", "));
    let refs: Vec<&dyn rusqlite::ToSql> = owned_params.iter().map(|p| p.as_ref()).collect();
    conn.execute(&sql, refs.as_slice())?;
    Ok(get_on(conn, role_id)?)
}

/// `UserRoleRepo.update`.
pub fn update_role(
    db: &Database,
    role_id: &str,
    user_role_name: Option<&str>,
    description: Option<Option<&str>>,
    permissions: Option<&[String]>,
    policies: Option<&[(String, String)]>,
    avatar_icon: Option<Option<&str>>,
) -> Result<Option<UserRoleRow>, OctopError> {
    let fields = RoleUpdateFields {
        description,
        permissions,
        policies,
        avatar_icon,
    };
    let out: Result<Option<UserRoleRow>, RoleWriteError> =
        db.with_tx_result(|tx| update_on(tx, role_id, user_role_name, &fields));
    out.map_err(OctopError::from)
}

/// `UserRoleRepo.delete`: true when a row was removed.
pub fn delete_role(db: &Database, role_id: &str) -> Result<bool, OctopError> {
    db.with_tx(|tx| {
        let changed = tx.execute(
            "DELETE FROM user_role WHERE user_role_id = ?1",
            params![role_id],
        )?;
        Ok(changed > 0)
    })
    .map_err(internal)
}

// ── validation helpers used by the HTTP router ───────────────────────────

/// `user_roles._clean_user_role_id`: `[A-Za-z_]{1,64}`, no edge underscores.
pub fn clean_user_role_id(raw: Option<&str>) -> Result<Option<String>, OctopError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let role_id = raw.trim();
    if role_id.is_empty() {
        return Ok(None);
    }
    let valid = role_id.len() <= 64
        && role_id
            .chars()
            .all(|c| c.is_ascii_alphabetic() || c == '_')
        && !role_id.starts_with('_')
        && !role_id.ends_with('_');
    if !valid {
        return Err(OctopError::with_status(
            codes::USER_ROLE_ID_INVALID,
            "role id must be 1-64 letters or underscores, and cannot start or end with an underscore",
            400,
        ));
    }
    Ok(Some(role_id.to_string()))
}

/// `user_roles._clean_name`.
pub fn clean_role_name(raw: &str) -> Result<String, OctopError> {
    let name = raw.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(OctopError::with_status(
            codes::FORBIDDEN,
            "role name must be 1-64 characters",
            400,
        ));
    }
    Ok(name.to_string())
}

/// `user_roles._clean_description`.
pub fn clean_description(raw: Option<&str>) -> Option<String> {
    raw.map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// `validate_permission_keys` with the router's `FORBIDDEN` (400) mapping.
pub fn validate_role_permissions(keys: &[String]) -> Result<Vec<String>, OctopError> {
    permissions::validate_permission_keys(keys).map_err(forbidden_400)
}

fn token_quota_of_str(raw: Option<&String>) -> Option<i64> {
    raw.and_then(|s| s.trim().parse::<i64>().ok())
}

fn normalize_allowed_backend_types_value(
    raw: Option<&String>,
) -> Result<Option<String>, OctopError> {
    let Some(text) = raw else {
        return Ok(None);
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let items: Vec<String> = if let Some(rest) = trimmed.strip_prefix('[') {
        let parsed: Value = serde_json::from_str(trimmed).map_err(|_| {
            forbidden_400("invalid backend type list")
        })?;
        let _ = rest;
        match parsed {
            Value::Array(values) => values
                .into_iter()
                .map(|v| match v {
                    Value::String(s) => s,
                    other => other.to_string(),
                })
                .collect(),
            _ => return Err(forbidden_400("invalid backend type list")),
        }
    } else {
        trimmed
            .split(',')
            .map(|p| p.trim().to_string())
            .collect()
    };
    policies::normalize_allowed_backend_types(Some(&items))
}

fn policies_from_items(items: &[(String, String)]) -> Result<Vec<(String, String)>, OctopError> {
    let unknown: BTreeSet<&str> = items
        .iter()
        .map(|(name, _)| name.as_str())
        .filter(|name| !KNOWN_POLICIES.contains(name))
        .collect();
    if !unknown.is_empty() {
        let rendered: Vec<String> = unknown
            .iter()
            .map(|s| permissions::py_repr_str(s))
            .collect();
        return Err(forbidden_400(format!(
            "unknown policy names: [{}]",
            rendered.join(", ")
        )));
    }
    let mut by_name: HashMap<&str, &str> = HashMap::new();
    for (name, value) in items {
        by_name.insert(name.as_str(), value.as_str());
    }
    let mut out: Vec<(String, String)> = Vec::new();
    let root = policies::normalize_workspace_root_dir(
        by_name.get(POLICY_WORKSPACE_ROOT_DIR).copied(),
    )?;
    if let Some(value) = root.filter(|v| !v.is_empty()) {
        out.push((POLICY_WORKSPACE_ROOT_DIR.to_string(), value));
    }
    let quota = policies::normalize_token_quota(token_quota_of_str(
        by_name
            .get(POLICY_TOKEN_QUOTA)
            .map(|s| s.to_string())
            .as_ref(),
    ))?;
    if let Some(value) = quota {
        out.push((POLICY_TOKEN_QUOTA.to_string(), value.to_string()));
    }
    let agents = policies::normalize_max_agents(token_quota_of_str(
        by_name
            .get(POLICY_MAX_AGENTS)
            .map(|s| s.to_string())
            .as_ref(),
    ))?;
    if let Some(value) = agents {
        out.push((POLICY_MAX_AGENTS.to_string(), value.to_string()));
    }
    let allowed_raw = by_name.get(POLICY_ALLOWED_BACKEND_TYPES).map(|s| s.to_string());
    let allowed = normalize_allowed_backend_types_value(allowed_raw.as_ref())?;
    if let Some(value) = allowed.clone() {
        out.push((POLICY_ALLOWED_BACKEND_TYPES.to_string(), value));
    }
    let default_backend = policies::normalize_default_backend_type(
        by_name.get(POLICY_DEFAULT_BACKEND_TYPE).copied(),
    )?;
    policies::assert_default_backend_allowed(default_backend.as_deref(), allowed.as_deref())?;
    if let Some(value) = default_backend {
        out.push((POLICY_DEFAULT_BACKEND_TYPE.to_string(), value));
    }
    Ok(out)
}

/// `user_roles._policies_from_items`: validate/normalize the request's
/// `policies` array into enabled `(name, value)` pairs.
pub fn policies_from_pairs(
    items: &[(String, String)],
) -> Result<Vec<(String, String)>, OctopError> {
    policies_from_items(items)
}

/// `UserManager._prepare_role_policy_updates`: full-replace policy updates for
/// all users holding the role (missing names clear the stored policy).
fn prepare_role_policy_updates(
    pairs: &[(String, String)],
) -> Result<(PolicyUpdates, PolicyAudits), OctopError> {
    let mut by_name: HashMap<&str, &str> = HashMap::new();
    for (name, value) in pairs {
        by_name.insert(name.as_str(), value.as_str());
    }
    let mut updates = PolicyUpdates::default();
    let mut audits: PolicyAudits = Vec::new();

    let root = policies::normalize_workspace_root_dir(
        by_name.get(POLICY_WORKSPACE_ROOT_DIR).copied(),
    )?;
    audits.push((
        "user.set_workspace_root_dir",
        root.clone().unwrap_or_default(),
    ));
    updates.entries.push((POLICY_WORKSPACE_ROOT_DIR, root));

    let quota = policies::normalize_token_quota(token_quota_of_str(
        by_name.get(POLICY_TOKEN_QUOTA).map(|s| s.to_string()).as_ref(),
    ))?;
    audits.push((
        "user.set_token_quota",
        quota.map(|v| v.to_string()).unwrap_or_default(),
    ));
    updates
        .entries
        .push((POLICY_TOKEN_QUOTA, quota.map(|v| v.to_string())));

    let agents = policies::normalize_max_agents(token_quota_of_str(
        by_name.get(POLICY_MAX_AGENTS).map(|s| s.to_string()).as_ref(),
    ))?;
    audits.push((
        "user.set_max_agents",
        agents.map(|v| v.to_string()).unwrap_or_default(),
    ));
    updates
        .entries
        .push((POLICY_MAX_AGENTS, agents.map(|v| v.to_string())));

    let allowed_raw = by_name.get(POLICY_ALLOWED_BACKEND_TYPES).map(|s| s.to_string());
    let allowed = normalize_allowed_backend_types_value(allowed_raw.as_ref())?;
    audits.push((
        "user.set_allowed_backend_types",
        allowed.clone().unwrap_or_default(),
    ));
    updates
        .entries
        .push((POLICY_ALLOWED_BACKEND_TYPES, allowed.clone()));

    let default_backend = policies::normalize_default_backend_type(
        by_name.get(POLICY_DEFAULT_BACKEND_TYPE).copied(),
    )?;
    policies::assert_default_backend_allowed(default_backend.as_deref(), allowed.as_deref())?;
    audits.push((
        "user.set_default_backend_type",
        default_backend.clone().unwrap_or_default(),
    ));
    updates
        .entries
        .push((POLICY_DEFAULT_BACKEND_TYPE, default_backend));

    Ok((updates, audits))
}

// ── role-template sync ───────────────────────────────────────────────────

struct SyncUser {
    id: i64,
    username: String,
    role: String,
    disabled: i64,
    permissions: Vec<String>,
}

fn load_users(conn: &Connection) -> rusqlite::Result<Vec<SyncUser>> {
    let mut stmt =
        conn.prepare("SELECT id, username, role, disabled, permissions FROM users ORDER BY username")?;
    let rows = stmt
        .query_map([], |r| {
            let raw: Option<String> = r.get(4)?;
            Ok(SyncUser {
                id: r.get(0)?,
                username: r.get(1)?,
                role: r.get(2)?,
                disabled: r.get(3)?,
                permissions: parse_string_list(raw.as_deref()),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn assert_role_permission_sync_safe(
    role_id: &str,
    new_permissions: &[String],
    active_users: &[&SyncUser],
) -> Result<(), OctopError> {
    if role_id == ADMIN_USER_ROLE_ID || new_permissions.iter().any(|p| p == "users") {
        return Ok(());
    }
    let role_had_manager = active_users
        .iter()
        .any(|u| u.role == role_id && u.permissions.iter().any(|p| p == "users"));
    if !role_had_manager {
        return Ok(());
    }
    let remaining = active_users.iter().any(|u| {
        u.role != role_id
            && (u.role == ADMIN_USER_ROLE_ID || u.permissions.iter().any(|p| p == "users"))
    });
    if !remaining {
        return Err(OctopError::new(
            codes::FORBIDDEN,
            "cannot remove last user management permission",
        ));
    }
    Ok(())
}

fn merge_policies_on(
    conn: &Connection,
    user_id: i64,
    updates: &PolicyUpdates,
    ts: i64,
) -> rusqlite::Result<()> {
    for (name, value) in &updates.entries {
        match value {
            None => {
                conn.execute(
                    "UPDATE user_policies SET enabled = 0, updated_at = ?1 \
                     WHERE user_id = ?2 AND name = ?3",
                    params![ts, user_id, name],
                )?;
            }
            Some(value) => {
                conn.execute(
                    "INSERT INTO user_policies(policy_id, user_id, name, enabled, value, \
                     created_at, updated_at) VALUES (?1, ?2, ?3, 1, ?4, ?5, ?5) \
                     ON CONFLICT(user_id, name) DO UPDATE SET enabled = 1, \
                     value = excluded.value, updated_at = excluded.updated_at",
                    params![ulid::new_ulid(), user_id, name, value, ts],
                )?;
            }
        }
    }
    Ok(())
}

pub struct RoleUpdate<'a> {
    pub actor: &'a str,
    pub user_role_name: Option<&'a str>,
    /// Outer `None` absent, `Some(None)` clear, `Some(Some(v))` set.
    pub description: Option<Option<&'a str>>,
    pub permissions: Option<&'a [String]>,
    pub policies: Option<&'a [(String, String)]>,
    /// Outer `None` absent, `Some(None)` clear, `Some(Some(v))` set.
    pub avatar_icon: Option<Option<&'a str>>,
}

/// `UserManager.update_role_template_and_sync`: atomically update the role
/// template and propagate name/permissions/policies to existing users.
pub fn update_role_template_and_sync(
    db: &Database,
    role_id: &str,
    update: RoleUpdate<'_>,
) -> Result<UserRoleRow, OctopError> {
    let is_admin_role = role_id == ADMIN_USER_ROLE_ID;

    let keys: Option<Vec<String>> = if update.permissions.is_some() && !is_admin_role {
        Some(validate_role_permissions(update.permissions.unwrap_or(&[]))?)
    } else {
        None
    };
    let prepared_policies = if update.policies.is_some() && !is_admin_role {
        Some(prepare_role_policy_updates(update.policies.unwrap_or(&[]))?)
    } else {
        None
    };

    let tx_out: Result<(UserRoleRow, Vec<SyncUser>), RoleWriteError> = db.with_tx_result(|tx| {
        let Some(_current) = get_on(tx, role_id)? else {
            return Err(RoleWriteError::Octop(OctopError::new(
                codes::NOT_FOUND,
                "role not found",
            )));
        };
        let all_users = load_users(tx)?;
        if let Some(keys) = keys.as_deref() {
            let active: Vec<&SyncUser> = all_users.iter().filter(|u| u.disabled == 0).collect();
            assert_role_permission_sync_safe(role_id, keys, &active)?;
        }

        let fields = RoleUpdateFields {
            description: update.description,
            permissions: if is_admin_role {
                None
            } else {
                keys.as_deref()
            },
            policies: if is_admin_role {
                None
            } else {
                update.policies
            },
            avatar_icon: update.avatar_icon,
        };
        let updated = update_on(tx, role_id, update.user_role_name, &fields)?
            .ok_or_else(|| RoleWriteError::Octop(OctopError::new(codes::NOT_FOUND, "role not found")))?;

        let policy_updates = prepared_policies.as_ref().map(|(u, _)| u);
        let should_sync = update.user_role_name.is_some()
            || (!is_admin_role && (keys.is_some() || policy_updates.is_some()));

        let mut affected: Vec<SyncUser> = Vec::new();
        if should_sync {
            let selected: Vec<&SyncUser> =
                all_users.iter().filter(|u| u.role == role_id).collect();
            let ts = now_ts();
            for row in selected {
                if let Some(name) = update.user_role_name {
                    tx.execute(
                        "UPDATE users SET role_name = ?1 WHERE id = ?2",
                        params![name, row.id],
                    )?;
                }
                if !is_admin_role {
                    if let Some(keys) = keys.as_deref() {
                        tx.execute(
                            "UPDATE users SET permissions = ?1 WHERE id = ?2",
                            params![dump_permissions(keys), row.id],
                        )?;
                    }
                    if let Some(pu) = policy_updates {
                        merge_policies_on(tx, row.id, pu, ts)?;
                    }
                }
                affected.push(SyncUser {
                    id: row.id,
                    username: row.username.clone(),
                    role: row.role.clone(),
                    disabled: row.disabled,
                    permissions: row.permissions.clone(),
                });
            }
        }
        Ok((updated, affected))
    });
    let (updated, affected) = tx_out.map_err(OctopError::from)?;

    if !affected.is_empty() {
        if let Some((_, audits)) = &prepared_policies {
            for row in &affected {
                for (action, payload) in audits {
                    repo::write_audit_with_payload(
                        db,
                        Some(update.actor),
                        action,
                        Some(&row.username),
                        Some(payload),
                    )
                    .map_err(internal)?;
                }
            }
        }
        repo::write_audit_with_payload(
            db,
            Some(update.actor),
            "user_role.sync_users",
            Some(role_id),
            Some(&affected.len().to_string()),
        )
        .map_err(internal)?;
    }
    Ok(updated)
}

/// Defaults assigned to a user created with `role = <role_id>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleAssignment {
    pub role_id: String,
    pub role_name: String,
    pub permissions: Vec<String>,
    pub policies: Vec<(String, String)>,
}

/// `role_assignment_for`: defaults from one role template (known permissions only).
pub fn role_assignment_for(
    db: &Database,
    role_id: &str,
) -> rusqlite::Result<Option<RoleAssignment>> {
    let Some(role) = get(db, role_id)? else {
        return Ok(None);
    };
    let permissions = role
        .permissions
        .into_iter()
        .filter(|k| permissions::is_known(k))
        .collect();
    Ok(Some(RoleAssignment {
        role_id: role.user_role_id,
        role_name: role.user_role_name,
        permissions,
        policies: role.policies,
    }))
}

/// `seeded_user_role_assignment`: defaults from the preset `user` role.
pub fn seeded_user_role_assignment(db: &Database) -> rusqlite::Result<Option<RoleAssignment>> {
    role_assignment_for(db, SEEDED_USER_ROLE_ID)
}
