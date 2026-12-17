//! Local ops adapters — approvals, TLS preflight, observability buffer.
//!
//! Upstream `security.py` (tool approval), `tls.py` (Let's Encrypt issuance) and
//! `observability.py` (Langfuse / CLS reporting) all need either an execution
//! engine, a public domain/certificate, or an external account. The personal
//! edition keeps the parts that are honest and local:
//!
//! * **Approval chain** — the real decision logic from the `guardrails` domain
//!   (denylist + `require_approval`) plus a persisted request/decide state
//!   machine. This plugs into the 4.2 tool-call display: a tool call can be
//!   gated by an approval request before it is handed to a local expert.
//! * **TLS preflight** — offline validation of domain/email and an explicit
//!   "not configured / needs public domain" result. It never contacts a CA.
//! * **Observability** — a local buffer of report events plus an endpoint
//!   probe envelope, with secret masking. It never uploads anything itself.
//!
//! Data lives in `<OCTOP_HOME>/ops.json`; all core decisions are pure functions
//! over `Value` so they are unit-testable without touching the filesystem.

use crate::personal::personal_root;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

static OPS_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone)]
pub struct OpsError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}
pub type OpsResult<T> = Result<T, OpsError>;

fn err(code: &'static str, status: u16, message: impl Into<String>) -> OpsError {
    OpsError { code, status, message: message.into() }
}
impl std::fmt::Display for OpsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}


fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn file() -> PathBuf {
    personal_root().join("ops.json")
}

fn defaults() -> Value {
    json!({
        "approvals": [],
        "observability_buffer": [],
        "next_id": 1,
    })
}

fn load() -> OpsResult<Value> {
    let mut root = fs::read_to_string(file())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(defaults);
    if !root.is_object() {
        root = defaults();
    }
    for (k, v) in defaults().as_object().unwrap() {
        if root.get(k).is_none() {
            root[k.clone()] = v.clone();
        }
    }
    Ok(root)
}

fn save(root: &Value) -> OpsResult<()> {
    let path = file();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| err("OPS_IO", 500, e.to_string()))?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(root).unwrap_or_default())
        .map_err(|e| err("OPS_IO", 500, e.to_string()))?;
    fs::rename(&tmp, &path).map_err(|e| err("OPS_IO", 500, e.to_string()))
}

fn guardrails_config() -> Value {
    let v = crate::personal_integrations::get("guardrails");
    v.get("settings")
        .cloned()
        .unwrap_or_else(|| json!({"require_approval": [], "command_denylist": []}))
}

// ───────────────────────── tool approval decision (pure) ─────────────────────────

