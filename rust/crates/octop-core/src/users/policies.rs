//! Per-user resource policies (mirrors `octop.infra.users.resource_policy`).
//!
//! Read side decodes the rows Python stores; write side mirrors
//! `UserManager.set_resource_policy` (normalize + `user_policies` merge).

use crate::crypto::now_ts;
use crate::db::Database;
use crate::errors::OctopError;
use crate::errors_codes as codes;
use crate::ulid;
use rusqlite::params;

pub const POLICY_WORKSPACE_ROOT_DIR: &str = "workspace_root_dir";
pub const POLICY_TOKEN_QUOTA: &str = "token_quota";
pub const POLICY_MAX_AGENTS: &str = "max_agents";
pub const POLICY_ALLOWED_BACKEND_TYPES: &str = "allowed_backend_types";
pub const POLICY_DEFAULT_BACKEND_TYPE: &str = "default_backend_type";

pub const BACKEND_POLICY_TYPES: &[&str] = &[
    "local_shell",
    "filesystem",
    "cos",
    "s3",
    "oss",
    "obs",
    "tos",
    "custom",
    "postgres",
    "docker",
    "opensandbox",
    "cubesandbox",
    "e2b_compat",
];

fn canonical_policy_type(token: &str) -> String {
    match token {
        "shell" => "local_shell".to_string(),
        other => other.to_string(),
    }
}

fn active_value(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
}

pub fn allowed_backend_types_of(raw: Option<&str>) -> Option<Vec<String>> {
    let text = active_value(raw)?;
    let selected: Vec<String> = text
        .split(',')
        .map(|part| canonical_policy_type(part.trim().to_lowercase().as_str()))
        .filter(|token| BACKEND_POLICY_TYPES.contains(&token.as_str()))
        .collect();
    let ordered: Vec<String> = BACKEND_POLICY_TYPES
        .iter()
        .filter(|t| selected.iter().any(|s| s == *t))
        .map(|t| t.to_string())
        .collect();
    if ordered.is_empty() {
        None
    } else {
        Some(ordered)
    }
}

pub fn default_backend_type_of(raw: Option<&str>) -> Option<String> {
    let token = canonical_policy_type(active_value(raw)?.to_lowercase().as_str()).to_string();
    if BACKEND_POLICY_TYPES.contains(&token.as_str()) {
        Some(token)
    } else {
        None
    }
}

/// HTTP-facing subset of known policies (disabled / missing = unlimited).
pub fn public_policy_fields(db: &Database, user_id: i64) -> rusqlite::Result<serde_json::Value> {
    let rows: Vec<(String, Option<String>, Option<i64>)> = db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT name, value, enabled FROM user_policies WHERE user_id = ?1 ORDER BY name",
        )?;
        let rows = stmt
            .query_map(params![user_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })?;
    let mut by_name: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for (name, value, enabled) in rows {
        if enabled.unwrap_or(1) == 0 {
            continue;
        }
        if let Some(text) = value {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                by_name.insert(name, trimmed.to_string());
            }
        }
    }
    let get = |key: &str| by_name.get(key).map(|s| s.as_str());
    let token_quota = get(POLICY_TOKEN_QUOTA).and_then(|s| s.parse::<i64>().ok());
    let max_agents = get(POLICY_MAX_AGENTS).and_then(|s| s.parse::<i64>().ok());
    Ok(serde_json::json!({
        "workspace_root_dir": get(POLICY_WORKSPACE_ROOT_DIR),
        "token_quota": token_quota,
        "max_agents": max_agents,
        "allowed_backend_types": allowed_backend_types_of(get(POLICY_ALLOWED_BACKEND_TYPES)),
        "default_backend_type": default_backend_type_of(get(POLICY_DEFAULT_BACKEND_TYPE)),
    }))
}

// ── normalization (write side) ────────────────────────────────────────────

fn forbidden(message: &str) -> OctopError {
    OctopError::with_status(codes::FORBIDDEN, message, 400)
}

/// `normalize_token_quota`: None clears; negative is rejected.
pub fn normalize_token_quota(raw: Option<i64>) -> Result<Option<i64>, OctopError> {
    match raw {
        None => Ok(None),
        Some(q) if q < 0 => Err(forbidden("token quota must be >= 0")),
        Some(q) => Ok(Some(q)),
    }
}

