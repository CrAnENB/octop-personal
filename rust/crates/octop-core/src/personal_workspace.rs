//! Local agent workspace: file tree / CRUD, Git operations and turn checkpoints.
//!
//! Ported from upstream `api/routers/{workspace,filesystem,workspace_git,
//! file_checkpoints}.py` and `infra/{agents/workspace,git}`. Docker/bwrap
//! sandbox backends are intentionally replaced with a guarded local directory
//! (personal edition is single-machine, no server-side orchestration).

use crate::personal::personal_root;
use serde_json::{json, Value};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
const MAX_BINARY_BYTES: u64 = 50 * 1024 * 1024;
const MAX_TREE_NODES: usize = 2000;

#[derive(Debug, Clone)]
pub struct WsError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}
type WResult<T> = Result<T, WsError>;
fn err(code: &'static str, status: u16, msg: impl Into<String>) -> WsError {
    WsError { code, status, message: msg.into() }
}

fn workspace_root(agent_id: &str) -> WResult<PathBuf> {
    if agent_id.is_empty() || agent_id.len() > 80 || agent_id.contains(['/', '\\', ':']) || agent_id.contains("..") {
        return Err(err("WS_AGENT_INVALID", 400, "专家 id 无效"));
    }
    let root = personal_root().join("workspace").join(agent_id);
    fs::create_dir_all(&root).map_err(|e| err("WS_IO", 500, e.to_string()))?;
    Ok(root)
}

/// Resolve a relative path inside the workspace, rejecting traversal and
/// absolute paths. Mirrors upstream `_reject_parent_segments` / `_guard_target`.
fn safe_path(root: &Path, rel: &str) -> WResult<PathBuf> {
    if rel.is_empty() { return Ok(root.to_path_buf()); }
    let p = Path::new(rel);
    for c in p.components() {
        match c {
            Component::Normal(_) => {}
            Component::CurDir => {}
            _ => return Err(err("WS_PATH_INVALID", 400, "路径不能包含 .. 或绝对路径")),
        }
    }
    let joined = root.join(p);
    // Lexical containment first (root itself is a normalised, non-UNC path).
    if !joined.starts_with(root) {
        return Err(err("WS_PATH_ESCAPE", 400, "路径超出工作区范围"));
    }
    // Canonical containment to defeat symlink escapes. On Windows canonicalize
    // adds a `\\?\` prefix, so compare canonical-to-canonical. For a path that
    // does not exist yet (write target), canonicalise the deepest existing
    // ancestor and re-append the missing tail.
    let canon_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut probe: &Path = joined.as_path();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !probe.exists() {
        if let Some(name) = probe.file_name() { tail.push(name.to_os_string()); }
        match probe.parent() { Some(par) => probe = par, None => break }
    }
    let mut canon = fs::canonicalize(probe).unwrap_or_else(|_| probe.to_path_buf());
    for name in tail.iter().rev() { canon.push(name); }
    if !canon.starts_with(&canon_root) {
        return Err(err("WS_PATH_ESCAPE", 400, "路径超出工作区范围"));
    }
    Ok(joined)
}

fn to_result(r: WResult<Value>) -> Value {
    match r { Ok(v) => v, Err(e) => json!({"ok": false, "error": e.code, "message": e.message}) }
}

fn walk(root: &Path, dir: &Path, nodes: &mut Vec<Value>, depth: usize) -> WResult<()> {
    if depth > 16 || nodes.len() >= MAX_TREE_NODES { return Ok(()); }
    let entries = fs::read_dir(dir).map_err(|e| err("WS_IO", 500, e.to_string()))?;
    let mut items: Vec<_> = entries.filter_map(|e| e.ok()).collect();
    items.sort_by_key(|e| e.file_name());
    for e in items {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') && name == ".git" { continue; }
        let rel = e.path().strip_prefix(root).unwrap_or(&e.path()).to_string_lossy().replace('\\', "/");
        let ft = e.file_type().map_err(|x| err("WS_IO", 500, x.to_string()))?;
        if ft.is_dir() {
            nodes.push(json!({"path": rel, "type": "dir", "name": name}));
            walk(root, &e.path(), nodes, depth + 1)?;
        } else if ft.is_file() {
            let size = e.metadata().map(|m| m.len()).unwrap_or(0);
            nodes.push(json!({"path": rel, "type": "file", "name": name, "size": size}));
        }
    }
    Ok(())
}

pub fn tree(agent_id: &str) -> Value {
    to_result((|| -> WResult<Value> {
        let root = workspace_root(agent_id)?;
        let mut nodes = Vec::new();
        walk(&root, &root, &mut nodes, 0)?;
        Ok(json!({"ok": true, "nodes": nodes, "truncated": nodes.len() >= MAX_TREE_NODES}))
    })())
}