/// Normalize a command into comparable tokens for denylist matching.
///
/// The command is a shell string (`sh -c` / `cmd /C`), so a purely whitespace-
/// based tokenization lets a dangerous command hide behind shell syntax. This
/// normalizer deliberately errs toward *more* matches (false positives only
/// deny a command) and handles the common obfuscations:
///
/// * shell control characters (`; | & ( ) < >` and newlines) act as separators,
///   so `echo x;rm -rf /` is seen as a distinct `rm -rf /` segment;
/// * quote characters are removed anywhere in a token, so `r"m"` becomes `rm`;
/// * case is folded and `--` markers dropped;
/// * adjacent short flags are merged and sorted, so `-rf`, `-fr`, `-r -f` and
///   the Windows-style `/f /s /q` all collapse to one canonical `-fr` / `-fqs`;
/// * a drive-attached path (`c:/y`) is split into `c:` + `/y` so `format c:/y`
///   still matches the `format c:` denylist entry.
///
/// It is a best-effort lexical guard, not a shell parser: variable expansion
/// (`%X%`, `$X`) and command substitution remain out of reach, which is why
/// approval (not the denylist alone) is the primary control.
fn command_tokens(s: &str) -> Vec<String> {
    fn flush(out: &mut Vec<String>, flags: &mut Vec<char>) {
        if flags.is_empty() {
            return;
        }
        let mut letters = flags.clone();
        letters.sort_unstable();
        letters.dedup();
        out.push(format!("-{}", letters.into_iter().collect::<String>()));
        flags.clear();
    }

    // Pass 1: fold case, drop quote characters anywhere, and turn shell
    // metacharacters into whitespace so they become token boundaries.
    const META: &[char] = &[';', '|', '&', '(', ')', '<', '>', '\n', '\r', '\t'];
    let mut cleaned = String::with_capacity(s.len());
    for ch in s.chars() {
        let c = ch.to_ascii_lowercase();
        if matches!(c, '\'' | '"' | '`') {
            continue;
        }
        if META.contains(&c) {
            cleaned.push(' ');
        } else {
            cleaned.push(c);
        }
    }

    // Pass 2: split a drive-attached path (`c:/y`) into `c:` and `/y` so a
    // trailing flag after a drive letter cannot hide the drive token.
    let mut pieces: Vec<String> = Vec::new();
    for raw in cleaned.split_whitespace() {
        let b = raw.as_bytes();
        if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/' {
            pieces.push(raw[..2].to_string());
            pieces.push(raw[2..].to_string());
        } else {
            pieces.push(raw.to_string());
        }
    }

    // Pass 3: canonicalize each piece, merging short flags (both `-rf` and
    // the single-letter Windows `/f` form) into one sorted token.
    let mut out = Vec::new();
    let mut flags: Vec<char> = Vec::new();
    for token in pieces {
        if token.is_empty() || token == "--" {
            continue;
        }
        if let Some(rest) = token.strip_prefix('-') {
            if !token.starts_with("--")
                && !rest.is_empty()
                && rest.chars().all(|c| c.is_ascii_alphabetic())
            {
                flags.extend(rest.chars());
                continue;
            }
        }
        // Windows switches are a single letter after '/', e.g. `/f`, `/s`,
        // `/q`. Only fold the exact two-byte form so Unix paths like `/etc`
        // are left intact.
        if token.len() == 2 {
            if let Some(rest) = token.strip_prefix('/') {
                if rest.chars().all(|c| c.is_ascii_alphabetic()) {
                    flags.extend(rest.chars());
                    continue;
                }
            }
        }
        flush(&mut out, &mut flags);
        out.push(token);
    }
    flush(&mut out, &mut flags);
    out
}

/// Whether `needle` occurs as a contiguous token subsequence in `haystack`.
fn tokens_contain(haystack: &[String], needle: &[String]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    (0..=haystack.len() - needle.len())
        .any(|i| haystack[i..i + needle.len()].iter().eq(needle.iter()))
}

/// Whether a `require_approval` entry applies to a tool name.
///
/// Rules are matched loose enough to survive naming drift between the
/// upstream catalog (`shell`, `execute`) and the personal edition (`delete`):
/// both sides are lowercased with `_` / `-` / spaces removed, then either
/// contains the other. A short alias (`delete` ⊂ `filedelete`) still matches
/// because the tool name is at least 4 characters, so `require_approval:
/// ["file_delete"]` (the default) really does gate `delete`.
fn rule_matches_tool(rule: &str, tool: &str) -> bool {
    let norm = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect()
    };
    let r = norm(rule);
    let t = norm(tool);
    if r.is_empty() || t.is_empty() {
        return false;
    }
    t.contains(&r) || (t.len() >= 4 && r.contains(&t))
}

