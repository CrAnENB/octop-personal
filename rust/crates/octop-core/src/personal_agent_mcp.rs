//! In-process MCP gateway & tool-call plumbing — personal edition.
//!
//! Ported from upstream `infra/agent_mcp/*`, `api/routers/agent_mcp.py` and the
//! connector OAuth callback path (`infra/connectors/oauth/*`,
//! `api/routers/auth_oauth.py`). Upstream runs a server-side gateway with
//! per-user sessions; the personal edition reuses the existing HTTP JSON-RPC
//! frame (`tools/list` | `tools/call`) and registers LOCAL experts as MCP tools.
//! No stdio sessions, no remote state. OAuth is reduced to a local loopback
//! redirect with CSRF state generation/verification — platform credentials are
//! supplied by the user and never embedded.

use crate::personal::personal_root;
use crate::personal_experts as experts;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

static OAUTH_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone)]
pub struct McpError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}
impl McpError {
    fn new(code: &'static str, status: u16, msg: impl Into<String>) -> Self {
        Self { code, status, message: msg.into() }
    }
}
pub type McpResult<T> = Result<T, McpError>;

fn oauth_file() -> PathBuf {
    personal_root().join("oauth_states.json")
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

// ───────────────────────────── agents as MCP tools ─────────────────────────────

/// MCP tool name for an expert. Deterministic, safe across locales.
pub fn tool_name(expert_id: &str) -> String {
    let slug: String = expert_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    format!("expert_{}", slug.trim_matches('-'))
}

/// Build the `tools/list` result: every local expert becomes an MCP tool whose
/// input schema accepts a `message`. Description carries the expert summary.
pub fn tools_list() -> McpResult<Value> {
    let listing = experts::list();
    let experts = listing.get("experts").and_then(Value::as_array).cloned().unwrap_or_default();
    let tools: Vec<Value> = experts.iter().map(|e| {
        let id = e.get("id").and_then(Value::as_str).unwrap_or("");
        let name = e.get("name").and_then(Value::as_str).unwrap_or("专家");
        let desc = e.get("description").and_then(Value::as_str).unwrap_or("");
        json!({
            "name": tool_name(id),
            "description": format!("{name}：{desc}（本地专家）").trim_end_matches('：'),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "message": {"type": "string", "description": "发送给专家的问题或指令"}
                },
                "required": ["message"]
            }
        })
    }).collect();
    Ok(json!({"tools": tools}))
}

/// Handle a JSON-RPC request against the in-process gateway.
/// Supports `tools/list` and `tools/call`. `tools/call` resolves the expert and
/// returns a deterministic "prompt envelope" the chat layer can execute: core
/// has no model runtime, so the gateway never pretends to run inference.
pub fn rpc(body: &Value) -> McpResult<Value> {
    let method = body.get("method").and_then(Value::as_str).unwrap_or("");
    match method {
        "tools/list" => Ok(json!({"jsonrpc": "2.0", "id": body.get("id").cloned().unwrap_or(json!(1)), "result": tools_list()?})),
        "tools/call" => {
            let params = body.get("params").cloned().unwrap_or_else(|| json!({}));
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let prefix = "expert_";
            if !name.starts_with(prefix) {
                return Err(McpError::new("MCP_TOOL_UNKNOWN", 404, format!("未知工具：{name}")));
            }
            let expert_id = &name[prefix.len()..];
            let message = params.get("arguments").and_then(|a| a.get("message")).and_then(Value::as_str).unwrap_or("").trim();
            if message.is_empty() {
                return Err(McpError::new("MCP_TOOL_ARGS", 400, "缺少 arguments.message"));
            }
            let listing = experts::list();
            let found = listing.get("experts").and_then(Value::as_array)
                .and_then(|arr| arr.iter().find(|e| e.get("id").and_then(Value::as_str) == Some(expert_id)));
            let Some(expert) = found else {
                return Err(McpError::new("MCP_TOOL_UNKNOWN", 404, format!("专家不存在：{expert_id}")));
            };
            let system_prompt = expert.get("system_prompt").and_then(Value::as_str).unwrap_or("");
            let model = expert.get("model").and_then(Value::as_str).unwrap_or("");
            // The envelope is intentionally explicit: it is a hand-off to the
            // caller's model, NOT simulated inference output.
            let envelope = json!({
                "ok": true,
                "tool": name,
                "expert_id": expert_id,
                "expert_name": expert.get("name").and_then(Value::as_str).unwrap_or(""),
                "model": model,
                "handoff": {
                    "system": system_prompt,
                    "messages": [{"role": "user", "content": message}]
                },
                "note": "本地专家工具返回提示词交接；由对话层使用所选模型执行"
            });
            Ok(json!({"jsonrpc": "2.0", "id": body.get("id").cloned().unwrap_or(json!(1)), "result": {"content": [{"type": "text", "text": envelope.to_string()}], "structuredContent": envelope}}))
        }
        other => Err(McpError::new("MCP_METHOD_INVALID", 400, format!("不支持的方法：{other}"))),
    }
}