pub fn read_file(agent_id: &str, rel: &str) -> Value {
    to_result((|| -> WResult<Value> {
        let root = workspace_root(agent_id)?;
        let path = safe_path(&root, rel)?;
        let meta = fs::metadata(&path).map_err(|_| err("WS_NOT_FOUND", 404, "文件不存在"))?;
        if meta.len() > MAX_FILE_BYTES {
            return Err(err("WS_FILE_TOO_LARGE", 400, "文件超过 5MB，无法在线读取"));
        }
        let data = fs::read(&path).map_err(|e| err("WS_IO", 500, e.to_string()))?;
        let text = String::from_utf8_lossy(&data).to_string();
        Ok(json!({"ok": true, "path": rel, "content": text, "size": meta.len()}))
    })())
}

pub fn write_file(agent_id: &str, rel: &str, content: &str) -> Value {
    to_result((|| -> WResult<Value> {
        let root = workspace_root(agent_id)?;
        let path = safe_path(&root, rel)?;
        if content.len() as u64 > MAX_FILE_BYTES {
            return Err(err("WS_FILE_TOO_LARGE", 400, "文件超过 5MB"));
        }
        if let Some(parent) = path.parent() { fs::create_dir_all(parent).map_err(|e| err("WS_IO", 500, e.to_string()))?; }
        let tmp = path.with_extension("__tmp");
        fs::write(&tmp, content).map_err(|e| err("WS_IO", 500, e.to_string()))?;
        fs::rename(&tmp, &path).map_err(|e| err("WS_IO", 500, e.to_string()))?;
        Ok(json!({"ok": true, "path": rel, "size": content.len()}))
    })())
}

/// Absolute path of the agent workspace directory (created on demand).
/// Used as the working directory for `shell` and by the office tools.
pub fn workspace_dir(agent_id: &str) -> Option<PathBuf> {
    workspace_root(agent_id).ok()
}

/// Resolve a directory inside the workspace (rejects traversal / non-dirs).
/// Used as the working directory for `shell`.
pub fn dir_in_workspace(agent_id: &str, rel: &str) -> Option<PathBuf> {
    let root = workspace_root(agent_id).ok()?;
    let path = safe_path(&root, rel).ok()?;
    if path.is_dir() { Some(path) } else { None }
}

/// Read a file under the workspace as raw bytes, bypassing the text-only
/// `MAX_FILE_BYTES` guard but keeping its own binary cap (50 MB).
pub fn read_bytes(agent_id: &str, rel: &str) -> Result<Vec<u8>, WsError> {
    let root = workspace_root(agent_id)?;
    let path = safe_path(&root, rel)?;
    let meta = fs::metadata(&path).map_err(|_| err("WS_NOT_FOUND", 404, "文件不存在"))?;
    if !meta.is_file() {
        return Err(err("WS_NOT_A_FILE", 400, "路径不是文件"));
    }
    if meta.len() > MAX_BINARY_BYTES {
        return Err(err("WS_FILE_TOO_LARGE", 400, "文件超过 50MB，无法读取"));
    }
    fs::read(&path).map_err(|e| err("WS_IO", 500, e.to_string()))
}

/// Write raw bytes to a file under the workspace (binary-safe, 50 MB cap).
pub fn write_bytes(agent_id: &str, rel: &str, data: &[u8]) -> Value {
    to_result((|| -> WResult<Value> {
        let root = workspace_root(agent_id)?;
        let path = safe_path(&root, rel)?;
        if data.len() as u64 > MAX_BINARY_BYTES {
            return Err(err("WS_FILE_TOO_LARGE", 400, "文件超过 50MB"));
        }
        if rel.is_empty() || path == root {
            return Err(err("WS_PATH_INVALID", 400, "缺少文件名"));
        }
        if let Some(parent) = path.parent() { fs::create_dir_all(parent).map_err(|e| err("WS_IO", 500, e.to_string()))?; }
        let tmp = path.with_extension("__tmp");
        fs::write(&tmp, data).map_err(|e| err("WS_IO", 500, e.to_string()))?;
        fs::rename(&tmp, &path).map_err(|e| err("WS_IO", 500, e.to_string()))?;
        Ok(json!({"ok": true, "path": rel, "size": data.len()}))
    })())
}

pub fn mkdir(agent_id: &str, rel: &str) -> Value {
    to_result((|| -> WResult<Value> {
        let root = workspace_root(agent_id)?;
        let path = safe_path(&root, rel)?;
        fs::create_dir_all(&path).map_err(|e| err("WS_IO", 500, e.to_string()))?;
        Ok(json!({"ok": true, "path": rel}))
    })())
}