/// Decide whether a planned tool action is allowed, denied, or needs approval.
///
/// This is the real decision logic (not a stub): a command matching the
/// denylist is denied outright; a tool whose name is in `require_approval`
/// returns `require_approval`; everything else is allowed.
pub fn decide_tool(tool: &str, command: &str, cfg: &Value) -> Value {
    let cmd_tokens = command_tokens(command);
    let denylist: Vec<String> = cfg
        .get("command_denylist")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default();
    if let Some(matched) = denylist
        .iter()
        .find(|d| !d.trim().is_empty() && tokens_contain(&cmd_tokens, &command_tokens(d)))
    {
        return json!({
            "ok": true,
            "decision": "denied",
            "reason": "command_denied",
            "matched": matched,
            "tool": tool,
            "message": "命令命中本机拒绝清单，已拦截。",
        });
    }
    let require: Vec<String> = cfg
        .get("require_approval")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default();
    if require.iter().any(|r| rule_matches_tool(r, tool)) {
        return json!({
            "ok": true,
            "decision": "require_approval",
            "reason": "policy",
            "tool": tool,
            "message": "该工具操作需要用户审批后方可执行。",
        });
    }
    json!({
        "ok": true,
        "decision": "allowed",
        "reason": "ok",
        "tool": tool,
        "message": "未命中拦截或审批策略。",
    })
}

/// Approval check using the persisted guardrails configuration.
pub fn check_tool(tool: &str, command: &str) -> Value {
    decide_tool(tool, command, &guardrails_config())
}

// ───────────────────────── approval request state machine ─────────────────────────

/// Create an approval request from a decision payload (pure id/payload helper).
fn approval_request(id: u64, tool: &str, command: &str, summary: &str) -> Value {
    json!({
        "id": format!("apr-{id}"),
        "tool": tool,
        "command": command,
        "summary": summary,
        "status": "pending",
        "created_at": now_ms(),
        "decided_at": Value::Null,
        "reason": Value::Null,
    })
}

/// Apply an approve/deny decision to one record in an approval list (pure).
fn apply_decision(records: &mut [Value], id: &str, approve: bool, reason: &str) -> bool {
    let target = records
        .iter_mut()
        .find(|r| r.get("id").and_then(Value::as_str) == Some(id));
    let Some(record) = target else {
        return false;
    };
    if record.get("status").and_then(Value::as_str) != Some("pending") {
        return false;
    }
    if let Some(map) = record.as_object_mut() {
        map.insert("status".into(), json!(if approve { "approved" } else { "denied" }));
        map.insert("decided_at".into(), json!(now_ms()));
        map.insert("reason".into(), json!(reason));
    }
    true
}

/// Persisted approve/deny for an approval request.
pub fn decide_approval(
    id: &str,
    approve: bool,
    reason: &str,
) -> OpsResult<Value> {
    let _g = OPS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut root = load()?;
    let mut records = root
        .get_mut("approvals")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| err("OPS_STATE", 500, "审批记录格式错误"))?;
    if !apply_decision(&mut records, id, approve, reason) {
        return Err(err("APPROVAL_NOT_PENDING", 409, "审批不存在或已处理"));
    }
    let out = records
        .iter()
        .find(|r| r.get("id").and_then(Value::as_str) == Some(id))
        .cloned()
        .unwrap_or_else(|| json!({"id": id}));
    save(&root)?;
    Ok(out)
}

/// Request an approval. Returns the decision when no approval is needed, or a
/// persisted pending request otherwise.
pub fn request_approval(tool: &str, command: &str, summary: &str) -> OpsResult<Value> {
    let _g = OPS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let decision = check_tool(tool, command);
    match decision.get("decision").and_then(Value::as_str) {
        Some("allowed") | Some("denied") => return Ok(decision),
        _ => {}
    }
    let mut root = load()?;
    // Idempotent for an already-pending identical request: re-asking the user
    // for the same (tool, command) pair would only clutter the approval panel
    // (repeated model retries must not spawn duplicate pending records).
    if let Some(existing) = root
        .get("approvals")
        .and_then(Value::as_array)
        .and_then(|list| {
            list.iter().find(|r| {
                r.get("status").and_then(Value::as_str) == Some("pending")
                    && r.get("tool").and_then(Value::as_str) == Some(tool)
                    && r.get("command").and_then(Value::as_str) == Some(command)
            })
        })
        .cloned()
    {
        return Ok(json!({
            "ok": true,
            "decision": "require_approval",
            "reason": "policy",
            "tool": tool,
            "request": existing,
            "message": "已存在待处理的审批请求，请用户在本地确认。",
        }));
    }
    let next_id = root.get("next_id").and_then(Value::as_u64).unwrap_or(1);
    let request = approval_request(next_id, tool, command, summary);
    root["next_id"] = json!(next_id + 1);
    root.get_mut("approvals")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| err("OPS_STATE", 500, "审批记录格式错误"))?
        .push(request.clone());
    // Cap stored approvals to keep the file bounded.
    let max = 200usize;
    if let Some(list) = root.get_mut("approvals").and_then(Value::as_array_mut) {
        if list.len() > max {
            let drain = list.len() - max;
            list.drain(0..drain);
        }
    }
    save(&root)?;
    Ok(json!({
        "ok": true,
        "decision": "require_approval",
        "reason": "policy",
        "tool": tool,
        "request": request,
        "message": "已创建审批请求，待用户在本地确认。",
    }))
}

