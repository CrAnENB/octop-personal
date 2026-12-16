//! Feishu (Lark) long-connection channel adapter.
//!
//! Feishu is the only channel that speaks a Protobuf binary frame protocol over
//! WebSocket (lark-oapi `ws.Client`, pbbp2). Rather than pulling in `prost`, this
//! module implements the tiny subset of wire types actually used (varint,
//! length-delimited string / bytes / embedded message) as small pure functions,
//! so the entire codec is unit-testable offline without real credentials.
//!
//! Inbound DATA events are forwarded to the single agent entry point via
//! [`RuntimeContext::ask_agent`]; replies go back through the HTTP REST API.

use crate::channels_runtime::{boxed, AdapterFuture, ChannelAdapter, RuntimeContext};
use anyhow::{anyhow, bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use octop_core::channels_gateway::feishu_tenant_token_body;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::{client::ClientRequestBuilder, http::Uri, Message};

const DEFAULT_DOMAIN: &str = "https://open.feishu.cn";
const USER_AGENT: &str = "FerriOcto-Feishu-Adapter/1.0";
const DEFAULT_PING_SECS: u64 = 120;
const HISTORY_LIMIT: usize = 20;
const ACK_BODY: &str = r#"{"code":200,"headers":{},"data":null}"#;

// ─────────────────────── minimal protobuf codec (pure) ───────────────────────

/// Append a base-128 varint (least-significant group first).
fn encode_varint(mut value: u64, out: &mut Vec<u8>) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// Read one base-128 varint. Rejects truncated input and overlong encodings.
fn decode_varint(buf: &[u8], pos: &mut usize) -> Result<u64> {
    let mut value = 0u64;
    let mut shift = 0u32;
    for _ in 0..10 {
        if *pos >= buf.len() {
            bail!("protobuf varint truncated");
        }
        let byte = buf[*pos];
        *pos += 1;
        value |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
        shift += 7;
    }
    bail!("protobuf varint too long");
}

fn write_tag(out: &mut Vec<u8>, field: u32, wire: u32) {
    encode_varint(((field as u64) << 3) | (wire as u64), out);
}

fn write_varint_field(out: &mut Vec<u8>, field: u32, value: u64) {
    write_tag(out, field, 0);
    encode_varint(value, out);
}

fn write_len_field(out: &mut Vec<u8>, field: u32, data: &[u8]) {
    write_tag(out, field, 2);
    encode_varint(data.len() as u64, out);
    out.extend_from_slice(data);
}

fn read_len_field<'a>(buf: &'a [u8], pos: &mut usize) -> Result<&'a [u8]> {
    let len = decode_varint(buf, pos)? as usize;
    if len > buf.len().saturating_sub(*pos) {
        bail!("protobuf length-delimited field exceeds buffer");
    }
    let slice = &buf[*pos..*pos + len];
    *pos += len;
    Ok(slice)
}

fn skip_field(buf: &[u8], pos: &mut usize, wire: u32) -> Result<()> {
    match wire {
        0 => {
            decode_varint(buf, pos)?;
        }
        1 => {
            if buf.len().saturating_sub(*pos) < 8 {
                bail!("protobuf fixed64 truncated");
            }
            *pos += 8;
        }
        2 => {
            let _ = read_len_field(buf, pos)?;
        }
        5 => {
            if buf.len().saturating_sub(*pos) < 4 {
                bail!("protobuf fixed32 truncated");
            }
            *pos += 4;
        }
        other => bail!("unsupported protobuf wire type {other}"),
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Header {
    key: String,
    value: String,
}

/// pbbp2 `Frame` from lark-oapi. Field numbers match the upstream proto:
/// SeqID=1, LogID=2, service=3, method=4, headers=5, payload_encoding=6,
/// payload_type=7, payload=8, LogIDNew=9.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Frame {
    seq_id: i64,
    log_id: i64,
    service: i32,
    method: i32,
    headers: Vec<Header>,
    payload_encoding: String,
    payload_type: String,
    payload: Vec<u8>,
    log_id_new: String,
}

impl Frame {
    fn header(&self, key: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|h| h.key == key)
            .map(|h| h.value.as_str())
    }

    fn frame_type(&self) -> &str {
        self.header("type").unwrap_or("")
    }
}

fn encode_header(header: &Header) -> Vec<u8> {
    let mut out = Vec::new();
    write_len_field(&mut out, 1, header.key.as_bytes());
    write_len_field(&mut out, 2, header.value.as_bytes());
    out
}