pub fn delete(agent_id: &str, rel: &str) -> Value {
    to_result((|| -> WResult<Value> {
        let root = workspace_root(agent_id)?;
        let path = safe_path(&root, rel)?;
        let meta = fs::metadata(&path).map_err(|_| err("WS_NOT_FOUND", 404, "路径不存在"))?;
        if meta.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) }
            .map_err(|e| err("WS_IO", 500, e.to_string()))?;
        Ok(json!({"ok": true, "path": rel}))
    })())
}

pub fn move_file(agent_id: &str, from: &str, to: &str) -> Value {
    to_result((|| -> WResult<Value> {
        let root = workspace_root(agent_id)?;
        let src = safe_path(&root, from)?;
        let dst = safe_path(&root, to)?;
        if !src.exists() { return Err(err("WS_NOT_FOUND", 404, "源文件不存在")); }
        if let Some(parent) = dst.parent() { fs::create_dir_all(parent).map_err(|e| err("WS_IO", 500, e.to_string()))?; }
        fs::rename(&src, &dst).map_err(|e| err("WS_IO", 500, e.to_string()))?;
        Ok(json!({"ok": true, "from": from, "to": to}))
    })())
}

fn run_git(root: &Path, args: &[&str]) -> WResult<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|e| err("GIT_UNAVAILABLE", 500, format!("无法执行 git：{e}")))?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if !output.status.success() {
        return Err(err("GIT_FAILED", 400, if stderr.is_empty() { stdout } else { stderr }.trim().to_string()));
    }
    Ok(stdout)
}

pub fn git_status(agent_id: &str) -> Value {
    to_result((|| -> WResult<Value> {
        let root = workspace_root(agent_id)?;
        let out = run_git(&root, &["status", "--porcelain"])?;
        let mut files = Vec::new();
        for line in out.lines() {
            if line.len() < 3 { continue; }
            files.push(json!({"status": &line[..2], "path": &line[3..]}));
        }
        Ok(json!({"ok": true, "files": files, "clean": files.is_empty()}))
    })())
}

pub fn git_log(agent_id: &str, limit: usize) -> Value {
    to_result((|| -> WResult<Value> {
        let root = workspace_root(agent_id)?;
        let n = limit.clamp(1, 100).to_string();
        let out = run_git(&root, &["log", "--oneline", "-n", &n])?;
        Ok(json!({"ok": true, "commits": out.lines().map(str::to_string).collect::<Vec<_>>()}))
    })())
}

pub fn git_diff(agent_id: &str, path: Option<&str>) -> Value {
    to_result((|| -> WResult<Value> {
        let root = workspace_root(agent_id)?;
        let mut args = vec!["diff", "--"];
        if let Some(p) = path {
            // Keep git paths under the same containment check as file I/O
            // (review m-1). Only Normal/CurDir components are accepted.
            safe_path(&root, p)?;
            args.push(p);
        }
        let out = run_git(&root, &args)?;
        Ok(json!({"ok": true, "diff": out}))
    })())
}

pub fn git_stage(agent_id: &str, paths: &[String]) -> Value {
    to_result((|| -> WResult<Value> {
        let root = workspace_root(agent_id)?;
        if paths.is_empty() { return Err(err("GIT_NO_PATH", 400, "请选择要暂存的文件")); }
        let mut args = vec!["add", "--"];
        for p in paths {
            safe_path(&root, p)?;
            args.push(p);
        }
        run_git(&root, &args)?;
        Ok(json!({"ok": true}))
    })())
}

pub fn git_commit(agent_id: &str, message: &str) -> Value {
    to_result((|| -> WResult<Value> {
        if message.trim().is_empty() { return Err(err("GIT_NO_MESSAGE", 400, "提交信息不能为空")); }
        let root = workspace_root(agent_id)?;
        // Personal edition: fall back to a local identity when git has no global
        // user configured, so commit works out of the box (upstream relies on the
        // server environment having one).
        let has_identity = Command::new("git").args(["config", "user.email"])
            .current_dir(&root).output().map(|o| o.status.success() && !o.stdout.is_empty()).unwrap_or(false);
        let out = if has_identity {
            run_git(&root, &["commit", "-m", message.trim()])?
        } else {
            run_git(&root, &[
                "-c", "user.name=Octop Personal",
                "-c", "user.email=octop@local",
                "commit", "-m", message.trim(),
            ])?
        };
        Ok(json!({"ok": true, "output": out}))
    })())
}

pub fn git_init(agent_id: &str) -> Value {
    to_result((|| -> WResult<Value> {
        let root = workspace_root(agent_id)?;
        if !root.join(".git").exists() { run_git(&root, &["init"])?; }
        Ok(json!({"ok": true}))
    })())
}

// ── file checkpoints (per-turn snapshots) ────────────────────────────────

fn checkpoints_file(agent_id: &str) -> WResult<PathBuf> {
    Ok(workspace_root(agent_id)?.join(".checkpoints.json"))
}

