//! Execution kernels for the personal edition's A-class built-in tools.
//!
//! Every tool that ships as `available = true` in [`crate::personal_tool_catalog`]
//! has a real kernel here (or in the API layer for the two tools that need the
//! model/scheduler: `task` and `cronjob_run_now`). The agent loop in
//! `routes_personal` dispatches model `tool_calls` to [`execute`], feeds the
//! JSON result back as a `role: "tool"` message and repeats until the model
//! stops calling tools.
//!
//! Design notes:
//!
//! * Filesystem tools are scoped to the agent workspace
//!   (`<OCTOP_HOME>/workspace/<agent_id>`) via [`crate::personal_workspace`],
//!   which rejects absolute paths and `..` traversal.
//! * Memory / cron tools reuse the existing persisted stores
//!   ([`crate::personal_memory`], [`crate::personal_tasks`]).
//! * `generate_image` uses the `media` integration settings (default image
//!   provider) over HTTP; results land in the local uploads directory.
//! * `browser_use` drives a locally installed Chrome/Chromium in headless mode;
//!   `mobile_*` drives `adb`. When the runtime dependency is missing, the
//!   kernel returns a structured `{ok:false,error:...}` envelope telling the
//!   model exactly what is missing — it never fakes success.

use crate::personal_integrations as integrations;
use crate::personal_knowledge as knowledge;
use crate::personal_memory as memory;
use crate::personal_tasks as tasks;
use crate::personal_uploads as uploads;
use crate::personal_workspace as workspace;
use base64::Engine as _;
use serde_json::{json, Value};
use std::io::Read;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Per-request context handed to the tool executor.
pub struct ToolContext<'a> {
    /// Agent id used to scope the workspace (never empty).
    pub agent_id: &'a str,
    /// Model reference of the current conversation (`official/<id>` or
    /// `<provider>/<model>`), used as the default for `cronjob_create`.
    pub default_model: &'a str,
    /// Conversation-scoped todo list shared by `write_todos` calls.
    pub todos: &'a Mutex<Vec<Value>>,
    /// Client timezone offset using the JS `getTimezoneOffset()` convention
    /// (UTC − local, so UTC+8 is `-480`). Used as the default for
    /// `daily:HH:MM` schedules when the model omits `tz_offset`.
    pub tz_offset: i64,
}

fn err(code: &str, message: impl Into<String>) -> Value {
    json!({"ok": false, "error": code, "message": message.into()})
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn str_arg<'a>(args: &'a Value, key: &str) -> &'a str {
    args.get(key).and_then(Value::as_str).map(str::trim).unwrap_or("")
}

fn int_arg(args: &Value, key: &str, default: i64) -> i64 {
    args.get(key)
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_f64().map(|f| f as i64))
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
        })
        .unwrap_or(default)
}

/// Dispatch one tool call by name. Always returns a JSON object with an `ok`
/// field; unknown names return `{ok:false,error:"TOOL_UNKNOWN"}`.
pub fn execute(name: &str, args: &Value, ctx: &ToolContext<'_>) -> Value {
    let args = if args.is_object() { args.clone() } else { json!({}) };
    match name {
        // ── filesystem ────────────────────────────────────────────────
        "ls" => fs_ls(&args, ctx.agent_id),
        "read_file" => workspace::read_file(ctx.agent_id, str_arg(&args, "path")),
        "write_file" => workspace::write_file(
            ctx.agent_id,
            str_arg(&args, "path"),
            args.get("content").and_then(Value::as_str).unwrap_or(""),
        ),
        "edit_file" => fs_edit(&args, ctx.agent_id),
        "glob" => fs_glob(&args, ctx.agent_id),
        "grep" => fs_grep(&args, ctx.agent_id),
        "delete" => workspace::delete(ctx.agent_id, str_arg(&args, "path")),
        "shell" => tool_shell(&args, ctx),
        "office_read" => tool_office_read(&args, ctx),
        "office_write" => tool_office_write(&args, ctx),
        // ── misc / web / knowledge ───────────────────────────────────
        "current_time" => tool_current_time(&args),
        "web_fetch" => tool_web_fetch(&args),
        "search_knowledge" => tool_search_knowledge(&args),
        // ── orchestration ─────────────────────────────────────────────
        "write_todos" => tool_write_todos(&args, ctx),
        "task" => err(
            "TASK_REQUIRES_AGENT_LOOP",
            "task 需要由对话主循环执行",
        ),
        // ── browser ───────────────────────────────────────────────────
        "browser_use" => tool_browser_use(&args),
        // ── media ─────────────────────────────────────────────────────
        "generate_image" => tool_generate_image(&args),
        // ── memory ────────────────────────────────────────────────────
        "memory_search" => tool_memory_search(&args),
        "memory_get" => tool_memory_get(&args),
        "memory_save" => tool_memory_save(&args),
        // ── cron ──────────────────────────────────────────────────────
        "cronjob_list" => tool_cronjob_list(&args),
        "cronjob_get" => tool_cronjob_get(&args),
        "cronjob_create" => tool_cronjob_create(&args, ctx),
        "cronjob_update" => tool_cronjob_update(&args, ctx),
        "cronjob_delete" => tool_cronjob_delete(&args),
        "cronjob_run_now" => tool_cronjob_run_now(&args),
        // ── mobile (adb) ──────────────────────────────────────────────
        "mobile_screenshot" => tool_mobile_screenshot(&args),
        "mobile_tap" => tool_mobile_tap(&args),
        "mobile_swipe" => tool_mobile_swipe(&args),
        "mobile_launch_app" => tool_mobile_launch_app(&args),
        "mobile_ui_dump" => tool_mobile_ui_dump(&args),
        "mobile_handoff_to_user" => json!({
            "ok": true,
            "message": "已将移动设备控制权交还给用户。"
        }),
        other => err("TOOL_UNKNOWN", format!("未知工具：{other}")),
    }
}

// ───────────────────────────── office documents ─────────────────────────────

/// Read a workspace office document's text. Uses [`workspace::read_bytes`] so
/// binary OOXML parts bypass the 5 MB text cap; the format is inferred from
/// the file extension.
fn tool_office_read(args: &Value, ctx: &ToolContext<'_>) -> Value {
    let path = str_arg(args, "path");
    if path.is_empty() {
        return err("PATH_REQUIRED", "path 不能为空");
    }
    // Resolve inside the workspace first so the error message is specific.
    let bytes = match workspace::read_bytes(ctx.agent_id, path) {
        Ok(b) => b,
        Err(e) => return json!({"ok": false, "error": e.code, "message": e.message}),
    };
    let sheet = str_arg(args, "sheet");
    let slide = args.get("slide").and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())));
    crate::personal_office::read_document(path, &bytes, sheet, slide)
}

/// Build an office document from structured args and write it into the
/// workspace. The destination extension selects the format.
fn tool_office_write(args: &Value, ctx: &ToolContext<'_>) -> Value {
    let path = str_arg(args, "path");
    if path.is_empty() {
        return err("PATH_REQUIRED", "path 不能为空");
    }
    match crate::personal_office::build_document(path, args) {
        Ok((format, bytes)) => {
            let written = workspace::write_bytes(ctx.agent_id, path, &bytes);
            if written.get("ok").and_then(Value::as_bool) != Some(true) {
                return written;
            }
            json!({
                "ok": true,
                "path": path,
                "format": format,
                "size": bytes.len(),
                "message": format!("已生成 {format} 文件：{path}"),
            })
        }
        Err(e) => e,
    }
}

// ───────────────────────────── shell ─────────────────────────────

/// Maximum characters returned per stdout/stderr stream (tail is kept so the
/// most recent error / output usually survives).
const MAX_SHELL_OUTPUT_CHARS: usize = 6000;

/// Hard cap on bytes *collected* from each pipe. `MAX_SHELL_OUTPUT_CHARS`
/// bounds only what is returned, so without this a command such as `yes` could
/// fill memory unbounded inside the 600 s timeout window. Capping the reader
/// makes an over-producer hit EPIPE once the read end is dropped, which also
/// stops the command without relying solely on the timeout.
const MAX_SHELL_CAPTURE_BYTES: u64 = 2 * 1024 * 1024;

fn shell_timeout_ceiling() -> u64 {
    let cfg = integrations::get("guardrails");
    cfg.pointer("/settings/max_shell_timeout_sec")
        .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok())))
        .map(|n| n.clamp(1, 600) as u64)
        .unwrap_or(120)
}

fn tail_chars(s: &str, max: usize) -> String {
    let total = s.chars().count();
    if total <= max {
        return s.to_string();
    }
    let skip = total - max;
    let mut out = String::from("…(早期输出已截断)");
    out.extend(s.chars().skip(skip));
    out
}