/// Atomically check and consume the user's approval for this exact
/// (tool, command) pair: the user's approval unblocks one retry, so the
/// matching record is moved from `approved` to `consumed` (it stays in history,
/// never reused as consent). Only the *newest* record for the pair counts, so a
/// later `denied` decision overrides an older approval. Returns true when a
/// record was consumed and the caller may proceed.
pub fn consume_approval(tool: &str, command: &str) -> bool {
    let _g = OPS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(mut root) = load() else {
        return false;
    };
    let Some(records) = root.get_mut("approvals").and_then(Value::as_array_mut) else {
        return false;
    };
    let idx = records.iter().rposition(|r| {
        r.get("tool").and_then(Value::as_str) == Some(tool)
            && r.get("command").and_then(Value::as_str) == Some(command)
    });
    let Some(idx) = idx else {
        return false;
    };
    if records[idx].get("status").and_then(Value::as_str) != Some("approved") {
        return false;
    }
    if let Some(map) = records[idx].as_object_mut() {
        map.insert("status".into(), json!("consumed"));
    }
    save(&root).is_ok()
}

/// List persisted approval requests, newest first.
pub fn list_approvals() -> Value {
    let _g = OPS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    match load() {
        Ok(root) => {
            let mut items = root
                .get("approvals")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            items.reverse();
            json!({"ok": true, "approvals": items})
        }
        Err(e) => json!({"ok": false, "error": e.code, "message": e.message}),
    }
}

// ───────────────────────── TLS preflight (pure) ─────────────────────────

/// Offline preflight validation for TLS issuance. Never contacts a CA.
pub fn tls_preflight(cfg: &Value) -> Value {
    let enabled = cfg.get("enabled").and_then(Value::as_bool).unwrap_or(false);
    let domain = cfg.get("domain").and_then(Value::as_str).unwrap_or("").trim();
    let email = cfg.get("email").and_then(Value::as_str).unwrap_or("").trim();
    let domain_ok = !domain.is_empty()
        && domain.len() <= 253
        && domain.split('.').count() >= 2
        && !domain.contains(' ')
        && !domain.starts_with('.')
        && !domain.ends_with('.');
    let email_ok = !email.is_empty()
        && email.contains('@')
        && email.split('@').count() == 2
        && email.len() <= 254;
    let ready = enabled && domain_ok && email_ok;
    json!({
        "ok": true,
        "enabled": enabled,
        "checks": {
            "domain": domain_ok,
            "email": email_ok,
        },
        "ready": ready,
        "message": if ready {
            "配置通过签发前检；实际签发需要公网域名与 ACME 账户，个人版不执行。"
        } else {
            "配置不完整；请填写有效域名与邮箱。个人版不执行 Let's Encrypt 签发。"
        },
    })
}

pub fn tls_status() -> Value {
    let cfg = crate::personal_integrations::get("tls");
    let empty = json!({});
    let settings = cfg.get("settings").unwrap_or(&empty);
    tls_preflight(settings)
}

// ───────────────────────── observability buffer ─────────────────────────