fn load_checkpoints(agent_id: &str) -> WResult<Vec<Value>> {
    let path = checkpoints_file(agent_id)?;
    let list = fs::read_to_string(&path).ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("checkpoints").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    Ok(list)
}

fn save_checkpoints(agent_id: &str, list: &[Value]) -> WResult<()> {
    let path = checkpoints_file(agent_id)?;
    let body = json!({"checkpoints": list});
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, serde_json::to_string_pretty(&body).unwrap_or_default())
        .map_err(|e| err("WS_IO", 500, e.to_string()))?;
    fs::rename(&tmp, &path).map_err(|e| err("WS_IO", 500, e.to_string()))
}

/// Snapshot the current content of the given paths for a turn.
pub fn checkpoint_create(agent_id: &str, turn_id: &str, paths: &[String]) -> Value {
    to_result((|| -> WResult<Value> {
        if turn_id.is_empty() { return Err(err("WS_TURN_REQUIRED", 400, "缺少 turn_id")); }
        let root = workspace_root(agent_id)?;
        let mut files = Vec::new();
        for p in paths {
            let full = safe_path(&root, p)?;
            let content = match fs::read_to_string(&full) {
                Ok(s) => s,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(e) => return Err(err("WS_IO", 500, e.to_string())),
            };
            files.push(json!({"path": p, "content": content, "existed": full.exists()}));
        }
        let mut list = load_checkpoints(agent_id)?;
        list.retain(|c| c.get("turn_id").and_then(Value::as_str) != Some(turn_id));
        list.push(json!({
            "turn_id": turn_id,
            "created_at": crate::personal_tasks::now_ms(),
            "files": files,
        }));
        if list.len() > 50 { list.drain(0..list.len()-50); }
        save_checkpoints(agent_id, &list)?;
        Ok(json!({"ok": true, "turn_id": turn_id, "files": files.len()}))
    })())
}

pub fn checkpoint_list(agent_id: &str) -> Value {
    to_result(load_checkpoints(agent_id).map(|list| json!({"ok": true, "checkpoints": list})))
}

/// Restore a snapshot: writes recorded content back and removes files that did
/// not exist at snapshot time.
pub fn checkpoint_rewind(agent_id: &str, turn_id: &str) -> Value {
    to_result((|| -> WResult<Value> {
        let root = workspace_root(agent_id)?;
        let list = load_checkpoints(agent_id)?;
        let cp = list.iter().find(|c| c.get("turn_id").and_then(Value::as_str) == Some(turn_id))
            .ok_or_else(|| err("WS_CHECKPOINT_NOT_FOUND", 404, "检查点不存在"))?;
        let mut restored = 0;
        if let Some(files) = cp.get("files").and_then(Value::as_array) {
            for f in files {
                let p = f.get("path").and_then(Value::as_str).unwrap_or("");
                let full = safe_path(&root, p)?;
                let existed = f.get("existed").and_then(Value::as_bool).unwrap_or(true);
                if existed {
                    if let Some(parent) = full.parent() { fs::create_dir_all(parent).map_err(|e| err("WS_IO", 500, e.to_string()))?; }
                    let content = f.get("content").and_then(Value::as_str).unwrap_or("");
                    fs::write(&full, content).map_err(|e| err("WS_IO", 500, e.to_string()))?;
                    restored += 1;
                } else if full.exists() {
                    fs::remove_file(&full).map_err(|e| err("WS_IO", 500, e.to_string()))?;
                    restored += 1;
                }
            }
        }
        Ok(json!({"ok": true, "turn_id": turn_id, "restored": restored}))
    })())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_traversal_rejected() {
        let _g = crate::personal::TEST_HOME_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let root = workspace_root("__path_test__").unwrap();
        assert!(safe_path(&root, "../evil").is_err());
        assert!(safe_path(&root, "/abs").is_err());
        assert!(safe_path(&root, "a/b.txt").is_ok());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn agent_id_validated() {
        let _g = crate::personal::TEST_HOME_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        assert!(workspace_root("../bad").is_err());
        assert!(workspace_root("ok-id").is_ok());
    }

    #[test]
    fn checkpoint_roundtrip() {
        let _g = crate::personal::TEST_HOME_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let aid = "__ws_test__";
        let root = workspace_root(aid).unwrap();
        fs::write(root.join("a.txt"), "v1").unwrap();
        let cp = checkpoint_create(aid, "turn-1", &["a.txt".to_string()]);
        assert_eq!(cp["ok"], true);
        fs::write(root.join("a.txt"), "v2").unwrap();
        let rw = checkpoint_rewind(aid, "turn-1");
        assert_eq!(rw["ok"], true);
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "v1");
        let _ = fs::remove_dir_all(root);
    }
}
