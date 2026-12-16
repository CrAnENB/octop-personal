//! IM channel runtime: adapter contract, agent bridge and connection manager.
//!
//! Concrete protocol adapters live in [`crate::channels`] and are registered
//! from [`register_builtin`]. Every inbound message is forwarded to the single
//! agent entry point via [`RuntimeContext::ask_agent`] -- no channel adapter
//! is allowed to call a model directly.

use anyhow::{anyhow, bail, Context, Result};
use axum::{extract::Path, Extension, Json};
use octop_core::channels_gateway::{canonical_kind, credential_spec, ChannelKind};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinHandle;

/// Boxed future returned by every adapter's `run`.
///
/// The concrete signature is deliberately boxed rather than RPITIT: the
/// manager stores `Arc<dyn ChannelAdapter>` and RPITIT methods are not
/// object-safe. See `register_builtin` for an implementation example.
pub type AdapterFuture = Pin<Box<dyn Future<Output = Result<()>> + Send + 'static>>;

/// Helper for adapter authors: `crate::channels_runtime::boxed(async move { ... })`.
pub fn boxed<F>(future: F) -> AdapterFuture
where
    F: Future<Output = Result<()>> + Send + 'static,
{
    Box::pin(future)
}

/// Implemented by each channel under `src/channels/`.
///
/// `kind()` must return the persisted config key: `feishu`, `dingtalk`,
/// `wecom`, `qq` or `wechat` (the WeChat iLink Bot key kept for compatibility).
pub trait ChannelAdapter: Send + Sync + 'static {
    fn kind(&self) -> &'static str;
    fn run(self: Arc<Self>, ctx: Arc<RuntimeContext>) -> AdapterFuture;
}

/// Default model used by channel conversations.
///
/// The dashboard has no hard-coded default: it selects an `official/<id>`
/// from the account's model list at runtime (`modelEntries()` in app.js).
/// Channels start headless, so they use this stable placeholder, which the
/// unified `chat` route resolves through the same official/workbuddy branch;
/// deployers can point it at a real model id with
/// `FERRIOCTO_CHANNELS_MODEL`.
pub const DEFAULT_MODEL: &str = "official/default";

/// Environment overrides for headless channel conversations.
pub const MODEL_ENV: &str = "FERRIOCTO_CHANNELS_MODEL";
pub const ACCOUNT_ENV: &str = "FERRIOCTO_CHANNEL_ACCOUNT_ID";

/// Shared context handed to every running adapter.
#[derive(Debug, Clone)]
pub struct RuntimeContext {
    /// Actual loopback port the sidecar bound (may be assigned by the shell).
    pub port: u16,
    /// Model id forwarded to `/api/personal/chat`.
    pub model: String,
    /// Optional account binding for headless chat.
    pub account_id: String,
}

impl RuntimeContext {
    pub fn new(port: u16) -> Self {
        let model = std::env::var(MODEL_ENV)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_MODEL.to_string());
        let account_id = std::env::var(ACCOUNT_ENV)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_default();
        Self {
            port,
            model,
            account_id,
        }
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    pub fn with_account_id(mut self, account_id: impl Into<String>) -> Self {
        self.account_id = account_id.into();
        self
    }

    /// Unified agent endpoint. This is the only model call path for channels.
    pub fn endpoint(&self) -> String {
        format!("http://127.0.0.1:{}/api/personal/chat", self.port)
    }

    /// Ask the existing agent entry point for a complete reply.
    ///
    /// Tolerates the reply being at `choices[0].message.content`,
    /// `choices[0].content`, top-level `content` or top-level `reply`.
    pub async fn ask_agent(&self, text: String, history: Vec<Value>) -> Result<String> {
        let body = chat_request_body(&self.model, text, history);
        let response = reqwest::Client::new()
            .post(self.endpoint())
            .json(&body)
            .send()
            .await
            .context("agent chat request failed")?;
        let status = response.status();
        let payload: Value = response.json().await.context("agent chat body is not JSON")?;
        if !status.is_success() {
            bail!("agent chat returned {status}: {payload}");
        }
        extract_reply(&payload)
            .map(str::to_string)
            .ok_or_else(|| anyhow!("agent chat response has no text content"))
    }
}

