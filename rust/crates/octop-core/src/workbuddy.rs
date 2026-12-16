//! Import local WorkBuddy conversations into the personal edition.
//!
//! WorkBuddy keeps its conversation index in `~/.workbuddy/workbuddy.db`
//! (table `sessions`) and the transcript bodies as JSONL files under
//! `~/.workbuddy/projects/<encoded-cwd>/<session-id>.jsonl`. This module reads
//! both read-only (the database is copied to a temp directory first so a live
//! WorkBuddy process never blocks us and we never touch its WAL), converts
//! the transcript into the message shape the personal UI stores in
//! `localStorage`, and returns sessions ready to be written by the client.

use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_SESSIONS_RETURNED: usize = 200;
const MAX_MESSAGES_PER_SESSION: usize = 200;
const MAX_MESSAGE_CHARS: usize = 16_000;
const MAX_TOTAL_CHARS: usize = 240_000;
const INTERNAL_PROMPT_PREFIXES: &[&str] = &[
    "Please continue with the conversation based on the summarized context above",
    "<conversation_history_summary>",
    "<cb_summary>",
];

fn home_dir() -> PathBuf {
    std::env::var("USERPROFILE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Root of the local WorkBuddy data. `OCTOP_WORKBUDDY_DIR` overrides it
/// (used by tests to point at a fixture directory).
pub fn workbuddy_root() -> PathBuf {
    match std::env::var("OCTOP_WORKBUDDY_DIR") {
        Ok(raw) if !raw.trim().is_empty() => PathBuf::from(raw.trim()),
        _ => home_dir().join(".workbuddy"),
    }
}

fn db_path(root: &Path) -> PathBuf {
    root.join("workbuddy.db")
}

fn projects_dir(root: &Path) -> PathBuf {
    root.join("projects")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ───────────────────────────── database ─────────────────────────────

/// Temp copy of the SQLite database (+ WAL/SHM) so the live WorkBuddy
/// process is never locked and un-checkpointed WAL pages are visible.
struct TempDb {
    dir: PathBuf,
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn open_readonly_copy(root: &Path) -> Result<(TempDb, Connection), String> {
    let src_db = db_path(root);
    if !src_db.is_file() {
        return Err(format!("未找到 WorkBuddy 数据库：{}", src_db.display()));
    }
    let tmp_dir = std::env::temp_dir().join(format!("octop-wb-{}-{}", std::process::id(), now_ms()));
    fs::create_dir_all(&tmp_dir).map_err(|e| format!("创建临时目录失败：{e}"))?;
    let dst_db = tmp_dir.join("workbuddy.db");
    for (suffix, name) in [
        ("", "workbuddy.db"),
        ("-wal", "workbuddy.db-wal"),
        ("-shm", "workbuddy.db-shm"),
    ] {
        let src = if suffix.is_empty() {
            src_db.clone()
        } else {
            PathBuf::from(format!("{}{}", src_db.display(), suffix))
        };
        if src.is_file() {
            let dst = tmp_dir.join(name);
            if let Err(e) = fs::copy(&src, &dst) {
                if suffix.is_empty() {
                    let _ = fs::remove_dir_all(&tmp_dir);
                    return Err(format!("复制 WorkBuddy 数据库失败：{e}"));
                }
                // WAL/SHM are optional; carry on without them if locked.
            }
        }
    }
    let conn = Connection::open_with_flags(
        &dst_db,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| {
        let _ = fs::remove_dir_all(&tmp_dir);
        format!("打开 WorkBuddy 数据库失败：{e}")
    })?;
    Ok((TempDb { dir: tmp_dir }, conn))
}

fn table_columns(conn: &Connection, table: &str) -> Vec<String> {
    let mut cols = Vec::new();
    let sql = format!("PRAGMA table_info({table})");
    if let Ok(mut stmt) = conn.prepare(&sql) {
        if let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(1)) {
            for name in rows.flatten() {
                cols.push(name);
            }
        }
    }
    cols
}

// ───────────────────────────── transcript index ─────────────────────────────

/// Map `<session-id>` → transcript file path under `projects/`.
fn index_transcripts(root: &Path) -> HashMap<String, (PathBuf, u64)> {
    let mut map = HashMap::new();
    let dir = projects_dir(root);
    let Ok(entries) = fs::read_dir(&dir) else {
        return map;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Ok(files) = fs::read_dir(&path) else {
            continue;
        };
        for file in files.flatten() {
            let fpath = file.path();
            if fpath.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(stem) = fpath.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let size = file.metadata().map(|m| m.len()).unwrap_or(0);
            map.insert(stem.to_string(), (fpath, size));
        }
    }
    map
}

fn session_rows(root: &Path) -> Result<Vec<Value>, String> {
    let (_tmp, conn) = open_readonly_copy(root)?;
    let cols = table_columns(&conn, "sessions");
    if cols.is_empty() {
        return Err("WorkBuddy 数据库中没有 sessions 表".into());
    }
    let pick = |name: &str, fallback: &str| {
        if cols.iter().any(|c| c == name) {
            name.to_string()
        } else {
            fallback.to_string()
        }
    };
    let title_expr = format!(
        "COALESCE(NULLIF(TRIM({}), ''), NULLIF(TRIM({}), ''), '')",
        if cols.iter().any(|c| c == "custom_title") { "custom_title" } else { "title" },
        pick("title", "''"),
    );
    let updated_expr = if cols.iter().any(|c| c == "updated_at") {
        "COALESCE(updated_at, last_activity_at, created_at, 0)"
    } else {
        "0"
    };
    let where_expr = if cols.iter().any(|c| c == "deleted_at") {
        "WHERE deleted_at IS NULL"
    } else {
        ""
    };
    let created_expr = if cols.iter().any(|c| c == "created_at") { "created_at" } else { "NULL" };
    let model_expr = if cols.iter().any(|c| c == "model") { "model" } else { "NULL" };
    let cwd_expr = if cols.iter().any(|c| c == "cwd") { "cwd" } else { "NULL" };
    let status_expr = if cols.iter().any(|c| c == "status") { "status" } else { "NULL" };
    let sql = format!(
        "SELECT id, {title_expr}, {cwd_expr}, {model_expr}, {created_expr}, {updated_expr}, {status_expr} \
         FROM sessions {where_expr} ORDER BY {updated_expr} DESC LIMIT {MAX_SESSIONS_RETURNED}"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| format!("读取 WorkBuddy 会话失败：{e}"))?;
    let rows = stmt
        .query_map([], |row| {
            let id: Option<String> = row.get(0)?;
            let title: Option<String> = row.get(1)?;
            let cwd: Option<String> = row.get(2)?;
            let model: Option<String> = row.get(3)?;
            let created: Option<i64> = row.get(4).ok();
            let updated: Option<i64> = row.get(5).ok();
            let status: Option<String> = row.get(6)?;
            Ok((id, title, cwd, model, created, updated, status))
        })
        .map_err(|e| format!("读取 WorkBuddy 会话失败：{e}"))?;
    let mut out = Vec::new();
    for row in rows.flatten() {
        let (id, title, cwd, model, created, updated, status) = row;
        let Some(id) = id.filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        let ts = |v: Option<i64>| -> u64 {
            match v {
                Some(n) if n > 0 => {
                    if n > 10_000_000_000 {
                        n as u64
                    } else {
                        (n as u64) * 1000
                    }
                }
                _ => 0,
            }
        };
        out.push(json!({
            "id": id,
            "title": title.unwrap_or_default(),
            "cwd": cwd.unwrap_or_default(),
            "model": model.unwrap_or_default(),
            "status": status.unwrap_or_default(),
            "createdAt": ts(created),
            "updatedAt": ts(updated),
        }));
    }
    Ok(out)
}

/// Summary of the local WorkBuddy data source for the transfer dialog.
pub fn status() -> Value {
    let root = workbuddy_root();
    let db = db_path(&root);
    let projects = projects_dir(&root);
    let mut sessions_total = 0usize;
    let mut error: Option<String> = None;
    match session_rows(&root) {
        Ok(rows) => sessions_total = rows.len(),
        Err(e) => error = Some(e),
    }
    let index = index_transcripts(&root);
    json!({
        "ok": error.is_none(),
        "dir": root.display().to_string(),
        "db_path": db.display().to_string(),
        "db_exists": db.is_file(),
        "projects_exists": projects.is_dir(),
        "sessions": sessions_total,
        "transcripts": index.len(),
        "error": error,
    })
}

/// List WorkBuddy sessions with their transcript availability and size.
pub fn list_sessions() -> Result<Value, String> {
    let root = workbuddy_root();
    let rows = session_rows(&root)?;
    let index = index_transcripts(&root);
    let sessions: Vec<Value> = rows
        .into_iter()
        .map(|mut row| {
            let id = row.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            let (file, size) = match index.get(&id) {
                Some((path, size)) => (path.display().to_string(), *size),
                None => (String::new(), 0),
            };
            if let Some(map) = row.as_object_mut() {
                map.insert("hasFile".into(), json!(!file.is_empty() && size > 0));
                map.insert("file".into(), json!(file));
                map.insert("sizeBytes".into(), json!(size));
                map.insert("importId".into(), json!(format!("wb:{id}")));
            }
            row
        })
        .collect();
    Ok(json!({
        "ok": true,
        "dir": root.display().to_string(),
        "count": sessions.len(),
        "sessions": sessions,
    }))
}

// ───────────────────────────── transcript parsing ─────────────────────────────

fn strip_blocks(text: &str, open: &str, close: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(open) {
        out.push_str(&rest[..start]);
        let after = &rest[start + open.len()..];
        match after.find(close) {
            Some(end) => rest = &after[end + close.len()..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Strip every `<system-reminder ...>…</system-reminder>` block (the opening
/// tag may carry attributes).
fn strip_system_reminders(text: &str) -> String {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(r"(?s)<system-reminder[^>]*>.*?</system-reminder>").expect("valid regex")
    });
    re.replace_all(text, "").to_string()
}

fn collect_user_queries(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("<user_query>") {
        let after = &rest[start + "<user_query>".len()..];
        match after.find("</user_query>") {
            Some(end) => {
                let q = after[..end].trim();
                if !q.is_empty() {
                    out.push(q.to_string());
                }
                rest = &after[end + "</user_query>".len()..];
            }
            None => break,
        }
    }
    out
}

/// Remove harness placeholder lines (`(.*?)`, `<omitted />`) that some
/// replayed user messages carry verbatim.
fn drop_placeholder_lines(text: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut blank_run = 0usize;
    for line in text.lines() {
        let t = line.trim();
        if t == "(.*?)" || t == "<omitted />" {
            continue;
        }
        if t.is_empty() {
            blank_run += 1;
            if blank_run > 1 {
                continue;
            }
            // Do not start the text with blank lines.
            if out.is_empty() {
                continue;
            }
        } else {
            blank_run = 0;
        }
        out.push(line);
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    out.join("\n").trim().to_string()
}

fn clean_user_text(text: &str) -> String {
    let stripped = strip_system_reminders(text);
    let stripped = strip_blocks(&stripped, "<conversation_history_summary>", "</conversation_history_summary>");
    let stripped = strip_blocks(&stripped, "<cb_summary>", "</cb_summary>");
    drop_placeholder_lines(&stripped)
}

/// Turn the raw content blocks of a WorkBuddy message into personal-edition
/// message text, dropping internal harness wrappers.
fn message_text(role: &str, blocks: &[Value]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for block in blocks {
        let kind = block.get("type").and_then(Value::as_str).unwrap_or("");
        if let Some(text) = block.get("text").and_then(Value::as_str) {
            if !text.trim().is_empty() {
                parts.push(text.to_string());
            }
            continue;
        }
        match kind {
            "image_blob_ref" => parts.push("[图片]".into()),
            _ => {}
        }
    }
    let raw = parts.join("\n");
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if role == "user" {
        let queries = collect_user_queries(trimmed);
        let text = if !queries.is_empty() {
            clean_user_text(&queries.join("\n\n"))
        } else {
            clean_user_text(trimmed)
        };
        if text.is_empty() {
            return String::new();
        }
        if INTERNAL_PROMPT_PREFIXES
            .iter()
            .any(|p| text.starts_with(p))
        {
            return String::new();
        }
        if text.starts_with("</conversation_history_summary>")
            || text.starts_with("</cb_summary>")
        {
            return String::new();
        }
        text
    } else {
        // Assistant side: harness summaries are not real answers.
        clean_user_text(trimmed)
    }
}

fn truncate_chars(text: &str, max: usize) -> (String, bool) {
    if text.chars().count() <= max {
        return (text.to_string(), false);
    }
    let mut out: String = text.chars().take(max).collect();
    out.push_str("\n\n…（内容过长，已截断）");
    (out, true)
}

struct Transcript {
    title: String,
    messages: Vec<Value>,
    total: usize,
    truncated: bool,
}

fn parse_transcript(path: &Path) -> Result<Transcript, String> {
    let file = File::open(path).map_err(|e| format!("打开会话记录失败：{e}"))?;
    let reader = BufReader::with_capacity(256 * 1024, file);
    let mut title = String::new();
    let mut messages: Vec<Value> = Vec::new();
    let mut total = 0usize;
    let mut truncated = false;
    for line in reader.lines() {
        let Ok(line) = line else { continue };
        if line.trim().is_empty() {
            continue;
        }
        // Cheap pre-filter: only `message` and `ai-title` lines matter.
        let is_message = line.contains("\"type\":\"message\"");
        let is_title = line.contains("\"type\":\"ai-title\"");
        if !is_message && !is_title {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match obj.get("type").and_then(Value::as_str) {
            Some("ai-title") => {
                if title.is_empty() {
                    if let Some(t) = obj.get("aiTitle").and_then(Value::as_str) {
                        title = t.trim().to_string();
                    }
                }
            }
            Some("message") => {
                let role = obj.get("role").and_then(Value::as_str).unwrap_or("");
                if role != "user" && role != "assistant" {
                    continue;
                }
                let Some(blocks) = obj.get("content").and_then(Value::as_array) else {
                    continue;
                };
                let raw = message_text(role, blocks);
                if raw.is_empty() {
                    continue;
                }
                total += 1;
                let (content, cut) = truncate_chars(raw.trim(), MAX_MESSAGE_CHARS);
                if cut {
                    truncated = true;
                }
                let ts = obj.get("timestamp").and_then(Value::as_u64).unwrap_or(0);
                let mut msg = json!({ "role": role, "content": content, "ts": if ts > 0 { json!(ts) } else { Value::Null } });
                if role == "assistant" {
                    let pd = obj.get("providerData");
                    let model = pd
                        .and_then(|p| p.get("model").or_else(|| p.get("requestModelId")))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    if let Some(model) = model {
                        if let Some(map) = msg.as_object_mut() {
                            map.insert("model".into(), json!(model));
                        }
                    }
                }
                messages.push(msg);
            }
            _ => {}
        }
    }

    // Keep only the most recent messages and within a total character budget.
    if messages.len() > MAX_MESSAGES_PER_SESSION {
        let drop = messages.len() - MAX_MESSAGES_PER_SESSION;
        messages.drain(0..drop);
        truncated = true;
    }
    let mut total_chars: usize = messages
        .iter()
        .map(|m| m.get("content").and_then(Value::as_str).map(|s| s.chars().count()).unwrap_or(0))
        .sum();
    while messages.len() > 1 && total_chars > MAX_TOTAL_CHARS {
        if let Some(first) = messages.first() {
            total_chars = total_chars.saturating_sub(
                first.get("content").and_then(Value::as_str).map(|s| s.chars().count()).unwrap_or(0),
            );
        }
        messages.remove(0);
        truncated = true;
    }
    Ok(Transcript {
        title,
        messages,
        total,
        truncated,
    })
}

fn derive_title(db_title: &str, transcript_title: &str, messages: &[Value]) -> String {
    if !db_title.trim().is_empty() {
        return db_title.trim().chars().take(80).collect();
    }
    if !transcript_title.trim().is_empty() {
        return transcript_title.trim().chars().take(80).collect();
    }
    if let Some(first) = messages
        .iter()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
    {
        let text = first.get("content").and_then(Value::as_str).unwrap_or("");
        let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
        if !line.is_empty() {
            return line.chars().take(40).collect();
        }
    }
    "WorkBuddy 会话".into()
}

/// Convert the requested WorkBuddy sessions into personal-edition sessions.
/// Sessions whose transcript file is missing are reported in `errors`.
pub fn import_sessions(ids: &[String]) -> Result<Value, String> {
    if ids.is_empty() {
        return Err("请选择要转移的会话".into());
    }
    if ids.len() > 100 {
        return Err("一次最多转移 100 个会话".into());
    }
    let root = workbuddy_root();
    let rows = session_rows(&root)?;
    let by_id: HashMap<String, Value> = rows
        .into_iter()
        .filter_map(|row| {
            row.get("id")
                .and_then(Value::as_str)
                .map(|id| (id.to_string(), row.clone()))
        })
        .collect();
    let index = index_transcripts(&root);
    let mut sessions: Vec<Value> = Vec::new();
    let mut errors: Vec<Value> = Vec::new();
    let mut truncated_any = false;
    for raw_id in ids {
        let sid = raw_id.trim().trim_start_matches("wb:");
        if sid.is_empty() {
            continue;
        }
        let Some(row) = by_id.get(sid) else {
            errors.push(json!({"id": sid, "error": "会话不存在或已删除"}));
            continue;
        };
        let Some((path, _)) = index.get(sid) else {
            errors.push(json!({"id": sid, "error": "未找到会话正文文件"}));
            continue;
        };
        let transcript = match parse_transcript(path) {
            Ok(t) => t,
            Err(e) => {
                errors.push(json!({"id": sid, "error": e}));
                continue;
            }
        };
        if transcript.messages.is_empty() {
            errors.push(json!({"id": sid, "error": "会话中没有可转移的对话消息"}));
            continue;
        }
        if transcript.truncated {
            truncated_any = true;
        }
        let db_title = row.get("title").and_then(Value::as_str).unwrap_or("");
        let title = derive_title(db_title, &transcript.title, &transcript.messages);
        let updated_at = row.get("updatedAt").and_then(Value::as_u64).unwrap_or(0);
        let created_at = row.get("createdAt").and_then(Value::as_u64).unwrap_or(0);
        let model = row.get("model").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let messages: Vec<Value> = transcript
            .messages
            .into_iter()
            .map(|mut msg| {
                if msg.get("ts").map(Value::is_null).unwrap_or(true) {
                    if let Some(map) = msg.as_object_mut() {
                        map.insert("ts".into(), json!(updated_at));
                    }
                }
                msg
            })
            .collect();
        sessions.push(json!({
            "id": format!("wb:{sid}"),
            "title": title,
            "model": model,
            "sourceModel": model,
            "messages": messages,
            "createdAt": if created_at > 0 { json!(created_at) } else { json!(updated_at) },
            "updatedAt": if updated_at > 0 { json!(updated_at) } else { json!(now_ms()) },
            "pinned": false,
            "totalMessages": transcript.total,
            "truncated": transcript.truncated,
            "cwd": row.get("cwd").cloned().unwrap_or(Value::Null),
        }));
    }
    Ok(json!({
        "ok": !sessions.is_empty(),
        "sessions": sessions,
        "count": sessions.len(),
        "truncated": truncated_any,
        "errors": errors,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_text_keeps_only_user_query() {
        let blocks = vec![json!({
            "type": "input_text",
            "text": "<system-reminder data-role=\"user-context\">\nOS: win32\n</system-reminder>\n<system-reminder data-role=\"additional-data\">\n<current_time>now</current_time>\n</system-reminder>\n<user_query>继续迁移 api 路由</user_query>"
        })];
        assert_eq!(message_text("user", &blocks), "继续迁移 api 路由");
    }

    #[test]
    fn internal_user_messages_are_dropped() {
        let summary = vec![json!({"type": "input_text", "text": "<conversation_history_summary>\nSummary: x\n</conversation_history_summary>"})];
        assert!(message_text("user", &summary).is_empty());
        let cont = vec![json!({"type": "input_text", "text": "Please continue with the conversation based on the summarized context above. Maintain the same level of detail."})];
        assert!(message_text("user", &cont).is_empty());
        let only_reminder = vec![json!({"type": "input_text", "text": "<system-reminder data-role=\"additional-data\">\n<current_time>x</current_time>\n</system-reminder>"})];
        assert!(message_text("user", &only_reminder).is_empty());
    }

    #[test]
    fn reminders_inside_user_query_and_placeholder_lines_are_removed() {
        let blocks = vec![json!({
            "type": "input_text",
            "text": "<user_query>\n<system-reminder data-role=\"error-recovery\">Network error occurred, please continue</system-reminder>\n\n请删除账号导入导出\n\n(.*?)\n\n说错了\n</user_query>"
        })];
        assert_eq!(message_text("user", &blocks), "请删除账号导入导出\n\n说错了");
        let summary = vec![json!({"type": "input_text", "text": "<cb_summary>\nSummary x\n</cb_summary>"})];
        assert!(message_text("user", &summary).is_empty());
    }

    #[test]
    fn plain_user_text_survives_without_query_tag() {
        let blocks = vec![json!({"type": "input_text", "text": "帮我写一个脚本"})];
        assert_eq!(message_text("user", &blocks), "帮我写一个脚本");
    }

    #[test]
    fn assistant_text_joins_blocks() {
        let blocks = vec![
            json!({"type": "output_text", "text": "第一段"}),
            json!({"type": "output_text", "text": "第二段"}),
        ];
        assert_eq!(message_text("assistant", &blocks), "第一段\n第二段");
    }

    #[test]
    fn truncate_marks_cut_content() {
        let (text, cut) = truncate_chars("abcdef", 3);
        assert!(cut);
        assert!(text.starts_with("abc"));
    }
}
