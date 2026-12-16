//! Port of `octop.infra.utils.env_file` (`~/.octop/env` dotenv handling).
//!
//! `apply_env_file` mutates `os.environ` in Python; this crate stays free of
//! process-global mutation and exposes [`parse_env_text`] / [`format_env_file`]
//! plus the overlay helpers. The CLI applies values in its own process.

use crate::pyio;
use regex::Regex;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

fn key_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").unwrap())
}

fn needs_quote_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"[\s#"'\\]"#).unwrap())
}

pub const PROTECTED_EXACT: [&str; 6] = ["HOME", "USER", "USERNAME", "LOGNAME", "SHELL", "PWD"];

/// Web-search tools register at agent construction from these keys.
pub const SEARCH_ENV_KEYS: [&str; 7] = [
    "TAVILY_API_KEY",
    "BRAVE_API_KEY",
    "DEEPSEEK_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_CSE_ID",
    "MOONSHOT_API_KEY",
    "TENCENTCLOUD_WSA_APIKEY",
];

const SHELL_OWNED_ENV_KEYS: [&str; 8] = [
    "OCTOP_DESKTOP_SHELL",
    "OCTOP_SHELL_SHUTDOWN_STDIN",
    "OCTOP_DESKTOP",
    "OCTOP_GREEN_PACKAGES",
    "OCTOP_BIND_HOST",
    "OCTOP_PORT",
    "OCTOP_HOME",
    "PYTHONNOUSERSITE",
];

const SHELL_POLICY_ENV_KEYS: [&str; 1] = ["OCTOP_REQUIRE_SETUP_PASSWORD"];

pub fn env_file_path(root: &Path) -> PathBuf {
    root.join("env")
}

/// True when *line* is a new `KEY=` entry, not a quoted continuation.
fn looks_like_assignment(line: &str) -> bool {
    let mut raw = line.trim();
    if raw.is_empty() || raw.starts_with('#') {
        return false;
    }
    if let Some(rest) = raw.strip_prefix("export ") {
        raw = rest.trim();
    }
    let Some((key, _)) = raw.split_once('=') else {
        return false;
    };
    key_re().is_match(key.trim())
}

/// Python `str.splitlines()` (keeps no line terminators; trailing empty line
/// is not produced).
fn py_splitlines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut iter = text.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        let is_break = matches!(
            ch,
            '\n' | '\r'
                | '\u{0b}'
                | '\u{0c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if is_break {
            out.push(&text[start..idx]);
            if ch == '\r' {
                if let Some(&(_, '\n')) = iter.peek() {
                    iter.next();
                }
            }
            start = idx + ch.len_utf8();
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// Parse dotenv text, honouring multi-line quoted values and the quote style
/// written by [`format_env_file`].
pub fn parse_env_text(text: &str) -> Vec<(String, String)> {
    // Insertion-ordered: updating an existing key replaces its value in place.
    let mut out: Vec<(String, String)> = Vec::new();
    let lines = py_splitlines(text);
    let mut index = 0usize;
    while index < lines.len() {
        let mut line = lines[index].trim().to_string();
        index += 1;
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("export ") {
            line = rest.trim().to_string();
        }
        let Some((key_part, value_part)) = line.split_once('=') else {
            continue;
        };
        let key = key_part.trim().to_string();
        if key.is_empty() || !key_re().is_match(&key) {
            continue;
        }
        let mut value = value_part.trim().to_string();
        let first_char = value.chars().next();
        if matches!(first_char, Some('"') | Some('\'')) {
            let quote = first_char.unwrap();
            let tail = &value[quote.len_utf8()..];
            if !tail.contains(quote) {
                while index < lines.len() && !value[quote.len_utf8()..].contains(quote) {
                    if looks_like_assignment(lines[index]) {
                        break;
                    }
                    value = format!("{}\n{}", value, lines[index]);
                    index += 1;
                }
                value = value.trim().to_string();
            }
        }
        if value.chars().count() >= 2 {
            let first = value.chars().next().unwrap();
            let last = value.chars().last().unwrap();
            if first == last && (first == '"' || first == '\'') {
                let quote = first;
                let inner = &value[first.len_utf8()..value.len() - last.len_utf8()];
                let mut decoded = inner.to_string();
                if quote == '"' && decoded.contains('\\') {
                    let mut unescaped = String::with_capacity(decoded.len());
                    let chars: Vec<char> = decoded.chars().collect();
                    let mut i = 0;
                    while i < chars.len() {
                        let c = chars[i];
                        if c == '\\'
                            && i + 1 < chars.len()
                            && (chars[i + 1] == '"' || chars[i + 1] == '\\')
                        {
                            unescaped.push(chars[i + 1]);
                            i += 2;
                        } else {
                            unescaped.push(c);
                            i += 1;
                        }
                    }
                    decoded = unescaped;
                }
                value = decoded;
            }
        }
        if let Some(slot) = out.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = value;
        } else {
            out.push((key, value));
        }
    }
    out
}