/// Request body sent to the unified chat route. Kept pure for unit tests.
fn chat_request_body(model: &str, text: String, mut history: Vec<Value>) -> Value {
    history.push(json!({"role": "user", "content": text}));
    json!({"model": model, "messages": history})
}

/// Extract a reply string from the several shapes the chat route may emit.
fn extract_reply(payload: &Value) -> Option<&str> {
    if let Some(choice) = payload
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
    {
        if let Some(s) = choice
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(Value::as_str)
        {
            return Some(s);
        }
        if let Some(s) = choice.get("content").and_then(Value::as_str) {
            return Some(s);
        }
    }
    payload
        .get("content")
        .and_then(Value::as_str)
        .or_else(|| payload.get("reply").and_then(Value::as_str))
}

struct TaskEntry {
    handle: JoinHandle<()>,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct ChannelState {
    started_at: Option<Instant>,
    last_error: Option<String>,
}

/// Sender hook used by `send-test`. Adapter authors register a closure that
/// pushes one message to the platform; no sender is registered in the
/// skeleton, so `send-test` honestly reports `SEND_UNAVAILABLE` until then.
pub type SenderFn = Arc<
    dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'static>> + Send + Sync,
>;

/// Owns all running channel connections and their lifecycle state.
pub struct ChannelManager {
    adapters: RwLock<HashMap<String, Arc<dyn ChannelAdapter>>>,
    tasks: Mutex<HashMap<String, TaskEntry>>,
    senders: RwLock<HashMap<String, SenderFn>>,
    states: Arc<Mutex<HashMap<String, ChannelState>>>,
    ctx: Arc<RuntimeContext>,
}

impl ChannelManager {
    pub fn new(ctx: Arc<RuntimeContext>) -> Self {
        Self {
            adapters: RwLock::new(HashMap::new()),
            tasks: Mutex::new(HashMap::new()),
            senders: RwLock::new(HashMap::new()),
            states: Arc::new(Mutex::new(HashMap::new())),
            ctx,
        }
    }

    pub fn context(&self) -> Arc<RuntimeContext> {
        Arc::clone(&self.ctx)
    }

    fn storage_key(kind: &str) -> Result<String> {
        canonical_kind(kind)
            .map(str::to_string)
            .ok_or_else(|| anyhow!("未知的 IM 通道类型: {kind}"))
    }

    /// Register an adapter. The map key is the canonical config kind.
    pub async fn register(&self, adapter: Arc<dyn ChannelAdapter>) {
        let key = Self::storage_key(adapter.kind()).unwrap_or_else(|_| adapter.kind().to_string());
        self.adapters.write().await.insert(key, adapter);
    }

    /// Register the outbound hook used by `send-test`.
    pub async fn register_sender(&self, kind: &str, sender: SenderFn) {
        if let Ok(key) = Self::storage_key(kind) {
            self.senders.write().await.insert(key, sender);
        }
    }

    /// Stop a running task, if any, without touching registration.
    async fn cancel_task(&self, key: &str) {
        if let Some(task) = self.tasks.lock().await.remove(key) {
            task.cancel.store(true, Ordering::Relaxed);
            task.handle.abort();
        }
        let mut states = self.states.lock().await;
        if let Some(state) = states.get_mut(key) {
            state.started_at = None;
        }
    }