// ─────────────────────────── OAuth local loopback ───────────────────────────

fn load_states() -> Value {
    fs::read_to_string(oauth_file())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| json!({}))
}

fn save_states(root: &Value) -> McpResult<()> {
    let path = oauth_file();
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).map_err(|e| McpError::new("OAUTH_IO", 500, e.to_string()))?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(root).unwrap_or_default())
        .map_err(|e| McpError::new("OAUTH_IO", 500, e.to_string()))?;
    fs::rename(&tmp, &path).map_err(|e| McpError::new("OAUTH_IO", 500, e.to_string()))
}

/// Begin an OAuth flow: generate a high-entropy CSRF state, record it with the
/// connector id and redirect URI, return the state and loopback redirect URL.
/// The caller opens the provider's authorize URL with `state` and
/// `redirect_uri`. Nothing is sent to any server by the sidecar itself.
pub fn begin(body: &Value) -> McpResult<Value> {
    let _guard = OAUTH_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let connector_id = body.get("connector_id").and_then(Value::as_str).unwrap_or("").trim();
    if connector_id.is_empty() {
        return Err(McpError::new("OAUTH_CONNECTOR_REQUIRED", 400, "缺少 connector_id"));
    }
    let port = body.get("port").and_then(Value::as_u64).unwrap_or(0);
    if !(1024..=65535).contains(&port) {
        return Err(McpError::new("OAUTH_PORT_INVALID", 400, "回环端口必须在 1024-65535"));
    }
    let state = crate::ulid::new_ulid();
    let mut root = load_states();
    let states = root.as_object_mut().unwrap();
    // Keep at most 64 pending states.
    if states.len() >= 64 {
        if let Some(oldest) = states.iter().min_by_key(|(_, v)| v.get("ts").and_then(Value::as_u64).unwrap_or(0))
            .map(|(k, _)| k.clone()) { states.remove(&oldest); }
    }
    states.insert(state.clone(), json!({
        "connector_id": connector_id,
        "port": port,
        "ts": now_ms() as u64,
        "used": false
    }));
    save_states(&root)?;
    Ok(json!({
        "ok": true,
        "state": state,
        "redirect_uri": format!("http://127.0.0.1:{port}/oauth/callback"),
    }))
}

/// Complete an OAuth flow: validate the returned `state` against the stored
/// record (single-use, 10-minute expiry) and return the connector + code for
/// the caller to exchange at the provider's token endpoint.
pub fn callback(body: &Value) -> McpResult<Value> {
    let _guard = OAUTH_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let state = body.get("state").and_then(Value::as_str).unwrap_or("").trim();
    if state.is_empty() {
        return Err(McpError::new("OAUTH_STATE_REQUIRED", 400, "缺少 state"));
    }
    let mut root = load_states();
    let rec = root.get(state).cloned();
    let Some(rec) = rec else {
        return Err(McpError::new("OAUTH_STATE_INVALID", 400, "未知或已过期的 state"));
    };
    if rec.get("used").and_then(Value::as_bool).unwrap_or(false) {
        return Err(McpError::new("OAUTH_STATE_USED", 400, "state 已被使用"));
    }
    let ts = rec.get("ts").and_then(Value::as_u64).unwrap_or(0) as u128;
    if now_ms().saturating_sub(ts) > 10 * 60 * 1000 {
        return Err(McpError::new("OAUTH_STATE_EXPIRED", 400, "state 已过期"));
    }
    if let Some(err) = body.get("error").and_then(Value::as_str) {
        return Err(McpError::new("OAUTH_DENIED", 400, format!("授权被拒绝：{err}")));
    }
    let code = body.get("code").and_then(Value::as_str).unwrap_or("").trim();
    if code.is_empty() {
        return Err(McpError::new("OAUTH_CODE_REQUIRED", 400, "缺少授权码"));
    }
    if let Some(map) = root.as_object_mut() {
        if let Some(slot) = map.get_mut(state) {
            slot["used"] = json!(true);
        }
    }
    save_states(&root)?;
    Ok(json!({
        "ok": true,
        "connector_id": rec.get("connector_id").and_then(Value::as_str).unwrap_or(""),
        "code": code,
        "state": state,
    }))
}

