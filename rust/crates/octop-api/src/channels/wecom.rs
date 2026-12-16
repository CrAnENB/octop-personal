//! WeCom (Enterprise WeChat) AI Bot channel adapter.
//!
//! The upstream `wecom-aibot-sdk` protocol is plain JSON over a single
//! WebSocket: subscribe on connect, ping on a 30s timer, and answer every
//! `aibot_msg_callback` with an `aibot_respond_msg` frame that reuses the
//! inbound `req_id`. Button clicks arrive as `msgtype == "event"` and must be
//! skipped. All frame shapes are pure functions, testable offline.

use anyhow::{anyhow, bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use octop_core::channels_gateway::{canonical_kind, InboundMessage};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, Mutex};
use tokio::time::interval;
use tokio_tungstenite::{connect_async, tungstenite::Message};

use crate::channels_runtime::{boxed, AdapterFuture, ChannelAdapter, RuntimeContext};

const DEFAULT_WS_URL: &str = "wss://openws.work.weixin.qq.com";
const HISTORY_LIMIT: usize = 20;
const PING_INTERVAL: Duration = Duration::from_secs(30);
const MAX_PING_MISSES: u32 = 2;

/// WeCom AI Bot adapter instance. Conversation history is scoped by chat id.
pub struct WecomAdapter {
    client: reqwest::Client,
    histories: Mutex<HashMap<String, Vec<Value>>>,
}

impl Default for WecomAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl WecomAdapter {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::new(),
            histories: Mutex::new(HashMap::new()),
        }
    }

    /// Self-contained credential reader supporting both the object-shaped
    /// config and the legacy array of `{kind, ...}` entries.
    fn stored_credentials() -> Option<Value> {
        let cfg = octop_core::personal_integrations::get("channels");
        let settings = cfg.get("settings").unwrap_or(&cfg);
        let entries = settings.get("channels")?;
        if let Some(entry) = entries.get("wecom") {
            if entry.is_object() {
                return Some(entry.clone());
            }
        }
        entries
            .as_array()
            .and_then(|arr| {
                arr.iter().find(|c| {
                    c.get("kind")
                        .and_then(Value::as_str)
                        .and_then(canonical_kind)
                        == Some("wecom")
                })
            })
            .cloned()
    }

    async fn history_before(&self, chat_id: &str) -> Vec<Value> {
        self.histories
            .lock()
            .await
            .get(chat_id)
            .cloned()
            .unwrap_or_default()
    }

    async fn push_turns(&self, chat_id: &str, user: &str, assistant: &str) {
        let mut map = self.histories.lock().await;
        let history = map.entry(chat_id.to_string()).or_default();
        history.push(json!({"role": "user", "content": user}));
        history.push(json!({"role": "assistant", "content": assistant}));
        while history.len() > HISTORY_LIMIT {
            history.remove(0);
        }
    }

    /// Outbound hook for `send-test`. WeCom AI Bot has no standalone push
    /// channel: a reply must reuse the inbound `req_id` on the live socket.
    /// When a `response_url` (http/https) is supplied we POST a single stream
    /// message there; otherwise we return an explicit, actionable error.
    pub async fn send_text(&self, creds: &Value, ws_or_target: &str, text: &str) -> Result<()> {
        let _ = creds;
        let target = ws_or_target.trim();
        if target.is_empty() {
            bail!("企业微信 AI Bot 没有独立推送通道：回复必须携带入站帧 req_id 并经活动 WS 会话回传（send-test 需提供 response_url）");
        }
        if !(target.starts_with("http://") || target.starts_with("https://")) {
            bail!("企业微信 AI Bot 的 ws_or_target 只接受 response_url(http/https)；WS 回复由适配器内部处理");
        }
        let body = respond_msg_body(&new_req_id("stream"), text);
        let response = self
            .client
            .post(target)
            .json(&body)
            .send()
            .await
            .context("企业微信 response_url 请求失败")?;
        let status = response.status();
        let payload: Value = response.json().await.unwrap_or_else(|_| json!({}));
        if !status.is_success() {
            bail!("企业微信 response_url 返回 {status}: {payload}");
        }
        if ack_errcode(&payload).unwrap_or(0) != 0 {
            bail!("企业微信 response_url 拒绝消息: {payload}");
        }
        Ok(())
    }
}