/// Terminate a spawned command together with its descendants.
///
/// `Child::kill` only signals the direct interpreter process; on Windows the
/// grandchild (`ping`, `python`, …) keeps running and holds the stdout/stderr
/// pipe handles open, which would block our reader threads far beyond the
/// requested timeout. `taskkill /T` walks the process tree; on Unix the child
/// was started in its own process group (`process_group(0)`) and the whole
/// group is signalled.
fn terminate_tree(child: &mut std::process::Child) {
    let pid = child.id();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut tk = Command::new("taskkill");
        tk.args(["/F", "/T", "/PID", &pid.to_string()]);
        tk.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let _ = tk.output();
    }
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-KILL", &format!("-{pid}")])
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn tool_shell(args: &Value, ctx: &ToolContext<'_>) -> Value {
    let command = args.get("command").and_then(Value::as_str).map(str::trim).unwrap_or("");
    if command.is_empty() {
        return err("COMMAND_REQUIRED", "command 不能为空");
    }
    let root = workspace::workspace_dir(ctx.agent_id);
    let Some(root) = root else {
        return err("WORKSPACE_UNAVAILABLE", "无法初始化智能体工作区");
    };
    let cwd_rel = str_arg(args, "cwd");
    let cwd = if cwd_rel.is_empty() {
        root.clone()
    } else {
        match workspace::dir_in_workspace(ctx.agent_id, cwd_rel) {
            Some(p) => p,
            None => return err("CWD_INVALID", format!("工作目录不存在或超出工作区：{cwd_rel}")),
        }
    };

    // Guardrails: denylist / policy are enforced by the route layer before the
    // kernel is reached, but the kernel re-checks the persisted guardrails so a
    // direct caller can never bypass the denylist.
    let decision = crate::personal_ops::check_tool("shell", command);
    if let Some("denied") = decision.get("decision").and_then(Value::as_str) {
        return json!({
            "ok": false,
            "error": "TOOL_DENIED",
            "message": decision.get("message").and_then(Value::as_str).unwrap_or("命令命中本机拒绝清单，已拦截。"),
            "decision": decision,
        });
    }

    let ceiling = shell_timeout_ceiling();
    let requested = int_arg(args, "timeout_sec", ceiling as i64);
    let timeout_sec = requested.clamp(1, ceiling as i64) as u64;

    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(command);
        c
    } else {
        let mut c = Command::new("sh");
        c.arg("-c").arg(command);
        c
    };
    cmd.current_dir(&cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    // No console window flash when the sidecar spawns cmd on Windows.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    // Own process group on Unix so a timeout can signal the whole tree.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let started = std::time::Instant::now();
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return err("SHELL_SPAWN_FAILED", format!("无法启动命令解释器：{e}")),
    };

    // Drain both pipes on helper threads so a chatty child can never deadlock on
    // a full pipe buffer while we wait for it to exit.
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = stdout_pipe.as_mut() {
            // Bound collection: never let an over-producing command exhaust
            // memory. Once the cap is hit this reader stops; the dropped pipe
            // end then signals EPIPE to the child on its next write.
            let _ = p.take(MAX_SHELL_CAPTURE_BYTES).read_to_end(&mut buf);
        }
        buf
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = stderr_pipe.as_mut() {
            let _ = p.take(MAX_SHELL_CAPTURE_BYTES).read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Duration::from_secs(timeout_sec);
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if started.elapsed() >= deadline {
                    timed_out = true;
                    terminate_tree(&mut child);
                    break None;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(e) => {
                let _ = child.kill();
                return err("SHELL_WAIT_FAILED", format!("等待命令结束失败：{e}"));
            }
        }
    };

    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    let out_text = String::from_utf8_lossy(&stdout).to_string();
    let err_text = String::from_utf8_lossy(&stderr).to_string();
    let exit_code = status.as_ref().and_then(|s| s.code()).unwrap_or(-1);
    let ok = !timed_out && status.as_ref().map(|s| s.success()).unwrap_or(false);

    json!({
        "ok": ok,
        "exit_code": exit_code,
        "timed_out": timed_out,
        "timeout_sec": timeout_sec,
        "cwd": cwd_rel,
        "command": command,
        "stdout": tail_chars(&out_text, MAX_SHELL_OUTPUT_CHARS),
        "stderr": tail_chars(&err_text, MAX_SHELL_OUTPUT_CHARS),
        "truncated": out_text.chars().count() > MAX_SHELL_OUTPUT_CHARS || err_text.chars().count() > MAX_SHELL_OUTPUT_CHARS,
        "message": if timed_out {
            format!("命令执行超过 {timeout_sec} 秒，已终止。")
        } else if exit_code != 0 {
            format!("命令退出码：{exit_code}")
        } else {
            "命令执行完成。".to_string()
        },
    })
}

// ───────────────────────────── filesystem ─────────────────────────────

fn fs_ls(args: &Value, agent_id: &str) -> Value {
    let path = str_arg(args, "path").trim_matches('/').to_string();
    let tree = workspace::tree(agent_id);
    if tree.get("ok").and_then(Value::as_bool) != Some(true) {
        return tree;
    }
    let nodes = tree.get("nodes").and_then(Value::as_array).cloned().unwrap_or_default();
    let prefix = if path.is_empty() { String::new() } else { format!("{path}/") };
    let mut out = Vec::new();
    for n in nodes {
        let p = n.get("path").and_then(Value::as_str).unwrap_or("");
        let rest = if prefix.is_empty() {
            p
        } else if let Some(r) = p.strip_prefix(&prefix) {
            r
        } else {
            continue;
        };
        if rest.is_empty() || rest.contains('/') {
            continue;
        }
        out.push(json!({
            "name": n.get("name").cloned().unwrap_or(Value::Null),
            "path": p,
            "type": n.get("type").cloned().unwrap_or(Value::Null),
            "size": n.get("size").cloned().unwrap_or(Value::Null),
        }));
    }
    out.sort_by(|a, b| a["name"].as_str().unwrap_or("").cmp(b["name"].as_str().unwrap_or("")));
    json!({"ok": true, "path": if path.is_empty() { "." } else { path.as_str() }, "entries": out, "count": out.len()})
}

fn fs_edit(args: &Value, agent_id: &str) -> Value {
    let path = str_arg(args, "path");
    let old = args.get("old_string").and_then(Value::as_str).unwrap_or("");
    let new = args.get("new_string").and_then(Value::as_str).unwrap_or("");
    if old.is_empty() {
        return err("EDIT_OLD_REQUIRED", "old_string 不能为空");
    }
    let current = workspace::read_file(agent_id, path);
    if current.get("ok").and_then(Value::as_bool) != Some(true) {
        return current;
    }
    let content = current.get("content").and_then(Value::as_str).unwrap_or("");
    if !content.contains(old) {
        return err("EDIT_NOT_FOUND", "文件中未找到要替换的原始文本");
    }
    let replaced = content.replacen(old, new, 1);
    workspace::write_file(agent_id, path, &replaced)
}

/// Recursive glob matching supporting `*`, `**` and `?` via segment-wise
/// matching.
fn glob_match(pattern: &str, text: &str) -> bool {
    fn seg_match(pat: &str, s: &str) -> bool {
        // Standard wildcard match within one path segment.
        let p: Vec<char> = pat.chars().collect();
        let t: Vec<char> = s.chars().collect();
        let (mut pi, mut ti) = (0usize, 0usize);
        let (mut star, mut mark) = (usize::MAX, 0usize);
        while ti < t.len() {
            if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
                pi += 1;
                ti += 1;
            } else if pi < p.len() && p[pi] == '*' {
                star = pi;
                mark = ti;
                pi += 1;
            } else if star != usize::MAX {
                pi = star + 1;
                mark += 1;
                ti = mark;
            } else {
                return false;
            }
        }
        while pi < p.len() && p[pi] == '*' {
            pi += 1;
        }
        pi == p.len()
    }
    fn rec(pat: &[&str], seg: &[&str]) -> bool {
        if pat.is_empty() {
            return seg.is_empty();
        }
        if pat[0] == "**" {
            if rec(&pat[1..], seg) {
                return true;
            }
            if !seg.is_empty() {
                return rec(pat, &seg[1..]);
            }
            return false;
        }
        if seg.is_empty() {
            return false;
        }
        if seg_match(pat[0], seg[0]) {
            return rec(&pat[1..], &seg[1..]);
        }
        false
    }
    let pat: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let segs: Vec<&str> = text.split('/').filter(|s| !s.is_empty()).collect();
    rec(&pat, &segs)
}

fn fs_glob(args: &Value, agent_id: &str) -> Value {
    let pattern = str_arg(args, "pattern");
    if pattern.is_empty() {
        return err("GLOB_PATTERN_REQUIRED", "pattern 不能为空");
    }
    let tree = workspace::tree(agent_id);
    if tree.get("ok").and_then(Value::as_bool) != Some(true) {
        return tree;
    }
    let base = str_arg(args, "path").trim_matches('/').to_string();
    let full_pattern = if base.is_empty() {
        pattern.to_string()
    } else {
        format!("{base}/{pattern}")
    };
    let nodes = tree.get("nodes").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut hits: Vec<String> = nodes
        .iter()
        .filter_map(|n| n.get("path").and_then(Value::as_str).map(str::to_string))
        .filter(|p| glob_match(&full_pattern, p))
        .collect();
    hits.sort();
    hits.truncate(200);
    json!({"ok": true, "pattern": full_pattern, "matches": hits, "count": hits.len()})
}

fn fs_grep(args: &Value, agent_id: &str) -> Value {
    let pattern = str_arg(args, "pattern");
    if pattern.is_empty() {
        return err("GREP_PATTERN_REQUIRED", "pattern 不能为空");
    }
    let tree = workspace::tree(agent_id);
    if tree.get("ok").and_then(Value::as_bool) != Some(true) {
        return tree;
    }
    let base = str_arg(args, "path").trim_matches('/').to_string();
    let re = regex::Regex::new(pattern).ok();
    let nodes = tree.get("nodes").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut hits = Vec::new();
    for n in nodes {
        if n.get("type").and_then(Value::as_str) != Some("file") {
            continue;
        }
        let p = n.get("path").and_then(Value::as_str).unwrap_or("");
        if !base.is_empty() && p != base && !p.starts_with(&format!("{base}/")) {
            continue;
        }
        if n.get("size").and_then(Value::as_u64).unwrap_or(0) > 1024 * 1024 {
            continue;
        }
        let file = workspace::read_file(agent_id, p);
        if file.get("ok").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let content = file.get("content").and_then(Value::as_str).unwrap_or("");
        for (idx, line) in content.lines().enumerate() {
            let matched = match &re {
                Some(r) => r.is_match(line),
                None => line.contains(pattern),
            };
            if matched {
                hits.push(json!({"path": p, "line": idx + 1, "text": line.chars().take(300).collect::<String>()}));
                if hits.len() >= 100 {
                    return json!({"ok": true, "matches": hits, "truncated": true});
                }
            }
        }
    }
    json!({"ok": true, "matches": hits, "truncated": false})
}

// ─────────────────────── misc / web / knowledge ───────────────────────

/// Format unix milliseconds as `YYYY-MM-DDTHH:MM:SSZ` (UTC).
fn iso_utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let (h, m, s) = (sod / 3600, (sod % 3600) / 60, sod % 60);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = mp + if mp < 10 { 3 } else { -9 };
    if mo <= 2 {
        y += 1;
    }
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

fn tool_current_time(_args: &Value) -> Value {
    let ms = now_ms();
    json!({
        "ok": true,
        "utc": iso_utc(ms),
        "unix_ms": ms,
        "note": "返回 UTC 时间；本地时间请结合系统时区换算。",
    })
}

fn decode_entities(s: &str) -> String {
    s.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&mdash;", "—")
        .replace("&ndash;", "–")
        .replace("&hellip;", "…")
}