// ─────────────────────── tool-call SSE event shaping ───────────────────────

/// Normalize an upstream response's `tool_calls` into SSE-ready `tool_call`
/// events. This is transport shaping only — it does not execute anything.
/// Returns an empty vec when the response carries no tool calls, so existing
/// chat behaviour is unchanged for tool-free models.
pub fn tool_call_events(response: &Value) -> Vec<Value> {
    let calls = response
        .pointer("/choices/0/message/tool_calls")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    calls.into_iter().map(|c| {
        let function = c.get("function").cloned().unwrap_or_else(|| json!({}));
        json!({
            "type": "tool_call",
            "id": c.get("id").and_then(Value::as_str).unwrap_or(""),
            "name": function.get("name").and_then(Value::as_str).unwrap_or(""),
            "arguments": function.get("arguments").and_then(Value::as_str).unwrap_or(""),
        })
    }).collect()
}

/// Build a `tool_result` SSE event from a gateway `tools/call` result.
pub fn tool_result_event(call_id: &str, result: &Value) -> Value {
    let text = result
        .pointer("/result/content/0/text")
        .and_then(Value::as_str)
        .unwrap_or("");
    json!({"type": "tool_result", "id": call_id, "text": text})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::personal::TEST_HOME_LOCK;

    #[test]
    fn tools_list_maps_local_experts() {
        // No experts installed → empty tools, still a valid MCP result.
        let r = tools_list().expect("list");
        assert!(r.get("tools").and_then(Value::as_array).is_some());
    }

    #[test]
    fn tool_name_is_deterministic() {
        assert_eq!(tool_name("exp-1"), "expert_exp-1");
        assert_eq!(tool_name("专家 1"), "expert_1");
    }

    #[test]
    fn rpc_rejects_bad_methods_and_args() {
        assert!(rpc(&json!({"method": "tools/nope"})).is_err());
        assert!(rpc(&json!({"method": "tools/call", "params": {"name": "expert_x", "arguments": {}}})).is_err());
        assert!(rpc(&json!({"method": "tools/call", "params": {"name": "other", "arguments": {"message": "hi"}}})).is_err());
    }

    #[test]
    fn oauth_state_single_use_and_validation() {
        let _g = TEST_HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved = std::env::var("OCTOP_HOME").ok();
        let tmp = std::env::temp_dir().join(format!("octop-oauth-test-{}", now_ms()));
        std::env::set_var("OCTOP_HOME", &tmp);
        assert!(begin(&json!({"connector_id": "x"})).is_err(), "missing/invalid port");
        let started = begin(&json!({"connector_id": "conn-1", "port": 54321})).expect("begin");
        let state = started.get("state").and_then(Value::as_str).unwrap().to_string();
        assert_eq!(started.get("redirect_uri").and_then(Value::as_str).unwrap(), "http://127.0.0.1:54321/oauth/callback");
        assert!(callback(&json!({"state": "bogus", "code": "c"})).is_err());
        let done = callback(&json!({"state": state.clone(), "code": "code123"})).expect("callback");
        assert_eq!(done.get("connector_id").and_then(Value::as_str).unwrap(), "conn-1");
        assert!(callback(&json!({"state": state, "code": "again"})).is_err(), "single use");
        if let Some(v) = saved { std::env::set_var("OCTOP_HOME", v); } else { std::env::remove_var("OCTOP_HOME"); }
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn tool_call_events_and_result_event() {
        let resp = json!({"choices": [{"message": {"tool_calls": [
            {"id": "call_1", "function": {"name": "expert_x", "arguments": "{\"message\":\"hi\"}"}}
        ]}}]});
        let evs = tool_call_events(&resp);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0]["type"], "tool_call");
        assert_eq!(evs[0]["name"], "expert_x");
        assert!(tool_call_events(&json!({"choices": [{"message": {}}]})).is_empty());
        let r = tool_result_event("call_1", &json!({"result": {"content": [{"type": "text", "text": "ok"}]}}));
        assert_eq!(r["type"], "tool_result");
        assert_eq!(r["text"], "ok");
    }
}