/// Mask secret fields in a report payload before buffering/display. (pure)
pub fn mask_secrets(value: &Value) -> Value {
    let mut v = value.clone();
    let secret_keys = ["api_key", "secret_key", "token", "app_secret", "access_token", "password"];
    fn walk(v: &mut Value, keys: &[&str]) {
        match v {
            Value::Object(map) => {
                for (k, child) in map.iter_mut() {
                    if keys.contains(&k.as_str()) && child.is_string() {
                        let s = child.as_str().unwrap_or("");
                        *child = json!(if s.is_empty() { "" } else { "********" });
                    } else {
                        walk(child, keys);
                    }
                }
            }
            Value::Array(arr) => {
                for c in arr {
                    walk(c, keys);
                }
            }
            _ => {}
        }
    }
    walk(&mut v, &secret_keys);
    v
}

/// Observability configuration status with secrets masked. (pure)
pub fn observability_status(cfg: &Value) -> Value {
    let empty = json!({});
    let langfuse = cfg.get("langfuse").unwrap_or(&empty);
    let cls = cfg.get("cls").unwrap_or(&empty);
    let langfuse_ready = langfuse.get("enabled").and_then(Value::as_bool).unwrap_or(false)
        && !langfuse.get("public_key").and_then(Value::as_str).unwrap_or("").is_empty();
    let cls_ready = cls.get("enabled").and_then(Value::as_bool).unwrap_or(false)
        && !cls.get("topic_id").and_then(Value::as_str).unwrap_or("").is_empty();
    json!({
        "ok": true,
        "langfuse": {
            "configured": langfuse_ready,
            "public_key_set": !langfuse.get("public_key").and_then(Value::as_str).unwrap_or("").is_empty(),
            "host": langfuse.get("host").and_then(Value::as_str).unwrap_or(""),
        },
        "cls": {
            "configured": cls_ready,
            "region": cls.get("region").and_then(Value::as_str).unwrap_or(""),
            "topic_id_set": !cls.get("topic_id").and_then(Value::as_str).unwrap_or("").is_empty(),
        },
        "message": "上报适配器仅构造信封与本地缓冲；实际发送需外部账户与网络，个人版不自动上报。",
    })
}

pub fn observability_state() -> Value {
    let cfg = crate::personal_integrations::get("observability");
    let empty = json!({});
    let settings = cfg.get("settings").unwrap_or(&empty);
    observability_status(settings)
}

/// Append a masked report event to the local buffer (best-effort, capped).
pub fn buffer_event(event: &Value) -> OpsResult<Value> {
    let _g = OPS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut root = load()?;
    let clean = mask_secrets(event);
    let record = json!({
        "id": format!("evt-{}", now_ms()),
        "event": clean,
    });
    let buf = root
        .get_mut("observability_buffer")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| err("OPS_STATE", 500, "缓冲格式错误"))?;
    buf.push(record.clone());
    const MAX_BUFFER: usize = 500;
    if buf.len() > MAX_BUFFER {
        let drain = buf.len() - MAX_BUFFER;
        buf.drain(0..drain);
    }
    save(&root)?;
    Ok(json!({"ok": true, "record": record}))
}