/// Strip tags / scripts / styles and collapse whitespace.
fn html_to_text(html: &str) -> String {
    let mut s = html.to_string();
    for pat in [
        r"(?is)<script\b[^>]*>.*?</script>",
        r"(?is)<style\b[^>]*>.*?</style>",
        r"(?is)<noscript\b[^>]*>.*?</noscript>",
        r"(?is)<svg\b[^>]*>.*?</svg>",
        r"(?is)<!--.*?-->",
    ] {
        if let Ok(re) = regex::Regex::new(pat) {
            s = re.replace_all(&s, " ").to_string();
        }
    }
    if let Ok(re) = regex::Regex::new(r"(?is)<(br|/p|/div|/li|/h[1-6]|/tr)[^>]*>") {
        s = re.replace_all(&s, "\n").to_string();
    }
    if let Ok(re) = regex::Regex::new(r"(?s)<[^>]+>") {
        s = re.replace_all(&s, " ").to_string();
    }
    let s = decode_entities(&s);
    let mut out = String::new();
    let mut blank = 0usize;
    for line in s.lines() {
        let cleaned: String = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if cleaned.is_empty() {
            blank += 1;
            if blank <= 1 && !out.is_empty() {
                out.push('\n');
            }
        } else {
            blank = 0;
            out.push_str(&cleaned);
            out.push('\n');
        }
    }
    out.trim().to_string()
}

fn html_title(html: &str) -> String {
    regex::Regex::new(r"(?is)<title[^>]*>(.*?)</title>")
        .ok()
        .and_then(|re| re.captures(html))
        .map(|c| decode_entities(c.get(1).map(|m| m.as_str()).unwrap_or("")).trim().to_string())
        .unwrap_or_default()
}

#[cfg(test)]
pub(crate) fn strip_html_for_tests(html: &str) -> String {
    html_to_text(html)
}

fn truncate_chars(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push_str("…(已截断)");
    }
    out
}

/// Redirects are followed manually (`redirects(0)`) so every hop can be
/// re-checked against [`integrations::is_safe_external_url`]; otherwise a
/// public URL could 302 the sidecar onto loopback / private targets.
const MAX_FETCH_REDIRECTS: usize = 3;

fn http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(30))
        .redirects(0)
        .build()
}

/// Resolve a `Location` header against the URL that returned it. Returns
/// `None` for empty/control-character targets, scheme-relative URLs and any
/// non-http(s) scheme so the caller can abort instead of silently downgrading.
fn resolve_redirect(base: &str, location: &str) -> Option<String> {
    let loc = location.trim();
    if loc.is_empty() || loc.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return Some(loc.to_string());
    }
    if loc.starts_with("//") {
        return None;
    }
    // Reject any other scheme (`javascript:`, `file:`, `ftp:` ...), including
    // relative-looking ones whose first segment carries a colon.
    if loc.split('/').next().map(|s| s.contains(':')).unwrap_or(false) {
        return None;
    }
    let scheme_end = base.find("://")? + 3;
    let rest = &base[scheme_end..];
    let authority_end = rest
        .find(['/', '?', '#'])
        .map(|i| scheme_end + i)
        .unwrap_or(base.len());
    let origin = &base[..authority_end];
    if loc.starts_with('/') {
        return Some(format!("{origin}{loc}"));
    }
    let path_end = base
        .rfind('/')
        .filter(|i| *i >= authority_end)
        .map(|i| i + 1);
    match path_end {
        Some(end) => Some(format!("{}{loc}", &base[..end])),
        // Bare origin (`https://example.com`): a relative target lives at `/`.
        None => Some(format!("{origin}/{loc}")),
    }
}

fn tool_web_fetch(args: &Value) -> Value {
    let url = str_arg(args, "url");
    if url.is_empty() {
        return err("URL_REQUIRED", "url 不能为空");
    }
    let agent = http_agent();
    let mut current = url.to_string();
    let mut hops = 0usize;
    loop {
        if !integrations::is_safe_external_url(&current) {
            return err(
                "URL_BLOCKED",
                "只允许抓取公网 https 地址（http 仅限白名单域名），拒绝本机/内网地址以及跳转到这些地址的重定向",
            );
        }
        match agent
            .get(&current)
            .set("User-Agent", "Mozilla/5.0 (compatible; OctopPersonal/1.0)")
            .set("Accept", "text/html,application/xhtml+xml,text/plain;q=0.9,*/*;q=0.5")
            .call()
        {
            Ok(resp) => {
                let status = resp.status();
                if (300..400).contains(&status) {
                    if hops >= MAX_FETCH_REDIRECTS {
                        return err("TOO_MANY_REDIRECTS", "重定向次数过多，已中止");
                    }
                    let location = resp.header("location").unwrap_or("").to_string();
                    let Some(next) = resolve_redirect(&current, &location) else {
                        return err("REDIRECT_INVALID", "重定向目标无效，已中止");
                    };
                    current = next;
                    hops += 1;
                    continue;
                }
                let content_type = resp.header("content-type").unwrap_or("").to_ascii_lowercase();
                let mut buf = Vec::new();
                let _ = resp.into_reader().take(2 * 1024 * 1024).read_to_end(&mut buf);
                let raw = String::from_utf8_lossy(&buf).to_string();
                let is_html = content_type.contains("html") || raw.trim_start().starts_with('<');
                let text = if is_html { html_to_text(&raw) } else { raw.clone() };
                return json!({
                    "ok": true,
                    "url": current,
                    "status": status,
                    "title": html_title(&raw),
                    "text": truncate_chars(&text, 12000),
                });
            }
            Err(ureq::Error::Status(code, _)) => {
                return json!({
                    "ok": false, "error": "HTTP_STATUS", "status": code,
                    "message": format!("抓取失败：HTTP {code}"),
                })
            }
            Err(e) => return err("FETCH_FAILED", e.to_string()),
        }
    }
}

fn tool_search_knowledge(args: &Value) -> Value {
    let query = str_arg(args, "query");
    if query.is_empty() {
        return err("QUERY_REQUIRED", "query 不能为空");
    }
    let base = str_arg(args, "knowledge_base_id");
    let base_id = if base.is_empty() { None } else { Some(base) };
    let res = knowledge::search(query, base_id, 5);
    let hits = res.get("hits").cloned().unwrap_or_else(|| json!([]));
    json!({
        "ok": true,
        "query": query,
        "hits": hits,
        "total_chunks": res.get("total_chunks").cloned().unwrap_or(json!(0)),
    })
}

fn tool_write_todos(args: &Value, ctx: &ToolContext<'_>) -> Value {
    let Some(items) = args.get("todos").and_then(Value::as_array) else {
        return err("TODOS_REQUIRED", "todos 必须是数组");
    };
    let mut cleaned = Vec::new();
    for it in items {
        let content = it
            .get("content")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if content.is_empty() {
            continue;
        }
        let status = it
            .get("status")
            .and_then(Value::as_str)
            .filter(|s| ["pending", "in_progress", "completed", "cancelled"].contains(s))
            .unwrap_or("pending");
        cleaned.push(json!({"content": content, "status": status}));
        if cleaned.len() >= 50 {
            break;
        }
    }
    if cleaned.is_empty() {
        return err("TODOS_EMPTY", "至少需要一条非空的待办事项");
    }
    if let Ok(mut guard) = ctx.todos.lock() {
        *guard = cleaned.clone();
    }
    let done = cleaned.iter().filter(|t| t["status"] == "completed").count();
    json!({
        "ok": true,
        "todos": cleaned,
        "done": done,
        "total": cleaned.len(),
    })
}

// ───────────────────────────── browser ─────────────────────────────

static BROWSER_PAGE: OnceLock<Mutex<std::collections::HashMap<String, String>>> = OnceLock::new();

fn browser_pages() -> &'static Mutex<std::collections::HashMap<String, String>> {
    BROWSER_PAGE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn valid_profile(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= 64
        && p.chars().next().map(|c| c.is_ascii_alphanumeric()).unwrap_or(false)
        && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Locate a Chrome / Chromium / Edge executable.
pub fn find_browser() -> Option<PathBuf> {
    for key in ["OCTOP_BROWSER_EXE", "CHROME_PATH"] {
        if let Ok(v) = std::env::var(key) {
            let p = PathBuf::from(v.trim());
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        for base in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Ok(root) = std::env::var(base) {
                let r = PathBuf::from(root);
                candidates.push(r.join("Google/Chrome/Application/chrome.exe"));
                candidates.push(r.join("Microsoft/Edge/Application/msedge.exe"));
                candidates.push(r.join("Chromium/Application/chrome.exe"));
            }
        }
    } else {
        candidates.extend(
            ["/usr/bin/google-chrome", "/usr/bin/chromium", "/usr/bin/chromium-browser", "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"]
                .iter()
                .map(PathBuf::from),
        );
    }
    if let Some(p) = candidates.into_iter().find(|p| p.is_file()) {
        return Some(p);
    }
    // Last resort: resolve a bare command name through PATH.
    let probe = if cfg!(windows) { "chrome" } else { "google-chrome" };
    Command::new(probe)
        .arg("--version")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|_| PathBuf::from(probe))
}

fn browser_profile_dir(profile: &str) -> PathBuf {
    crate::personal::personal_root()
        .join("browser-profiles")
        .join(profile)
}

fn valid_web_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && !url.chars().any(|c| c.is_control() || c == '\n' || c == '\r')
        && url.len() <= 2048
}

/// Browser targets obey the same SSRF boundary as `web_fetch`: public http(s)
/// only, never loopback / private / link-local hosts (the sidecar listens on
/// loopback, so a prompt-injected page must not be able to browse local APIs).
fn browser_url_allowed(url: &str) -> bool {
    valid_web_url(url) && integrations::is_safe_external_url(url)
}

fn valid_window_size(s: &str) -> bool {
    let Some((w, h)) = s.split_once(',') else {
        return false;
    };
    let dim = |v: &str| {
        v.trim()
            .parse::<u32>()
            .ok()
            .filter(|n| (64..=10000).contains(n))
            .is_some()
    };
    dim(w) && dim(h)
}

