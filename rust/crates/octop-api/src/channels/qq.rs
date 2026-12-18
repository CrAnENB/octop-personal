//! QQ Bot v2 channel adapter.
//!
//! Wire protocol mirrors octop-gateway 1.0.7 (`channels/qq/channel.py`):
//!   1. POST `<TOKEN_URL>` with `{appId, clientSecret}` -> `access_token`.
//!   2. GET  `<API_BASE>/gateway/bot` (Authorization: QQBot <token>) -> `url`.
//!   3. WSS connect; on op=10 HELLO send IDENTIFY (op=2) with the intent mask;
//!      keep heartbeats (op=1, carrying the last sequence) alive.
//!   4. op=0 DISPATCH of a message event -> text/sender/chat extraction.
//!   5. REST reply to `/v2/groups/{group_openid}/messages` or
//!      `/v2/users/{openid}/messages` with a `message_reference` to the
//!      inbound message (split into <=2000-char chunks).
//!
//! The only model entry point is [`RuntimeContext::ask_agent`] -- this adapter
//! never calls a model directly.

use anyhow::{anyhow, bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use octop_core::channels_gateway::{
    canonical_kind, qq_app_token_body, qq_identify_payload, InboundMessage,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex as AsyncMutex, RwLock};
use tokio_tungstenite::{connect_async, tungstenite::Message};

use crate::channels_runtime::{boxed, AdapterFuture, ChannelAdapter, RuntimeContext};

const TOKEN_URL: &str = "https://bots.qq.com/app/getAppAccessToken";
const API_BASE: &str = "https://api.sgroup.qq.com";
const GATEWAY_PATH: &str = "/gateway/bot";
const MAX_TEXT_CHARS: usize = 2000;
const DEFAULT_HEARTBEAT_MS: u64 = 41_250;

// GROUP_AND_C2C (1<<25) covers group @bot and C2C (private) messages.
// AT_MESSAGES (1<<30) is added for public guild @bot events; if a deployment
// only needs group/C2C it may drop this bit (see upstream `_DEFAULT_INTENTS`).
const INTENT_GROUP_AND_C2C: u64 = 1 << 25;
const INTENT_AT_MESSAGES: u64 = 1 << 30;
const INTENTS: u64 = INTENT_GROUP_AND_C2C | INTENT_AT_MESSAGES;

/// Credentials for one channel from either the object-shaped config
/// (`channels[kind]`) or the legacy array of `{kind, ...}` entries.
fn stored_credentials(settings: &Value, key: &str) -> Option<Value> {
    let entries = settings.get("channels")?;
    if let Some(entry) = entries.get(key) {
        if entry.is_object() {
            return Some(entry.clone());
        }
    }
    entries
        .as_array()
        .and_then(|a| {
            a.iter().find(|c| {
                c.get("kind")
                    .and_then(Value::as_str)
                    .and_then(canonical_kind)
                    == Some(key)
            })
        })
        .cloned()
}

fn load_credentials(key: &str) -> Result<Value> {
    let cfg = octop_core::personal_integrations::get("channels");
    let settings = cfg.get("settings").unwrap_or(&cfg);
    stored_credentials(settings, key).ok_or_else(|| anyhow!("未找到 {key} 渠道凭证"))
}

fn credential_str(creds: &Value, key: &str) -> Result<String> {
    creds
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| anyhow!("QQ 凭证缺少字段: {key}"))
}

struct CachedToken {
    token: String,
    expires_at: Instant,
}

/// Where a chat target should be replied to, remembered from inbound events
/// so `send_test` can reuse the live route (and quote the last message).
#[derive(Clone)]
struct Route {
    kind: String,
    msgid: String,
}

pub struct QqAdapter {
    http: reqwest::Client,
    token: AsyncMutex<Option<CachedToken>>,
    routes: RwLock<HashMap<String, Route>>,
    history: RwLock<HashMap<String, Vec<Value>>>,
    last_target: AsyncMutex<Option<String>>,
}

