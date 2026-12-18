//! WeChat iLink Bot channel adapter.
//!
//! Wire protocol mirrors octop-gateway 1.0.7
//! (`channels/weixin/{api,types,channel}.py`):
//!   1. Auth headers via [`ilink_headers`] (AuthorizationType: ilink_bot_token,
//!      Bearer token, base64 UIN, iLink-App-Id / ClientVersion). UIN comes from
//!      the persisted `account_id` parsed as u32.
//!   2. HTTP long-poll `POST /ilink/bot/getupdates` with a `get_updates_buf`
//!      cursor; `errcode == -14` means the session expired.
//!   3. `POST /ilink/bot/sendmessage` replying with a text item and the
//!      inbound `context_token` (串线).
//!
//! Model calls go exclusively through [`RuntimeContext::ask_agent`].

use anyhow::{anyhow, bail, Context, Result};
use octop_core::channels_gateway::{canonical_kind, ilink_headers, InboundMessage};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;

use crate::channels_runtime::{boxed, AdapterFuture, ChannelAdapter, RuntimeContext};

const BASE_URL: &str = "https://ilinkai.weixin.qq.com";
const GET_UPDATES_PATH: &str = "/ilink/bot/getupdates";
const SEND_MESSAGE_PATH: &str = "/ilink/bot/sendmessage";
const LONG_POLL_MS: u64 = 35_000;
const HTTP_TIMEOUT_S: u64 = 45;
const SESSION_EXPIRED: i64 = -14;
const CHANNEL_VERSION: &str = "2.2.0";
const ITEM_TYPE_TEXT: i64 = 1;
const ITEM_TYPE_VOICE: i64 = 3;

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
        .ok_or_else(|| anyhow!("微信 iLink 凭证缺少字段: {key}"))
}