fn run_chrome(args: &[String]) -> Result<Vec<u8>, String> {
    let exe = find_browser().ok_or_else(|| {
        "未检测到本机 Chrome/Chromium/Edge 浏览器，请安装 Chrome 或设置环境变量 OCTOP_BROWSER_EXE 指向浏览器可执行文件".to_string()
    })?;
    let out = Command::new(&exe)
        .args(args)
        .output()
        .map_err(|e| format!("启动浏览器失败：{e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let tail = stderr.trim().chars().rev().take(400).collect::<String>().chars().rev().collect::<String>();
        if out.stdout.is_empty() {
            return Err(format!("浏览器退出异常：{tail}"));
        }
    }
    Ok(out.stdout)
}

fn browser_base_args() -> Vec<String> {
    vec![
        "--headless=new".into(),
        "--disable-gpu".into(),
        "--hide-scrollbars".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--disable-extensions".into(),
        "--virtual-time-budget=8000".into(),
    ]
}

fn browser_dump(url: &str, profile: &str) -> Result<(String, String), String> {
    let mut args = browser_base_args();
    args.push(format!("--user-data-dir={}", browser_profile_dir(profile).to_string_lossy()));
    args.push("--dump-dom".into());
    args.push(url.to_string());
    let raw = run_chrome(&args)?;
    let html = String::from_utf8_lossy(&raw).to_string();
    Ok((html_title(&html), html_to_text(&html)))
}

fn tool_browser_use(args: &Value) -> Value {
    let action = str_arg(args, "action").to_ascii_lowercase();
    let action = if action == "goto" { "navigate".to_string() } else { action };
    let profile = {
        let p = str_arg(args, "profile");
        if p.is_empty() { "default".to_string() } else { p.to_string() }
    };
    if !valid_profile(&profile) {
        return err("BROWSER_PROFILE_INVALID", "profile 只能包含字母、数字、下划线和连字符");
    }
    let mut url = str_arg(args, "url").to_string();
    if url.is_empty() {
        for key in ["target_url", "href", "query", "link", "address"] {
            let v = str_arg(args, key);
            if !v.is_empty() {
                url = v.to_string();
                break;
            }
        }
    }
    let stored = browser_pages()
        .lock()
        .ok()
        .and_then(|m| m.get(&profile).cloned())
        .unwrap_or_default();
    match action.as_str() {
        "status" => json!({
            "ok": true,
            "action": "status",
            "profile": profile,
            "browser": find_browser().map(|p| p.to_string_lossy().to_string()),
            "current_url": stored,
            "supported_actions": ["navigate", "text", "screenshot", "status", "close"],
        }),
        "close" => {
            if let Ok(mut m) = browser_pages().lock() {
                m.remove(&profile);
            }
            json!({"ok": true, "action": "close", "profile": profile, "message": "已清除该 profile 的页面记录"})
        }
        "navigate" | "text" => {
            if action == "navigate" {
                if url.is_empty() {
                    return err("URL_REQUIRED", "action=navigate 需要提供 url");
                }
            } else if url.is_empty() {
                url = stored.clone();
            }
            if url.is_empty() {
                return err("NO_CURRENT_PAGE", "当前还没有打开过网页，请先调用 action=navigate 并传入 url");
            }
            // Both `navigate` and a directly-supplied `text` url end up as a
            // Chrome CLI argument: the check must happen before either path.
            if url.chars().any(|c| c.is_control() || c == '\n' || c == '\r') || url.len() > 2048 {
                return err("URL_INVALID", "url 必须是 http:// 或 https:// 地址");
            }
            match (valid_web_url(&url), browser_url_allowed(&url)) {
                (false, _) => return err("URL_INVALID", "url 必须是 http:// 或 https:// 地址"),
                (true, false) => {
                    return err("URL_BLOCKED", "只能访问公网 http/https 地址，拒绝本机与内网地址")
                }
                (true, true) => {}
            }
            if action == "navigate" {
                if let Ok(mut m) = browser_pages().lock() {
                    m.insert(profile.clone(), url.clone());
                }
            }
            match browser_dump(&url, &profile) {
                Ok((title, text)) => json!({
                    "ok": true,
                    "action": action,
                    "profile": profile,
                    "url": url,
                    "title": title,
                    "text": truncate_chars(&text, 12000),
                }),
                Err(e) => json!({"ok": false, "action": action, "error": "BROWSER_UNAVAILABLE", "message": e}),
            }
        }
        "screenshot" => {
            if url.is_empty() {
                url = stored.clone();
            }
            if url.is_empty() {
                return err("URL_REQUIRED", "action=screenshot 需要 url，或先 navigate 打开一个页面");
            }
            if !valid_web_url(&url) {
                return err("URL_INVALID", "url 必须是 http:// 或 https:// 地址");
            }
            if !browser_url_allowed(&url) {
                return err("URL_BLOCKED", "只能访问公网 http/https 地址，拒绝本机与内网地址");
            }
            let window_size = {
                let w = str_arg(args, "window_size");
                let w = if w.is_empty() { "1280,900" } else { w };
                if !valid_window_size(w) {
                    return err("WINDOW_SIZE_INVALID", "window_size 应为 宽,高（64–10000），例如 1280,900");
                }
                w.to_string()
            };
            let dir = crate::personal::personal_root().join("browser-screenshots");
            if let Err(e) = std::fs::create_dir_all(&dir) {
                return err("SCREENSHOT_IO", e.to_string());
            }
            let file = dir.join(format!("shot_{}_{}.png", now_ms(), crate::ulid::new_short_id(6).to_lowercase()));
            let mut cargs = browser_base_args();
            cargs.push(format!("--user-data-dir={}", browser_profile_dir(&profile).to_string_lossy()));
            cargs.push(format!("--window-size={window_size}"));
            cargs.push(format!("--screenshot={}", file.to_string_lossy()));
            cargs.push(url.clone());
            match run_chrome(&cargs) {
                Ok(_) if file.is_file() => {
                    let size = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
                    json!({
                        "ok": true,
                        "action": "screenshot",
                        "profile": profile,
                        "url": url,
                        "path": file.to_string_lossy().to_string(),
                        "size": size,
                        "note": "截图已保存到本机，路径见 path。",
                    })
                }
                Ok(_) => err("SCREENSHOT_FAILED", "浏览器未生成截图文件"),
                Err(e) => json!({"ok": false, "action": "screenshot", "error": "BROWSER_UNAVAILABLE", "message": e}),
            }
        }
        other => json!({
            "ok": false,
            "error": "ACTION_UNSUPPORTED",
            "message": format!("暂不支持浏览器动作：{other}。当前支持 navigate、text、screenshot、status、close。"),
        }),
    }
}

// ───────────────────────────── media ─────────────────────────────

fn guess_image_mime(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "image/png"
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF8") {
        "image/gif"
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "image/png"
    }
}

fn save_image_bytes(bytes: &[u8], name: &str) -> Result<Value, String> {
    let mime = guess_image_mime(bytes);
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    let data_url = format!("data:{mime};base64,{encoded}");
    let stored = uploads::store_image(&json!({"data_url": data_url, "name": name}))
        .map_err(|e| e.message)?;
    Ok(json!({
        "id": stored.get("id").cloned().unwrap_or(Value::Null),
        "name": stored.get("name").cloned().unwrap_or(Value::Null),
        "mime": stored.get("mime").cloned().unwrap_or(Value::Null),
        "size": stored.get("size").cloned().unwrap_or(Value::Null),
    }))
}

/// Case-insensitive `scheme://host[:port]` prefix, used to let a provider's
/// image URL stay on the operator-configured origin (`http://127.0.0.1:...`
/// for a local image server) without opening arbitrary internal hosts.
fn same_origin(a: &str, b: &str) -> bool {
    let origin = |u: &str| -> Option<String> {
        let (scheme, rest) = u.trim().split_once("://")?;
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if authority.is_empty() {
            return None;
        }
        Some(format!("{}://{}", scheme.to_ascii_lowercase(), authority.to_ascii_lowercase()))
    };
    match (origin(a), origin(b)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

/// Download a provider-supplied image URL with the same SSRF boundary as
/// `web_fetch`: only public hosts or the configured provider origin, and every
/// redirect hop is re-validated.
fn fetch_image_bytes(url: &str, provider_base: &str) -> Result<Vec<u8>, String> {
    const MAX_IMAGE_DOWNLOAD_BYTES: u64 = 16 * 1024 * 1024;
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(60))
        .redirects(0)
        .build();
    let mut current = url.to_string();
    let mut hops = 0usize;
    loop {
        if !(integrations::is_safe_external_url(&current) || same_origin(&current, provider_base)) {
            return Err("IMAGE_URL_BLOCKED: 图片地址指向本机或内网，已拒绝下载".to_string());
        }
        match agent.get(&current).call() {
            Ok(resp) => {
                let status = resp.status();
                if (300..400).contains(&status) {
                    if hops >= MAX_FETCH_REDIRECTS {
                        return Err("TOO_MANY_REDIRECTS: 图片地址重定向次数过多".to_string());
                    }
                    let location = resp.header("location").unwrap_or("").to_string();
                    let Some(next) = resolve_redirect(&current, &location) else {
                        return Err("REDIRECT_INVALID: 图片重定向目标无效".to_string());
                    };
                    current = next;
                    hops += 1;
                    continue;
                }
                let mut buf = Vec::new();
                resp.into_reader()
                    .take(MAX_IMAGE_DOWNLOAD_BYTES)
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("图片读取失败：{e}"))?;
                return Ok(buf);
            }
            Err(ureq::Error::Status(code, _)) => {
                return Err(format!("IMAGE_DOWNLOAD_FAILED: 图片地址返回 HTTP {code}"));
            }
            Err(e) => return Err(format!("IMAGE_DOWNLOAD_FAILED: {e}")),
        }
    }
}