impl QqAdapter {
    pub fn new() -> Self {
        Self {
            http: reqwest::Client::new(),
            token: AsyncMutex::new(None),
            routes: RwLock::new(HashMap::new()),
            history: RwLock::new(HashMap::new()),
            last_target: AsyncMutex::new(None),
        }
    }

    async fn ensure_token(&self, creds: &Value) -> Result<String> {
        {
            let guard = self.token.lock().await;
            if let Some(cached) = guard.as_ref() {
                // Refresh a minute early to avoid a mid-connection expiry.
                if cached.expires_at > Instant::now() + Duration::from_secs(60) {
                    return Ok(cached.token.clone());
                }
            }
        }
        let app_id = credential_str(creds, "app_id")?;
        let secret = credential_str(creds, "secret")?;
        let resp = self
            .http
            .post(TOKEN_URL)
            .json(&qq_app_token_body(&app_id, &secret))
            .send()
            .await
            .context("QQ access_token 请求失败")?;
        let status = resp.status();
        let body: Value = resp.json().await.context("QQ access_token 响应不是 JSON")?;
        if !status.is_success() {
            bail!("QQ access_token 请求返回 {status}: {body}");
        }
        let token = body
            .get("access_token")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("QQ access_token 响应缺少 access_token"))?
            .to_string();
        let expires_in = body
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(7200);
        let ttl = Duration::from_secs(expires_in.saturating_sub(60).max(30));
        *self.token.lock().await = Some(CachedToken {
            token: token.clone(),
            expires_at: Instant::now() + ttl,
        });
        Ok(token)
    }

    async fn fetch_gateway_url(&self, token: &str) -> Result<String> {
        let resp = self
            .http
            .get(format!("{API_BASE}{GATEWAY_PATH}"))
            .header("Authorization", format!("QQBot {token}"))
            .send()
            .await
            .context("QQ gateway 地址请求失败")?;
        let status = resp.status();
        let body: Value = resp.json().await.context("QQ gateway 响应不是 JSON")?;
        if !status.is_success() {
            bail!("QQ gateway 请求返回 {status}: {body}");
        }
        body.get("url")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| anyhow!("QQ gateway 响应缺少 url"))
    }

    /// Single websocket connection lifecycle. Kept separate from `run` so a
    /// local mock WSS server can exercise IDENTIFY without real credentials.
    async fn gateway_loop(
        self: Arc<Self>,
        ctx: Arc<RuntimeContext>,
        creds: Value,
        gateway_url: &str,
    ) -> Result<()> {
        let (ws, _) = connect_async(gateway_url).await.context("QQ WSS 连接失败")?;
        let (mut write, mut read) = ws.split();

        let mut last_seq: Option<i64> = None;
        let mut bot_id: Option<String> = None;
        let mut heartbeat_ms = DEFAULT_HEARTBEAT_MS;
        let mut identified = false;
        let mut hb_deadline = tokio::time::Instant::now() + Duration::from_millis(heartbeat_ms);

        loop {
            tokio::select! {
                frame = read.next() => {
                    let Some(frame) = frame else { break; };
                    let msg = frame.context("QQ WSS 读取失败")?;
                    match msg {
                        Message::Text(text) => {
                            let payload: Value = match serde_json::from_str(text.as_str()) {
                                Ok(v) => v,
                                Err(_) => continue,
                            };
                            match payload.get("op").and_then(Value::as_i64) {
                                Some(10) => {
                                    // HELLO -> start heartbeats + IDENTIFY.
                                    let interval = payload
                                        .get("d")
                                        .and_then(|d| d.get("heartbeat_interval"))
                                        .and_then(Value::as_u64)
                                        .unwrap_or(DEFAULT_HEARTBEAT_MS);
                                    heartbeat_ms = interval.max(1000);
                                    hb_deadline = tokio::time::Instant::now()
                                        + Duration::from_millis(heartbeat_ms);
                                    let token = self.ensure_token(&creds).await?;
                                    let identify = qq_identify_payload(&token, INTENTS);
                                    write
                                        .send(Message::text(identify.to_string()))
                                        .await
                                        .context("QQ IDENTIFY 发送失败")?;
                                    identified = true;
                                }
                                Some(1) => {
                                    // Server heartbeat request -> echo last seq.
                                    let hb = json!({"op": 1, "d": last_seq});
                                    write.send(Message::text(hb.to_string())).await?;
                                }
                                Some(11) => {
                                    // Heartbeat ACK: nothing to do.
                                }
                                Some(0) => {
                                    if let Some(seq) = payload.get("s").and_then(Value::as_i64) {
                                        last_seq = Some(seq);
                                    }
                                    let event = payload.get("t").and_then(Value::as_str).unwrap_or("");
                                    if event == "READY" {
                                        if let Some(id) = payload
                                            .get("d")
                                            .and_then(|d| d.get("user"))
                                            .and_then(|u| u.get("id"))
                                            .and_then(Value::as_str)
                                        {
                                            bot_id = Some(id.to_string());
                                        }
                                    } else if let Some(inbound) =
                                        parse_qq_dispatch(&payload, bot_id.as_deref(), "")
                                    {
                                        let worker = Arc::clone(&self);
                                        let worker_ctx = Arc::clone(&ctx);
                                        let worker_creds = creds.clone();
                                        tokio::spawn(async move {
                                            if let Err(e) = worker
                                                .handle_inbound(worker_ctx, worker_creds, inbound)
                                                .await
                                            {
                                                eprintln!("[qq] 入站处理失败: {e}");
                                            }
                                        });
                                    }
                                }
                                Some(7) | Some(9) => {
                                    // RECONNECT / INVALID_SESSION: return Err so
                                    // ChannelManager reconnects with backoff.
                                    bail!("QQ gateway 请求重连 (op={})", payload["op"]);
                                }
                                _ => {}
                            }
                        }
                        Message::Ping(ping) => {
                            write.send(Message::Pong(ping)).await?;
                        }
                        Message::Close(_) => break,
                        _ => {}
                    }
                }
                _ = tokio::time::sleep_until(hb_deadline) => {
                    if identified {
                        let hb = json!({"op": 1, "d": last_seq});
                        write.send(Message::text(hb.to_string())).await?;
                    }
                    hb_deadline = tokio::time::Instant::now() + Duration::from_millis(heartbeat_ms);
                }
            }
        }
        Ok(())
    }

    async fn handle_inbound(
        &self,
        ctx: Arc<RuntimeContext>,
        creds: Value,
        inbound: InboundMessage,
    ) -> Result<()> {
        let chat_id = inbound.chat_id.clone();
        let text = inbound.text.clone();
        if text.trim().is_empty() {
            return Ok(());
        }
        let history = self
            .history
            .read()
            .await
            .get(&chat_id)
            .cloned()
            .unwrap_or_default();
        let reply = match ctx.ask_agent(text.clone(), history).await {
            Ok(r) => r,
            Err(e) => {
                eprintln!("[qq] ask_agent 失败: {e}");
                return Ok(());
            }
        };
        {
            let mut map = self.history.write().await;
            let turns = map.entry(chat_id.clone()).or_default();
            turns.push(json!({"role": "user", "content": text}));
            turns.push(json!({"role": "assistant", "content": reply.clone()}));
            if turns.len() > 20 {
                let excess = turns.len() - 20;
                turns.drain(..excess);
            }
        }

        let kind = inbound
            .raw
            .get("_kind")
            .and_then(Value::as_str)
            .unwrap_or("c2c")
            .to_string();
        let msgid = inbound
            .raw
            .get("_msgid")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.routes.write().await.insert(
            chat_id.clone(),
            Route {
                kind: kind.clone(),
                msgid: msgid.clone(),
            },
        );
        *self.last_target.lock().await = Some(chat_id.clone());
        self.post_message(&creds, &kind, &chat_id, &msgid, &reply)
            .await
    }

    async fn post_message(
        &self,
        creds: &Value,
        kind: &str,
        target: &str,
        msgid: &str,
        text: &str,
    ) -> Result<()> {
        let token = self.ensure_token(creds).await?;
        let url = send_path(kind, target);
        for chunk in split_text(text, MAX_TEXT_CHARS) {
            let resp = self
                .http
                .post(&url)
                .header("Authorization", format!("QQBot {token}"))
                .header("Content-Type", "application/json")
                .json(&reply_body(&chunk, msgid))
                .send()
                .await
                .context("QQ 消息发送失败")?;
            let status = resp.status();
            if !status.is_success() {
                let body = resp.text().await.unwrap_or_default();
                bail!("QQ 消息发送返回 {status}: {}", body.chars().take(300).collect::<String>());
            }
        }
        Ok(())
    }

    /// Outbound hook for `send-test`. `target` is a `group_openid` or `openid`;
    /// when a live route was recorded it is reused (including the quote).
    /// An empty target falls back to the most recently seen chat.
    pub async fn send_text(&self, creds: &Value, target: &str, text: &str) -> Result<()> {
        let target = if target.trim().is_empty() {
            self.last_target
                .lock()
                .await
                .clone()
                .ok_or_else(|| anyhow!("QQ 渠道尚无可用目标（group_openid/openid）"))?
        } else {
            target.trim().to_string()
        };
        let route = self.routes.read().await.get(&target).cloned();
        let (kind, msgid) = match route {
            Some(r) => (r.kind, r.msgid),
            None => ("c2c".to_string(), String::new()),
        };
        self.post_message(creds, &kind, &target, &msgid, text).await
    }
}