impl ChannelAdapter for WecomAdapter {
    fn kind(&self) -> &'static str {
        "wecom"
    }

    fn run(self: Arc<Self>, ctx: Arc<RuntimeContext>) -> AdapterFuture {
        boxed(async move {
            let creds = Self::stored_credentials()
                .ok_or_else(|| anyhow!("未找到企业微信渠道凭证，请在 IM 通道页填写"))?;
            let bot_id = str_field(&creds, "bot_id")
                .ok_or_else(|| anyhow!("企业微信凭证缺少 bot_id"))?;
            let secret = str_field(&creds, "secret")
                .ok_or_else(|| anyhow!("企业微信凭证缺少 secret"))?;
            let ws_url = str_field(&creds, "ws_url")
                .unwrap_or_else(|| DEFAULT_WS_URL.to_string());

            let (socket, _) = connect_async(&ws_url)
                .await
                .context("企业微信 AI Bot WebSocket 连接失败")?;
            let (mut sink, mut stream) = socket.split();

            let subscribe_id = new_req_id("aibot_subscribe");
            let subscribe = subscribe_frame(&bot_id, &secret, &subscribe_id);
            sink.send(Message::text(subscribe.to_string()))
                .await
                .context("企业微信订阅帧发送失败")?;

            // Agent replies are produced off the read loop and queued here so
            // heartbeats and subscription ACKs are never blocked by a slow
            // model call.
            let (reply_tx, mut reply_rx) = mpsc::unbounded_channel::<Value>();
            let mut ticker = interval(PING_INTERVAL);
            ticker.tick().await; // discard the immediate first tick
            let mut missed_pings = 0u32;

            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        if missed_pings >= MAX_PING_MISSES {
                            bail!("企业微信连续两次心跳无响应，连接判定失效");
                        }
                        missed_pings += 1;
                        let id = new_req_id("ping");
                        sink.send(Message::text(ping_frame(&id).to_string()))
                            .await
                            .context("企业微信心跳发送失败")?;
                    }
                    reply = reply_rx.recv() => {
                        let Some(reply) = reply else { break; };
                        sink.send(Message::text(reply.to_string()))
                            .await
                            .context("企业微信回复帧发送失败")?;
                    }
                    incoming = stream.next() => {
                        let Some(incoming) = incoming else { break; };
                        let incoming = incoming.context("企业微信 WebSocket 帧读取失败")?;
                        match incoming {
                            Message::Text(raw) => {
                                let frame: Value = match serde_json::from_str(raw.as_str()) {
                                    Ok(v) => v,
                                    Err(_) => continue,
                                };
                                // ACK frames have no `cmd`. They acknowledge
                                // subscribe / ping / respond_msg requests.
                                if frame.get("cmd").is_none() {
                                    let rid = frame
                                        .get("headers")
                                        .and_then(|h| h.get("req_id"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("");
                                    if rid.starts_with("ping_") {
                                        missed_pings = 0;
                                    }
                                    if rid.starts_with("aibot_subscribe")
                                        && ack_errcode(&frame).unwrap_or(0) != 0
                                    {
                                        bail!("企业微信订阅被拒绝: {frame}");
                                    }
                                    continue;
                                }
                                if frame.get("cmd").and_then(Value::as_str)
                                    != Some("aibot_msg_callback")
                                {
                                    continue;
                                }
                                let req_id = frame
                                    .get("headers")
                                    .and_then(|h| h.get("req_id"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                if req_id.is_empty() {
                                    continue;
                                }
                                let body = frame
                                    .get("body")
                                    .cloned()
                                    .unwrap_or_else(|| json!({}));
                                // Button clicks carry an empty text payload.
                                if is_template_card_event(&body) {
                                    continue;
                                }
                                let text = extract_wecom_text(&body);
                                if text.is_empty() {
                                    continue;
                                }
                                let chat_id = str_field(&body, "chatid").unwrap_or_default();
                                let sender_id = body
                                    .get("from")
                                    .and_then(|f| str_field(f, "userid"))
                                    .unwrap_or_default();
                                if !bot_id.is_empty() && sender_id == bot_id {
                                    continue;
                                }
                                let inbound = InboundMessage::new(
                                    "wecom",
                                    bot_id.clone(),
                                    chat_id.clone(),
                                    sender_id,
                                    text.clone(),
                                    frame.clone(),
                                );
                                if inbound.is_empty_text() {
                                    continue;
                                }

                                let history = self.history_before(&chat_id).await;
                                let me = Arc::clone(&self);
                                let ctx_bg = Arc::clone(&ctx);
                                let tx = reply_tx.clone();
                                let chat = chat_id.clone();
                                let ask_text = text.clone();
                                tokio::spawn(async move {
                                    match ctx_bg.ask_agent(ask_text.clone(), history).await {
                                        Ok(reply) => {
                                            me.push_turns(&chat, &ask_text, &reply).await;
                                            let stream_id = new_req_id("stream");
                                            let out = respond_msg_frame(&req_id, &stream_id, &reply);
                                            if tx.send(out).is_err() {
                                                eprintln!("wecom reply channel closed");
                                            }
                                        }
                                        Err(e) => eprintln!("wecom ask_agent failed: {e}"),
                                    }
                                });
                            }
                            Message::Ping(payload) => {
                                sink.send(Message::Pong(payload))
                                    .await
                                    .context("企业微信 Pong 发送失败")?;
                            }
                            Message::Close(_) => break,
                            _ => {}
                        }
                    }
                }
            }
            Ok(())
        })
    }
}