/// Read the local observability buffer (newest first, capped at 100).
pub fn list_events() -> Value {
    let _g = OPS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    match load() {
        Ok(root) => {
            let mut items = root
                .get("observability_buffer")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            items.reverse();
            items.truncate(100);
            json!({"ok": true, "events": items})
        }
        Err(e) => json!({"ok": false, "error": e.code, "message": e.message}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gcfg() -> Value {
        json!({
            "require_approval": ["shell", "file_delete"],
            "command_denylist": ["rm -rf /", "format c:"],
        })
    }

    #[test]
    fn decide_tool_gates_personal_delete_alias() {
        // Default guardrails list "file_delete"; the personal edition's file
        // removal tool is named `delete`, which must still be gated.
        let d = decide_tool("delete", r#"{"path":"a.txt"}"#, &gcfg());
        assert_eq!(d["decision"].as_str(), Some("require_approval"));
        // `require_approval` aliases normalize both sides.
        let cfg = json!({"require_approval": ["file-delete"], "command_denylist": []});
        assert_eq!(decide_tool("delete", "x", &cfg)["decision"].as_str(), Some("require_approval"));
        // Short unrelated names never match a longer rule by accident.
        let cfg = json!({"require_approval": ["shell"], "command_denylist": []});
        assert_eq!(decide_tool("ls", "x", &cfg)["decision"].as_str(), Some("allowed"));
        let cfg = json!({"require_approval": ["delete"], "command_denylist": []});
        assert_eq!(decide_tool("ls", "x", &cfg)["decision"].as_str(), Some("allowed"));
    }

    #[test]
    fn decide_tool_denies_denylisted_command() {
        let d = decide_tool("shell", "echo rm -rf / ok", &gcfg());
        assert_eq!(d["decision"].as_str(), Some("denied"));
        assert_eq!(d["reason"].as_str(), Some("command_denied"));
    }

    #[test]
    fn decide_tool_requires_approval_for_shell() {
        let d = decide_tool("shell_execute", "ls -la", &gcfg());
        assert_eq!(d["decision"].as_str(), Some("require_approval"));
    }

    #[test]
    fn decide_tool_allows_benign_tool() {
        let d = decide_tool("read_file", "cat notes.md", &gcfg());
        assert_eq!(d["decision"].as_str(), Some("allowed"));
    }

    #[test]
    fn decide_tool_denylist_matches_normalized_token_variants() {
        let cfg = gcfg();
        for cmd in [
            "rm -rf /",
            "rm\t-rf\t/",
            "rm -r -f /",
            "rm -fr /",
            "echo rm\t-rf\t/ ok",
            "RM -RF /",
        ] {
            let d = decide_tool("shell", cmd, &cfg);
            assert_eq!(d["decision"].as_str(), Some("denied"), "not denied: {cmd:?}");
        }
        let ok = decide_tool("read_file", "git status", &cfg);
        assert_eq!(ok["decision"].as_str(), Some("allowed"));
        // A non-contiguous / partial token must not be denied.
        let ok = decide_tool("read_file", "echo remove -rf", &cfg);
        assert_eq!(ok["decision"].as_str(), Some("allowed"));
    }

    #[test]
    fn decide_tool_denylist_catches_shell_obfuscation() {
        // Each of these executes an equivalent dangerous command under a real
        // shell but would slip past a naive whitespace tokenizer.
        let cfg = json!({
            "require_approval": ["shell"],
            "command_denylist": ["rm -rf /", "format c:", "del /f /s /q"],
        });
        for cmd in [
            "echo x;rm -rf /",          // shell separator
            "echo ok && rm -rf /",       // && separator
            "r\"m\" -rf /",              // quote inside a token
            "FORMAT C:/y",               // drive-attached trailing switch
            "del /q /s /f",              // Windows switch reordering
            "echo x|del /f /s /q",       // pipe separator + switches
        ] {
            let d = decide_tool("shell", cmd, &cfg);
            assert_eq!(d["decision"].as_str(), Some("denied"), "not denied: {cmd:?}");
        }
        // Benign commands with paths/switches must not be falsely denied.
        for cmd in ["ls /etc /var", "git status", "echo remove -rf", "dir C:\\Users"] {
            let d = decide_tool("shell", cmd, &cfg);
            assert_eq!(d["decision"].as_str(), Some("require_approval"), "false positive: {cmd:?}");
        }
    }

    #[test]
    fn consume_approval_is_single_use_and_respects_latest_decision() {
        // NOTE: do not take `OPS_LOCK` here — the functions under test lock it
        // internally (std::sync::Mutex is not re-entrant). Serialize on the
        // shared test-home lock instead.
        let _g = crate::personal::TEST_HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved = std::env::var("OCTOP_HOME").ok();
        let root = std::env::temp_dir().join(format!("octop-ops-consume-{}", now_ms()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::env::set_var("OCTOP_HOME", &root);

        let args = r#"{"path":"a.txt"}"#;
        // A pending request alone is never consent.
        request_approval("delete", args, "s").expect("request");
        assert!(!consume_approval("delete", args), "pending must not pass");
        let pending_id = list_approvals()["approvals"][0]["id"].as_str().unwrap().to_string();
        // Repeated identical requests are idempotent (no duplicate pending rows).
        let again = request_approval("delete", args, "s").expect("request again");
        assert_eq!(again["request"]["id"], pending_id.as_str());
        let pending_count = list_approvals()["approvals"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["status"] == "pending")
            .count();
        assert_eq!(pending_count, 1, "must not duplicate pending requests");

        decide_approval(&pending_id, true, "ok").expect("approve");
        assert!(consume_approval("delete", args), "approved record must pass once");
        assert!(!consume_approval("delete", args), "consumed approval must not be reusable");
        let status = list_approvals()["approvals"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == pending_id.as_str())
            .map(|a| a["status"].as_str().unwrap_or("").to_string())
            .unwrap_or_default();
        assert_eq!(status, "consumed");
        // A different argument string never rides on that approval.
        assert!(!consume_approval("delete", r#"{"path":"b.txt"}"#), "args must match exactly");

        // A newer `denied` decision supersedes an older approval for the pair.
        request_approval("delete", args, "s").expect("request 2");
        let items = list_approvals()["approvals"].clone();
        let id2 = items
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["status"] == "pending")
            .expect("new pending")["id"]
            .as_str()
            .unwrap()
            .to_string();
        decide_approval(&id2, true, "first").expect("approve 2");
        request_approval("delete", args, "s").expect("request 3");
        let id3 = list_approvals()["approvals"][0]["id"].as_str().unwrap().to_string();
        decide_approval(&id3, false, "changed my mind").expect("deny 2");
        assert!(
            !consume_approval("delete", args),
            "latest record is denied, so the older approval must not pass"
        );

        if let Some(v) = saved { std::env::set_var("OCTOP_HOME", v); } else { std::env::remove_var("OCTOP_HOME"); }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn apply_decision_transitions_pending_only() {
        let mut records = vec![approval_request(1, "shell", "ls", "test")];
        assert!(apply_decision(&mut records, "apr-1", true, "ok"));
        assert_eq!(records[0]["status"].as_str(), Some("approved"));
        // second decision on a resolved record fails
        assert!(!apply_decision(&mut records, "apr-1", false, "retry"));
        assert!(!apply_decision(&mut records, "apr-999", true, "missing"));
    }

    #[test]
    fn tls_preflight_validates_offline() {
        let bad = tls_preflight(&json!({"enabled": true, "domain": "", "email": "x"}));
        assert_eq!(bad["ready"].as_bool(), Some(false));
        assert_eq!(bad["checks"]["email"].as_bool(), Some(false));
        let ok = tls_preflight(&json!({
            "enabled": true, "domain": "example.com", "email": "a@example.com"
        }));
        assert_eq!(ok["ready"].as_bool(), Some(true));
    }

    #[test]
    fn mask_secrets_hides_all_secret_fields() {
        let masked = mask_secrets(&json!({
            "api_key": "sk-123",
            "nested": {"token": "tok", "safe": "visible"},
            "list": [{"secret_key": "s"}]
        }));
        assert_eq!(masked["api_key"].as_str(), Some("********"));
        assert_eq!(masked["nested"]["token"].as_str(), Some("********"));
        assert_eq!(masked["nested"]["safe"].as_str(), Some("visible"));
        assert_eq!(masked["list"][0]["secret_key"].as_str(), Some("********"));
        assert!(!masked.to_string().contains("sk-123"));
    }

    #[test]
    fn observability_status_reports_configured_flags() {
        let s = observability_status(&json!({
            "langfuse": {"enabled": true, "public_key": "pk", "host": "https://x"},
            "cls": {"enabled": false, "topic_id": ""}
        }));
        assert_eq!(s["langfuse"]["configured"].as_bool(), Some(true));
        assert_eq!(s["cls"]["configured"].as_bool(), Some(false));
    }
}
