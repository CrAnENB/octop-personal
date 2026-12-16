//! Per-expert files and tool settings — personal edition.
//!
//! Ported from upstream `api/routers/agent_files.py` and `agent_tools.py`.
//! Files live under `<OCTOP_HOME>/agents/<expert_id>/`:
//! `MEMORY.md`, `USER.md`, `HEARTBEAT.json`, `daily/YYYY-MM-DD.md`.
//! Tool settings are a per-expert denylist of built-in tools + plugin flags.

use crate::personal::personal_root;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

const DAILY_RE_LEN: usize = 13; // "YYYY-MM-DD.md" = 13 chars (ASCII)

#[derive(Debug, Clone)]
pub struct FileError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}
impl FileError {
    fn new(code: &'static str, status: u16, message: impl Into<String>) -> Self {
        Self { code, status, message: message.into() }
    }
}
type FResult<T> = Result<T, FileError>;

fn workspace(expert_id: &str) -> FResult<PathBuf> {
    if expert_id.is_empty() || expert_id.len() > 64 || expert_id.contains(['/', '\\', '.', ':']) {
        return Err(FileError::new("AGENT_ID_INVALID", 400, "专家 id 无效"));
    }
    let dir = personal_root().join("agents").join(expert_id);
    fs::create_dir_all(dir.join("daily")).map_err(|e| FileError::new("AGENT_IO", 500, e.to_string()))?;
    Ok(dir)
}

fn safe_file(expert_id: &str, name: &str) -> FResult<PathBuf> {
    // Allow a single dot for extensions (MEMORY.md), but reject path segments.
    if name.contains(['/', '\\', ':']) || name.starts_with('.') || name.contains("..")
        || name.is_empty() || name.len() > 128
    {
        return Err(FileError::new("AGENT_FILE_INVALID", 400, "文件名无效"));
    }
    Ok(workspace(expert_id)?.join(name))
}

fn read_text(path: &Path) -> FResult<(String, bool)> {
    match fs::read_to_string(path) {
        Ok(s) => Ok((s, true)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((String::new(), false)),
        Err(e) => Err(FileError::new("AGENT_IO", 500, e.to_string())),
    }
}

fn write_text(path: &Path, content: &str) -> FResult<()> {
    if content.chars().count() > 200_000 {
        return Err(FileError::new("AGENT_FILE_TOO_LARGE", 400, "文档内容过大（上限 20 万字符）"));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| FileError::new("AGENT_IO", 500, e.to_string()))?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, content).map_err(|e| FileError::new("AGENT_IO", 500, e.to_string()))?;
    fs::rename(&tmp, path).map_err(|e| FileError::new("AGENT_IO", 500, e.to_string()))
}

fn to_result(r: FResult<Value>) -> Value {
    match r {
        Ok(v) => v,
        Err(e) => json!({ "ok": false, "error": e.code, "message": e.message }),
    }
}

fn doc_get(expert_id: &str, name: &str, key: &str) -> FResult<Value> {
    let (content, exists) = read_text(&safe_file(expert_id, name)?)?;
    Ok(json!({ "ok": true, key: content, "exists": exists }))
}

fn doc_put(expert_id: &str, name: &str, content: &str) -> FResult<Value> {
    write_text(&safe_file(expert_id, name)?, content)?;
    Ok(json!({ "ok": true }))
}

pub fn get_strong_memory(expert_id: &str) -> Value {
    to_result(doc_get(expert_id, "MEMORY.md", "content"))
}
pub fn put_strong_memory(expert_id: &str, content: &str) -> Value {
    to_result(doc_put(expert_id, "MEMORY.md", content))
}
pub fn get_user_profile(expert_id: &str) -> Value {
    to_result(doc_get(expert_id, "USER.md", "content"))
}
pub fn put_user_profile(expert_id: &str, content: &str) -> Value {
    to_result(doc_put(expert_id, "USER.md", content))
}

const HEARTBEAT_DEFAULT: &str = "每 30 分钟检查一次待办；仅在有重要事项时主动提醒用户。";

pub fn get_heartbeat(expert_id: &str) -> Value {
    let r = (|| -> FResult<Value> {
        let (content, exists) = read_text(&safe_file(expert_id, "HEARTBEAT.md")?)?;
        Ok(json!({
            "ok": true,
            "enabled": exists,
            "instruction": if content.is_empty() { HEARTBEAT_DEFAULT } else { &content },
            "interval_minutes": 30,
        }))
    })();
    to_result(r)
}

pub fn put_heartbeat(expert_id: &str, body: &Value) -> Value {
    let r = (|| -> FResult<Value> {
        let enabled = body.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let path = safe_file(expert_id, "HEARTBEAT.md")?;
        if enabled {
            let instruction = body.get("instruction").and_then(Value::as_str).unwrap_or(HEARTBEAT_DEFAULT);
            write_text(&path, instruction)?;
        } else if path.exists() {
            fs::remove_file(&path).map_err(|e| FileError::new("AGENT_IO", 500, e.to_string()))?;
        }
        Ok(json!({ "ok": true, "enabled": enabled }))
    })();
    to_result(r)
}