// ───────── pure wire-format helpers ─────────

fn str_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// `{prefix}_{timestamp_ms}_{nonce}` as required by every request frame.
fn req_id(prefix: &str, ts_ms: u128, nonce: u64) -> String {
    format!("{prefix}_{ts_ms}_{nonce}")
}

fn new_req_id(prefix: &str) -> String {
    static NONCE: AtomicU64 = AtomicU64::new(0);
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    req_id(prefix, ts_ms, NONCE.fetch_add(1, Ordering::Relaxed))
}

fn subscribe_frame(bot_id: &str, secret: &str, req_id: &str) -> Value {
    json!({
        "cmd": "aibot_subscribe",
        "headers": {"req_id": req_id},
        "body": {"bot_id": bot_id, "secret": secret},
    })
}

fn ping_frame(req_id: &str) -> Value {
    json!({"cmd": "ping", "headers": {"req_id": req_id}})
}

fn respond_msg_body(stream_id: &str, text: &str) -> Value {
    json!({
        "msgtype": "stream",
        "stream": {"id": stream_id, "finish": true, "content": text},
    })
}

fn respond_msg_frame(req_id: &str, stream_id: &str, text: &str) -> Value {
    json!({
        "cmd": "aibot_respond_msg",
        "headers": {"req_id": req_id},
        "body": respond_msg_body(stream_id, text),
    })
}

/// Text from `body.text.content`, transcribed voice, or `mixed.msg_item[]`.
fn extract_wecom_text(body: &Value) -> String {
    if let Some(s) = body
        .get("text")
        .and_then(|t| t.get("content"))
        .and_then(Value::as_str)
    {
        return s.trim().to_string();
    }
    if let Some(s) = body
        .get("voice")
        .and_then(|v| v.get("content"))
        .and_then(Value::as_str)
    {
        return s.trim().to_string();
    }
    let mut out = String::new();
    if let Some(items) = body
        .get("mixed")
        .and_then(|m| m.get("msg_item"))
        .and_then(Value::as_array)
    {
        for item in items {
            if let Some(s) = item
                .get("text")
                .and_then(|t| t.get("content"))
                .and_then(Value::as_str)
            {
                out.push_str(s);
            } else if let Some(s) = item.get("content").and_then(Value::as_str) {
                out.push_str(s);
            }
        }
    }
    out.trim().to_string()
}

/// The upstream button-click quirk: `msgtype` is `event` and the *event*
/// object carries `eventtype == "template_card_event"`.
fn is_template_card_event(body: &Value) -> bool {
    body.get("msgtype").and_then(Value::as_str) == Some("event")
        && body
            .get("event")
            .and_then(|e| e.get("eventtype"))
            .and_then(Value::as_str)
            == Some("template_card_event")
}