/// `normalize_max_agents`: None clears; negative is rejected.
pub fn normalize_max_agents(raw: Option<i64>) -> Result<Option<i64>, OctopError> {
    match raw {
        None => Ok(None),
        Some(q) if q < 0 => Err(forbidden("max agents must be >= 0")),
        Some(q) => Ok(Some(q)),
    }
}

/// `normalize_allowed_backend_types`: catalog-ordered CSV; `shell` aliases to
/// `local_shell`; empty clears. Unknown names are rejected.
pub fn normalize_allowed_backend_types(
    raw: Option<&[String]>,
) -> Result<Option<String>, OctopError> {
    let Some(items) = raw else {
        return Ok(None);
    };
    let mut selected: Vec<String> = Vec::new();
    for item in items {
        let token = canonical_policy_type(item.trim().to_lowercase().as_str());
        if !selected.contains(&token) {
            selected.push(token);
        }
    }
    if selected.is_empty() {
        return Ok(None);
    }
    let unknown: Vec<&String> = selected
        .iter()
        .filter(|t| !BACKEND_POLICY_TYPES.contains(&t.as_str()))
        .collect();
    if !unknown.is_empty() {
        return Err(forbidden(&format!("unknown backend types: {unknown:?}")));
    }
    let ordered: Vec<&str> = BACKEND_POLICY_TYPES
        .iter()
        .copied()
        .filter(|t| selected.iter().any(|s| s == t))
        .collect();
    Ok(Some(ordered.join(",")))
}

/// `normalize_default_backend_type`: one catalog token; empty clears.
pub fn normalize_default_backend_type(raw: Option<&str>) -> Result<Option<String>, OctopError> {
    let Some(text) = raw else {
        return Ok(None);
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let token = canonical_policy_type(&trimmed.to_lowercase());
    if !BACKEND_POLICY_TYPES.contains(&token.as_str()) {
        return Err(forbidden(&format!("unknown backend type: {trimmed}")));
    }
    Ok(Some(token))
}

/// Reject a default outside an enabled allow-list (400, `details.type`).
pub fn assert_default_backend_allowed(
    default: Option<&str>,
    allowed_csv: Option<&str>,
) -> Result<(), OctopError> {
    let (Some(default), Some(allowed)) = (default, allowed_csv) else {
        return Ok(());
    };
    if allowed.split(',').any(|p| p == default) {
        return Ok(());
    }
    let mut details = serde_json::Map::new();
    details.insert(
        "type".into(),
        serde_json::Value::String(default.to_string()),
    );
    Err(forbidden("default backend type is not in the allow-list").with_details(details))
}

/// POSIX host paths denied as workspace roots (mirrors `host_dirs.py`).
const DENIED_PREFIXES_POSIX: &[&str] = &["/proc", "/sys", "/dev", "/etc", "/root"];

/// Expand a leading `~` the way `os.path.expanduser` does for the process home.
fn expand_user(text: &str) -> String {
    if text == "~" || text.starts_with("~/") || text.starts_with("~\\") {
        if let Some(home) = home_dir() {
            let rest = &text[1..];
            return format!("{home}{rest}");
        }
    }
    text.to_string()
}

fn home_dir() -> Option<String> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|v| v.to_string_lossy().into_owned())
}

/// True when `resolved` is inside the process home (home is exempt from deny-list).
fn within_home(resolved: &str) -> bool {
    let Some(home) = home_dir() else {
        return false;
    };
    let home = std::fs::canonicalize(&home)
        .map(|p| path_text(&p))
        .unwrap_or_else(|_| home);
    resolved == home || resolved.starts_with(&format!("{home}/"))
}

/// True when a POSIX path resolves under a denied system prefix.
/// Public for cross-platform parity tests (the deny-list is POSIX-only at runtime).
pub fn denied_host_path(resolved: &str) -> bool {
    if !resolved.starts_with('/') || within_home(resolved) {
        return false;
    }
    // macOS resolves /etc → /private/etc; strip the alias before matching.
    let logical = resolved
        .strip_prefix("/private/")
        .map(|p| format!("/{p}"))
        .unwrap_or_else(|| resolved.to_string());
    DENIED_PREFIXES_POSIX
        .iter()
        .any(|d| logical == *d || logical.starts_with(&format!("{d}/")))
}