pub fn load_env_file(path: &Path) -> Vec<(String, String)> {
    match pyio::read_text(path) {
        Ok(text) => parse_env_text(&text),
        Err(_) => Vec::new(),
    }
}

/// Stable sorted rendering with quoting when the value needs it.
pub fn format_env_file(values: &[(String, String)]) -> String {
    let mut sorted: Vec<&(String, String)> = values.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut lines: Vec<String> = Vec::new();
    for (key, val) in sorted {
        if !key_re().is_match(key) {
            continue;
        }
        if val.is_empty() {
            lines.push(format!("{key}="));
        } else if needs_quote_re().is_match(val) {
            let escaped = val.replace('\\', "\\\\").replace('"', "\\\"");
            lines.push(format!("{key}=\"{escaped}\""));
        } else {
            lines.push(format!("{key}={val}"));
        }
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", lines.join("\n"))
    }
}

pub fn save_env_file(path: &Path, values: &[(String, String)]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    pyio::write_text(path, &format_env_file(values))
}

/// Mirrors `apply_env_file_replace`: apply the saved file to the process
/// environment and drop non-shell-owned keys that left the file.
pub fn apply_env_file_replace(path: &Path, previous: &[(String, String)]) -> Vec<(String, String)> {
    let desktop = desktop_shell_enabled();
    let values = load_env_file(path);
    for (key, _) in previous {
        if !values.iter().any(|(k, _)| k == key) && !shell_owned_env_key(key, desktop) {
            std::env::remove_var(key);
        }
    }
    for (key, value) in &values {
        if shell_owned_env_key(key, desktop) {
            continue;
        }
        std::env::set_var(key, value);
    }
    values
}

/// True when `OCTOP_DESKTOP_SHELL` marks a shell-owned sidecar process.
pub fn desktop_shell_enabled() -> bool {
    let raw = std::env::var("OCTOP_DESKTOP_SHELL").unwrap_or_default();
    matches!(
        raw.trim().to_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Mirrors `octop.infra.desktop.shell_owned_env_key`.
pub fn shell_owned_env_key(key: &str, desktop_shell: bool) -> bool {
    if SHELL_OWNED_ENV_KEYS.contains(&key) {
        return true;
    }
    desktop_shell && SHELL_POLICY_ENV_KEYS.contains(&key)
}

/// True when any web-search env key changed between two snapshots.
pub fn search_env_changed(previous: &[(String, String)], new: &[(String, String)]) -> bool {
    let get = |list: &[(String, String)], key: &str| -> String {
        list.iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    SEARCH_ENV_KEYS
        .iter()
        .any(|key| get(previous, key) != get(new, key))
}

/// Mirrors `_is_protected_env_key`.
pub fn is_protected_env_key(key: &str) -> bool {
    PROTECTED_EXACT.contains(&key) || key.starts_with("OCTOP_")
}

fn py_str_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        other => other.to_string(),
    }
}

/// Fold Admin env into an MCP stdio spec (spec env wins; protected keys skipped).
pub fn overlay_stdio_spec_env(
    spec: &Map<String, Value>,
    global_env: &[(String, String)],
) -> Map<String, Value> {
    let transport = match spec.get("transport") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => py_str_value(other),
    };
    if transport.to_lowercase() != "stdio" {
        return spec.clone();
    }
    let existing: Map<String, Value> = match spec.get("env") {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    };
    let mut merged = Map::new();
    for (k, v) in global_env {
        if !is_protected_env_key(k) {
            merged.insert(k.clone(), Value::String(v.clone()));
        }
    }
    for (k, v) in &existing {
        merged.insert(k.clone(), Value::String(py_str_value(v)));
    }
    let mut out = spec.clone();
    out.insert("env".into(), Value::Object(merged));
    out
}

/// Apply [`overlay_stdio_spec_env`] to every stdio entry in `configs`.
pub fn overlay_stdio_mcp_configs(
    configs: &Map<String, Value>,
    global_env: &[(String, String)],
) -> Map<String, Value> {
    if configs.is_empty() {
        return Map::new();
    }
    if global_env.is_empty() {
        return configs.clone();
    }
    let mut out = Map::new();
    for (name, spec) in configs {
        match spec {
            Value::Object(m) => {
                out.insert(
                    name.clone(),
                    Value::Object(overlay_stdio_spec_env(m, global_env)),
                );
            }
            other => {
                out.insert(name.clone(), other.clone());
            }
        }
    }
    out
}

/// Sorted `key` / `value` items, matching `list_env_items`.
pub fn list_env_items(path: &Path) -> Vec<Value> {
    let mut items = load_env_file(path);
    items.sort_by(|a, b| a.0.cmp(&b.0));
    items
        .into_iter()
        .map(|(k, v)| {
            let mut m = Map::new();
            m.insert("key".into(), Value::String(k));
            m.insert("value".into(), Value::String(v));
            Value::Object(m)
        })
        .collect()
}