/// The iLink UIN is a numeric account id; fail clearly instead of silently
/// hashing a bad value into the `X-WECHAT-UIN` header.
fn parse_uin(creds: &Value) -> Result<u32> {
    let raw = creds
        .get("account_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .ok_or_else(|| anyhow!("微信 iLink 凭证缺少 account_id (UIN)"))?;
    raw.parse::<u32>()
        .with_context(|| format!("微信 iLink account_id 必须是 u32 数字，实际为: {raw}"))
}

/// reqwest 0.12 `.headers()` takes a HeaderMap, so apply the `(name, value)`
/// pairs from [`ilink_headers`] one at a time to preserve their exact values.
fn with_ilink_headers(
    mut builder: reqwest::RequestBuilder,
    token: &str,
    uin: u32,
) -> reqwest::RequestBuilder {
    for (name, value) in ilink_headers(token, uin) {
        builder = builder.header(name, value);
    }
    builder
}

pub struct WeixinAdapter {
    http: reqwest::Client,
    /// context_token -> from_user_id, so a send-test keyed by context_token can
    /// still populate `to_user_id` in the sendmessage body.
    contexts: RwLock<HashMap<String, String>>,
    /// chat_id -> recent {user, assistant} turns.
    history: RwLock<HashMap<String, Vec<Value>>>,
    last_chat: RwLock<Option<String>>,
    last_context: RwLock<Option<String>>,
}

impl WeixinAdapter {
    pub fn new() -> Self {
        Self {
            http: reqwest::Client::new(),
            contexts: RwLock::new(HashMap::new()),
            history: RwLock::new(HashMap::new()),
            last_chat: RwLock::new(None),
            last_context: RwLock::new(None),
        }
    }

    /// One long-poll round-trip. Base URL is a parameter so a local mock HTTP
    /// server can verify the exact auth headers without real credentials.
    async fn get_updates_once(
        &self,
        base_url: &str,
        token: &str,
        uin: u32,
        cursor: &str,
    ) -> Result<Value> {
        let builder = with_ilink_headers(
            self.http.post(format!("{base_url}{GET_UPDATES_PATH}")),
            token,
            uin,
        )
        .header("Content-Type", "application/json")
        .json(&get_updates_body(cursor));
        let resp = builder
            .timeout(Duration::from_secs(HTTP_TIMEOUT_S))
            .send()
            .await
            .context("微信 iLink getupdates 请求失败")?;
        let status = resp.status();
        let body: Value = resp.json().await.context("微信 iLink getupdates 响应不是 JSON")?;
        if !status.is_success() {
            bail!("微信 iLink getupdates 返回 {status}: {body}");
        }
        Ok(body)
    }

    async fn post_sendmessage(
        &self,
        base_url: &str,
        token: &str,
        uin: u32,
        to_user_id: &str,
        context_token: &str,
        text: &str,
    ) -> Result<()> {
        let builder = with_ilink_headers(
            self.http.post(format!("{base_url}{SEND_MESSAGE_PATH}")),
            token,
            uin,
        )
        .header("Content-Type", "application/json")
        .json(&sendmessage_body(to_user_id, context_token, text));
        let resp = builder
            .timeout(Duration::from_secs(HTTP_TIMEOUT_S))
            .send()
            .await
            .context("微信 iLink sendmessage 请求失败")?;
        let status = resp.status();
        let body: Value = resp.json().await.context("微信 iLink sendmessage 响应不是 JSON")?;
        if !status.is_success() {
            bail!("微信 iLink sendmessage 返回 {status}: {body}");
        }
        if let Some(code) = error_code(&body) {
            if code != 0 {
                bail!("微信 iLink sendmessage 业务错误 errcode={code}: {body}");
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
        let context_token = inbound
            .raw
            .get("context_token")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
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
                eprintln!("[wechat] ask_agent 失败: {e}");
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

        let token = credential_str(&creds, "token")?;
        let uin = parse_uin(&creds)?;
        for chunk in split_text(&reply) {
            self.post_sendmessage(
                BASE_URL,
                &token,
                uin,
                &chat_id,
                &context_token,
                &chunk,
            )
            .await?;
        }
        Ok(())
    }

    /// Outbound hook for `send-test`. `target` is the inbound `context_token`;
    /// the matching `to_user_id` is recovered from the context cache.
    pub async fn send_text(&self, creds: &Value, target: &str, text: &str) -> Result<()> {
        let token = credential_str(creds, "token")?;
        let uin = parse_uin(creds)?;
        let (context_token, to_user_id) = if target.trim().is_empty() {
            (
                self.last_context.read().await.clone().unwrap_or_default(),
                self.last_chat.read().await.clone().unwrap_or_default(),
            )
        } else {
            let ctx_token = target.trim().to_string();
            let user = self
                .contexts
                .read()
                .await
                .get(&ctx_token)
                .cloned()
                .unwrap_or_default();
            (ctx_token, user)
        };
        for chunk in split_text(text) {
            self.post_sendmessage(
                BASE_URL,
                &token,
                uin,
                &to_user_id,
                &context_token,
                &chunk,
            )
            .await?;
        }
        Ok(())
    }
}

impl Default for WeixinAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl ChannelAdapter for WeixinAdapter {
    fn kind(&self) -> &'static str {
        "wechat"
    }

    fn run(self: Arc<Self>, ctx: Arc<RuntimeContext>) -> AdapterFuture {
        boxed(async move {
            let creds = load_credentials("wechat")?;
            let token = credential_str(&creds, "token")?;
            let uin = parse_uin(&creds)?;
            let mut cursor = String::new();

            loop {
                let payload = self
                    .get_updates_once(BASE_URL, &token, uin, &cursor)
                    .await?;
                let (msgs, next_cursor, errcode) = parse_getupdates(&payload);

                if errcode == Some(SESSION_EXPIRED) {
                    // -14 = session expired: the QR session must be rebound.
                    // Pause 30 minutes (as upstream does) then return Err so
                    // ChannelManager records last_error and reconnects, rather
                    // than hammering the API every backoff tick.
                    eprintln!("[wechat] iLink 会话过期 (errcode -14)，暂停 30 分钟等待重新扫码绑定");
                    tokio::time::sleep(Duration::from_secs(30 * 60)).await;
                    bail!("微信 iLink 会话过期 (errcode -14)，需重新扫码绑定");
                }
                if !next_cursor.is_empty() {
                    cursor = next_cursor;
                }

                for inbound in msgs {
                    if let Some(ct) = inbound.raw.get("context_token").and_then(Value::as_str) {
                        if !ct.is_empty() {
                            self.contexts
                                .write()
                                .await
                                .insert(ct.to_string(), inbound.chat_id.clone());
                            *self.last_context.write().await = Some(ct.to_string());
                        }
                    }
                    *self.last_chat.write().await = Some(inbound.chat_id.clone());

                    let worker = Arc::clone(&self);
                    let worker_ctx = Arc::clone(&ctx);
                    let worker_creds = creds.clone();
                    tokio::spawn(async move {
                        if let Err(e) = worker
                            .handle_inbound(worker_ctx, worker_creds, inbound)
                            .await
                        {
                            eprintln!("[wechat] 入站处理失败: {e}");
                        }
                    });
                }
            }
        })
    }
}

/// getupdates request body: cursor + long-poll timeout (ms).
fn get_updates_body(cursor: &str) -> Value {
    json!({
        "get_updates_buf": cursor,
        "longpolling_timeout_ms": LONG_POLL_MS,
    })
}

/// sendmessage body following upstream `api.py:162-180` (`send_items`).
fn sendmessage_body(to_user_id: &str, context_token: &str, text: &str) -> Value {
    json!({
        "msg": {
            "from_user_id": "",
            "to_user_id": to_user_id,
            "client_id": format!("ferriocco-wx-{}", to_user_id.len()),
            "message_type": 2,
            "message_state": 2,
            "context_token": context_token,
            "item_list": [{"type": ITEM_TYPE_TEXT, "text_item": {"text": text}}],
        },
        "base_info": {"channel_version": CHANNEL_VERSION},
    })
}

fn error_code(payload: &Value) -> Option<i64> {
    payload
        .get("errcode")
        .and_then(Value::as_i64)
        .or_else(|| payload.get("ret").and_then(Value::as_i64))
}

fn field<'a>(value: &'a Value, names: &[&str]) -> Option<&'a Value> {
    names
        .iter()
        .find_map(|name| value.get(*name).filter(|v| !v.is_null()))
}