fn tool_generate_image(args: &Value) -> Value {
    let prompt = str_arg(args, "prompt");
    if prompt.is_empty() {
        return err("PROMPT_REQUIRED", "prompt 不能为空");
    }
    let settings = integrations::get("media")
        .get("settings")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if settings.get("enabled").and_then(Value::as_bool) != Some(true) {
        return json!({
            "ok": false,
            "error": "MEDIA_NOT_CONFIGURED",
            "message": "尚未启用媒体生成。请打开「设置 → 集成 → 媒体」，启用并配置默认生图供应商后重试。",
        });
    }
    let active = settings
        .get("default_image_provider")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if active.is_empty() {
        return json!({
            "ok": false,
            "error": "PROVIDER_NOT_SELECTED",
            "message": "未选择默认生图供应商。请在「设置 → 集成 → 媒体」中选择。",
        });
    }
    let providers = settings.get("providers").and_then(Value::as_array).cloned().unwrap_or_default();
    let Some(provider) = providers
        .iter()
        .find(|p| p.get("id").and_then(Value::as_str) == Some(active.as_str()))
    else {
        return err("PROVIDER_NOT_FOUND", "所选媒体供应商没有对应配置，请重新配置");
    };
    let base = provider.get("base_url").and_then(Value::as_str).unwrap_or("").trim().trim_end_matches('/');
    if !(base.starts_with("http://") || base.starts_with("https://")) {
        return err("BASE_URL_INVALID", "媒体供应商端点未配置或不是 http(s) 地址");
    }
    let model = {
        let m = str_arg(args, "model");
        if m.is_empty() {
            provider.get("model").and_then(Value::as_str).unwrap_or("").trim().to_string()
        } else {
            m.to_string()
        }
    };
    let api_key = provider.get("api_key").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let count = int_arg(args, "count", 1).clamp(1, 4);
    let size = str_arg(args, "size").to_string();
    let mut body = json!({
        "model": model,
        "prompt": prompt,
        "n": count,
    });
    if !size.is_empty() {
        body["size"] = json!(size);
    }
    if args.get("seed").and_then(Value::as_i64).is_some() {
        body["seed"] = args["seed"].clone();
    }
    if args.get("watermark").and_then(Value::as_bool).unwrap_or(false) {
        body["watermark"] = json!(true);
    }
    let url = format!("{base}/images/generations");
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(120))
        .redirects(0)
        .build();
    let mut req = agent.post(&url).set("Content-Type", "application/json");
    if !api_key.is_empty() {
        req = req.set("Authorization", &format!("Bearer {api_key}"));
    }
    let resp = match req.send_json(body) {
        Ok(r) => r,
        Err(ureq::Error::Status(code, r)) => {
            let detail = r.into_string().unwrap_or_default();
            return json!({
                "ok": false,
                "error": "IMAGE_PROVIDER_HTTP",
                "message": format!("生图供应商返回 HTTP {code}：{}", truncate_chars(detail.trim(), 300)),
            });
        }
        Err(e) => return err("IMAGE_PROVIDER_UNREACHABLE", e.to_string()),
    };
    let payload: Value = match resp.into_json() {
        Ok(v) => v,
        Err(e) => return err("IMAGE_PROVIDER_BAD_RESPONSE", format!("生图供应商响应不是有效 JSON：{e}")),
    };
    let items = payload.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
    if items.is_empty() {
        return json!({
            "ok": false,
            "error": "IMAGE_EMPTY",
            "message": "生图供应商没有返回图片数据",
            "raw": truncate_chars(&payload.to_string(), 500),
        });
    }
    let mut saved = Vec::new();
    for (idx, item) in items.iter().enumerate().take(count as usize) {
        let name = format!("generated-{}-{}", now_ms(), idx + 1);
        if let Some(b64) = item.get("b64_json").and_then(Value::as_str) {
            match base64::engine::general_purpose::STANDARD.decode(b64.as_bytes()) {
                Ok(bytes) => match save_image_bytes(&bytes, &name) {
                    Ok(v) => saved.push(v),
                    Err(e) => saved.push(json!({"ok": false, "error": "IMAGE_SAVE_FAILED", "message": e})),
                },
                Err(e) => saved.push(json!({"ok": false, "error": "IMAGE_DECODE_FAILED", "message": e.to_string()})),
            }
        } else if let Some(img_url) = item.get("url").and_then(Value::as_str) {
            if !(img_url.starts_with("http://") || img_url.starts_with("https://")) {
                saved.push(json!({"ok": false, "error": "IMAGE_URL_INVALID", "message": "供应商返回的图片地址无效"}));
                continue;
            }
            match fetch_image_bytes(img_url, base) {
                Ok(buf) => match save_image_bytes(&buf, &name) {
                    Ok(v) => saved.push(v),
                    Err(e) => saved.push(json!({"ok": false, "error": "IMAGE_SAVE_FAILED", "message": e})),
                },
                Err(e) => {
                    let code = e.split(':').next().unwrap_or("IMAGE_DOWNLOAD_FAILED").trim();
                    saved.push(json!({"ok": false, "error": code, "message": e}));
                }
            }
        }
    }
    let ok = saved.iter().any(|s| s.get("id").is_some());
    json!({
        "ok": ok,
        "prompt": prompt,
        "provider": active,
        "model": model,
        "images": saved,
        "note": "生成的图片已保存到本地上传目录，可在附件列表中查看。",
    })
}

// ───────────────────────────── memory ─────────────────────────────

fn tool_memory_search(args: &Value) -> Value {
    let query = str_arg(args, "query");
    if query.is_empty() {
        return err("QUERY_REQUIRED", "query 不能为空");
    }
    let limit = int_arg(args, "limit", 5).clamp(1, 20) as usize;
    let items = memory::search(query, limit);
    json!({"ok": true, "query": query, "items": items, "count": items.len()})
}

fn tool_memory_get(args: &Value) -> Value {
    let id = str_arg(args, "id");
    if id.is_empty() {
        return err("MEMORY_ID_REQUIRED", "id 不能为空");
    }
    let listed = memory::list();
    let found = listed
        .get("items")
        .and_then(Value::as_array)
        .and_then(|arr| arr.iter().find(|it| it.get("id").and_then(Value::as_str) == Some(id)).cloned());
    match found {
        Some(item) => json!({"ok": true, "item": item}),
        None => err("MEMORY_NOT_FOUND", format!("未找到记忆条目：{id}")),
    }
}

fn tool_memory_save(args: &Value) -> Value {
    let text = str_arg(args, "text");
    if text.is_empty() {
        return err("MEMORY_TEXT_REQUIRED", "text 不能为空");
    }
    let tags = args.get("tags").cloned().unwrap_or_else(|| json!([]));
    match memory::add(text, &tags) {
        Ok(v) => json!({
            "ok": true,
            "saved": true,
            "item": v.get("item").cloned().unwrap_or(Value::Null),
            "message": "已保存为长期记忆，后续对话会自动参考。",
        }),
        Err(e) => err(e.code, e.message),
    }
}

// ───────────────────────────── cron ─────────────────────────────

/// Translate an upstream-style `trigger` string into the personal edition's
/// schedule object (`interval` / `daily` / `cron` / `natural`).
pub fn schedule_from_trigger(trigger: &str, tz_offset: i64) -> Result<Value, String> {
    let t = trigger.trim();
    if let Some(rest) = t.strip_prefix("cron:") {
        return tasks::clean_schedule(&json!({"kind": "cron", "expr": rest.trim()}))
            .map_err(|e| e.message);
    }
    if let Some(rest) = t.strip_prefix("interval:") {
        let seconds: i64 = rest.trim().parse().map_err(|_| "interval 触发规则应为 interval:<秒数>，例如 interval:3600".to_string())?;
        if seconds < 60 {
            return Err("interval 秒数至少为 60".into());
        }
        let minutes = ((seconds + 30) / 60).clamp(1, 10080);
        return tasks::clean_schedule(&json!({"kind": "interval", "minutes": minutes}))
            .map_err(|e| e.message);
    }
    if let Some(rest) = t.strip_prefix("daily:") {
        return tasks::clean_schedule(&json!({"kind": "daily", "time": rest.trim(), "tz_offset": tz_offset}))
            .map_err(|e| e.message);
    }
    if t.starts_with("date:") {
        return Err("个人版定时任务不支持一次性 date 触发，请使用 interval/daily/cron".into());
    }
    match tasks::clean_schedule(&json!({"kind": "natural", "text": t})) {
        Ok(mut s) => {
            // Natural phrases like「每天早上8点」produce a daily schedule with
            // tz_offset 0; rebase it onto the caller's timezone when given.
            if s.get("kind").and_then(Value::as_str) == Some("daily") {
                s["tz_offset"] = json!(tz_offset);
            }
            Ok(s)
        }
        Err(e) => Err(e.message),
    }
}

fn tool_cronjob_list(args: &Value) -> Value {
    let include_disabled = args.get("include_disabled").and_then(Value::as_bool).unwrap_or(true);
    let listed = tasks::list();
    let mut items = listed.get("tasks").and_then(Value::as_array).cloned().unwrap_or_default();
    if !include_disabled {
        items.retain(|t| t.get("enabled").and_then(Value::as_bool).unwrap_or(true));
    }
    let tasks_view: Vec<Value> = items
        .iter()
        .map(|t| {
            let sched = t.get("schedule").and_then(Value::as_str).unwrap_or("").to_string();
            let schedule = t.get("schedule").cloned().unwrap_or(Value::Null);
            json!({
                "id": t.get("id").cloned().unwrap_or(Value::Null),
                "name": t.get("name").cloned().unwrap_or(Value::Null),
                "prompt": t.get("prompt").cloned().unwrap_or(Value::Null),
                "model": t.get("model").cloned().unwrap_or(Value::Null),
                "schedule": schedule,
                "trigger": trigger_from_schedule(t.get("schedule").unwrap_or(&Value::Null), &sched),
                "enabled": t.get("enabled").cloned().unwrap_or(json!(true)),
                "next_run_at": t.get("next_run_at").cloned().unwrap_or(json!(0)),
                "last_run_at": t.get("last_run_at").cloned().unwrap_or(json!(0)),
                "last_status": t.get("last_status").cloned().unwrap_or(json!("")),
                "last_error": t.get("last_error").cloned().unwrap_or(json!("")),
                "run_count": t.get("run_count").cloned().unwrap_or(json!(0)),
            })
        })
        .collect();
    json!({"ok": true, "tasks": tasks_view, "count": tasks_view.len(), "now": listed.get("now").cloned().unwrap_or(json!(now_ms()))})
}

fn trigger_from_schedule(schedule: &Value, _raw: &str) -> String {
    match schedule.get("kind").and_then(Value::as_str).unwrap_or("") {
        "cron" => format!("cron:{}", schedule.get("expr").and_then(Value::as_str).unwrap_or("")),
        "interval" => {
            let minutes = schedule.get("minutes").and_then(Value::as_i64).unwrap_or(60);
            format!("interval:{}", minutes * 60)
        }
        "daily" => format!("daily:{}", schedule.get("time").and_then(Value::as_str).unwrap_or("09:00")),
        _ => String::new(),
    }
}

fn tool_cronjob_get(args: &Value) -> Value {
    let id = str_arg(args, "id");
    if id.is_empty() {
        return err("TASK_ID_REQUIRED", "id 不能为空");
    }
    match tasks::get(id) {
        Ok(t) => json!({"ok": true, "task": t}),
        Err(e) => err(e.code, e.message),
    }
}

