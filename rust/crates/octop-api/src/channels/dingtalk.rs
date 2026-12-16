//! DingTalk Stream channel adapter.
//!
//! The Stream protocol is plain JSON over a single WebSocket connection; it
//! is NOT MQTT. The adapter exchanges the app credentials for a one-shot
//! `{endpoint, ticket}` pair, opens the socket, answers protocol-level pings,
//! ACKs every CloudEvents callback immediately and forwards bot messages to
//! the single agent bridge (`RuntimeContext::ask_agent`). Replies travel over
//! the per-message `sessionWebhook` (or the OpenAPI batch-send fallback).
//!
//! All wire-format logic lives in small pure functions so it can be tested
//! offline without real credentials.

use anyhow::{anyhow, bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use octop_core::channels_gateway::{canonical_kind, dingtalk_access_token_body, InboundMessage};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::interval;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Bytes, Message},
};

use crate::channels_runtime::{boxed, AdapterFuture, ChannelAdapter, RuntimeContext};

const OPEN_ENDPOINT: &str = "https://api.dingtalk.com/v1.0/gateway/connections/open";
const TOKEN_ENDPOINT: &str = "https://api.dingtalk.com/v1.0/oauth2/accessToken";
const BATCH_SEND_ENDPOINT: &str = "https://api.dingtalk.com/v1.0/robot/oToMessages/batchSend";
const MESSAGE_TOPIC: &str = "/v1.0/im/bot/messages/get";
const UA: &str = "ferriocto-personal";
const LOCAL_IP: &str = "127.0.0.1";
const HISTORY_LIMIT: usize = 20;
const PING_INTERVAL: Duration = Duration::from_secs(60);

/// Parsed bot callback extracted from a CloudEvents frame.
#[derive(Debug, Clone)]
struct DingCallback {
    message_id: String,
    text: String,
    chat_id: String,
    sender_id: String,
    sender_staff_id: String,
    session_webhook: String,
    at_user_ids: Vec<String>,
    raw: Value,
}

/// DingTalk Stream adapter instance. History is kept per conversation id so
/// independent chats never leak context into one another.
pub struct DingtalkAdapter {
    client: reqwest::Client,
    histories: Mutex<HashMap<String, Vec<Value>>>,
}

impl Default for DingtalkAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl DingtalkAdapter {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::new(),
            histories: Mutex::new(HashMap::new()),
        }
    }

    /// Read the DingTalk credential object from both config shapes without
    /// touching the shared runtime helper (this file is self-contained).
    fn stored_credentials() -> Option<Value> {
        let cfg = octop_core::personal_integrations::get("channels");
        let settings = cfg.get("settings").unwrap_or(&cfg);
        let entries = settings.get("channels")?;
        if let Some(entry) = entries.get("dingtalk") {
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
                        == Some("dingtalk")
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

    /// Public outbound hook used by `send-test` and by the manager's sender.
    /// Uses the one-shot session webhook when available, otherwise falls back
    /// to the OpenAPI batch-send route.
    pub async fn send_text(&self, creds: &Value, session_webhook: &str, text: &str) -> Result<()> {
        self.send_text_to(creds, session_webhook, text, &[]).await
    }

    async fn send_text_to(
        &self,
        creds: &Value,
        session_webhook: &str,
        text: &str,
        at_user_ids: &[String],
    ) -> Result<()> {
        if !session_webhook.trim().is_empty() {
            let body = webhook_text_body(text, at_user_ids);
            let response = self
                .client
                .post(session_webhook)
                .json(&body)
                .send()
                .await
                .context("dingtalk session webhook request failed")?;
            let status = response.status();
            let payload: Value = response.json().await.unwrap_or_else(|_| json!({}));
            if !status.is_success() {
                bail!("dingtalk session webhook returned {status}: {payload}");
            }
            if payload.get("errcode").and_then(Value::as_i64).unwrap_or(0) != 0 {
                bail!("dingtalk session webhook rejected message: {payload}");
            }
            return Ok(());
        }

        // No session webhook: exchange credentials for an access token and
        // use the robot OpenAPI. batchSend requires the target user id, which
        // only arrives with an inbound callback.
        let app_key = str_field(creds, "app_key")
            .ok_or_else(|| anyhow!("dingtalk fallback needs app_key"))?;
        let app_secret = str_field(creds, "app_secret")
            .ok_or_else(|| anyhow!("dingtalk fallback needs app_secret"))?;
        if at_user_ids.is_empty() {
            bail!("dingtalk batchSend needs the inbound senderStaffId; no session webhook present");
        }
        let token_body = dingtalk_access_token_body(&app_key, &app_secret);
        let token_payload: Value = self
            .client
            .post(TOKEN_ENDPOINT)
            .json(&token_body)
            .send()
            .await
            .context("dingtalk access token request failed")?
            .error_for_status()
            .context("dingtalk access token status")?
            .json()
            .await
            .context("dingtalk access token body is not JSON")?;
        let token = token_payload
            .get("accessToken")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("dingtalk access token response has no accessToken"))?;

        let body = batch_send_body(&app_key, at_user_ids, text);
        let response = self
            .client
            .post(BATCH_SEND_ENDPOINT)
            .header("x-acs-dingtalk-access-token", token)
            .json(&body)
            .send()
            .await
            .context("dingtalk batchSend request failed")?;
        let status = response.status();
        let payload: Value = response.json().await.unwrap_or_else(|_| json!({}));
        if !status.is_success() {
            bail!("dingtalk batchSend returned {status}: {payload}");
        }
        if payload.get("errcode").and_then(Value::as_i64).unwrap_or(0) != 0 {
            bail!("dingtalk batchSend rejected message: {payload}");
        }
        Ok(())
    }
}

