//! Module permission catalog and checks (mirrors
//! `octop.infra.users.permissions`).
//!
//! The catalog is generated from the Python module into
//! `assets/permissions.json` (key, category, labels, page, assignable plus the
//! baseline / legacy-grant / page-tab-expansion tables).

use crate::errors::OctopError;
use crate::errors_codes as codes;
use crate::users::identity::User;
use serde::Deserialize;
use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;

const ASSET: &str = include_str!("../../assets/permissions.json");

#[derive(Debug, Clone, Deserialize)]
pub struct PermissionDef {
    pub key: String,
    pub category: String,
    pub label_zh: String,
    pub label_en: String,
    pub page: String,
    pub page_zh: String,
    pub page_en: String,
    pub assignable: bool,
    pub extra_tabs: Vec<(String, String)>,
}

#[derive(Debug, Deserialize)]
struct PermissionsAsset {
    permissions: Vec<PermissionDef>,
    baseline: Vec<String>,
    page_tab_expansions: Vec<(String, Vec<String>, bool)>,
    legacy_grants: std::collections::BTreeMap<String, Vec<String>>,
}

static DATA: LazyLock<PermissionsAsset> =
    LazyLock::new(|| serde_json::from_str(ASSET).expect("valid permissions.json asset"));

/// Catalog in declaration order.
pub fn permissions() -> &'static [PermissionDef] {
    &DATA.permissions
}

pub fn get(key: &str) -> Option<&'static PermissionDef> {
    DATA.permissions.iter().find(|p| p.key == key)
}

pub fn is_known(key: &str) -> bool {
    get(key).is_some()
}

/// Sorted assignable keys (`ASSIGNABLE_PERMISSION_KEYS`).
pub fn assignable_keys() -> Vec<String> {
    let set: BTreeSet<String> = DATA
        .permissions
        .iter()
        .filter(|p| p.assignable)
        .map(|p| p.key.clone())
        .collect();
    set.into_iter().collect()
}

/// Pre-checked permissions for new users (sorted).
pub fn baseline_permissions() -> Vec<String> {
    let mut out = DATA.baseline.clone();
    out.sort();
    out
}

/// Retired umbrellas still honoured on read.
pub fn legacy_grants() -> &'static std::collections::BTreeMap<String, Vec<String>> {
    &DATA.legacy_grants
}

/// `(parent, children, retire)` expansions run by the one-time migration.
pub fn page_tab_expansions() -> &'static [(String, Vec<String>, bool)] {
    &DATA.page_tab_expansions
}

/// Replace retired umbrella keys with the tab keys they cover.
///
/// Assignable keys pass through; unknown keys are dropped.
pub fn expand_permission_grants(keys: &[String]) -> Vec<String> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    for key in keys {
        let additions: Vec<&str> = match DATA.legacy_grants.get(key.as_str()) {
            Some(children) => children.iter().map(|s| s.as_str()).collect(),
            None => vec![key.as_str()],
        };
        for item in additions {
            let Some(perm) = get(item) else { continue };
            if !perm.assignable || seen.contains(item) {
                continue;
            }
            seen.insert(item);
            out.push(item.to_string());
        }
    }
    out
}

/// Non-admin actors may only grant permissions they themselves hold.
pub fn assert_can_assign_permissions(
    actor: &User,
    permissions: &[String],
) -> Result<(), OctopError> {
    if actor.is_admin() {
        return Ok(());
    }
    let held: HashSet<String> = expand_permission_grants(&actor.permissions)
        .into_iter()
        .collect();
    let missing: BTreeSet<String> = expand_permission_grants(permissions)
        .into_iter()
        .filter(|p| !held.contains(p))
        .collect();
    if !missing.is_empty() {
        let mut details = serde_json::Map::new();
        details.insert(
            "missing".into(),
            serde_json::json!(missing.into_iter().collect::<Vec<_>>()),
        );
        return Err(
            OctopError::new(codes::FORBIDDEN, "cannot grant permissions you do not hold")
                .with_details(details),
        );
    }
    Ok(())
}

/// True if `user` may access module `key`.
pub fn user_has_permission(user: &User, key: &str) -> bool {
    if !is_known(key) {
        return false;
    }
    if user.is_admin() {
        return true;
    }
    let held: HashSet<&str> = user.permissions.iter().map(|s| s.as_str()).collect();
    if held.contains(key) {
        return true;
    }
    for (parent, children) in &DATA.legacy_grants {
        if children.iter().any(|c| c == key) && held.contains(parent.as_str()) {
            return true;
        }
        if key == parent && children.iter().any(|c| held.contains(c.as_str())) {
            return true;
        }
    }
    false
}

/// Deduped assignable list; `Err(message)` mirrors the Python `ValueError`.
pub fn validate_permission_keys(keys: &[String]) -> Result<Vec<String>, String> {
    let unknown: BTreeSet<&str> = keys
        .iter()
        .map(|s| s.as_str())
        .filter(|k| !is_known(k))
        .collect();
    if !unknown.is_empty() {
        let rendered: Vec<String> = unknown.iter().map(|s| py_repr_str(s)).collect();
        return Err(format!(
            "unknown permission keys: [{}]",
            rendered.join(", ")
        ));
    }
    Ok(expand_permission_grants(keys))
}

/// Permissions exposed on `/auth/me` and login.
pub fn effective_permissions(user: &User) -> Vec<String> {
    if user.is_admin() {
        return assignable_keys();
    }
    expand_permission_grants(&user.permissions)
}

/// Python `repr()` for a `str` (used in messages such as `username 'x' already exists`).
pub fn py_repr_str(value: &str) -> String {
    let has_single = value.contains('\'');
    let has_double = value.contains('"');
    let quote = if has_single && !has_double { '"' } else { '\'' };
    let mut out = String::with_capacity(value.len() + 2);
    out.push(quote);
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}