/// ACK frames may place `errcode` at the top level or inside `body`.
fn ack_errcode(frame: &Value) -> Option<i64> {
    frame
        .get("errcode")
        .and_then(Value::as_i64)
        .or_else(|| {
            frame
                .get("body")
                .and_then(|b| b.get("errcode"))
                .and_then(Value::as_i64)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscribe_frame_shape() {
        let frame = subscribe_frame("bot-1", "sec-2", "aibot_subscribe_1_0");
        assert_eq!(frame["cmd"], "aibot_subscribe");
        assert_eq!(frame["headers"]["req_id"], "aibot_subscribe_1_0");
        assert_eq!(frame["body"]["bot_id"], "bot-1");
        assert_eq!(frame["body"]["secret"], "sec-2");
        assert!(frame.get("body").unwrap().get("botId").is_none());
    }

    #[test]
    fn ping_frame_shape() {
        let frame = ping_frame("ping_1700000000123_7");
        assert_eq!(frame["cmd"], "ping");
        assert_eq!(frame["headers"]["req_id"], "ping_1700000000123_7");
        assert_eq!(frame.as_object().unwrap().len(), 2);
    }

    #[test]
    fn respond_msg_reuses_inbound_req_id() {
        let frame = respond_msg_frame("aibot_msg_callback_9_1", "stream-xyz", "hello back");
        assert_eq!(frame["cmd"], "aibot_respond_msg");
        assert_eq!(frame["headers"]["req_id"], "aibot_msg_callback_9_1");
        assert_eq!(frame["body"]["msgtype"], "stream");
        assert_eq!(frame["body"]["stream"]["id"], "stream-xyz");
        assert_eq!(frame["body"]["stream"]["finish"], true);
        assert_eq!(frame["body"]["stream"]["content"], "hello back");
    }

    #[test]
    fn req_id_format_is_prefix_ts_nonce() {
        assert_eq!(req_id("ping", 1700000000123, 42), "ping_1700000000123_42");
        let generated = new_req_id("aibot_subscribe");
        assert!(generated.starts_with("aibot_subscribe_"));
        let parts: Vec<&str> = generated.rsplitn(3, '_').collect();
        assert_eq!(parts.len(), 3);
        assert!(parts[1].parse::<u128>().is_ok());
        assert!(parts[0].parse::<u64>().is_ok());
    }

    #[test]
    fn text_extraction_covers_text_voice_and_mixed() {
        let plain = json!({"msgtype": "text", "text": {"content": "  hi wecom  "}});
        assert_eq!(extract_wecom_text(&plain), "hi wecom");

        let voice = json!({"msgtype": "voice", "voice": {"content": "transcribed"}});
        assert_eq!(extract_wecom_text(&voice), "transcribed");

        let mixed = json!({
            "msgtype": "mixed",
            "mixed": {"msg_item": [
                {"msgtype": "text", "text": {"content": "part A "}},
                {"msgtype": "text", "text": {"content": "part B"}}
            ]}
        });
        assert_eq!(extract_wecom_text(&mixed), "part A part B");
    }

    #[test]
    fn template_card_event_is_identified_and_skipped() {
        let click = json!({
            "msgid": "m-1",
            "msgtype": "event",
            "event": {"eventtype": "template_card_event", "key": "btn-ok"}
        });
        assert!(is_template_card_event(&click));
        assert!(extract_wecom_text(&click).is_empty());

        let text = json!({"msgtype": "text", "text": {"content": "real text"}});
        assert!(!is_template_card_event(&text));

        let wrong_nesting = json!({"msgtype": "template_card_event", "event": {}});
        assert!(!is_template_card_event(&wrong_nesting));
    }

    #[test]
    fn msg_callback_frame_parses_end_to_end() {
        let frame = json!({
            "cmd": "aibot_msg_callback",
            "headers": {"req_id": "aibot_msg_callback_1700000000123_5"},
            "body": {
                "msgid": "msgid-88",
                "aibotid": "bot-1",
                "chattype": "single",
                "chatid": "chat-77",
                "from": {"userid": "user-42"},
                "msgtype": "text",
                "text": {"content": "ping bot"},
                "response_url": "https://example.invalid/resp"
            }
        });
        assert_eq!(frame["cmd"].as_str(), Some("aibot_msg_callback"));
        let req_id = frame["headers"]["req_id"].as_str().unwrap();
        let body = &frame["body"];
        assert!(!is_template_card_event(body));
        assert_eq!(extract_wecom_text(body), "ping bot");
        assert_eq!(str_field(body, "chatid").unwrap(), "chat-77");
        assert_eq!(str_field(body.get("from").unwrap(), "userid").unwrap(), "user-42");

        let out = respond_msg_frame(req_id, "stream-1", "pong");
        assert_eq!(out["headers"]["req_id"], req_id);
        assert_eq!(out["body"]["stream"]["content"], "pong");
    }

    #[test]
    fn ack_errcode_reads_top_level_and_body_shapes() {
        assert_eq!(ack_errcode(&json!({"errcode": 0})), Some(0));
        assert_eq!(ack_errcode(&json!({"body": {"errcode": 40001}})), Some(40001));
        assert_eq!(ack_errcode(&json!({"cmd": "x"})), None);
    }

    #[test]
    fn adapter_kind_is_persisted_config_key() {
        let adapter = WecomAdapter::new();
        assert_eq!(adapter.kind(), "wecom");
    }
}