impl ChannelAdapter for DingtalkAdapter {
    fn kind(&self) -> &'static str {
        "dingtalk"
    }

    fn run(self: Arc<Self>, ctx: Arc<RuntimeContext>) -> AdapterFuture {
        boxed(async move {
            let creds = Self::stored_credentials()
                .ok_or_else(|| anyhow!("未找到钉钉渠道凭证，请在 IM 通道页填写"))?;
            let app_key = str_field(&creds, "app_key")
                .ok_or_else(|| anyhow!("钉钉凭证缺少 app_key"))?;
            let app_secret = str_field(&creds, "app_secret")
                .ok_or_else(|| anyhow!("钉钉凭证缺少 app_secret"))?;

            let open_body = connection_open_body(&app_key, &app_secret);
            let response = self
                .client
                .post(OPEN_ENDPOINT)
                .json(&open_body)
                .send()
                .await
                .context("钉钉 Stream 连接凭证请求失败")?;
            let payload: Value = response
                .error_for_status()
                .context("钉钉 Stream 连接凭证 HTTP 状态异常")?
                .json()
                .await
                .context("钉钉 Stream 连接凭证响应不是 JSON")?;
            let endpoint = str_field(&payload, "endpoint")
                .ok_or_else(|| anyhow!("钉钉Stream响应缺少 endpoint"))?;
            let ticket = str_field(&payload, "ticket")
                .ok_or_else(|| anyhow!("钉钉Stream响应缺少 ticket"))?;
            let url = format!("{}?ticket={}", endpoint, percent_encode(&ticket));

            let (socket, _) = connect_async(&url)
                .await
                .context("钉钉 Stream WebSocket 连接失败")?;
            let (mut sink, mut stream) = socket.split();
            let mut ticker = interval(PING_INTERVAL);
            ticker.tick().await; // discard the immediate first tick

            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        sink.send(Message::Ping(Bytes::new()))
                            .await
                            .context("钉钉心跳发送失败")?;
                    }
                    incoming = stream.next() => {
                        let Some(incoming) = incoming else { break; };
                        let incoming = incoming.context("钉钉 WebSocket 帧读取失败")?;
                        match incoming {
                            Message::Text(raw) => {
                                let frame: Value = match serde_json::from_str(raw.as_str()) {
                                    Ok(v) => v,
                                    Err(_) => continue,
                                };
                                let Some(cb) = parse_callback_frame(&frame) else { continue; };

                                // ACK synchronously: without it the platform
                                // redelivers the same callback.
                                sink.send(Message::text(ack_frame(&cb.message_id).to_string()))
                                    .await
                                    .context("钉钉 ACK 发送失败")?;

                                if cb.text.is_empty() || is_self_sender(&cb.sender_id, &cb.sender_staff_id, &app_key) {
                                    continue;
                                }
                                let inbound = InboundMessage::new(
                                    "dingtalk",
                                    app_key.clone(),
                                    cb.chat_id.clone(),
                                    cb.sender_id.clone(),
                                    cb.text.clone(),
                                    cb.raw.clone(),
                                );
                                if inbound.is_empty_text() {
                                    continue;
                                }

                                let history = self.history_before(&cb.chat_id).await;
                                let me = Arc::clone(&self);
                                let ctx_bg = Arc::clone(&ctx);
                                let creds_bg = creds.clone();
                                let webhook = cb.session_webhook.clone();
                                let at_ids = cb.at_user_ids.clone();
                                let chat_id = cb.chat_id.clone();
                                let text = cb.text.clone();
                                tokio::spawn(async move {
                                    match ctx_bg.ask_agent(text.clone(), history).await {
                                        Ok(reply) => {
                                            me.push_turns(&chat_id, &text, &reply).await;
                                            if let Err(e) = me
                                                .send_text_to(&creds_bg, &webhook, &reply, &at_ids)
                                                .await
                                            {
                                                eprintln!("dingtalk reply failed: {e}");
                                            }
                                        }
                                        Err(e) => eprintln!("dingtalk ask_agent failed: {e}"),
                                    }
                                });
                            }
                            Message::Ping(payload) => {
                                sink.send(Message::Pong(payload))
                                    .await
                                    .context("钉钉 Pong 发送失败")?;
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

/// RFC 3986 percent-encoding for the ticket query value.
fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            _ => {
                out.push('%');
                out.push(
                    char::from_digit((byte >> 4) as u32, 16)
                        .unwrap()
                        .to_ascii_uppercase(),
                );
                out.push(
                    char::from_digit((byte & 0x0f) as u32, 16)
                        .unwrap()
                        .to_ascii_uppercase(),
                );
            }
        }
    }
    out
}

fn connection_open_body(app_key: &str, app_secret: &str) -> Value {
    json!({
        "clientId": app_key,
        "clientSecret": app_secret,
        "subscriptions": [{"type": "CALLBACK", "topic": MESSAGE_TOPIC}],
        "ua": UA,
        "localIp": LOCAL_IP,
    })
}

/// Required ACK. `data` is a JSON *string*, not a nested object.
fn ack_frame(message_id: &str) -> Value {
    json!({
        "code": 200,
        "headers": {"messageId": message_id, "contentType": "application/json"},
        "message": "",
        "data": "{\"response\":\"\"}",
    })
}

/// Extract user-visible text from one decoded callback payload. Supports the
/// documented `text.content` / `content.richText` fields and the upstream
/// variant where `content` is itself a JSON string.
fn extract_dingtalk_text(data: &Value) -> String {
    if let Some(s) = data
        .get("text")
        .and_then(|t| t.get("content"))
        .and_then(Value::as_str)
    {
        return s.trim().to_string();
    }
    if let Some(items) = data
        .get("content")
        .and_then(|c| c.get("richText"))
        .and_then(Value::as_array)
    {
        let mut out = String::new();
        for item in items {
            if let Some(s) = item.get("text").and_then(Value::as_str) {
                out.push_str(s);
            } else if let Some(s) = item.get("content").and_then(Value::as_str) {
                out.push_str(s);
            }
        }
        return out.trim().to_string();
    }
    if let Some(Value::String(nested)) = data.get("content") {
        if let Ok(inner) = serde_json::from_str::<Value>(nested) {
            return extract_dingtalk_text(&inner);
        }
        return nested.trim().to_string();
    }
    String::new()
}

/// Parse a CloudEvents callback frame. `data` is a stringified JSON blob and
/// therefore has to be decoded a second time.
fn parse_callback_frame(frame: &Value) -> Option<DingCallback> {
    if frame.get("type").and_then(Value::as_str) != Some("CALLBACK") {
        return None;
    }
    if frame
        .get("headers")
        .and_then(|h| h.get("topic"))
        .and_then(Value::as_str)
        != Some(MESSAGE_TOPIC)
    {
        return None;
    }
    let message_id = str_field(
        frame.get("headers")?,
        "messageId",
    )?;
    let data_str = frame.get("data")?.as_str()?;
    let data: Value = serde_json::from_str(data_str).ok()?;

    let sender_staff_id = str_field(&data, "senderStaffId").unwrap_or_default();
    let at_user_ids = if sender_staff_id.is_empty() {
        Vec::new()
    } else {
        vec![sender_staff_id.clone()]
    };
    Some(DingCallback {
        message_id,
        text: extract_dingtalk_text(&data),
        chat_id: str_field(&data, "conversationId").unwrap_or_default(),
        sender_id: str_field(&data, "senderId").unwrap_or_default(),
        sender_staff_id,
        session_webhook: str_field(&data, "sessionWebhook").unwrap_or_default(),
        at_user_ids,
        raw: data,
    })
}

fn is_self_sender(sender_id: &str, staff_id: &str, app_key: &str) -> bool {
    !app_key.is_empty() && (sender_id == app_key || staff_id == app_key)
}

fn webhook_text_body(text: &str, at_user_ids: &[String]) -> Value {
    json!({
        "msgtype": "text",
        "text": {"content": text},
        "at": {"atUserIds": at_user_ids},
    })
}

fn batch_send_body(robot_code: &str, user_ids: &[String], text: &str) -> Value {
    json!({
        "robotCode": robot_code,
        "userIds": user_ids,
        "msgKey": "sampleText",
        "msgParam": json!({"content": text}).to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_body_uses_upstream_keys_and_subscription() {
        let body = connection_open_body("key_a", "sec_b");
        assert_eq!(body["clientId"], "key_a");
        assert_eq!(body["clientSecret"], "sec_b");
        assert_eq!(body["subscriptions"][0]["type"], "CALLBACK");
        assert_eq!(
            body["subscriptions"][0]["topic"],
            "/v1.0/im/bot/messages/get"
        );
        assert_eq!(body["ua"], "ferriocto-personal");
        assert_eq!(body["localIp"], "127.0.0.1");
        assert!(body.get("client_id").is_none());
    }

    #[test]
    fn cloud_event_data_is_parsed_twice() {
        let inner = json!({
            "msgId": "msg-1",
            "conversationId": "cid-9",
            "conversationType": "1",
            "senderId": "uid-3",
            "senderStaffId": "staff-7",
            "sessionWebhook": "https://example.invalid/hook?token=abc",
            "text": {"content": "  hello dingtalk  "}
        });
        let frame = json!({
            "specVersion": "1.0",
            "type": "CALLBACK",
            "headers": {
                "topic": "/v1.0/im/bot/messages/get",
                "messageId": "mid-42",
                "contentType": "application/json"
            },
            "data": inner.to_string()
        });
        let cb = parse_callback_frame(&frame).expect("callback should parse");
        assert_eq!(cb.message_id, "mid-42");
        assert_eq!(cb.raw["msgId"], "msg-1");
        assert_eq!(cb.chat_id, "cid-9");
        assert_eq!(cb.sender_id, "uid-3");
        assert_eq!(cb.sender_staff_id, "staff-7");
        assert_eq!(cb.at_user_ids, ["staff-7"]);
        assert_eq!(cb.text, "hello dingtalk");
        assert_eq!(cb.raw["conversationType"], "1");
    }

    #[test]
    fn cloud_event_ignores_other_topics_and_bad_data() {
        let mut frame = json!({
            "type": "CALLBACK",
            "headers": {"topic": "/v1.0/other", "messageId": "m"},
            "data": "{}"
        });
        assert!(parse_callback_frame(&frame).is_none());
        frame["headers"]["topic"] = json!("/v1.0/im/bot/messages/get");
        frame["data"] = json!("not json");
        assert!(parse_callback_frame(&frame).is_none());
    }

    #[test]
    fn rich_text_and_nested_content_string_are_extracted() {
        let rich = json!({
            "content": {"richText": [
                {"text": "line1"},
                {"content": "line2"}
            ]}
        });
        assert_eq!(extract_dingtalk_text(&rich), "line1line2");

        let nested = json!({"content": "{\"text\":{\"content\":\"nested hi\"}}"});
        assert_eq!(extract_dingtalk_text(&nested), "nested hi");
    }

    #[test]
    fn ack_frame_has_stringified_data() {
        let ack = ack_frame("mid-7");
        assert_eq!(ack["code"], 200);
        assert_eq!(ack["headers"]["messageId"], "mid-7");
        assert_eq!(ack["headers"]["contentType"], "application/json");
        assert_eq!(ack["message"], "");
        assert_eq!(ack["data"], "{\"response\":\"\"}");
        assert!(ack["data"].is_string());
    }

    #[test]
    fn access_token_body_uses_camel_case_keys() {
        let body = dingtalk_access_token_body("key_x", "sec_y");
        assert_eq!(body["appKey"], "key_x");
        assert_eq!(body["appSecret"], "sec_y");
        assert!(body.get("app_key").is_none());
    }

    #[test]
    fn webhook_and_batch_bodies_match_protocol() {
        let at = vec!["staff-1".to_string()];
        let webhook = webhook_text_body("hi", &at);
        assert_eq!(webhook["msgtype"], "text");
        assert_eq!(webhook["text"]["content"], "hi");
        assert_eq!(webhook["at"]["atUserIds"][0], "staff-1");

        let batch = batch_send_body("robot-code", &at, "bye");
        assert_eq!(batch["robotCode"], "robot-code");
        assert_eq!(batch["userIds"][0], "staff-1");
        assert_eq!(batch["msgKey"], "sampleText");
        assert_eq!(batch["msgParam"], "{\"content\":\"bye\"}");
    }

    #[test]
    fn percent_encode_keeps_unreserved_and_escapes_rest() {
        assert_eq!(percent_encode("aZ0-_~.9"), "aZ0-_~.9");
        assert_eq!(percent_encode("a b+c/d?"), "a%20b%2Bc%2Fd%3F");
    }

    #[test]
    fn self_sender_detection_uses_app_key() {
        assert!(is_self_sender("uid", "the-key", "the-key"));
        assert!(is_self_sender("the-key", "uid", "the-key"));
        assert!(!is_self_sender("uid", "staff", "the-key"));
        assert!(!is_self_sender("the-key", "uid", ""));
    }

    #[test]
    fn adapter_kind_is_persisted_config_key() {
        let adapter = DingtalkAdapter::new();
        assert_eq!(adapter.kind(), "dingtalk");
    }
}