/// `Path.as_posix()` on the Python side: forward slashes on every platform.
fn path_text(path: &std::path::Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn running_in_container() -> bool {
    let forced = std::env::var("OCTOP_IN_CONTAINER")
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    if matches!(forced.as_str(), "1" | "true" | "yes" | "on") {
        return true;
    }
    if matches!(forced.as_str(), "0" | "false" | "no" | "off") {
        return false;
    }
    #[cfg(unix)]
    {
        if std::path::Path::new("/.dockerenv").is_file()
            || std::path::Path::new("/run/.containerenv").is_file()
        {
            return true;
        }
    }
    false
}

/// `normalize_workspace_root_dir`: require an existing absolute directory.
/// Container deployments reject any non-empty value (mirrors upstream).
pub fn normalize_workspace_root_dir(raw: Option<&str>) -> Result<Option<String>, OctopError> {
    let Some(text) = active_value(raw) else {
        return Ok(None);
    };
    if running_in_container() {
        return Err(OctopError::with_status(
            codes::WORKSPACE_ROOT_CONTAINER_UNSUPPORTED,
            "workspace root policy is unavailable in container deployments",
            400,
        ));
    }
    let expanded = expand_user(text);
    let path = std::path::Path::new(&expanded);
    if !path.is_absolute() || expanded.contains('\0') {
        return Err(OctopError::with_status(
            codes::WORKSPACE_ROOT_RESTRICTED,
            "path not allowed",
            400,
        ));
    }
    let canonical = match std::fs::canonicalize(path) {
        Ok(p) => p,
        Err(_) => {
            return Err(OctopError::with_status(
                codes::WORKSPACE_ROOT_RESTRICTED,
                "workspace root must be a directory",
                400,
            ))
        }
    };
    if !canonical.is_dir() {
        return Err(OctopError::with_status(
            codes::WORKSPACE_ROOT_RESTRICTED,
            "workspace root must be a directory",
            400,
        ));
    }
    let resolved = path_text(&canonical);
    if denied_host_path(&resolved) {
        return Err(OctopError::with_status(
            codes::WORKSPACE_ROOT_RESTRICTED,
            "path not allowed",
            400,
        ));
    }
    Ok(Some(resolved))
}

/// Normalized policy updates: `(name, value)` where `None` disables a row.
#[derive(Debug, Default, Clone)]
pub struct PolicyUpdates {
    pub entries: Vec<(&'static str, Option<String>)>,
}

impl PolicyUpdates {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A single field patch from the HTTP body.
#[derive(Debug, Clone)]
pub enum PolicyField {
    WorkspaceRoot(Option<String>),
    TokenQuota(Option<i64>),
    MaxAgents(Option<i64>),
    AllowedBackends(Option<Vec<String>>),
    DefaultBackend(Option<String>),
}

/// `(action, payload)` pairs written to `audit_log` after a policy change.
pub type PolicyAudits = Vec<(&'static str, String)>;

/// Normalize a set of body fields into `(updates, audit actions)`.
pub fn normalize_updates(
    fields: Vec<(PolicyField, bool)>,
) -> Result<(PolicyUpdates, PolicyAudits), OctopError> {
    let mut updates = PolicyUpdates::default();
    let mut audits = Vec::new();
    for (field, present) in fields {
        if !present {
            continue;
        }
        match field {
            PolicyField::WorkspaceRoot(raw) => {
                let value = normalize_workspace_root_dir(raw.as_deref())?;
                audits.push((
                    "user.set_workspace_root_dir",
                    value.clone().unwrap_or_default(),
                ));
                updates.entries.push((POLICY_WORKSPACE_ROOT_DIR, value));
            }
            PolicyField::TokenQuota(raw) => {
                let value = normalize_token_quota(raw)?;
                audits.push((
                    "user.set_token_quota",
                    value.map(|v| v.to_string()).unwrap_or_default(),
                ));
                updates
                    .entries
                    .push((POLICY_TOKEN_QUOTA, value.map(|v| v.to_string())));
            }
            PolicyField::MaxAgents(raw) => {
                let value = normalize_max_agents(raw)?;
                audits.push((
                    "user.set_max_agents",
                    value.map(|v| v.to_string()).unwrap_or_default(),
                ));
                updates
                    .entries
                    .push((POLICY_MAX_AGENTS, value.map(|v| v.to_string())));
            }
            PolicyField::AllowedBackends(raw) => {
                let value = normalize_allowed_backend_types(raw.as_deref())?;
                audits.push((
                    "user.set_allowed_backend_types",
                    value.clone().unwrap_or_default(),
                ));
                updates.entries.push((POLICY_ALLOWED_BACKEND_TYPES, value));
            }
            PolicyField::DefaultBackend(raw) => {
                let value = normalize_default_backend_type(raw.as_deref())?;
                audits.push((
                    "user.set_default_backend_type",
                    value.clone().unwrap_or_default(),
                ));
                updates.entries.push((POLICY_DEFAULT_BACKEND_TYPE, value));
            }
        }
    }
    Ok((updates, audits))
}

/// `normalize_allowed_backend_types` accepting a JSON-friendly string slice.
pub fn normalize_allowed_backend_csv(raw: Option<&str>) -> Result<Option<String>, OctopError> {
    let items = match raw {
        None => return Ok(None),
        Some(text) if text.trim().is_empty() => return Ok(None),
        Some(text) => text
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .split(',')
            .map(|p| p.trim().trim_matches('"').to_string())
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>(),
    };
    normalize_allowed_backend_types(Some(&items))
}

/// `assert_default_backend_allowed` over the normalized update list, taking
/// existing stored values into account.
pub fn assert_defaults_consistent(
    updates: &PolicyUpdates,
    db: &Database,
    user_id: i64,
) -> Result<(), OctopError> {
    let find = |key: &str| -> Option<String> {
        updates
            .entries
            .iter()
            .rev()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.clone().unwrap_or_default())
            .or_else(|| stored_value(db, user_id, key).ok().flatten())
    };
    let default_raw = find(POLICY_DEFAULT_BACKEND_TYPE);
    let allowed_raw = find(POLICY_ALLOWED_BACKEND_TYPES);
    let default = default_raw
        .as_deref()
        .and_then(|s| default_backend_type_of(Some(s)));
    let allowed = allowed_raw
        .as_deref()
        .and_then(|s| allowed_backend_types_of(Some(s)))
        .map(|v| v.join(","));
    assert_default_backend_allowed(default.as_deref(), allowed.as_deref())
}

fn stored_value(db: &Database, user_id: i64, name: &str) -> rusqlite::Result<Option<String>> {
    db.with_conn(|conn| {
        conn.query_row(
            "SELECT value FROM user_policies WHERE user_id = ?1 AND name = ?2 AND enabled = 1",
            params![user_id, name],
            |r| r.get(0),
        )
        .optional()
    })
}

/// Merge normalized updates into `user_policies` (mirrors `UserPolicyRepo.merge`).
pub fn merge(db: &Database, user_id: i64, updates: &PolicyUpdates) -> Result<(), OctopError> {
    if updates.is_empty() {
        return Ok(());
    }
    let ts = now_ts();
    db.with_tx(|tx| {
        for (name, value) in &updates.entries {
            match value {
                None => {
                    tx.execute(
                        "UPDATE user_policies SET enabled = 0, updated_at = ?1 \
                         WHERE user_id = ?2 AND name = ?3",
                        params![ts, user_id, name],
                    )?;
                }
                Some(value) => {
                    tx.execute(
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
    })
    .map_err(|e| OctopError::new(codes::INTERNAL_ERROR, e.to_string()))
}

use rusqlite::OptionalExtension;

// ── agent backend spec path guards ────────────────────────────────────────
//
// Mirrors `octop.infra.utils.host_dirs` (assert_safe_host_path /
// iter_local_backend_root_dirs / assert_backend_root_dirs_allowed /
// is_host_filesystem_root) and the backend/workspace guards in
// `octop.infra.users.resource_policy` (assert_backend_within_user_root /
// clamp_backend_to_workspace_root / persisted_workspace_within_root /
// apply_workspace_root_to_config / raise_if_workspace_dir_outside_user_root).
// `resolve_workspace_host_path` mirrors `octop.infra.agents.workspace.dir`.

/// Windows drive root (`C:`, `C:/`, `C:/`).
fn is_windows_drive_root(text: &str) -> bool {
    let t = text.trim();
    let b = t.as_bytes();
    b.len() >= 2
        && b.len() <= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b.len() == 2 || b[2] == b'/' || b[2] == b'\\')
}

/// `host_dirs.is_host_filesystem_root`: missing, blank, `/`, `\` or (Windows) a drive root.
pub fn is_host_filesystem_root(root: Option<&str>) -> bool {
    let Some(raw) = root else {
        return true;
    };
    let text = raw.trim();
    if text.is_empty() || text == "/" || text == "\\" {
        return true;
    }
    cfg!(windows) && is_windows_drive_root(text)
}

/// `os.path.normcase`-equivalent for `path_within_base` comparisons.
fn normcase_path(text: &str) -> String {
    if cfg!(windows) {
        text.replace('\\', "/").to_lowercase()
    } else {
        text.to_string()
    }
}

/// `host_dirs._path_within_base`: equal, or a child of `base`.
fn path_within_base(resolved: &str, base: &str) -> bool {
    let (r, b) = (normcase_path(resolved), normcase_path(base));
    if r == b {
        return true;
    }
    if b.ends_with('/') {
        r.starts_with(&b)
    } else {
        r.starts_with(&format!("{b}/"))
    }
}

/// Canonical absolute path (`os.path.realpath` semantics): resolves symlinks of
/// the longest existing prefix and lexically normalizes the remainder, so
/// non-existent tail components still resolve to an absolute path.
fn realpath(raw: &str) -> Result<std::path::PathBuf, String> {
    let expanded = expand_user(raw.trim());
    let candidate = std::path::Path::new(expanded.trim());
    let abs = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|_| "invalid path".to_string())?
            .join(candidate)
    };
    let strip_verbatim = |p: std::path::PathBuf| -> std::path::PathBuf {
        let s = p.to_string_lossy().into_owned();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return std::path::PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return std::path::PathBuf::from(rest);
        }
        p
    };
    if let Ok(c) = std::fs::canonicalize(&abs) {
        return Ok(strip_verbatim(c));
    }
    let mut existing = abs.clone();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while let Some(name) = existing.file_name() {
        tail.push(name.to_os_string());
        if !existing.pop() {
            break;
        }
        if let Ok(c) = std::fs::canonicalize(&existing) {
            let mut out = strip_verbatim(c);
            for seg in tail.iter().rev() {
                if seg == ".." {
                    out.pop();
                } else if seg != "." {
                    out.push(seg);
                }
            }
            return Ok(out);
        }
    }
    // Nothing existed: lexical normalization of the absolute path.
    let mut out = std::path::PathBuf::new();
    for comp in abs.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    Ok(out)
}

fn host_home_text() -> Option<String> {
    let home = home_dir()?;
    realpath(&home).ok().map(|p| path_text(&p))
}

/// `host_dirs.host_path_text`: realpath + expanduser, POSIX separators.
pub fn host_path_text(path: &str) -> String {
    realpath(path)
        .map(|p| path_text(&p))
        .unwrap_or_else(|_| path_text(std::path::Path::new(&expand_user(path))))
}

/// `host_dirs.assert_safe_host_path`: resolve and reject traversal tricks or
/// disallowed host locations. Returns the resolved absolute path; the error
/// text matches the Python `ValueError` messages.
pub fn assert_safe_host_path(
    path: &str,
    restrict_to_home: bool,
    restrict_to_root: Option<&str>,
) -> Result<std::path::PathBuf, String> {
    if path.is_empty() || path.contains('\0') {
        return Err("invalid path".to_string());
    }
    let resolved = realpath(path).map_err(|_| "invalid path".to_string())?;
    let resolved_s = path_text(&resolved);
    if !resolved.is_absolute() {
        return Err("path must be absolute".to_string());
    }
    // Deny-list is POSIX-only upstream (`os.name != "posix"` → no-op).
    if cfg!(unix) && denied_host_path(&resolved_s) {
        return Err("path not allowed".to_string());
    }
    if restrict_to_home {
        let Some(base) = host_home_text() else {
            return Err("path outside home".to_string());
        };
        if !path_within_base(&resolved_s, &base) {
            return Err("path outside home".to_string());
        }
    }
    if let Some(root) = restrict_to_root.map(str::trim).filter(|s| !s.is_empty()) {
        let base = host_path_text(root);
        if !path_within_base(&resolved_s, &base) {
            return Err("path outside allowed workspace root".to_string());
        }
    }
    Ok(resolved)
}

fn collect_local_backend_root_dirs(spec: &serde_json::Value, found: &mut Vec<String>) {
    let Some(obj) = spec.as_object() else {
        return;
    };
    let kind = obj
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if kind == "local_shell" || kind == "filesystem" {
        match obj.get("root_dir") {
            Some(serde_json::Value::String(s)) if !s.trim().is_empty() => {
                found.push(s.trim().to_string())
            }
            Some(serde_json::Value::String(_)) | None | Some(serde_json::Value::Null) => {
                // Missing / blank root_dir historically meant host root `/`.
                found.push("/".to_string())
            }
            Some(_) => {}
        }
    } else if kind == "composite" {
        if let Some(default) = obj.get("default") {
            collect_local_backend_root_dirs(default, found);
        }
        if let Some(routes) = obj.get("routes").and_then(|v| v.as_object()) {
            for route in routes.values() {
                collect_local_backend_root_dirs(route, found);
            }
        }
    }
}

/// `host_dirs.iter_local_backend_root_dirs`: `root_dir` values of local_shell /
/// filesystem specs, including composite `default` and `routes`.
pub fn iter_local_backend_root_dirs(spec: &serde_json::Value) -> Vec<String> {
    let mut found = Vec::new();
    collect_local_backend_root_dirs(spec, &mut found);
    found
}

/// `host_dirs.assert_backend_root_dirs_allowed`.
pub fn assert_backend_root_dirs_allowed(
    spec: &serde_json::Value,
    restrict_to_home: bool,
) -> Result<(), String> {
    for root_dir in iter_local_backend_root_dirs(spec) {
        assert_safe_host_path(&root_dir, restrict_to_home, None)?;
    }
    Ok(())
}

fn is_null_or_missing(v: Option<&serde_json::Value>) -> bool {
    matches!(v, None | Some(serde_json::Value::Null))
}

/// `resource_policy.assert_backend_within_user_root`: reject a local backend
/// root outside *allowed_root*. A missing `root_dir` or the host filesystem
/// root is a sentinel (skipped unless `reject_host_root`); when no policy root
/// is set the generic root-dir guard applies.
pub fn assert_backend_within_user_root(
    backend: Option<&serde_json::Value>,
    allowed_root: Option<&str>,
    reject_host_root: bool,
) -> Result<(), String> {
    let Some(backend) = backend.filter(|b| !b.is_null()) else {
        return Ok(());
    };
    let Some(allowed) = active_value(allowed_root) else {
        return assert_backend_root_dirs_allowed(backend, false);
    };
    for root_dir in iter_local_backend_root_dirs(backend) {
        if is_host_filesystem_root(Some(&root_dir)) && !reject_host_root {
            continue;
        }
        assert_safe_host_path(&root_dir, false, Some(allowed))?;
    }
    Ok(())
}

/// `resource_policy.raise_if_backend_outside_user_root`.
pub fn raise_if_backend_outside_user_root(
    allowed_root: Option<&str>,
    backend: Option<&serde_json::Value>,
    reject_host_root: bool,
) -> Result<(), OctopError> {
    match assert_backend_within_user_root(backend, allowed_root, reject_host_root) {
        Ok(()) => Ok(()),
        Err(message) => {
            let code = if active_value(allowed_root).is_some() {
                codes::WORKSPACE_ROOT_RESTRICTED
            } else {
                codes::WORKSPACE_OP_UNSUPPORTED
            };
            Err(OctopError::new(code, message))
        }
    }
}

/// `dir.local_backend_root_dir`: `root_dir` of a local backend (or composite default).
fn local_backend_root_dir(cfg: Option<&serde_json::Value>) -> Option<String> {
    let backend = cfg?.get("backend")?.as_object()?;
    let kind = backend
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let root_of = |obj: &serde_json::Map<String, serde_json::Value>| -> Option<String> {
        match obj.get("root_dir") {
            Some(serde_json::Value::String(s)) if !s.trim().is_empty() => {
                Some(s.trim().to_string())
            }
            _ => None,
        }
    };
    if kind == "local_shell" || kind == "filesystem" {
        return root_of(backend);
    }
    if kind == "composite" {
        let default = backend.get("default")?.as_object()?;
        let nested = default
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if nested == "local_shell" || nested == "filesystem" {
            return root_of(default);
        }
    }
    None
}

fn is_windows_style_host_path(raw: &str) -> bool {
    let t = raw.trim();
    let b = t.as_bytes();
    if b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'/' || b[2] == b'\\')
    {
        return true;
    }
    t.starts_with(r"\\") || t.starts_with("//")
}

/// `dir.resolve_workspace_host_path`: map persisted `workspace_dir` to an
/// on-disk path. Agent-facing `/.octop/workspaces/…` under a scoped backend
/// `root_dir` lives at `{root_dir}/.octop/workspaces/…`.
pub fn resolve_workspace_host_path(
    raw: &str,
    cfg: Option<&serde_json::Value>,
) -> Result<std::path::PathBuf, String> {
    let text = raw.trim();
    if text.is_empty() {
        return Err("workspace_dir is empty".to_string());
    }
    let expand_resolve = |t: &str| -> std::path::PathBuf {
        realpath(t).unwrap_or_else(|_| std::path::PathBuf::from(expand_user(t)))
    };
    if is_windows_style_host_path(text) {
        return Ok(expand_resolve(text));
    }
    let Some(root_raw) = local_backend_root_dir(cfg).filter(|r| !is_host_filesystem_root(Some(r)))
    else {
        return Ok(expand_resolve(text));
    };
    let root = expand_resolve(&root_raw);
    let normalized = text.replace('\\', "/");
    let normalized = normalized.trim();
    let candidate_raw = expand_user(text);
    let candidate = std::path::Path::new(&candidate_raw);

    if normalized == "/" || normalized.starts_with("/.octop/") {
        let rel = normalized.trim_start_matches('/');
        if rel.is_empty() {
            return Ok(root);
        }
        let joined = root.join(rel);
        return Ok(realpath(&path_text(&joined)).unwrap_or(joined));
    }
    let host_resolved = realpath(&candidate_raw).unwrap_or_else(|_| candidate.to_path_buf());
    if path_within_base(&path_text(&host_resolved), &path_text(&root)) {
        return Ok(host_resolved);
    }
    if candidate.is_absolute() {
        return Ok(host_resolved);
    }
    let joined = root.join(text);
    Ok(realpath(&path_text(&joined)).unwrap_or(joined))
}

/// `resource_policy.raise_if_workspace_dir_outside_user_root`.
pub fn raise_if_workspace_dir_outside_user_root(
    allowed_root: Option<&str>,
    config: &serde_json::Value,
) -> Result<(), OctopError> {
    let Some(allowed) = active_value(allowed_root) else {
        return Ok(());
    };
    let Some(raw) = config.get("workspace_dir").and_then(|v| v.as_str()) else {
        return Ok(());
    };
    if raw.trim().is_empty() {
        return Ok(());
    }
    let host = resolve_workspace_host_path(raw, Some(config))
        .map_err(|e| OctopError::new(codes::WORKSPACE_ROOT_RESTRICTED, e))?;
    assert_safe_host_path(&path_text(&host), false, Some(allowed))
        .map_err(|e| OctopError::new(codes::WORKSPACE_ROOT_RESTRICTED, e))?;
    Ok(())
}

/// `resource_policy.persisted_workspace_within_root`.
pub fn persisted_workspace_within_root(
    config: &serde_json::Value,
    allowed_root: Option<&str>,
) -> bool {
    let Some(allowed) = active_value(allowed_root) else {
        return false;
    };
    let Some(raw) = config.get("workspace_dir").and_then(|v| v.as_str()) else {
        return false;
    };
    if raw.trim().is_empty() {
        return false;
    }
    let Ok(host) = resolve_workspace_host_path(raw, Some(config)) else {
        return false;
    };
    assert_safe_host_path(&path_text(&host), false, Some(allowed)).is_ok()
}

/// `resource_policy.clamp_backend_to_workspace_root`: snap local roots that are
/// missing or the host filesystem root onto *allowed_root*; keep explicit roots
/// inside the jail; reject ones outside; leave other backend types unchanged.
pub fn clamp_backend_to_workspace_root(
    backend: Option<&serde_json::Value>,
    allowed_root: Option<&str>,
) -> Result<serde_json::Value, String> {
    let Some(allowed) = active_value(allowed_root) else {
        return Ok(backend.cloned().unwrap_or(serde_json::Value::Null));
    };
    let missing = match backend {
        None | Some(serde_json::Value::Null) => true,
        Some(serde_json::Value::Object(m)) if m.is_empty() => true,
        _ => false,
    };
    if missing {
        return Ok(serde_json::json!({
            "type": "local_shell",
            "root_dir": allowed,
            "virtual_mode": true,
        }));
    }
    let spec = backend.expect("missing backend handled above");
    let Some(obj) = spec.as_object() else {
        return Ok(spec.clone());
    };
    let kind = obj
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if kind == "local_shell" || kind == "filesystem" {
        let root = obj.get("root_dir");
        let sentinel = match root {
            None | Some(serde_json::Value::Null) => true,
            Some(serde_json::Value::String(s)) => is_host_filesystem_root(Some(s)),
            Some(_) => false,
        };
        if sentinel {
            let mut out = obj.clone();
            out.insert(
                "root_dir".to_string(),
                serde_json::Value::String(allowed.to_string()),
            );
            return Ok(serde_json::Value::Object(out));
        }
        let Some(root_s) = root.and_then(|v| v.as_str()) else {
            return Err("invalid path".to_string());
        };
        assert_safe_host_path(root_s, false, Some(allowed))?;
        return Ok(spec.clone());
    }
    if kind == "composite" {
        let mut out = obj.clone();
        if let Some(default) = obj.get("default").filter(|v| v.is_object()) {
            let clamped = clamp_backend_to_workspace_root(Some(default), Some(allowed))?;
            out.insert("default".to_string(), clamped);
        }
        if let Some(routes) = obj.get("routes").and_then(|v| v.as_object()) {
            let mut clamped_routes = serde_json::Map::new();
            for (prefix, route) in routes {
                let value = if route.is_object() {
                    clamp_backend_to_workspace_root(Some(route), Some(allowed))?
                } else {
                    route.clone()
                };
                clamped_routes.insert(prefix.clone(), value);
            }
            out.insert(
                "routes".to_string(),
                serde_json::Value::Object(clamped_routes),
            );
        }
        return Ok(serde_json::Value::Object(out));
    }
    Ok(spec.clone())
}

/// `resource_policy.apply_workspace_root_to_config`: persist the clamp result
/// onto `config["backend"]`; `fill_missing` writes the default local backend
/// when `backend` is absent (create), otherwise a missing backend is left alone.
pub fn apply_workspace_root_to_config(
    allowed_root: Option<&str>,
    config: &mut serde_json::Value,
    fill_missing: bool,
) -> Result<(), OctopError> {
    let Some(allowed) = active_value(allowed_root) else {
        return Ok(());
    };
    let backend = config.get("backend").cloned();
    let missing = is_null_or_missing(backend.as_ref())
        || matches!(&backend, Some(serde_json::Value::Object(m)) if m.is_empty());
    if missing && !fill_missing {
        return Ok(());
    }
    let clamped = clamp_backend_to_workspace_root(backend.as_ref(), Some(allowed))
        .map_err(|e| OctopError::new(codes::WORKSPACE_ROOT_RESTRICTED, e))?;
    if let Some(obj) = config.as_object_mut() {
        obj.insert("backend".to_string(), clamped);
    }
    Ok(())
}