fn valid_daily(filename: &str) -> bool {
    if filename.len() != DAILY_RE_LEN || !filename.ends_with(".md") { return false; }
    let date = &filename[..10];
    let b = date.as_bytes();
    b[4] == b'-' && b[7] == b'-'
        && b.iter().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

pub fn list_daily(expert_id: &str) -> Value {
    let r = (|| -> FResult<Value> {
        let dir = workspace(expert_id)?.join("daily");
        let mut names: Vec<String> = match fs::read_dir(&dir) {
            Ok(rd) => rd.filter_map(|e| e.ok())
                .filter_map(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    if valid_daily(&n) { Some(n) } else { None }
                })
                .collect(),
            Err(_) => Vec::new(),
        };
        names.sort();
        names.reverse();
        Ok(json!({ "ok": true, "files": names }))
    })();
    to_result(r)
}

pub fn read_daily(expert_id: &str, filename: &str) -> Value {
    let r = (|| -> FResult<Value> {
        if !valid_daily(filename) {
            return Err(FileError::new("AGENT_DAILY_INVALID", 400, "每日记忆文件名须为 YYYY-MM-DD.md"));
        }
        let dir = workspace(expert_id)?.join("daily");
        let (content, exists) = read_text(&dir.join(filename))?;
        Ok(json!({ "ok": true, "filename": filename, "content": content, "exists": exists }))
    })();
    to_result(r)
}

pub fn delete_daily(expert_id: &str, filename: &str) -> Value {
    let r = (|| -> FResult<Value> {
        if !valid_daily(filename) {
            return Err(FileError::new("AGENT_DAILY_INVALID", 400, "每日记忆文件名须为 YYYY-MM-DD.md"));
        }
        let path = workspace(expert_id)?.join("daily").join(filename);
        if path.exists() {
            fs::remove_file(&path).map_err(|e| FileError::new("AGENT_IO", 500, e.to_string()))?;
        }
        Ok(json!({ "ok": true }))
    })();
    to_result(r)
}

fn tools_file(expert_id: &str) -> FResult<PathBuf> {
    Ok(workspace(expert_id)?.join("tools.json"))
}

fn default_tools() -> Value {
    json!({
        "disabled_builtin": [],
        "plugins": {},
    })
}

pub fn get_tool_settings(expert_id: &str) -> Value {
    let r = (|| -> FResult<Value> {
        let path = tools_file(expert_id)?;
        let cfg = fs::read_to_string(&path).ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or_else(default_tools);
        Ok(json!({ "ok": true, "settings": cfg }))
    })();
    to_result(r)
}

pub fn put_tool_settings(expert_id: &str, body: &Value) -> Value {
    let r = (|| -> FResult<Value> {
        let mut cfg = body.clone();
        if cfg.get("disabled_builtin").is_none() { cfg["disabled_builtin"] = json!([]); }
        if cfg.get("plugins").is_none() { cfg["plugins"] = json!({}); }
        let path = tools_file(expert_id)?;
        write_text(&path, &serde_json::to_string_pretty(&cfg).unwrap_or_default())?;
        Ok(json!({ "ok": true, "settings": cfg }))
    })();
    to_result(r)
}

pub fn patch_tool(expert_id: &str, tool: &str, enabled: bool) -> Value {
    let r = (|| -> FResult<Value> {
        if tool.is_empty() || tool.len() > 80 { return Err(FileError::new("AGENT_TOOL_INVALID", 400, "工具名无效")); }
        let path = tools_file(expert_id)?;
        let mut cfg = fs::read_to_string(&path).ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or_else(default_tools);
        let disabled = cfg.get("disabled_builtin").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut list: Vec<String> = disabled.iter().filter_map(Value::as_str).map(str::to_string).collect();
        if !enabled && !list.iter().any(|x| x == tool) { list.push(tool.to_string()); }
        if enabled { list.retain(|x| x != tool); }
        cfg["disabled_builtin"] = json!(list);
        write_text(&path, &serde_json::to_string_pretty(&cfg).unwrap_or_default())?;
        Ok(json!({ "ok": true, "tool": tool, "enabled": enabled, "settings": cfg }))
    })();
    to_result(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT_TEST_ID: AtomicUsize = AtomicUsize::new(0);

    // Unique per process + call so parallel cargo test runs never share a
    // directory under personal_root()/agents/.
    fn unique_expert_id(prefix: &str) -> String {
        let n = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("{}_{}_{}_{}", prefix, std::process::id(), n, nanos)
    }

    struct DirGuard(PathBuf);
    impl Drop for DirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn daily_filename_validation() {
        assert!(valid_daily("2026-12-15.md"));
        assert!(!valid_daily("2026-12-15.md.bak"));
        assert!(!valid_daily("../2026-12-15.md"));
        assert!(!valid_daily("2026/12/15.md"));
        assert!(!valid_daily("abcdefghij.md"));
    }

    #[test]
    fn expert_id_rejects_traversal() {
        assert!(workspace("../evil").is_err());
        assert!(workspace("a/b").is_err());
        let ok_id = unique_expert_id("__test_ok_id");
        let dir = workspace(&ok_id).expect("valid id must be accepted");
        let _guard = DirGuard(dir);
    }

    #[test]
    fn tool_patch_toggles_denylist() {
        let ed = unique_expert_id("__test_expert_files");
        let dir = workspace(&ed).expect("test workspace");
        let _guard = DirGuard(dir);
        let _ = put_tool_settings(&ed, &json!({}));
        let off = patch_tool(&ed, "web_search", false);
        assert_eq!(off["ok"], true);
        assert!(off["settings"]["disabled_builtin"].as_array().unwrap().iter().any(|x| x == "web_search"));
        let on = patch_tool(&ed, "web_search", true);
        assert!(on["settings"]["disabled_builtin"].as_array().unwrap().is_empty());
    }
}