impl Default for QqAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl ChannelAdapter for QqAdapter {
    fn kind(&self) -> &'static str {
        "qq"
    }

    fn run(self: Arc<Self>, ctx: Arc<RuntimeContext>) -> AdapterFuture {
        boxed(async move {
            let creds = load_credentials("qq")?;
            let token = self.ensure_token(&creds).await?;
            let gateway = self.fetch_gateway_url(&token).await?;
            self.gateway_loop(ctx, creds, &gateway).await
        })
    }
}

/// Parse an op=0 MESSAGE_CREATE / AT_MESSAGE_CREATE style event.
/// Returns `None` for non-dispatch frames, non-message events, empty text, or
/// messages authored by the bot itself (self-echo guard).
fn parse_qq_dispatch(payload: &Value, bot_id: Option<&str>, account: &str) -> Option<InboundMessage> {
    if payload.get("op").and_then(Value::as_i64) != Some(0) {
        return None;
    }
    let event = payload.get("t").and_then(Value::as_str)?;
    if !matches!(
        event,
        "MESSAGE_CREATE"
            | "AT_MESSAGE_CREATE"
            | "C2C_MESSAGE_CREATE"
            | "GROUP_AT_MESSAGE_CREATE"
            | "GROUP_MESSAGE_CREATE"
            | "DIRECT_MESSAGE_CREATE"
    ) {
        return None;
    }
    let data = payload.get("d")?;
    let text = data
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if text.is_empty() {
        return None;
    }
    let author = data.get("author").and_then(Value::as_object);
    let sender = author
        .and_then(|a| a.get("id"))
        .and_then(Value::as_str)
        .or_else(|| author.and_then(|a| a.get("user_openid")).and_then(Value::as_str))
        .or_else(|| author.and_then(|a| a.get("member_openid")).and_then(Value::as_str))
        .or_else(|| author.and_then(|a| a.get("openid")).and_then(Value::as_str))
        .unwrap_or("");
    if let Some(bot) = bot_id {
        if !bot.is_empty() && sender == bot {
            return None;
        }
    }
    let (chat_id, kind) = if let Some(group) = data.get("group_openid").and_then(Value::as_str) {
        (group.to_string(), "group")
    } else if let Some(user) = data.get("user_openid").and_then(Value::as_str) {
        (user.to_string(), "c2c")
    } else if let Some(user) = author.and_then(|a| a.get("user_openid")).and_then(Value::as_str) {
        (user.to_string(), "c2c")
    } else if let Some(channel) = data.get("channel_id").and_then(Value::as_str) {
        (channel.to_string(), "channel")
    } else {
        (sender.to_string(), "c2c")
    };
    let msgid = data
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut raw = data.clone();
    raw["_kind"] = json!(kind);
    raw["_msgid"] = json!(msgid);
    Some(InboundMessage::new(
        "qq", account, chat_id, sender, text, raw,
    ))
}