    /// Start (or restart) a channel. Existing task is cancelled first.
    /// Failures are retried with exponential backoff 2/4/8/... capped at 60s.
    pub async fn start(&self, kind: &str) -> Result<()> {
        let key = Self::storage_key(kind)?;
        require_credentials(&key)?;
        let adapter = self
            .adapters
            .read()
            .await
            .get(&key)
            .cloned()
            .ok_or_else(|| anyhow!("渠道 {key} 的适配器尚未注册"))?;

        self.cancel_task(&key).await;
        let cancel = Arc::new(AtomicBool::new(false));
        let states = Arc::clone(&self.states);
        {
            let mut guard = states.lock().await;
            let state = guard.entry(key.clone()).or_default();
            state.started_at = Some(Instant::now());
            state.last_error = None;
        }

        let ctx = Arc::clone(&self.ctx);
        let task_key = key.clone();
        let task_cancel = Arc::clone(&cancel);
        let handle = tokio::spawn(async move {
            let mut backoff_secs = 2u64;
            loop {
                if task_cancel.load(Ordering::Relaxed) {
                    break;
                }
                match Arc::clone(&adapter).run(Arc::clone(&ctx)).await {
                    Ok(()) => {
                        // A clean return still means the persistent connection
                        // ended; reconnect after a short pause.
                        {
                            let mut guard = states.lock().await;
                            if let Some(state) = guard.get_mut(&task_key) {
                                state.last_error = None;
                            }
                        }
                    }
                    Err(e) => {
                        {
                            let mut guard = states.lock().await;
                            if let Some(state) = guard.get_mut(&task_key) {
                                state.last_error = Some(e.to_string());
                            }
                        }
                    }
                }
                if task_cancel.load(Ordering::Relaxed) {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                backoff_secs = backoff_secs.saturating_mul(2).min(60);
            }
        });
        self.tasks
            .lock()
            .await
            .insert(key, TaskEntry { handle, cancel });
        Ok(())
    }

    /// Abort a channel's task.
    pub async fn stop(&self, kind: &str) -> Result<()> {
        let key = Self::storage_key(kind)?;
        self.cancel_task(&key).await;
        Ok(())
    }

    /// Snapshot of all five channels for the dashboard status badge.
    pub async fn status(&self) -> Vec<Value> {
        let tasks = self.tasks.lock().await;
        let adapters = self.adapters.read().await;
        let states = self.states.lock().await;
        ChannelKind::all()
            .iter()
            .map(|kind| {
                let key = kind.config_str();
                let state = states.get(key);
                let running = tasks.get(key).map(|t| !t.handle.is_finished()).unwrap_or(false);
                let uptime_secs = state
                    .and_then(|s| s.started_at)
                    .map(|t| t.elapsed().as_secs())
                    .unwrap_or(0);
                json!({
                    "kind": key,
                    "label": kind.label(),
                    "running": running,
                    "registered": adapters.contains_key(key),
                    "last_error": state.and_then(|s| s.last_error.clone()).unwrap_or_default(),
                    "uptime_secs": uptime_secs,
                })
            })
            .collect()
    }

    /// Send one test message through the registered sender hook.
    pub async fn send_test(&self, kind: &str, text: &str) -> Value {
        let key = match Self::storage_key(kind) {
            Ok(k) => k,
            Err(e) => {
                return json!({"ok": false, "error": "CHANNEL_KIND_INVALID", "message": e.to_string()})
            }
        };
        if let Err(e) = require_credentials(&key) {
            return json!({"ok": false, "error": "CREDENTIALS_INCOMPLETE", "message": e.to_string()});
        }
        let sender = self.senders.read().await.get(&key).cloned();
        let Some(sender) = sender else {
            return json!({
                "ok": false,
                "error": "SEND_UNAVAILABLE",
                "message": format!("渠道 {key} 尚未注册发送器"),
            });
        };
        match sender(text.to_string()).await {
            Ok(()) => json!({"ok": true, "kind": key, "sent": true}),
            Err(e) => json!({"ok": false, "error": "SEND_FAILED", "message": e.to_string()}),
        }
    }
}

/// Registration point for the five concrete adapters. Parallel implementors
/// should add one line per channel here once `src/channels/<kind>.rs` exists:
///
/// ```ignore
/// manager.register(Arc::new(crate::channels::feishu::FeishuAdapter::new())).await;
/// manager.register(Arc::new(crate::channels::dingtalk::DingtalkAdapter::new())).await;
/// manager.register(Arc::new(crate::channels::wecom::WecomAdapter::new())).await;
/// manager.register(Arc::new(crate::channels::qq::QqAdapter::new())).await;
/// manager.register(Arc::new(crate::channels::weixin::WeixinAdapter::new())).await;
/// ```
pub async fn register_builtin(manager: &ChannelManager) {
    use crate::channels::{
        dingtalk::DingtalkAdapter, feishu::FeishuAdapter, qq::QqAdapter,
        weixin::WeixinAdapter, wecom::WecomAdapter,
    };

    // Register the five protocol adapters. Each adapter is object-safe
    // (boxed future + Arc<Self>) and consumes every inbound message through
    // RuntimeContext::ask_agent -- no adapter calls a model directly.
    manager.register(Arc::new(FeishuAdapter::new())).await;
    manager.register(Arc::new(DingtalkAdapter::new())).await;
    manager.register(Arc::new(WecomAdapter::new())).await;
    manager.register(Arc::new(QqAdapter::new())).await;
    manager.register(Arc::new(WeixinAdapter::new())).await;

    // Outbound hook for `send-test`. The test-body carries only `text`, so the
    // destination comes from the optional `test_target` field stored with the
    // channel credentials (chat_id / session_webhook / response_url / openid /
    // context_token, depending on the channel). Missing target yields a clear
    // message rather than a silent no-op.
    manager.register_sender("feishu", test_sender("feishu")).await;
    manager.register_sender("dingtalk", test_sender("dingtalk")).await;
    manager.register_sender("wecom", test_sender("wecom")).await;
    manager.register_sender("qq", test_sender("qq")).await;
    manager.register_sender("wechat", test_sender("wechat")).await;
}

/// Build a `send-test` sender for one channel. It re-reads credentials on
/// every call so a just-saved target takes effect without restarting.
fn test_sender(kind: &'static str) -> SenderFn {
    Arc::new(move |text: String| {
        let kind = kind;
        boxed(async move {
            let cfg = octop_core::personal_integrations::get("channels");
            let settings = cfg.get("settings").unwrap_or(&cfg);
            let creds = stored_credentials(settings, kind).unwrap_or_else(|| json!({}));
            let target = creds
                .get("test_target")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if target.is_empty() {
                bail!(
                    "渠道 {kind} 未配置 test_target（测试发送目标）。请在凭证中补充：飞书填 chat_id、钉钉填 session_webhook、企微填 response_url、QQ 填 group_openid/openid、微信填 context_token。"
                );
            }
            match kind {
                "feishu" => crate::channels::feishu::FeishuAdapter::new()
                    .send_text(&creds, &target, &text).await,
                "dingtalk" => crate::channels::dingtalk::DingtalkAdapter::new()
                    .send_text(&creds, &target, &text).await,
                "wecom" => crate::channels::wecom::WecomAdapter::new()
                    .send_text(&creds, &target, &text).await,
                "qq" => crate::channels::qq::QqAdapter::new()
                    .send_text(&creds, &target, &text).await,
                "wechat" => crate::channels::weixin::WeixinAdapter::new()
                    .send_text(&creds, &target, &text).await,
                _ => bail!("未知渠道 {kind}"),
            }
        })
    })
}

/// Credentials for one channel from either the current object-shaped config
/// (`channels[kind]`) or the legacy array of `{kind, ...}` entries.
fn stored_credentials(settings: &Value, key: &str) -> Option<Value> {
    let entries = settings.get("channels")?;
    if let Some(entry) = entries.get(key) {
        if entry.is_object() {
            return Some(entry.clone());
        }
    }
    entries.as_array().and_then(|a| {
        a.iter().find(|c| {
            c.get("kind")
                .and_then(Value::as_str)
                .and_then(canonical_kind)
                == Some(key)
        })
    }).cloned()
}

/// Offline preflight used by `start` and `send-test` so a missing credential
/// produces a clear error instead of a silent connection loop.
fn require_credentials(key: &str) -> Result<()> {
    let cfg = octop_core::personal_integrations::get("channels");
    let settings = cfg.get("settings").unwrap_or(&cfg);
    let creds = stored_credentials(settings, key).unwrap_or_else(|| json!({}));
    let missing: Vec<&'static str> = credential_spec(key)
        .into_iter()
        .map(|f| f.key)
        .filter(|field| {
            creds
                .get(field)
                .and_then(Value::as_str)
                .map(|s| s.trim().is_empty())
                .unwrap_or(true)
        })
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        bail!(
            "凭证字段缺失：{}。请在 IM 通道页填写后重试。",
            missing.join(", ")
        )
    }
}

/// Kinds marked `enabled: true` in `integrations.json`, both config shapes.
pub fn enabled_channel_kinds(settings: &Value) -> Vec<String> {
    let Some(entries) = settings.get("channels") else {
        return Vec::new();
    };
    if let Some(map) = entries.as_object() {
        map.iter()
            .filter(|(_, v)| v.get("enabled").and_then(Value::as_bool) == Some(true))
            .filter_map(|(k, _)| canonical_kind(k).map(str::to_string))
            .collect()
    } else if let Some(arr) = entries.as_array() {
        arr.iter()
            .filter(|v| v.get("enabled").and_then(Value::as_bool) == Some(true))
            .filter_map(|v| {
                v.get("kind")
                    .and_then(Value::as_str)
                    .and_then(canonical_kind)
                    .map(str::to_string)
            })
            .collect()
    } else {
        Vec::new()
    }
}

// ───────── axum handlers (Extension<Arc<ChannelManager>> added in main.rs) ─────────

pub async fn channel_status(Extension(manager): Extension<Arc<ChannelManager>>) -> Json<Value> {
    Json(json!({"ok": true, "channels": manager.status().await}))
}

pub async fn channel_start(
    Extension(manager): Extension<Arc<ChannelManager>>,
    Path(kind): Path<String>,
) -> Json<Value> {
    match manager.start(&kind).await {
        Ok(()) => Json(json!({
            "ok": true,
            "kind": canonical_kind(&kind).unwrap_or(&kind),
            "running": true,
        })),
        Err(e) => Json(json!({"ok": false, "error": "CHANNEL_START_FAILED", "message": e.to_string()})),
    }
}

pub async fn channel_stop(
    Extension(manager): Extension<Arc<ChannelManager>>,
    Path(kind): Path<String>,
) -> Json<Value> {
    match manager.stop(&kind).await {
        Ok(()) => Json(json!({"ok": true, "kind": canonical_kind(&kind).unwrap_or(&kind)})),
        Err(e) => Json(json!({"ok": false, "error": "CHANNEL_STOP_FAILED", "message": e.to_string()})),
    }
}

pub async fn channel_send_test(
    Extension(manager): Extension<Arc<ChannelManager>>,
    Path(kind): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let text = body
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("FerriOcto 渠道测试消息");
    Json(manager.send_test(&kind, text).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_request_body_appends_user_message() {
        let body = chat_request_body("official/default", "hi".into(), vec![json!({"role": "system", "content": "s"})]);
        assert_eq!(body["model"], "official/default");
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1], json!({"role": "user", "content": "hi"}));
    }