/// Tolerate snake_case and camelCase, and text/voice items. Returns the first
/// non-empty text (falling back to a top-level `content`).
fn extract_text(msg: &Value) -> String {
    let items = field(msg, &["item_list", "itemList", "msg_items"])
        .and_then(Value::as_array);
    if let Some(items) = items {
        for item in items {
            if !item.is_object() {
                continue;
            }
            let kind = field(item, &["type"]).and_then(Value::as_i64).unwrap_or(0);
            if kind == ITEM_TYPE_TEXT {
                let text_item = field(item, &["text_item", "textItem"]);
                if let Some(text) = text_item.and_then(|t| field(t, &["text"])).and_then(Value::as_str) {
                    if !text.trim().is_empty() {
                        return text.trim().to_string();
                    }
                }
                if let Some(text) = field(item, &["content"]).and_then(Value::as_str) {
                    if !text.trim().is_empty() {
                        return text.trim().to_string();
                    }
                }
            } else if kind == ITEM_TYPE_VOICE {
                let voice = field(item, &["voice_item", "voiceItem"]);
                if let Some(text) = voice.and_then(|v| field(v, &["text"])).and_then(Value::as_str) {
                    if !text.trim().is_empty() {
                        return text.trim().to_string();
                    }
                }
            }
        }
    }
    field(msg, &["content", "text"])
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Parse a getupdates response into (inbound messages, new cursor, errcode).
fn parse_getupdates(payload: &Value) -> (Vec<InboundMessage>, String, Option<i64>) {
    let cursor = field(payload, &["get_updates_buf", "getUpdatesBuf"])
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let code = error_code(payload);
    let mut out = Vec::new();
    if let Some(msgs) = field(payload, &["msgs"]).and_then(Value::as_array) {
        for msg in msgs {
            if !msg.is_object() {
                continue;
            }
            let text = extract_text(msg);
            if text.trim().is_empty() {
                continue;
            }
            let from = field(msg, &["from_user_id", "fromUserId", "ilink_user_id"])
                .and_then(Value::as_str)
                .unwrap_or("");
            let context_token = field(msg, &["context_token", "contextToken"])
                .and_then(Value::as_str)
                .unwrap_or("");
            let session_id = field(msg, &["session_id", "sessionId"])
                .and_then(Value::as_str)
                .unwrap_or(from);
            let mut raw = msg.clone();
            raw["context_token"] = json!(context_token);
            raw["session_id"] = json!(session_id);
            out.push(InboundMessage::new(
                "wechat", "", from, from, text, raw,
            ));
        }
    }
    (out, cursor, code)
}

/// iLink replies are plain text; split by scalar count for safety.
fn split_text(text: &str) -> Vec<String> {
    const MAX: usize = 2000;
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= MAX {
        return vec![text.to_string()];
    }
    chars
        .chunks(MAX)
        .map(|chunk| chunk.iter().collect::<String>())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn getupdates_response_parsed() {
        let payload = json!({
            "errcode": 0, "ret": 0, "getUpdatesBuf": "cursor-2",
            "msgs": [{
                "fromUserId": "user-8",
                "contextToken": "ctx-8",
                "sessionId": "sess-8",
                "itemList": [{"type": 1, "textItem": {"text": "  hi wechat  "}}]
            }]
        });
        let (msgs, cursor, code) = parse_getupdates(&payload);
        assert_eq!(cursor, "cursor-2");
        assert_eq!(code, Some(0));
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].kind, "wechat");
        assert_eq!(msgs[0].chat_id, "user-8");
        assert_eq!(msgs[0].sender_id, "user-8");
        assert_eq!(msgs[0].text, "hi wechat");
        assert_eq!(msgs[0].raw["context_token"], "ctx-8");
        assert_eq!(msgs[0].raw["session_id"], "sess-8");
    }

    #[test]
    fn extract_text_tolerates_snake_case_and_voice() {
        let snake = json!({"item_list": [{"type": 1, "text_item": {"text": "snake"}}]});
        assert_eq!(extract_text(&snake), "snake");
        let voice = json!({"itemList": [{"type": 3, "voiceItem": {"text": "voice"}}]});
        assert_eq!(extract_text(&voice), "voice");
        let fallback = json!({"content": "plain"});
        assert_eq!(extract_text(&fallback), "plain");
        let empty = json!({"msgs": []});
        assert_eq!(extract_text(&empty), "");
    }

    #[test]
    fn session_expired_code_detected() {
        let payload = json!({"errcode": -14, "get_updates_buf": ""});
        let (_, _, code) = parse_getupdates(&payload);
        assert_eq!(code, Some(SESSION_EXPIRED));
    }

    #[test]
    fn sendmessage_body_structure() {
        let body = sendmessage_body("user-1", "ctx-1", "reply text");
        let msg = &body["msg"];
        assert_eq!(msg["to_user_id"], "user-1");
        assert_eq!(msg["message_type"], 2);
        assert_eq!(msg["message_state"], 2);
        assert_eq!(msg["context_token"], "ctx-1");
        assert_eq!(msg["item_list"][0]["type"], ITEM_TYPE_TEXT);
        assert_eq!(msg["item_list"][0]["text_item"]["text"], "reply text");
        assert_eq!(body["base_info"]["channel_version"], CHANNEL_VERSION);
    }

    #[test]
    fn getupdates_body_structure() {
        let body = get_updates_body("cur-1");
        assert_eq!(body["get_updates_buf"], "cur-1");
        assert_eq!(body["longpolling_timeout_ms"], LONG_POLL_MS);
    }

    #[test]
    fn parse_uin_requires_numeric_account_id() {
        let ok = json!({"account_id": "12345678", "token": "t"});
        assert_eq!(parse_uin(&ok).unwrap(), 12_345_678);
        let bad = json!({"account_id": "not-a-number", "token": "t"});
        assert!(parse_uin(&bad).is_err());
        let missing = json!({"token": "t"});
        assert!(parse_uin(&missing).is_err());
    }

    #[test]
    fn ilink_auth_headers_match_upstream() {
        let headers: HashMap<String, String> = ilink_headers("tok-123", 0x0102_0304)
            .into_iter()
            .collect();
        assert_eq!(headers["AuthorizationType"], "ilink_bot_token");
        assert_eq!(headers["Authorization"], "Bearer tok-123");
        assert_eq!(headers["X-WECHAT-UIN"], "BAMCAQ==");
        assert_eq!(headers["iLink-App-Id"], "bot");
        assert_eq!(headers["iLink-App-ClientVersion"], "1.0.0");
    }

    #[tokio::test]
    async fn getupdates_headers_over_local_mock_http() {
        use axum::extract::State;
        use axum::http::HeaderMap;
        use axum::routing::post;
        use axum::Router;
        use tokio::net::TcpListener;

        let captured: Arc<std::sync::Mutex<HashMap<String, String>>> =
            Arc::new(std::sync::Mutex::new(HashMap::new()));
        let captured_state = Arc::clone(&captured);

        async fn handler(
            State(store): State<Arc<std::sync::Mutex<HashMap<String, String>>>>,
            headers: HeaderMap,
        ) -> axum::Json<Value> {
            {
                let mut guard = store.lock().unwrap();
                for (k, v) in headers.iter() {
                    guard.insert(
                        k.as_str().to_ascii_lowercase(),
                        v.to_str().unwrap_or("").to_string(),
                    );
                }
            }
            axum::Json(json!({"errcode": 0, "getUpdatesBuf": "next", "msgs": []}))
        }

        let app = Router::new()
            .route(GET_UPDATES_PATH, post(handler))
            .with_state(captured_state);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let adapter = WeixinAdapter::new();
        let body = adapter
            .get_updates_once(&format!("http://{addr}"), "tok-abc", 0x0102_0304, "cur-0")
            .await
            .unwrap();
        assert_eq!(body["getUpdatesBuf"], "next");

        let guard = captured.lock().unwrap();
        assert_eq!(guard.get("authorizationtype").map(String::as_str), Some("ilink_bot_token"));
        assert_eq!(guard.get("authorization").map(String::as_str), Some("Bearer tok-abc"));
        assert_eq!(guard.get("x-wechat-uin").map(String::as_str), Some("BAMCAQ=="));
        assert_eq!(guard.get("ilink-app-id").map(String::as_str), Some("bot"));
        assert_eq!(guard.get("ilink-app-clientversion").map(String::as_str), Some("1.0.0"));
    }
}
