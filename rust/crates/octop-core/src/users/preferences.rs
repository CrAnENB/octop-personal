//! Per-user JSON preferences (bookmarks, preferred model, sidebar layout…).
//!
//! Port of `octop.infra.users.preferences`.

use crate::errors::OctopError;
use crate::errors_codes as codes;
use serde_json::{json, Map, Value};
use std::collections::HashSet;

pub const MAX_REMOTE_BROWSER_BOOKMARKS: usize = 12;
pub const PREFERENCES_KEY_REMOTE_BROWSER_BOOKMARKS: &str = "remote_browser_bookmarks";
pub const PREFERENCES_KEY_PREFERRED_MODEL: &str = "preferred_model";
pub const PREFERENCES_KEY_MODEL_REASONING: &str = "model_reasoning";
pub const PREFERENCES_KEY_TIMEZONE: &str = "timezone";
pub const PREFERENCES_KEY_SIDEBAR_NAV: &str = "sidebar_nav";
pub const PREFERENCES_KEY_ONBOARDING_COMPLETED: &str = "onboarding_completed";

/// Keep in sync with `dashboard/src/layouts/sidebarNav.tsx` `SIDEBAR_NAV_KEYS`.
pub const SIDEBAR_NAV_KEYS: [&str; 20] = [
    "chat",
    "experts",
    "tasks",
    "token-usage",
    "personalization",
    "channels",
    "connectors",
    "skill-packages",
    "knowledge-bases",
    "bridge",
    "workbench",
    "remote-desktop",
    "acp",
    "admin-users",
    "models",
    "admin-memory",
    "admin-storage",
    "admin-plugins",
    "admin-security",
    "admin-advanced",
];
const BUILTIN_SIDEBAR_GROUP_IDS: [&str; 3] = ["settings", "control", "admin"];
const MAX_SIDEBAR_GROUPS: usize = 24;
const MAX_SIDEBAR_GROUP_NAME: usize = 40;
pub const MAX_BOOKMARK_TITLE_LEN: usize = 80;
pub const REASONING_MODES: [&str; 3] = ["auto", "enabled", "disabled"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelReasoningPreference {
    pub mode: String,
    pub effort: Option<String>,
}

impl Default for ModelReasoningPreference {
    fn default() -> Self {
        ModelReasoningPreference {
            mode: "auto".into(),
            effort: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBrowserBookmark {
    pub url: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarNavGroup {
    pub id: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarNavItem {
    pub key: String,
    pub group: Option<String>,
    pub hidden: bool,
}

fn bad_args(msg: impl Into<String>) -> OctopError {
    OctopError::new(codes::SLASH_BAD_ARGS, msg)
}

/// Python truthiness for a JSON value (`bool(x)`).
pub fn py_truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// Port of `octop.infra.utils.url.normalize_nav_url`.
pub fn normalize_nav_url(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return String::new();
    }
    if let Some(pos) = t.find("://") {
        let scheme = &t[..pos];
        let mut chars = scheme.chars();
        let valid = match chars.next() {
            Some(c) if c.is_ascii_alphabetic() => {
                chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
            }
            _ => false,
        };
        if valid {
            let lower = scheme.to_ascii_lowercase();
            if lower == "http" || lower == "https" {
                return t.to_string();
            }
            return String::new();
        }
    }
    if let Some(rest) = t.strip_prefix("//") {
        return format!("https://{rest}");
    }
    format!("https://{t}")
}

/// Python `urllib.parse.urlparse(url).hostname`.
fn url_hostname(url: &str) -> Option<String> {
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or(authority);
    // strip port (respecting IPv6 brackets)
    let host = if let Some(stripped) = host.strip_prefix('[') {
        stripped.split(']').next().unwrap_or(stripped).to_string()
    } else {
        host.split(':').next().unwrap_or(host).to_string()
    };
    if host.is_empty() {
        None
    } else {
        Some(host)
    }
}

pub fn parse_preferences_json(raw: Option<&str>) -> Map<String, Value> {
    let Some(raw) = raw else {
        return Map::new();
    };
    if raw.trim().is_empty() {
        return Map::new();
    }
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

fn py_str_or_empty(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => {
            if *b {
                "True".into()
            } else {
                "False".into()
            }
        }
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

fn truncated(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

pub fn validate_remote_browser_bookmarks(
    items: &[Value],
) -> Result<Vec<RemoteBrowserBookmark>, OctopError> {
    let mut out: Vec<RemoteBrowserBookmark> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let raw_url = py_str_or_empty(obj.get("url"));
        let url = normalize_nav_url(&raw_url);
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            continue;
        }
        if !seen.insert(url.clone()) {
            continue;
        }
        let mut title_raw = py_str_or_empty(obj.get("title")).trim().to_string();
        if title_raw.is_empty() {
            title_raw = url_hostname(&url).unwrap_or_else(|| url.clone());
        }
        out.push(RemoteBrowserBookmark {
            url,
            title: truncated(&title_raw, MAX_BOOKMARK_TITLE_LEN),
        });
    }
    if out.len() > MAX_REMOTE_BROWSER_BOOKMARKS {
        return Err(bad_args(format!(
            "remote_browser_bookmarks limit is {MAX_REMOTE_BROWSER_BOOKMARKS}"
        )));
    }
    Ok(out)
}

pub fn get_remote_browser_bookmarks_from_json(
    raw: Option<&str>,
) -> Result<Vec<RemoteBrowserBookmark>, OctopError> {
    let data = parse_preferences_json(raw);
    match data.get(PREFERENCES_KEY_REMOTE_BROWSER_BOOKMARKS) {
        Some(Value::Array(items)) => validate_remote_browser_bookmarks(items),
        _ => Ok(Vec::new()),
    }
}

pub fn normalize_model_ref(value: Option<&Value>) -> Option<String> {
    let Value::String(value) = value? else {
        return None;
    };
    let r = value.trim();
    if r.is_empty() || r.eq_ignore_ascii_case("auto") || !r.contains('/') {
        return None;
    }
    let (provider, model) = r.split_once('/')?;
    if provider.is_empty() || model.is_empty() {
        return None;
    }
    Some(r.to_string())
}

pub fn get_preferred_model_from_json(raw: Option<&str>) -> Option<String> {
    normalize_model_ref(parse_preferences_json(raw).get(PREFERENCES_KEY_PREFERRED_MODEL))
}

pub fn normalize_reasoning_preference(value: Option<&Value>) -> ModelReasoningPreference {
    let Some(obj) = value.and_then(Value::as_object) else {
        return ModelReasoningPreference::default();
    };
    let mode = match obj.get("mode") {
        None | Some(Value::Null) => "auto".to_string(),
        Some(other) => py_str_or_empty(Some(other)).trim().to_ascii_lowercase(),
    };
    let mode = if REASONING_MODES.contains(&mode.as_str()) {
        mode
    } else {
        "auto".to_string()
    };
    let effort = match obj.get("effort") {
        Some(Value::String(s)) => {
            let e = s.trim().to_ascii_lowercase();
            if e.is_empty() {
                None
            } else {
                Some(e)
            }
        }
        _ => None,
    };
    ModelReasoningPreference { mode, effort }
}

pub fn get_model_reasoning_from_json(
    raw: Option<&str>,
) -> std::collections::BTreeMap<String, ModelReasoningPreference> {
    let data = parse_preferences_json(raw);
    let mut out = std::collections::BTreeMap::new();
    if let Some(Value::Object(map)) = data.get(PREFERENCES_KEY_MODEL_REASONING) {
        for (raw_ref, value) in map {
            if let Some(r) = normalize_model_ref(Some(&Value::String(raw_ref.clone()))) {
                out.insert(r, normalize_reasoning_preference(Some(value)));
            }
        }
    }
    out
}

pub fn get_timezone_from_preferences_json(raw: Option<&str>) -> Option<String> {
    let data = parse_preferences_json(raw);
    match data.get(PREFERENCES_KEY_TIMEZONE) {
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        _ => None,
    }
}

pub fn merge_preferences_json(
    current_raw: Option<&str>,
    bookmarks: &[RemoteBrowserBookmark],
) -> String {
    let mut data = parse_preferences_json(current_raw);
    data.insert(
        PREFERENCES_KEY_REMOTE_BROWSER_BOOKMARKS.into(),
        Value::Array(
            bookmarks
                .iter()
                .map(|b| json!({"url": b.url, "title": b.title}))
                .collect(),
        ),
    );
    Value::Object(data).to_string()
}

/// `preferred_model`: `None` clears the key (same as Python's `...sentinel` vs value).
pub fn merge_model_preferences_json(
    current_raw: Option<&str>,
    preferred_model: Option<Option<&str>>,
    model_reasoning: Option<&std::collections::BTreeMap<String, ModelReasoningPreference>>,
) -> Result<String, OctopError> {
    let mut data = parse_preferences_json(current_raw);
    if let Some(preferred) = preferred_model {
        match preferred {
            None => {
                data.remove(PREFERENCES_KEY_PREFERRED_MODEL);
            }
            Some(value) => {
                let Some(r) = normalize_model_ref(Some(&Value::String(value.to_string()))) else {
                    return Err(bad_args("invalid preferred_model"));
                };
                data.insert(PREFERENCES_KEY_PREFERRED_MODEL.into(), Value::String(r));
            }
        }
    }
    if let Some(reasoning) = model_reasoning {
        let mut map = Map::new();
        for (r, pref) in reasoning {
            map.insert(
                r.clone(),
                json!({"mode": pref.mode, "effort": pref.effort}),
            );
        }
        data.insert(
            PREFERENCES_KEY_MODEL_REASONING.into(),
            Value::Object(map),
        );
    }
    Ok(Value::Object(data).to_string())
}

fn sidebar_group_name(value: Option<&Value>, builtin: bool) -> Result<Option<String>, OctopError> {
    let Some(value) = value else {
        return if builtin {
            Ok(None)
        } else {
            Err(bad_args("sidebar nav group name is required"))
        };
    };
    if value.is_null() {
        return if builtin {
            Ok(None)
        } else {
            Err(bad_args("sidebar nav group name is required"))
        };
    }
    let Value::String(raw) = value else {
        return Err(bad_args("invalid sidebar nav group name"));
    };
    let name = raw.trim();
    if name.is_empty() {
        return if builtin {
            Ok(None)
        } else {
            Err(bad_args("sidebar nav group name is required"))
        };
    }
    if name.chars().count() > MAX_SIDEBAR_GROUP_NAME
        || name.chars().any(|c| matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(bad_args("invalid sidebar nav group name"));
    }
    Ok(Some(name.to_string()))
}

fn is_custom_group_id(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("c_") else {
        return false;
    };
    let n = rest.len();
    (8..=32).contains(&n) && rest.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// Normalize a sidebar layout. Unknown keys and dangling groups are rejected.
pub fn validate_sidebar_nav(
    value: &Value,
) -> Result<(Vec<SidebarNavGroup>, Vec<SidebarNavItem>), OctopError> {
    let Some(obj) = value.as_object() else {
        return Err(bad_args("invalid sidebar nav layout"));
    };
    let empty = Vec::new();
    let raw_groups = match obj.get("groups") {
        Some(Value::Array(a)) => a,
        None => &empty,
        Some(_) => return Err(bad_args("invalid sidebar nav layout")),
    };
    let raw_items = match obj.get("items") {
        Some(Value::Array(a)) => a,
        None => &empty,
        Some(_) => return Err(bad_args("invalid sidebar nav layout")),
    };
    if raw_groups.len() > MAX_SIDEBAR_GROUPS {
        return Err(bad_args(format!(
            "sidebar nav groups limit is {MAX_SIDEBAR_GROUPS}"
        )));
    }
    let mut groups: Vec<SidebarNavGroup> = Vec::new();
    let mut seen_groups: HashSet<String> = HashSet::new();
    for raw in raw_groups {
        let Some(g) = raw.as_object() else {
            return Err(bad_args("invalid sidebar nav group"));
        };
        let group_id = py_str_or_empty(g.get("id")).trim().to_string();
        let builtin = BUILTIN_SIDEBAR_GROUP_IDS.contains(&group_id.as_str());
        if !builtin && !is_custom_group_id(&group_id) {
            return Err(bad_args("invalid sidebar nav group id"));
        }
        if !seen_groups.insert(group_id.clone()) {
            return Err(bad_args("duplicate sidebar nav group"));
        }
        let name = sidebar_group_name(g.get("name"), builtin)?;
        groups.push(SidebarNavGroup {
            id: group_id,
            name,
        });
    }
    let mut items: Vec<SidebarNavItem> = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();
    for raw in raw_items {
        let Some(it) = raw.as_object() else {
            return Err(bad_args("invalid sidebar nav item"));
        };
        let key = py_str_or_empty(it.get("key")).trim().to_string();
        if !SIDEBAR_NAV_KEYS.contains(&key.as_str()) {
            return Err(bad_args("unknown sidebar nav item"));
        }
        if !seen_keys.insert(key.clone()) {
            return Err(bad_args("duplicate sidebar nav item"));
        }
        let hidden = py_truthy(it.get("hidden"));
        let mut item_group: Option<String> = match it.get("group") {
            Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
            _ => None,
        };
        if hidden {
            item_group = None;
        } else if let Some(g) = &item_group {
            if !seen_groups.contains(g) {
                return Err(bad_args("sidebar nav item group does not exist"));
            }
        }
        items.push(SidebarNavItem {
            key,
            group: item_group,
            hidden,
        });
    }
    Ok((groups, items))
}

pub fn sidebar_nav_to_dict(groups: &[SidebarNavGroup], items: &[SidebarNavItem]) -> Value {
    let mut payload_items: Vec<Value> = Vec::new();
    for item in items {
        let mut row = Map::new();
        row.insert("key".into(), Value::String(item.key.clone()));
        if let Some(g) = &item.group {
            if !g.is_empty() {
                row.insert("group".into(), Value::String(g.clone()));
            }
        }
        if item.hidden {
            row.insert("hidden".into(), Value::Bool(true));
        }
        payload_items.push(Value::Object(row));
    }
    let mut payload_groups: Vec<Value> = Vec::new();
    for group in groups {
        let mut row = Map::new();
        row.insert("id".into(), Value::String(group.id.clone()));
        if let Some(name) = &group.name {
            if !name.is_empty() {
                row.insert("name".into(), Value::String(name.clone()));
            }
        }
        payload_groups.push(Value::Object(row));
    }
    json!({"groups": payload_groups, "items": payload_items})
}

pub fn get_sidebar_nav_from_json(raw: Option<&str>) -> Option<Value> {
    let data = parse_preferences_json(raw);
    let value = data.get(PREFERENCES_KEY_SIDEBAR_NAV)?;
    if value.is_null() {
        return None;
    }
    let (groups, items) = validate_sidebar_nav(value).ok()?;
    Some(sidebar_nav_to_dict(&groups, &items))
}

/// `layout` `None` clears the stored layout.
pub fn merge_sidebar_nav_json(
    current_raw: Option<&str>,
    layout: Option<&Value>,
) -> Result<String, OctopError> {
    let mut data = parse_preferences_json(current_raw);
    match layout {
        None => {
            data.remove(PREFERENCES_KEY_SIDEBAR_NAV);
        }
        Some(layout) => {
            let (groups, items) = validate_sidebar_nav(layout)?;
            data.insert(
                PREFERENCES_KEY_SIDEBAR_NAV.into(),
                sidebar_nav_to_dict(&groups, &items),
            );
        }
    }
    Ok(Value::Object(data).to_string())
}

pub fn get_onboarding_completed_from_json(raw: Option<&str>) -> bool {
    matches!(
        parse_preferences_json(raw).get(PREFERENCES_KEY_ONBOARDING_COMPLETED),
        Some(Value::Bool(true))
    )
}

pub fn merge_onboarding_completed_json(
    current_raw: Option<&str>,
    completed: bool,
) -> String {
    let mut data = parse_preferences_json(current_raw);
    if completed {
        data.insert(
            PREFERENCES_KEY_ONBOARDING_COMPLETED.into(),
            Value::Bool(true),
        );
    } else {
        data.remove(PREFERENCES_KEY_ONBOARDING_COMPLETED);
    }
    Value::Object(data).to_string()
}