fn tool_cronjob_create(args: &Value, ctx: &ToolContext<'_>) -> Value {
    let name = str_arg(args, "name");
    let prompt = str_arg(args, "prompt");
    let trigger = str_arg(args, "trigger");
    if name.is_empty() || prompt.is_empty() || trigger.is_empty() {
        return err("TASK_FIELDS_REQUIRED", "name、prompt、trigger 均为必填");
    }
    // `tz_offset` follows the JS `getTimezoneOffset()` convention (UTC - local).
    // When the model omits it, fall back to the client's timezone so
    // "daily:09:00" means 9am for the user rather than 9am UTC.
    let tz = int_arg(args, "tz_offset", ctx.tz_offset);
    let schedule = match schedule_from_trigger(trigger, tz) {
        Ok(s) => s,
        Err(e) => return err("TASK_SCHEDULE_INVALID", e),
    };
    let model = {
        let m = str_arg(args, "model");
        if m.is_empty() { ctx.default_model.trim().to_string() } else { m.to_string() }
    };
    let mut body = json!({
        "name": name,
        "prompt": prompt,
        "model": model,
        "schedule": schedule,
    });
    if let Some(enabled) = args.get("enabled").and_then(Value::as_bool) {
        body["enabled"] = json!(enabled);
    }
    match tasks::create(&body) {
        Ok(v) => {
            let task = v.get("task").cloned().unwrap_or(Value::Null);
            json!({
                "ok": true,
                "task": task,
                "trigger": trigger_from_schedule(task.get("schedule").unwrap_or(&Value::Null), trigger),
                "message": "定时任务已创建。",
            })
        }
        Err(e) => err(e.code, e.message),
    }
}

fn tool_cronjob_update(args: &Value, ctx: &ToolContext<'_>) -> Value {
    let id = str_arg(args, "id");
    if id.is_empty() {
        return err("TASK_ID_REQUIRED", "id 不能为空");
    }
    let mut patch = serde_json::Map::new();
    for key in ["name", "prompt", "model"] {
        let v = str_arg(args, key);
        if !v.is_empty() {
            patch.insert(key.to_string(), json!(v));
        }
    }
    if let Some(enabled) = args.get("enabled").and_then(Value::as_bool) {
        patch.insert("enabled".to_string(), json!(enabled));
    }
    let trigger = str_arg(args, "trigger");
    if !trigger.is_empty() {
        let tz = int_arg(args, "tz_offset", ctx.tz_offset);
        match schedule_from_trigger(trigger, tz) {
            Ok(s) => {
                patch.insert("schedule".to_string(), s);
            }
            Err(e) => return err("TASK_SCHEDULE_INVALID", e),
        }
    }
    if patch.is_empty() {
        return err("TASK_PATCH_EMPTY", "至少提供一个要更新的字段");
    }
    match tasks::update(id, &Value::Object(patch)) {
        Ok(v) => json!({"ok": true, "task": v.get("task").cloned().unwrap_or(Value::Null)}),
        Err(e) => err(e.code, e.message),
    }
}

fn tool_cronjob_delete(args: &Value) -> Value {
    let id = str_arg(args, "id");
    if id.is_empty() {
        return err("TASK_ID_REQUIRED", "id 不能为空");
    }
    match tasks::remove(id) {
        Ok(_) => json!({"ok": true, "deleted": id}),
        Err(e) => err(e.code, e.message),
    }
}

fn tool_cronjob_run_now(args: &Value) -> Value {
    let id = str_arg(args, "id");
    if id.is_empty() {
        return err("TASK_ID_REQUIRED", "id 不能为空");
    }
    // The actual model call lives in the API layer, which intercepts this
    // tool before dispatching to `execute`.
    err("RUN_NOW_REQUIRES_LOOP", format!("cronjob_run_now:{id} 需要由对话主循环执行"))
}

// ───────────────────────────── mobile (adb) ─────────────────────────────