fn decode_header(buf: &[u8]) -> Result<Header> {
    let mut header = Header::default();
    let mut pos = 0usize;
    while pos < buf.len() {
        let tag = decode_varint(buf, &mut pos)?;
        let field = (tag >> 3) as u32;
        let wire = (tag & 0x07) as u32;
        match (field, wire) {
            (1, 2) => header.key = String::from_utf8(read_len_field(buf, &mut pos)?.to_vec())?,
            (2, 2) => header.value = String::from_utf8(read_len_field(buf, &mut pos)?.to_vec())?,
            (_, _) => skip_field(buf, &mut pos, wire)?,
        }
    }
    Ok(header)
}

fn encode_frame(frame: &Frame) -> Vec<u8> {
    let mut out = Vec::new();
    // int64 fields use the standard sign-extended varint encoding.
    write_varint_field(&mut out, 1, frame.seq_id as u64);
    write_varint_field(&mut out, 2, frame.log_id as u64);
    // int32 fields are sign-extended to 64 bits before varint encoding.
    write_varint_field(&mut out, 3, (frame.service as i64) as u64);
    write_varint_field(&mut out, 4, (frame.method as i64) as u64);
    for header in &frame.headers {
        let bytes = encode_header(header);
        write_len_field(&mut out, 5, &bytes);
    }
    write_len_field(&mut out, 6, frame.payload_encoding.as_bytes());
    write_len_field(&mut out, 7, frame.payload_type.as_bytes());
    write_len_field(&mut out, 8, &frame.payload);
    write_len_field(&mut out, 9, frame.log_id_new.as_bytes());
    out
}

fn decode_frame(buf: &[u8]) -> Result<Frame> {
    let mut frame = Frame::default();
    let mut pos = 0usize;
    while pos < buf.len() {
        let tag = decode_varint(buf, &mut pos)?;
        let field = (tag >> 3) as u32;
        let wire = (tag & 0x07) as u32;
        match (field, wire) {
            (1, 0) => frame.seq_id = decode_varint(buf, &mut pos)? as i64,
            (2, 0) => frame.log_id = decode_varint(buf, &mut pos)? as i64,
            (3, 0) => frame.service = (decode_varint(buf, &mut pos)? as i64) as i32,
            (4, 0) => frame.method = (decode_varint(buf, &mut pos)? as i64) as i32,
            (5, 2) => frame
                .headers
                .push(decode_header(read_len_field(buf, &mut pos)?)?),
            (6, 2) => {
                frame.payload_encoding = String::from_utf8(read_len_field(buf, &mut pos)?.to_vec())?
            }
            (7, 2) => frame.payload_type = String::from_utf8(read_len_field(buf, &mut pos)?.to_vec())?,
            (8, 2) => frame.payload = read_len_field(buf, &mut pos)?.to_vec(),
            (9, 2) => frame.log_id_new = String::from_utf8(read_len_field(buf, &mut pos)?.to_vec())?,
            (_, _) => skip_field(buf, &mut pos, wire)?,
        }
    }
    Ok(frame)
}

/// CONTROL ping frame: method=0, SeqID/LogID=0, headers=[type=ping].
fn ping_frame(service_id: i32) -> Frame {
    Frame {
        service: service_id,
        method: 0,
        headers: vec![Header {
            key: "type".into(),
            value: "ping".into(),
        }],
        ..Frame::default()
    }
}

/// ACK for a DATA frame: keep the original SeqID, replace the payload.
fn ack_frame(original: &Frame) -> Frame {
    let mut ack = original.clone();
    ack.payload = ACK_BODY.as_bytes().to_vec();
    ack
}

// ───────────────────────── pure protocol helpers ─────────────────────────────

fn query_param(url: &str, key: &str) -> Option<String> {
    let query = url.split_once('?')?.1.split('#').next().unwrap_or("");
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        if k == key {
            Some(v.to_string())
        } else {
            None
        }
    })
}

/// WS endpoint authentication uses AppID / AppSecret (capitalized), NOT
/// tenant_access_token.
fn ws_endpoint_body(app_id: &str, app_secret: &str) -> Value {
    json!({"AppID": app_id, "AppSecret": app_secret})
}