/// Reply body: plain text (msg_type 0) quoting the inbound `message_id`.
fn reply_body(text: &str, msgid: &str) -> Value {
    let mut body = json!({"content": text, "msg_type": 0});
    if !msgid.is_empty() {
        body["message_reference"] = json!({"message_id": msgid});
    }
    body
}

fn send_path(kind: &str, target: &str) -> String {
    match kind {
        "group" => format!("{API_BASE}/v2/groups/{target}/messages"),
        "channel" => format!("{API_BASE}/channels/{target}/messages"),
        _ => format!("{API_BASE}/v2/users/{target}/messages"),
    }
}

/// Split by Unicode scalar count so UTF-8 content is never cut mid-codepoint.
fn split_text(text: &str, max: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max {
        return vec![text.to_string()];
    }
    chars
        .chunks(max)
        .map(|chunk| chunk.iter().collect::<String>())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn op0_message_event_parsed() {
        let payload = json!({
            "op": 0, "s": 7, "t": "GROUP_AT_MESSAGE_CREATE",
            "d": {
                "id": "msg-1",
                "content": "  hello bot  ",
                "group_openid": "grp-9",
                "author": {"id": "user-3", "member_openid": "member-3"}
            }
        });
        let inbound = parse_qq_dispatch(&payload, Some("bot-0"), "app-1").unwrap();
        assert_eq!(inbound.kind, "qq");
        assert_eq!(inbound.account, "app-1");
        assert_eq!(inbound.chat_id, "grp-9");
        assert_eq!(inbound.sender_id, "user-3");
        assert_eq!(inbound.text, "hello bot");
        assert_eq!(inbound.raw["_kind"], "group");
        assert_eq!(inbound.raw["_msgid"], "msg-1");
    }

    #[test]
    fn c2c_event_uses_user_openid_route() {
        let payload = json!({
            "op": 0, "t": "C2C_MESSAGE_CREATE",
            "d": {
                "id": "m2", "content": "private",
                "author": {"user_openid": "openid-7"}
            }
        });
        let inbound = parse_qq_dispatch(&payload, None, "").unwrap();
        assert_eq!(inbound.chat_id, "openid-7");
        assert_eq!(inbound.sender_id, "openid-7");
        assert_eq!(inbound.raw["_kind"], "c2c");
    }

    #[test]
    fn dispatch_skips_bot_self_empty_and_non_message() {
        let self_payload = json!({
            "op": 0, "t": "MESSAGE_CREATE",
            "d": {"id": "m", "content": "echo", "author": {"id": "bot-0"}}
        });
        assert!(parse_qq_dispatch(&self_payload, Some("bot-0"), "").is_none());

        let empty = json!({
            "op": 0, "t": "MESSAGE_CREATE",
            "d": {"id": "m", "content": "   ", "author": {"id": "u"}}
        });
        assert!(parse_qq_dispatch(&empty, None, "").is_none());

        let other = json!({"op": 10, "t": "MESSAGE_CREATE", "d": {"content": "x"}});
        assert!(parse_qq_dispatch(&other, None, "").is_none());

        let ready = json!({"op": 0, "t": "READY", "d": {"content": "x"}});
        assert!(parse_qq_dispatch(&ready, None, "").is_none());
    }

    #[test]
    fn reply_body_has_reference_when_quoting() {
        let body = reply_body("answer", "msg-1");
        assert_eq!(body["content"], "answer");
        assert_eq!(body["msg_type"], 0);
        assert_eq!(body["message_reference"]["message_id"], "msg-1");

        let proactive = reply_body("ping", "");
        assert!(proactive.get("message_reference").is_none());
    }

    #[test]
    fn identify_frame_shape_uses_group_c2c_intents() {
        let frame = qq_identify_payload("tok-1", INTENTS);
        assert_eq!(frame["op"], 2);
        assert_eq!(frame["d"]["token"], "QQBot tok-1");
        assert_eq!(frame["d"]["intents"], (1 << 25) | (1 << 30));
        assert_eq!(frame["d"]["shard"], json!([0, 1]));
    }

    #[test]
    fn send_paths_match_upstream_routes() {
        assert_eq!(
            send_path("group", "g1"),
            "https://api.sgroup.qq.com/v2/groups/g1/messages"
        );
        assert_eq!(
            send_path("c2c", "o1"),
            "https://api.sgroup.qq.com/v2/users/o1/messages"
        );
    }

    #[test]
    fn split_text_respects_char_limit() {
        assert_eq!(split_text("hello", 2000), vec!["hello"]);
        let unicode = "你".repeat(5);
        let chunks = split_text(&unicode, 2);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0], "你你");
        assert_eq!(chunks.iter().map(|c| c.chars().count()).sum::<usize>(), 5);
    }

    #[test]
    fn stored_credentials_support_both_shapes() {
        let object = json!({"channels": {"qq": {"app_id": "a", "secret": "s"}}});
        assert_eq!(stored_credentials(&object, "qq").unwrap()["app_id"], "a");
        let array = json!({"channels": [{"kind": "qq", "app_id": "b"}]});
        assert_eq!(stored_credentials(&array, "qq").unwrap()["app_id"], "b");
        assert!(stored_credentials(&array, "wechat").is_none());
    }

    #[tokio::test]
    async fn identify_frame_over_local_mock_wss() {
        use tokio::net::TcpListener;
        use tokio_tungstenite::accept_async;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel::<String>();

        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            ws.send(Message::text(
                json!({"op": 10, "d": {"heartbeat_interval": 60000}}).to_string(),
            ))
            .await
            .unwrap();
            while let Some(Ok(frame)) = ws.next().await {
                if let Message::Text(t) = frame {
                    let payload: Value = serde_json::from_str(t.as_str()).unwrap();
                    if payload["op"] == 2 {
                        let _ = tx.send(t.to_string());
                        break;
                    }
                }
            }
            let _ = ws.close(None).await;
        });

        let adapter = Arc::new(QqAdapter::new());
        *adapter.token.lock().await = Some(CachedToken {
            token: "mock-token".to_string(),
            expires_at: Instant::now() + Duration::from_secs(600),
        });
        let creds = json!({"app_id": "1020", "secret": "cs"});
        let ctx = Arc::new(RuntimeContext::new(18080));
        let _ = adapter.gateway_loop(ctx, creds, &format!("ws://{addr}")).await;

        let identify: Value = serde_json::from_str(&rx.await.unwrap()).unwrap();
        assert_eq!(identify["op"], 2);
        assert_eq!(identify["d"]["token"], "QQBot mock-token");
        assert_eq!(identify["d"]["intents"], (1 << 25) | (1 << 30));
        assert_eq!(identify["d"]["shard"], json!([0, 1]));
    }
}