/// Locate the `adb` executable: env override, Android SDK dirs, or PATH.
pub fn find_adb() -> Option<PathBuf> {
    if let Ok(v) = std::env::var("OCTOP_ADB_PATH") {
        let p = PathBuf::from(v.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    for key in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Ok(root) = std::env::var(key) {
            let cand = PathBuf::from(root).join("platform-tools").join(if cfg!(windows) { "adb.exe" } else { "adb" });
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    let output = Command::new("adb").arg("version").output().ok()?;
    if output.status.success() {
        Some(PathBuf::from("adb"))
    } else {
        None
    }
}

fn adb(args: &[&str]) -> Result<Vec<u8>, String> {
    let exe = find_adb().ok_or_else(|| {
        "未检测到 adb。请安装 Android Platform Tools 并添加到 PATH，或设置环境变量 OCTOP_ADB_PATH 指向 adb 可执行文件。".to_string()
    })?;
    let out = Command::new(&exe).args(args).output().map_err(|e| format!("执行 adb 失败：{e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return Err(if stderr.is_empty() { stdout } else { stderr });
    }
    Ok(out.stdout)
}

fn adb_devices() -> Result<Vec<String>, String> {
    let raw = adb(&["devices"])?;
    let text = String::from_utf8_lossy(&raw).to_string();
    let devices: Vec<String> = text
        .lines()
        .skip(1)
        .filter_map(|l| {
            let mut parts = l.split_whitespace();
            let serial = parts.next()?;
            let state = parts.next()?;
            (state == "device").then(|| serial.to_string())
        })
        .collect();
    Ok(devices)
}

fn resolve_device(args: &Value) -> Result<String, Value> {
    let devices = adb_devices().map_err(|e| json!({"ok": false, "error": "ADB_UNAVAILABLE", "message": e}))?;
    if devices.is_empty() {
        return Err(json!({
            "ok": false,
            "error": "MOBILE_NO_DEVICE",
            "message": "未检测到已连接的 Android 设备。请用 USB 连接设备并开启 USB 调试后重试。",
        }));
    }
    let want = str_arg(args, "device");
    if want.is_empty() {
        return Ok(devices[0].clone());
    }
    if devices.iter().any(|d| d == want) {
        Ok(want.to_string())
    } else {
        Err(json!({
            "ok": false,
            "error": "MOBILE_DEVICE_NOT_FOUND",
            "message": format!("未找到指定设备 {want}，已连接设备：{}", devices.join(", ")),
        }))
    }
}

fn tool_mobile_screenshot(args: &Value) -> Value {
    let serial = match resolve_device(args) {
        Ok(s) => s,
        Err(e) => return e,
    };
    match adb(&["-s", &serial, "exec-out", "screencap", "-p"]) {
        Ok(png) if !png.is_empty() => {
            let dir = crate::personal::personal_root().join("mobile-screenshots");
            if let Err(e) = std::fs::create_dir_all(&dir) {
                return err("SCREENSHOT_IO", e.to_string());
            }
            let file = dir.join(format!("mobile_{}.png", now_ms()));
            match std::fs::write(&file, &png) {
                Ok(_) => json!({
                    "ok": true,
                    "device": serial,
                    "path": file.to_string_lossy().to_string(),
                    "size": png.len(),
                    "format": "png",
                }),
                Err(e) => err("SCREENSHOT_IO", e.to_string()),
            }
        }
        Ok(_) => err("SCREENSHOT_FAILED", "设备返回了空的截图数据"),
        Err(e) => json!({"ok": false, "error": "MOBILE_COMMAND_FAILED", "message": e}),
    }
}

fn tool_mobile_tap(args: &Value) -> Value {
    let (x, y) = (int_arg(args, "x", i64::MIN), int_arg(args, "y", i64::MIN));
    if x < 0 || y < 0 {
        return err("TAP_COORDS_REQUIRED", "需要非负整数坐标 x 和 y");
    }
    let serial = match resolve_device(args) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let (xs, ys) = (x.to_string(), y.to_string());
    match adb(&["-s", &serial, "shell", "input", "tap", &xs, &ys]) {
        Ok(_) => json!({"ok": true, "device": serial, "x": x, "y": y}),
        Err(e) => json!({"ok": false, "error": "MOBILE_COMMAND_FAILED", "message": e}),
    }
}

fn tool_mobile_swipe(args: &Value) -> Value {
    let (x1, y1, x2, y2) = (
        int_arg(args, "x1", i64::MIN),
        int_arg(args, "y1", i64::MIN),
        int_arg(args, "x2", i64::MIN),
        int_arg(args, "y2", i64::MIN),
    );
    if x1 < 0 || y1 < 0 || x2 < 0 || y2 < 0 {
        return err("SWIPE_COORDS_REQUIRED", "需要非负整数坐标 x1、y1、x2、y2");
    }
    let duration = int_arg(args, "duration_ms", 300).clamp(50, 5000);
    let serial = match resolve_device(args) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let (sx1, sy1, sx2, sy2, sd) = (x1.to_string(), y1.to_string(), x2.to_string(), y2.to_string(), duration.to_string());
    match adb(&["-s", &serial, "shell", "input", "swipe", &sx1, &sy1, &sx2, &sy2, &sd]) {
        Ok(_) => json!({"ok": true, "device": serial, "from": [x1, y1], "to": [x2, y2], "duration_ms": duration}),
        Err(e) => json!({"ok": false, "error": "MOBILE_COMMAND_FAILED", "message": e}),
    }
}

fn tool_mobile_launch_app(args: &Value) -> Value {
    let package = str_arg(args, "package");
    if package.is_empty()
        || !package.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
    {
        return err("PACKAGE_INVALID", "package 应为合法的 Android 包名，例如 com.android.settings");
    }
    let serial = match resolve_device(args) {
        Ok(s) => s,
        Err(e) => return e,
    };
    match adb(&[
        "-s", &serial, "shell", "monkey", "-p", package,
        "-c", "android.intent.category.LAUNCHER", "1",
    ]) {
        Ok(out) => json!({
            "ok": true,
            "device": serial,
            "package": package,
            "output": truncate_chars(String::from_utf8_lossy(&out).trim(), 300),
        }),
        Err(e) => json!({"ok": false, "error": "MOBILE_COMMAND_FAILED", "message": e}),
    }
}

fn tool_mobile_ui_dump(args: &Value) -> Value {
    let serial = match resolve_device(args) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let remote = "/sdcard/octop_ui_dump.xml";
    if let Err(e) = adb(&["-s", &serial, "shell", "uiautomator", "dump", remote]) {
        return json!({"ok": false, "error": "MOBILE_COMMAND_FAILED", "message": e});
    }
    match adb(&["-s", &serial, "exec-out", "cat", remote]) {
        Ok(raw) => {
            let xml = String::from_utf8_lossy(&raw).to_string();
            json!({
                "ok": true,
                "device": serial,
                "xml": truncate_chars(&xml, 48000),
            })
        }
        Err(e) => json!({"ok": false, "error": "MOBILE_COMMAND_FAILED", "message": e}),
    }
}

/// Whether a tool name is handled here or needs the API agent loop.
pub fn needs_api_loop(name: &str) -> bool {
    matches!(name, "task" | "cronjob_run_now")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn with_home<T>(tag: &str, f: impl FnOnce() -> T) -> T {
        let _g = crate::personal::TEST_HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved = std::env::var("OCTOP_HOME").ok();
        let root = std::env::temp_dir().join(format!("octop-toolexec-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::env::set_var("OCTOP_HOME", &root);
        let out = f();
        if let Some(v) = saved {
            std::env::set_var("OCTOP_HOME", v);
        } else {
            std::env::remove_var("OCTOP_HOME");
        }
        let _ = std::fs::remove_dir_all(&root);
        out
    }

    fn ctx(todos: &Mutex<Vec<Value>>) -> ToolContext<'_> {
        ToolContext { agent_id: "default", default_model: "official/test", todos, tz_offset: 0 }
    }

    #[test]
    fn memory_tools_roundtrip() {
        with_home("memory", || {
            let todos = Mutex::new(Vec::new());
            let c = ctx(&todos);
            let saved = execute("memory_save", &json!({"text": "用户喜欢深色主题", "tags": ["偏好"]}), &c);
            assert_eq!(saved["ok"], true, "{saved}");
            let id = saved["item"]["id"].as_str().unwrap().to_string();
            let got = execute("memory_get", &json!({"id": id}), &c);
            assert_eq!(got["ok"], true, "{got}");
            assert_eq!(got["item"]["text"], "用户喜欢深色主题");
            let found = execute("memory_search", &json!({"query": "深色主题"}), &c);
            assert_eq!(found["ok"], true);
            assert!(found["count"].as_u64().unwrap() >= 1, "{found}");
            let miss = execute("memory_get", &json!({"id": "mem_nope"}), &c);
            assert_eq!(miss["ok"], false);
        });
    }

    #[test]
    fn write_todos_replaces_list() {
        let todos = Mutex::new(Vec::new());
        let c = ctx(&todos);
        let r = execute("write_todos", &json!({"todos": [
            {"content": "步骤一", "status": "completed"},
            {"content": "步骤二"}
        ]}), &c);
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["done"], 1);
        assert_eq!(r["total"], 2);
        assert_eq!(todos.lock().unwrap().len(), 2);
        let bad = execute("write_todos", &json!({"todos": []}), &c);
        assert_eq!(bad["ok"], false);
    }

    #[test]
    fn cron_tools_create_list_update_delete() {
        with_home("cron", || {
            let todos = Mutex::new(Vec::new());
            let c = ctx(&todos);
            let made = execute("cronjob_create", &json!({
                "name": "每日提醒",
                "prompt": "提醒我喝水",
                "trigger": "daily:09:00",
            }), &c);
            assert_eq!(made["ok"], true, "{made}");
            let id = made["task"]["id"].as_str().unwrap().to_string();
            assert_eq!(made["task"]["model"], "official/test");
            assert_eq!(made["task"]["schedule"]["kind"], "daily");
            let listed = execute("cronjob_list", &json!({}), &c);
            assert_eq!(listed["count"], 1, "{listed}");
            let got = execute("cronjob_get", &json!({"id": id}), &c);
            assert_eq!(got["ok"], true);
            let updated = execute("cronjob_update", &json!({"id": id, "trigger": "interval:1800", "enabled": false}), &c);
            assert_eq!(updated["ok"], true, "{updated}");
            assert_eq!(updated["task"]["schedule"]["minutes"], 30);
            assert_eq!(updated["task"]["enabled"], false);
            let del = execute("cronjob_delete", &json!({"id": id}), &c);
            assert_eq!(del["ok"], true, "{del}");
            let after = execute("cronjob_list", &json!({}), &c);
            assert_eq!(after["count"], 0);
            let bad = execute("cronjob_create", &json!({"name": "x", "prompt": "y", "trigger": "nonsense"}), &c);
            assert_eq!(bad["ok"], false);
        });
    }

    #[test]
    fn cron_daily_defaults_to_client_timezone() {
        with_home("cron-tz", || {
            let todos = Mutex::new(Vec::new());
            // UTC+8 client: "每天 9 点" must be stored as tz_offset -480 (not UTC 0).
            let c = ToolContext { agent_id: "default", default_model: "official/test", todos: &todos, tz_offset: -480 };
            let made = execute("cronjob_create", &json!({
                "name": "东八区提醒",
                "prompt": "提醒我喝水",
                "trigger": "daily:09:00",
            }), &c);
            assert_eq!(made["ok"], true, "{made}");
            assert_eq!(made["task"]["schedule"]["tz_offset"], -480, "{made}");
            let id = made["task"]["id"].as_str().unwrap().to_string();
            // An explicit tz_offset from the model still wins over the client default.
            let updated = execute("cronjob_update", &json!({
                "id": id, "trigger": "daily:08:30", "tz_offset": 60,
            }), &c);
            assert_eq!(updated["ok"], true, "{updated}");
            assert_eq!(updated["task"]["schedule"]["tz_offset"], 60, "{updated}");
            // Natural-language daily phrases are rebased onto the client timezone too.
            let nat = execute("cronjob_create", &json!({
                "name": "自然语言提醒",
                "prompt": "早安",
                "trigger": "每天早上8点",
            }), &c);
            assert_eq!(nat["ok"], true, "{nat}");
            assert_eq!(nat["task"]["schedule"]["kind"], "daily", "{nat}");
            assert_eq!(nat["task"]["schedule"]["tz_offset"], -480, "{nat}");
        });
    }

    #[test]
    fn generate_image_reports_missing_media_config() {
        with_home("media", || {
            let todos = Mutex::new(Vec::new());
            let c = ctx(&todos);
            let r = execute("generate_image", &json!({"prompt": "一只猫"}), &c);
            assert_eq!(r["ok"], false);
            assert_eq!(r["error"], "MEDIA_NOT_CONFIGURED");
        });
    }

    #[test]
    fn web_fetch_blocks_internal_urls() {
        let todos = Mutex::new(Vec::new());
        let c = ctx(&todos);
        for url in ["http://127.0.0.1:8080/x", "http://localhost/a", "file:///etc/passwd", "http://10.0.0.1/"] {
            let r = execute("web_fetch", &json!({"url": url}), &c);
            assert_eq!(r["ok"], false, "{url}: {r}");
        }
    }

    #[test]
    fn html_stripping_keeps_text() {
        let text = strip_html_for_tests("<html><head><title>T</title><style>a{}</style></head><body><h1>标题</h1><script>alert(1)</script><p>正文 &amp; 内容</p></body></html>");
        assert!(text.contains("标题"), "{text}");
        assert!(text.contains("正文 & 内容"), "{text}");
        assert!(!text.contains("alert"), "{text}");
        assert!(!text.contains("<h1>"), "{text}");
    }

    #[test]
    fn fs_tools_are_scoped_to_workspace() {
        with_home("fs", || {
            let todos = Mutex::new(Vec::new());
            let c = ctx(&todos);
            let w = execute("write_file", &json!({"path": "notes/a.txt", "content": "hello world\nsecond line"}), &c);
            assert_eq!(w["ok"], true, "{w}");
            let r = execute("read_file", &json!({"path": "notes/a.txt"}), &c);
            assert_eq!(r["content"], "hello world\nsecond line");
            let ls = execute("ls", &json!({"path": "notes"}), &c);
            assert_eq!(ls["count"], 1, "{ls}");
            let glob = execute("glob", &json!({"pattern": "**/*.txt"}), &c);
            assert_eq!(glob["count"], 1, "{glob}");
            let grep = execute("grep", &json!({"pattern": "second"}), &c);
            assert_eq!(grep["matches"].as_array().unwrap().len(), 1, "{grep}");
            let edit = execute("edit_file", &json!({"path": "notes/a.txt", "old_string": "hello", "new_string": "hi"}), &c);
            assert_eq!(edit["ok"], true, "{edit}");
            assert_eq!(execute("read_file", &json!({"path": "notes/a.txt"}), &c)["content"], "hi world\nsecond line");
            let escape = execute("read_file", &json!({"path": "../secret.txt"}), &c);
            assert_eq!(escape["ok"], false, "{escape}");
            let del = execute("delete", &json!({"path": "notes/a.txt"}), &c);
            assert_eq!(del["ok"], true, "{del}");
        });
    }

    #[test]
    fn mobile_and_browser_report_missing_runtime_without_faking() {
        let todos = Mutex::new(Vec::new());
        let c = ctx(&todos);
        let st = execute("browser_use", &json!({"action": "status"}), &c);
        assert_eq!(st["ok"], true, "{st}");
        assert!(st["supported_actions"].as_array().unwrap().contains(&json!("navigate")));
        let bad = execute("browser_use", &json!({"action": "eval_js", "expression": "1"}), &c);
        assert_eq!(bad["ok"], false);
        assert_eq!(bad["error"], "ACTION_UNSUPPORTED");
        // No adb on CI: must return a structured error rather than ok:true.
        let handoff = execute("mobile_handoff_to_user", &json!({}), &c);
        assert_eq!(handoff["ok"], true);
        if find_adb().is_none() {
            let tap = execute("mobile_tap", &json!({"x": 1, "y": 2}), &c);
            assert_eq!(tap["ok"], false);
            assert_eq!(tap["error"], "ADB_UNAVAILABLE");
        }
    }

    #[test]
    fn redirect_targets_resolve_and_reject_non_http() {
        assert_eq!(
            resolve_redirect("https://example.com/a/b", "https://other.test/x").as_deref(),
            Some("https://other.test/x")
        );
        assert_eq!(
            resolve_redirect("https://example.com/a/b?q=1", "/next").as_deref(),
            Some("https://example.com/next")
        );
        assert_eq!(
            resolve_redirect("https://example.com/a/b", "c").as_deref(),
            Some("https://example.com/a/c")
        );
        assert_eq!(
            resolve_redirect("https://example.com", "c").as_deref(),
            Some("https://example.com/c")
        );
        assert_eq!(
            resolve_redirect("https://example.com", "/c").as_deref(),
            Some("https://example.com/c")
        );
        for bad in ["", "javascript:alert(1)", "file:///etc/passwd", "//evil.test/x", "ftp://x/y"] {
            assert!(resolve_redirect("https://example.com/a", bad).is_none(), "must reject {bad:?}");
        }
        assert!(resolve_redirect("https://example.com/a", "/x\r\nSet-Cookie: a=b").is_none());
    }

    #[test]
    fn browser_urls_are_public_only() {
        for bad in [
            "http://127.0.0.1:8080/api/health",
            "http://localhost/x",
            "http://192.168.1.1/",
            "http://169.254.169.254/latest/meta-data",
            "file:///C:/Windows/win.ini",
            "javascript:alert(1)",
            "--disable-web-security",
        ] {
            assert!(!browser_url_allowed(bad), "must block {bad}");
        }
        assert!(browser_url_allowed("https://example.com/page"));
        // Chrome CLI flags must not be accepted as a window size.
        assert!(valid_window_size("1280,900"));
        assert!(!valid_window_size("1280,900 --user-data-dir=../x"));
        assert!(!valid_window_size("10,900"));
        assert!(!valid_window_size("abc"));
    }

    #[test]
    fn image_download_urls_must_be_public_or_provider_origin() {
        assert!(same_origin("http://127.0.0.1:9000/a.png", "http://127.0.0.1:9000"));
        assert!(!same_origin("http://127.0.0.1:9000/a.png", "http://127.0.0.1:9001"));
        assert!(!same_origin("https://evil.test/a.png", "http://127.0.0.1:9000"));
        // Public origin passes, loopback origin is accepted only for the same
        // configured provider origin, and the link-local metadata service is
        // blocked even when it is "http".
        assert!(fetch_image_bytes("http://169.254.169.254/latest/meta-data", "https://api.example.com")
            .is_err());
        assert!(fetch_image_bytes("http://127.0.0.1:9/a.png", "https://api.example.com").is_err());
    }

    #[test]
    fn browser_text_with_explicit_url_is_validated_before_chrome() {
        let todos = Mutex::new(Vec::new());
        let c = ctx(&todos);
        let r = execute("browser_use", &json!({"action": "text", "url": "http://127.0.0.1:8080/x"}), &c);
        assert_eq!(r["ok"], false);
        assert_eq!(r["error"], "URL_BLOCKED", "{r}");
        let r = execute("browser_use", &json!({"action": "text", "url": "--headless"}), &c);
        assert_eq!(r["ok"], false);
        assert_eq!(r["error"], "URL_INVALID", "{r}");
        let r = execute("browser_use", &json!({"action": "screenshot", "url": "https://example.com", "window_size": "1,2 --x"}), &c);
        assert_eq!(r["ok"], false);
        assert_eq!(r["error"], "WINDOW_SIZE_INVALID", "{r}");
    }

    #[test]
    fn shell_runs_in_workspace_and_reports_exit_code() {
        with_home("shell", || {
            let todos = Mutex::new(Vec::new());
            let c = ctx(&todos);
            let cmd = if cfg!(windows) { "echo hello-shell" } else { "echo hello-shell" };
            let r = execute("shell", &json!({"command": cmd}), &c);
            assert_eq!(r["ok"], true, "{r}");
            assert_eq!(r["exit_code"], 0);
            assert!(r["stdout"].as_str().unwrap().contains("hello-shell"), "{r}");
            assert_eq!(r["timed_out"], false);

            // Non-zero exit must be reported honestly (ok=false + exit_code).
            let bad = execute("shell", &json!({"command": "exit 7"}), &c);
            assert_eq!(bad["ok"], false, "{bad}");
            assert_eq!(bad["exit_code"], 7, "{bad}");

            // The working directory defaults to the workspace root: writing a
            // relative file lands inside <OCTOP_HOME>/workspace/default.
            let w = if cfg!(windows) {
                "echo relative > shell-out.txt"
            } else {
                "echo relative > shell-out.txt"
            };
            let r = execute("shell", &json!({"command": w}), &c);
            assert_eq!(r["ok"], true, "{r}");
            let read = execute("read_file", &json!({"path": "shell-out.txt"}), &c);
            assert_eq!(read["ok"], true, "{read}");
            assert!(read["content"].as_str().unwrap().contains("relative"), "{read}");
        });
    }

    #[test]
    fn shell_rejects_bad_cwd_and_empty_command() {
        with_home("shell-args", || {
            let todos = Mutex::new(Vec::new());
            let c = ctx(&todos);
            let e = execute("shell", &json!({"command": " "}), &c);
            assert_eq!(e["error"], "COMMAND_REQUIRED", "{e}");
            let e = execute("shell", &json!({"command": "echo hi", "cwd": "../outside"}), &c);
            assert_eq!(e["ok"], false, "{e}");
            assert_eq!(e["error"], "CWD_INVALID", "{e}");
            let e = execute("shell", &json!({"command": "echo hi", "cwd": "nope"}), &c);
            assert_eq!(e["error"], "CWD_INVALID", "{e}");
        });
    }

    #[test]
    fn shell_enforces_guardrails_denylist_and_timeout() {
        with_home("shell-guard", || {
            let todos = Mutex::new(Vec::new());
            let c = ctx(&todos);
            // Denylist entry from default guardrails ("rm -rf /").
            let denied = execute("shell", &json!({"command": "rm -rf /"}), &c);
            assert_eq!(denied["ok"], false, "{denied}");
            assert_eq!(denied["error"], "TOOL_DENIED", "{denied}");

            // Timeout: request the minimum, then force a sleep past it. The
            // command spawns a grandchild (`ping` / `sleep`), which must be
            // terminated with the interpreter — otherwise the pipe stays open
            // and this call would block for the full sleep duration.
            let slow = if cfg!(windows) {
                "ping -n 6 127.0.0.1 > nul"
            } else {
                "sleep 5"
            };
            let started = std::time::Instant::now();
            let r = execute("shell", &json!({"command": slow, "timeout_sec": 1}), &c);
            let elapsed = started.elapsed();
            assert_eq!(r["ok"], false, "{r}");
            assert_eq!(r["timed_out"], true, "{r}");
            assert_eq!(r["timeout_sec"], 1, "{r}");
            assert!(
                elapsed < std::time::Duration::from_secs(3),
                "timeout did not cut the process tree: elapsed {elapsed:?}"
            );
        });
    }

    #[test]
    fn shell_caps_unbounded_output() {
        with_home("shell-cap", || {
            let todos = Mutex::new(Vec::new());
            let c = ctx(&todos);
            // A few KB of command text producing several MB of output. Without
            // the read cap the collector would grow unbounded inside the
            // timeout window; the stream readers must stop at the byte cap and
            // the returned text must stay within the tail character limit.
            let loud = if cfg!(windows) {
                "for /L %i in (1,1,200000) do @echo ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"
            } else {
                "yes ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 | head -c 5000000"
            };
            let r = execute("shell", &json!({"command": loud, "timeout_sec": 8}), &c);
            let out = r["stdout"].as_str().unwrap_or("");
            let err = r["stderr"].as_str().unwrap_or("");
            assert!(
                out.chars().count() <= MAX_SHELL_OUTPUT_CHARS + 20,
                "stdout not capped: {} chars",
                out.chars().count()
            );
            assert!(
                err.chars().count() <= MAX_SHELL_OUTPUT_CHARS + 20,
                "stderr not capped: {} chars",
                err.chars().count()
            );
            assert_eq!(r["truncated"], true, "expected truncated output: {r}");
        });
    }

    #[test]
    fn office_tools_roundtrip_in_workspace() {
        with_home("office", || {
            let todos = Mutex::new(Vec::new());
            let c = ctx(&todos);

            let w = execute("office_write", &json!({
                "path": "docs/report.docx",
                "title": "季度报告",
                "paragraphs": ["第一段内容", "第二段"]
            }), &c);
            assert_eq!(w["ok"], true, "{w}");
            assert_eq!(w["format"], "docx");
            let r = execute("office_read", &json!({"path": "docs/report.docx"}), &c);
            assert_eq!(r["ok"], true, "{r}");
            assert_eq!(r["format"], "docx");
            assert_eq!(r["paragraphs"][0], "季度报告");
            assert_eq!(r["paragraphs"][1], "第一段内容");

            let w = execute("office_write", &json!({
                "path": "data/book.xlsx",
                "sheets": [{"name": "销售", "rows": [["月份", "销量"], ["一月", 120], ["二月", 98.5]]}]
            }), &c);
            assert_eq!(w["ok"], true, "{w}");
            let r = execute("office_read", &json!({"path": "data/book.xlsx", "sheet": "销售"}), &c);
            assert_eq!(r["ok"], true, "{r}");
            assert_eq!(r["sheets"][0]["rows"][1][0], "一月");
            assert_eq!(r["sheets"][0]["rows"][1][1], "120");

            let w = execute("office_write", &json!({
                "path": "slides/deck.pptx",
                "slides": [
                    {"title": "项目进展", "bullets": ["里程碑一", "里程碑二"]},
                    {"title": "下一步", "bullets": ["上线"]}
                ]
            }), &c);
            assert_eq!(w["ok"], true, "{w}");
            let r = execute("office_read", &json!({"path": "slides/deck.pptx", "slide": 2}), &c);
            assert_eq!(r["ok"], true, "{r}");
            assert_eq!(r["slides"].as_array().unwrap().len(), 1);
            assert_eq!(r["slides"][0]["texts"], json!(["下一步", "上线"]));

            // Escapes are rejected by the workspace guard.
            let e = execute("office_read", &json!({"path": "../secret.docx"}), &c);
            assert_eq!(e["ok"], false, "{e}");
            let e = execute("office_write", &json!({"path": "../evil.docx", "title": "x"}), &c);
            assert_eq!(e["ok"], false, "{e}");

            // Missing content / unsupported format.
            let e = execute("office_write", &json!({"path": "x.docx"}), &c);
            assert_eq!(e["error"], "OFFICE_CONTENT_REQUIRED", "{e}");
            let e = execute("office_write", &json!({"path": "x.pdf", "title": "x"}), &c);
            assert_eq!(e["error"], "OFFICE_FORMAT_UNSUPPORTED", "{e}");
        });
    }

    #[test]
    fn iso_utc_formats_epoch_and_known_date() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_utc(1_700_000_000_000), "2023-11-14T22:13:20Z");
    }
}