/// Message content is itself a JSON string and must be escaped inside the REST
/// body: `{"text":"..."}` becomes a string value, not a nested object.
fn send_message_body(chat_id: &str, text: &str) -> Value {
    let content = serde_json::to_string(&json!({"text": text})).unwrap_or_else(|_| "{}".to_string());
    json!({"receive_id": chat_id, "msg_type": "text", "content": content})
}

/// Clamp a server-supplied PingInterval (seconds) to a sane range, falling back
/// to `default` when absent or not numeric.
fn ping_interval_secs(value: &Value, default: u64) -> u64 {
    value
        .get("PingInterval")
        .or_else(|| value.get("ping_interval"))
        .and_then(|v| v.as_u64().or_else(|| v.as_i64().map(|n| n.max(0) as u64)))
        .unwrap_or(default)
        .clamp(10, 3600)
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct FeishuEvent {
    text: String,
    chat_id: String,
    chat_type: String,
    message_id: String,
    sender_open_id: String,
    from_bot: bool,
}

/// Parse an `im.message.receive.v1` event. `event.message.content` is a JSON
/// string, so it is decoded a second time to obtain `text`.
fn parse_event_payload(payload: &[u8]) -> Result<Option<FeishuEvent>> {
    let root: Value = match serde_json::from_slice(payload) {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };
    let event_type = root
        .get("header")
        .and_then(|h| h.get("event_type"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if event_type != "im.message.receive.v1" {
        return Ok(None);
    }
    let null = Value::Null;
    let event = root.get("event").unwrap_or(&null);
    let sender = event.get("sender").unwrap_or(&null);
    let from_bot = sender.get("sender_type").and_then(Value::as_str) == Some("bot");
    let sender_open_id = sender
        .get("sender_id")
        .and_then(|s| s.get("open_id"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let message = event.get("message").unwrap_or(&null);
    let content_str = message.get("content").and_then(Value::as_str).unwrap_or("");
    let text = serde_json::from_str::<Value>(content_str)
        .ok()
        .and_then(|c| c.get("text").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default();
    Ok(Some(FeishuEvent {
        text,
        chat_id: message
            .get("chat_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        chat_type: message
            .get("chat_type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        message_id: message
            .get("message_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        sender_open_id,
        from_bot,
    }))
}

/// Reassemble fragmented DATA payloads. Fragments may arrive out of order and
/// seq may be 0- or 1-based; concatenation follows numeric seq order.
#[derive(Default)]
struct FragmentAssembler {
    parts: HashMap<String, BTreeMap<i32, Vec<u8>>>,
}

impl FragmentAssembler {
    fn push(&mut self, message_id: &str, seq: i32, sum: i32, payload: Vec<u8>) -> Option<Vec<u8>> {
        if sum <= 1 {
            return Some(payload);
        }
        let entry = self.parts.entry(message_id.to_string()).or_default();
        entry.insert(seq, payload);
        if entry.len() < sum as usize {
            return None;
        }
        let collected = self.parts.remove(message_id).unwrap_or_default();
        let mut complete = Vec::new();
        for (_, part) in collected {
            complete.extend_from_slice(&part);
        }
        Some(complete)
    }
}

/// Read feishu credentials from the object-shaped config (`channels.feishu`)
/// or the legacy array of `{kind, ...}` entries.
fn pick_feishu_credentials(settings: &Value) -> Option<Value> {
    let entries = settings.get("channels")?;
    if let Some(map) = entries.as_object() {
        if let Some(entry) = map.get("feishu") {
            return Some(entry.clone());
        }
    }
    entries.as_array().and_then(|arr| {
        arr.iter()
            .find(|c| c.get("kind").and_then(Value::as_str) == Some("feishu"))
            .cloned()
    })
}

fn stored_credentials() -> Result<Value> {
    let cfg = octop_core::personal_integrations::get("channels");
    let settings = cfg.get("settings").unwrap_or(&cfg);
    pick_feishu_credentials(settings).ok_or_else(|| anyhow!("未找到 feishu 渠道凭证"))
}

fn credential_pair(creds: &Value) -> Result<(String, String)> {
    let app_id = creds
        .get("app_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let app_secret = creds
        .get("app_secret")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if app_id.is_empty() || app_secret.is_empty() {
        bail!("飞书 app_id / app_secret 未配置");
    }
    Ok((app_id, app_secret))
}

// ─────────────────────────────── adapter ─────────────────────────────────────

pub struct FeishuAdapter {
    /// Cached tenant_access_token and its monotonic expiry instant.
    token_cache: Mutex<Option<(String, Instant)>>,
}

impl Default for FeishuAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl FeishuAdapter {
    pub fn new() -> Self {
        Self {
            token_cache: Mutex::new(None),
        }
    }

    /// Exchange app credentials for the WebSocket endpoint URL and heartbeat
    /// interval. Authenticated by AppID / AppSecret, not tenant token.
    async fn fetch_ws_endpoint(app_id: &str, app_secret: &str) -> Result<(String, u64)> {
        let resp = reqwest::Client::new()
            .post(format!("{DEFAULT_DOMAIN}/callback/ws/endpoint"))
            .header("locale", "zh")
            .header("User-Agent", USER_AGENT)
            .json(&ws_endpoint_body(app_id, app_secret))
            .send()
            .await
            .context("feishu ws endpoint request failed")?;
        let status = resp.status();
        let body: Value = resp
            .json()
            .await
            .context("feishu ws endpoint body is not JSON")?;
        if !status.is_success() {
            bail!("feishu ws endpoint returned {status}: {body}");
        }
        let code = body.get("code").and_then(Value::as_i64).unwrap_or(-1);
        if code != 0 {
            bail!("feishu ws endpoint code {code}: {body}");
        }
        let null = Value::Null;
        let data = body.get("data").unwrap_or(&null);
        let url = data
            .get("URL")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("feishu ws endpoint has no URL"))?
            .to_string();
        let config = data.get("ClientConfig").unwrap_or(&null);
        Ok((url, ping_interval_secs(config, DEFAULT_PING_SECS)))
    }

    /// Get a cached tenant_access_token, refreshing it 5 minutes before expiry.
    async fn tenant_token(&self, creds: &Value) -> Result<String> {
        let (app_id, app_secret) = credential_pair(creds)?;
        {
            let guard = self.token_cache.lock().await;
            if let Some((token, valid_until)) = guard.as_ref() {
                if Instant::now() < *valid_until {
                    return Ok(token.clone());
                }
            }
        }
        let resp = reqwest::Client::new()
            .post(format!(
                "{DEFAULT_DOMAIN}/open-apis/auth/v3/tenant_access_token/internal"
            ))
            .json(&feishu_tenant_token_body(&app_id, &app_secret))
            .send()
            .await
            .context("feishu tenant token request failed")?;
        let status = resp.status();
        let body: Value = resp
            .json()
            .await
            .context("feishu tenant token body is not JSON")?;
        if !status.is_success() {
            bail!("feishu tenant token returned {status}: {body}");
        }
        let token = body
            .get("tenant_access_token")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("feishu tenant token missing"))?
            .to_string();
        let expire = body.get("expire").and_then(Value::as_u64).unwrap_or(7200);
        let ttl = expire.saturating_sub(300).max(30);
        *self.token_cache.lock().await =
            Some((token.clone(), Instant::now() + Duration::from_secs(ttl)));
        Ok(token)
    }

    /// Send one plain-text reply to a chat via the REST API.
    pub async fn send_text(&self, creds: &Value, chat_id: &str, text: &str) -> Result<()> {
        let token = self.tenant_token(creds).await?;
        let resp = reqwest::Client::new()
            .post(format!(
                "{DEFAULT_DOMAIN}/open-apis/im/v1/messages?receive_id_type=chat_id"
            ))
            .bearer_auth(&token)
            .json(&send_message_body(chat_id, text))
            .send()
            .await
            .context("feishu send message request failed")?;
        let status = resp.status();
        let body: Value = resp.json().await.context("feishu send body is not JSON")?;
        if !status.is_success() {
            bail!("feishu send returned {status}: {body}");
        }
        let code = body.get("code").and_then(Value::as_i64).unwrap_or(-1);
        if code != 0 {
            bail!("feishu send code {code}: {body}");
        }
        Ok(())
    }
}

impl ChannelAdapter for FeishuAdapter {
    fn kind(&self) -> &'static str {
        "feishu"
    }

    fn run(self: Arc<Self>, ctx: Arc<RuntimeContext>) -> AdapterFuture {
        boxed(async move {
            let creds = stored_credentials()?;
            let (app_id, app_secret) = credential_pair(&creds)?;
            let (url, mut ping_secs) = Self::fetch_ws_endpoint(&app_id, &app_secret).await?;
            let service_id = query_param(&url, "service_id")
                .and_then(|s| s.parse::<i32>().ok())
                .ok_or_else(|| anyhow!("feishu ws URL has no service_id"))?;

            let uri: Uri = url.parse().context("invalid feishu ws URL")?;
            let request = ClientRequestBuilder::new(uri)
                .with_header("locale", "zh")
                .with_header("User-Agent", USER_AGENT);
            let (stream, _) = tokio_tungstenite::connect_async(request)
                .await
                .context("feishu websocket connect failed")?;
            let mut ws = Box::pin(stream);

            let mut next_ping = tokio::time::Instant::now() + Duration::from_secs(ping_secs);
            let mut histories: HashMap<String, Vec<Value>> = HashMap::new();
            let mut assembler = FragmentAssembler::default();

            loop {
                tokio::select! {
                    _ = tokio::time::sleep_until(next_ping) => {
                        ws.send(Message::binary(encode_frame(&ping_frame(service_id))))
                            .await
                            .context("feishu ping send failed")?;
                        next_ping = tokio::time::Instant::now() + Duration::from_secs(ping_secs);
                    }
                    incoming = ws.next() => {
                        match incoming {
                            Some(Ok(Message::Binary(bytes))) => {
                                let frame = decode_frame(&bytes)?;
                                // A server PONG may carry a ClientConfig that overrides
                                // the heartbeat cadence.
                                if frame.frame_type() == "pong" && !frame.payload.is_empty() {
                                    if let Ok(config) = serde_json::from_slice::<Value>(&frame.payload) {
                                        let updated = ping_interval_secs(&config, ping_secs);
                                        if updated != ping_secs {
                                            ping_secs = updated;
                                            next_ping = tokio::time::Instant::now()
                                                + Duration::from_secs(ping_secs);
                                        }
                                    }
                                }
                                // Every DATA frame must be ACKed.
                                if frame.method == 1 {
                                    let ack = ack_frame(&frame);
                                    ws.send(Message::binary(encode_frame(&ack)))
                                        .await
                                        .context("feishu ack send failed")?;
                                }
                                if frame.method != 1 || frame.frame_type() != "event" {
                                    continue;
                                }
                                let message_id =
                                    frame.header("message_id").unwrap_or("").to_string();
                                let seq = frame
                                    .header("seq")
                                    .and_then(|s| s.parse::<i32>().ok())
                                    .unwrap_or(0);
                                let sum = frame
                                    .header("sum")
                                    .and_then(|s| s.parse::<i32>().ok())
                                    .unwrap_or(1);
                                let Some(merged) =
                                    assembler.push(&message_id, seq, sum, frame.payload.clone())
                                else {
                                    continue;
                                };
                                let Some(event) = parse_event_payload(&merged)? else {
                                    continue;
                                };
                                if event.from_bot
                                    || event.text.trim().is_empty()
                                    || event.chat_id.is_empty()
                                {
                                    continue;
                                }
                                let mut history = histories
                                    .entry(event.chat_id.clone())
                                    .or_default()
                                    .clone();
                                let reply = ctx.ask_agent(event.text.clone(), history.clone()).await?;
                                history.push(json!({"role": "user", "content": event.text}));
                                history.push(json!({"role": "assistant", "content": reply}));
                                if history.len() > HISTORY_LIMIT {
                                    let excess = history.len() - HISTORY_LIMIT;
                                    history.drain(..excess);
                                }
                                histories.insert(event.chat_id.clone(), history);
                                self.send_text(&creds, &event.chat_id, &reply).await?;
                            }
                            Some(Ok(Message::Ping(payload))) => {
                                ws.send(Message::Pong(payload)).await.ok();
                            }
                            Some(Ok(Message::Close(_))) | None => break,
                            Some(Ok(_)) => {}
                            Some(Err(err)) => return Err(err.into()),
                        }
                    }
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_roundtrip_covers_boundaries() {
        for value in [
            0u64,
            1,
            127,
            128,
            300,
            16_383,
            16_384,
            u32::MAX as u64,
            u64::MAX,
        ] {
            let mut bytes = Vec::new();
            encode_varint(value, &mut bytes);
            let mut pos = 0;
            assert_eq!(decode_varint(&bytes, &mut pos).unwrap(), value);
            assert_eq!(pos, bytes.len());
        }
        let mut bytes = Vec::new();
        encode_varint(300, &mut bytes);
        assert_eq!(bytes, vec![0xac, 0x02]);
    }

    #[test]
    fn varint_rejects_truncated_and_overlong_input() {
        let mut pos = 0;
        assert!(decode_varint(&[0x80], &mut pos).is_err());
        let mut pos2 = 0;
        assert!(decode_varint(&[0x80; 11], &mut pos2).is_err());
    }

    #[test]
    fn frame_roundtrip_preserves_repeated_headers_and_bytes() {
        let frame = Frame {
            seq_id: -7,
            log_id: 9_876_543_210,
            service: 33,
            method: 1,
            headers: vec![
                Header {
                    key: "type".into(),
                    value: "event".into(),
                },
                Header {
                    key: "message_id".into(),
                    value: "om_123".into(),
                },
                Header {
                    key: "trace_id".into(),
                    value: "trace-9".into(),
                },
                Header {
                    key: "sum".into(),
                    value: "2".into(),
                },
                Header {
                    key: "seq".into(),
                    value: "1".into(),
                },
            ],
            payload_encoding: "json".into(),
            payload_type: "event".into(),
            payload: vec![0, 1, 2, 0xff, b'{', b'}'],
            log_id_new: "new-log".into(),
        };
        let decoded = decode_frame(&encode_frame(&frame)).unwrap();
        assert_eq!(decoded, frame);
        assert_eq!(decoded.header("message_id"), Some("om_123"));
        assert_eq!(decoded.frame_type(), "event");
    }

    #[test]
    fn ping_control_frame_byte_layout() {
        let bytes = encode_frame(&ping_frame(7));
        assert_eq!(
            bytes,
            vec![
                0x08, 0x00, // SeqID = 0
                0x10, 0x00, // LogID = 0
                0x18, 0x07, // service = 7
                0x20, 0x00, // method = CONTROL(0)
                0x2a, 0x0c, // headers, len 12
                0x0a, 0x04, b't', b'y', b'p', b'e', // key = "type"
                0x12, 0x04, b'p', b'i', b'n', b'g', // value = "ping"
                0x32, 0x00, // payload_encoding = ""
                0x3a, 0x00, // payload_type = ""
                0x42, 0x00, // payload = ""
                0x4a, 0x00, // LogIDNew = ""
            ]
        );
        let decoded = decode_frame(&bytes).unwrap();
        assert_eq!(decoded.method, 0);
        assert_eq!(decoded.service, 7);
        assert_eq!(decoded.frame_type(), "ping");
    }

    fn receive_event_payload(content: &str, bot: bool) -> String {
        let sender_type = if bot { "bot" } else { "user" };
        json!({
            "header": {"event_type": "im.message.receive.v1"},
            "event": {
                "message": {
                    "message_id": "om_1",
                    "chat_id": "oc_1",
                    "chat_type": "p2p",
                    "content": content,
                    "mentions": []
                },
                "sender": {"sender_type": sender_type, "sender_id": {"open_id": "ou_1"}}
            }
        })
        .to_string()
    }

    #[test]
    fn event_payload_parses_content_string_and_flags_bot() {
        let payload = receive_event_payload(r#"{"text":"hello feishu"}"#, false);
        let event = parse_event_payload(payload.as_bytes()).unwrap().unwrap();
        assert_eq!(event.text, "hello feishu");
        assert_eq!(event.chat_id, "oc_1");
        assert_eq!(event.chat_type, "p2p");
        assert_eq!(event.message_id, "om_1");
        assert_eq!(event.sender_open_id, "ou_1");
        assert!(!event.from_bot);

        let bot_payload = receive_event_payload(r#"{"text":"from bot"}"#, true);
        assert!(parse_event_payload(bot_payload.as_bytes())
            .unwrap()
            .unwrap()
            .from_bot);
    }

    #[test]
    fn event_payload_ignores_unrelated_events_and_bad_content() {
        let other = json!({"header": {"event_type": "im.message.reaction.created_v1"}}).to_string();
        assert!(parse_event_payload(other.as_bytes()).unwrap().is_none());
        assert!(parse_event_payload(b"not json").unwrap().is_none());

        let bad = receive_event_payload("not-json", false);
        assert_eq!(
            parse_event_payload(bad.as_bytes()).unwrap().unwrap().text,
            ""
        );
    }

    #[test]
    fn fragment_assembler_reorders_and_joins() {
        let mut assembler = FragmentAssembler::default();
        // Deliberately arrive out of order: seq 2, then 0, then 1.
        assert_eq!(assembler.push("m1", 2, 3, b"-three".to_vec()), None);
        assert_eq!(assembler.push("m1", 0, 3, b"one".to_vec()), None);
        let joined = assembler.push("m1", 1, 3, b"-two".to_vec()).unwrap();
        assert_eq!(joined, b"one-two-three");
        assert!(assembler.parts.is_empty());

        // 1-based seq also works.
        assert_eq!(assembler.push("m2", 2, 2, b"B".to_vec()), None);
        assert_eq!(assembler.push("m2", 1, 2, b"A".to_vec()).unwrap(), b"AB");
        // A single-fragment payload passes straight through.
        assert_eq!(
            assembler.push("m3", 0, 1, b"solo".to_vec()).unwrap(),
            b"solo"
        );
    }

    #[test]
    fn ack_frame_keeps_seq_id_and_sets_ack_payload() {
        let original = Frame {
            seq_id: 4242,
            log_id: 77,
            service: 5,
            method: 1,
            headers: vec![Header {
                key: "type".into(),
                value: "event".into(),
            }],
            payload_encoding: "json".into(),
            payload_type: "event".into(),
            payload: b"whatever".to_vec(),
            log_id_new: String::new(),
        };
        let ack = ack_frame(&original);
        assert_eq!(ack.seq_id, 4242);
        assert_eq!(ack.method, 1);
        assert_eq!(ack.payload, ACK_BODY.as_bytes());
        let decoded = decode_frame(&encode_frame(&ack)).unwrap();
        assert_eq!(decoded, ack);
        assert_eq!(
            serde_json::from_slice::<Value>(&decoded.payload).unwrap()["code"],
            200
        );
    }

    #[test]
    fn token_and_ws_endpoint_bodies_use_upstream_keys() {
        let token = feishu_tenant_token_body("cli_a", "sec_a");
        assert_eq!(token["app_id"], "cli_a");
        assert_eq!(token["app_secret"], "sec_a");
        assert_eq!(token.as_object().unwrap().len(), 2);

        let ws = ws_endpoint_body("cli_a", "sec_a");
        assert_eq!(ws["AppID"], "cli_a");
        assert_eq!(ws["AppSecret"], "sec_a");
        assert!(ws.get("app_id").is_none());
    }

    #[test]
    fn send_body_has_escaped_json_content_string() {
        let text = "say \"hi\"\nnext";
        let body = send_message_body("oc_1", text);
        assert_eq!(body["receive_id"], "oc_1");
        assert_eq!(body["msg_type"], "text");
        let content = body["content"].as_str().unwrap();
        let inner: Value = serde_json::from_str(content).unwrap();
        assert_eq!(inner["text"], text);
        assert!(content.contains("\\\"hi\\\""));
    }

    #[test]
    fn service_id_and_ping_interval_are_parsed() {
        let url = "wss://open.feishu.cn/ws?device_id=abc&service_id=12345";
        assert_eq!(
            query_param(url, "service_id")
                .unwrap()
                .parse::<i32>()
                .unwrap(),
            12345
        );
        assert_eq!(query_param(url, "device_id").as_deref(), Some("abc"));
        assert!(query_param(url, "missing").is_none());
        assert_eq!(ping_interval_secs(&json!({"PingInterval": 30}), 120), 30);
        assert_eq!(ping_interval_secs(&json!({}), 120), 120);
        assert_eq!(
            ping_interval_secs(&json!({"PingInterval": "bad"}), 120),
            120
        );
    }

    #[test]
    fn credentials_support_object_and_legacy_array_shapes() {
        let object = json!({"channels": {
            "feishu": {"app_id": "cli_a", "app_secret": "sec_a"}
        }});
        assert_eq!(
            pick_feishu_credentials(&object).unwrap()["app_secret"],
            "sec_a"
        );
        let array = json!({"channels": [
            {"kind": "qq", "app_id": "1020"},
            {"kind": "feishu", "app_id": "cli_b", "app_secret": "sec_b"}
        ]});
        assert_eq!(
            pick_feishu_credentials(&array).unwrap()["app_id"],
            "cli_b"
        );
        assert!(pick_feishu_credentials(&json!({"channels": {}})).is_none());
        assert!(credential_pair(&json!({"app_id": "cli", "app_secret": " "})).is_err());
    }

    #[test]
    fn adapter_kind_is_feishu() {
        assert_eq!(FeishuAdapter::new().kind(), "feishu");
    }
}