    #[test]
    fn reply_extraction_tolerates_shapes() {
        assert_eq!(extract_reply(&json!({"choices":[{"message":{"content":"a"}}]})), Some("a"));
        assert_eq!(extract_reply(&json!({"choices":[{"content":"b"}]})), Some("b"));
        assert_eq!(extract_reply(&json!({"content":"c"})), Some("c"));
        assert_eq!(extract_reply(&json!({"reply":"d"})), Some("d"));
        assert_eq!(extract_reply(&json!({"choices":[]})), None);
    }

    #[test]
    fn enabled_kinds_support_both_shapes_and_aliases() {
        let object = json!({"channels": {
            "feishu": {"enabled": true},
            "qq": {"enabled": false},
            "wechat": {"enabled": true},
            "telegram": {"enabled": true}
        }});
        assert_eq!(enabled_channel_kinds(&object), ["feishu", "wechat"]);

        let array = json!({"channels": [
            {"kind": "dingtalk", "enabled": true},
            {"kind": "weixin", "enabled": true},
            {"kind": "wecom", "enabled": false}
        ]});
        assert_eq!(enabled_channel_kinds(&array), ["dingtalk", "wechat"]);
    }

    #[test]
    fn stored_credentials_support_both_shapes() {
        let object = json!({"channels": {"wechat": {"token": "t"}}});
        assert_eq!(stored_credentials(&object, "wechat").unwrap()["token"], "t");
        let array = json!({"channels": [{"kind": "wechat", "token": "t2"}]});
        assert_eq!(stored_credentials(&array, "wechat").unwrap()["token"], "t2");
        assert!(stored_credentials(&object, "qq").is_none());
    }
}
