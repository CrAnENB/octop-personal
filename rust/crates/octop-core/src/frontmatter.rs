//! Port of `octop.infra.utils.frontmatter` (YAML frontmatter for markdown).
//!
//! YAML parsing uses `serde_yaml` (YAML 1.2) plus a pre-pass that resolves the
//! YAML 1.1 boolean literals PyYAML's `safe_load` accepts (`yes/no/on/off` in
//! their cased forms). Quoted scalars are left untouched.

use serde_json::{Map, Value};
use std::borrow::Cow;

const BOM: char = '\u{feff}';

fn without_bom(text: &str) -> &str {
    text.strip_prefix(BOM).unwrap_or(text)
}

/// Locate the frontmatter block; returns `(start, end)` byte offsets where
/// `start` is the opening `---` line and `end` is past the closing `\n---`.
fn find_frontmatter(text: &str) -> Option<(usize, usize)> {
    let start: usize = if text.starts_with("---\n") || text.starts_with("---\r\n") {
        0
    } else {
        let bytes = text.as_bytes();
        let mut idx = 0usize;
        let mut found = None;
        while idx < text.len() {
            let nxt = match text[idx..].find('\n') {
                Some(rel) => idx + rel,
                None => text.len(),
            };
            let line = text[idx..nxt].trim();
            if line == "---" {
                found = Some(idx);
                break;
            }
            if line.starts_with("<!--") {
                let close = idx + text[idx..].find("-->")?;
                idx = close + 3;
                if idx < text.len() && bytes[idx] == b'\n' {
                    idx += 1;
                }
                continue;
            }
            if line.is_empty() {
                idx = nxt + 1;
                continue;
            }
            return None;
        }
        found?
    };

    let rest = &text[start + 3..];
    let end_marker = rest.find("\n---")?;
    Some((start, start + 3 + end_marker + 4))
}

fn yaml_to_json(v: &serde_yaml::Value) -> Option<Value> {
    Some(match v {
        serde_yaml::Value::Null => Value::Null,
        serde_yaml::Value::Bool(b) => Value::Bool(*b),
        serde_yaml::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Number(i.into())
            } else if let Some(u) = n.as_u64() {
                Value::Number(u.into())
            } else {
                let f = n.as_f64()?;
                serde_json::Number::from_f64(f).map(Value::Number)?
            }
        }
        serde_yaml::Value::String(s) => Value::String(s.clone()),
        serde_yaml::Value::Sequence(seq) => {
            let mut out = Vec::with_capacity(seq.len());
            for item in seq {
                out.push(yaml_to_json(item)?);
            }
            Value::Array(out)
        }
        serde_yaml::Value::Mapping(map) => {
            let mut out = Map::new();
            for (k, val) in map {
                let key = match k {
                    serde_yaml::Value::String(s) => s.clone(),
                    other => serde_yaml::to_string(other).ok()?.trim().to_string(),
                };
                out.insert(key, yaml_to_json(val)?);
            }
            Value::Object(out)
        }
        serde_yaml::Value::Tagged(tagged) => yaml_to_json(&tagged.value)?,
    })
}

/// Rewrite PyYAML 1.1 boolean literals outside quotes to YAML 1.2 `true`/`false`.
/// Only whole bare tokens are touched; quoted scalars keep their text.
fn yaml_11_bools(raw: &str) -> Cow<'_, str> {
    let is_bool = |w: &str| match w {
        "yes" | "Yes" | "YES" | "on" | "On" | "ON" => Some("true"),
        "no" | "No" | "NO" | "off" | "Off" | "OFF" => Some("false"),
        _ => None,
    };
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let mut changed = false;
    while let Some(c) = chars.next() {
        if c == '\'' || c == '"' {
            let quote = c;
            out.push(c);
            while let Some(q) = chars.next() {
                out.push(q);
                if q == '\\' && quote == '"' {
                    if let Some(esc) = chars.next() {
                        out.push(esc);
                    }
                } else if q == quote {
                    if quote == '\'' && chars.peek() == Some(&'\'') {
                        out.push(chars.next().unwrap());
                    } else {
                        break;
                    }
                }
            }
            continue;
        }
        if c.is_ascii_alphabetic() {
            let mut word = String::new();
            word.push(c);
            while let Some(&n) = chars.peek() {
                if n.is_ascii_alphabetic() {
                    word.push(n);
                    chars.next();
                } else {
                    break;
                }
            }
            if let Some(repl) = is_bool(&word) {
                out.push_str(repl);
                changed = true;
            } else {
                out.push_str(&word);
            }
            continue;
        }
        out.push(c);
    }
    if changed {
        Cow::Owned(out)
    } else {
        Cow::Borrowed(raw)
    }
}

fn yaml_safe_load(raw: &str) -> Option<Value> {
    if raw.trim().is_empty() {
        return Some(Value::Null);
    }
    match serde_yaml::from_str::<serde_yaml::Value>(yaml_11_bools(raw).as_ref()) {
        Ok(v) => yaml_to_json(&v),
        Err(_) => None,
    }
}

/// Split markdown with optional `---` YAML frontmatter.
///
/// Returns `(metadata, body)`. Malformed frontmatter is treated as
/// no-frontmatter (the file is its own body); a single leading BOM is ignored.
pub fn parse_frontmatter(text: &str) -> (Map<String, Value>, String) {
    let text = without_bom(text);
    let Some((start, end)) = find_frontmatter(text) else {
        return (Map::new(), text.to_string());
    };
    let raw = &text[start + 3..end - 4];
    let body = text[end..].trim_start_matches('\n').to_string();
    match yaml_safe_load(raw) {
        Some(Value::Object(meta)) => (meta, body),
        Some(Value::Null) => (Map::new(), body),
        _ => (Map::new(), text.to_string()),
    }
}

/// True when the file contains a YAML frontmatter fence.
pub fn is_agent_file(text: &str) -> bool {
    find_frontmatter(without_bom(text)).is_some()
}
