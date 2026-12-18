//! IM channel gateway primitives (pure logic, no network I/O).
//!
//! This module is shared by `octop-core` (config/presets/offline preflight) and
//! `octop-api` (runtime). It owns the canonical channel identifiers, the
//! credential schema shown in the UI, and the pure protocol payload builders
//! used by the per-channel adapters under `octop-api/src/channels/`.
//!
//! External configuration keeps `wechat` as the channel key for backward
//! compatibility; [`ChannelKind::Weixin`] is the internal name and
//! [`ChannelKind::config_str`] performs the mapping.

use base64::Engine;
use serde_json::{json, Value};

/// The five IM channels supported by the personal gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChannelKind {
    Feishu,
    Dingtalk,
    Wecom,
    Qq,
    Weixin,
}

impl ChannelKind {
    /// Parse a channel identifier. Both `weixin` (internal) and `wechat`
    /// (persisted config key) resolve to [`ChannelKind::Weixin`].
    ///
    /// Returns `Option` because unknown identifiers are not an error for
    /// persisted config; kept as an inherent method for API compatibility
    /// (the `FromStr` trait requires a `Result` error type).
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "feishu" => Some(Self::Feishu),
            "dingtalk" => Some(Self::Dingtalk),
            "wecom" => Some(Self::Wecom),
            "qq" => Some(Self::Qq),
            "weixin" | "wechat" => Some(Self::Weixin),
            _ => None,
        }
    }

    /// Internal canonical identifier (`feishu`/`dingtalk`/`wecom`/`qq`/`weixin`).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Feishu => "feishu",
            Self::Dingtalk => "dingtalk",
            Self::Wecom => "wecom",
            Self::Qq => "qq",
            Self::Weixin => "weixin",
        }
    }

    /// Human-readable Chinese label.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Feishu => "飞书",
            Self::Dingtalk => "钉钉",
            Self::Wecom => "企业微信",
            Self::Qq => "QQ",
            Self::Weixin => "微信",
        }
    }

    /// Key used in `integrations.json` `channels` entries. `wechat` is kept
    /// for compatibility with configurations written by earlier versions.
    pub fn config_str(&self) -> &'static str {
        match self {
            Self::Weixin => "wechat",
            _ => self.as_str(),
        }
    }

    /// All supported kinds, in the order shown in the UI.
    pub fn all() -> &'static [ChannelKind] {
        &[
            Self::Feishu,
            Self::Dingtalk,
            Self::Wecom,
            Self::Qq,
            Self::Weixin,
        ]
    }
}

/// Canonical config key for a channel identifier, or `None` when unsupported.
/// Accepts both `weixin` and `wechat`.
pub fn canonical_kind(s: &str) -> Option<&'static str> {
    ChannelKind::from_str(s).map(|k| k.config_str())
}

/// One credential field in the UI form / offline preflight schema.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CredentialField {
    pub key: &'static str,
    pub label: &'static str,
    pub secret: bool,
    pub hint: &'static str,
}

impl CredentialField {
    /// JSON form consumed by the personal dashboard channel form.
    pub fn to_value(&self) -> Value {
        json!({
            "key": self.key,
            "label": self.label,
            "secret": self.secret,
            "hint": self.hint,
        })
    }
}

/// Credential schema for a channel kind. Unknown kinds have no fields.
pub fn credential_spec(kind: &str) -> Vec<CredentialField> {
    match ChannelKind::from_str(kind) {
        Some(ChannelKind::Feishu) => vec![
            CredentialField {
                key: "app_id",
                label: "App ID",
                secret: false,
                hint: "飞书开放平台企业自建应用凭证",
            },
            CredentialField {
                key: "app_secret",
                label: "App Secret",
                secret: true,
                hint: "飞书开放平台企业自建应用凭证",
            },
        ],
        Some(ChannelKind::Dingtalk) => vec![
            CredentialField {
                key: "app_key",
                label: "App Key",
                secret: false,
                hint: "钉钉开放平台 Stream 模式机器人",
            },
            CredentialField {
                key: "app_secret",
                label: "App Secret",
                secret: true,
                hint: "钉钉开放平台 Stream 模式机器人",
            },
        ],
        Some(ChannelKind::Wecom) => vec![
            CredentialField {
                key: "bot_id",
                label: "Bot ID",
                secret: false,
                hint: "企业微信 AI Bot（第三方 wecom-aibot-sdk），ws_url 非 websocket_url",
            },
            CredentialField {
                key: "secret",
                label: "Secret",
                secret: true,
                hint: "企业微信 AI Bot（第三方 wecom-aibot-sdk），ws_url 非 websocket_url",
            },
            CredentialField {
                key: "ws_url",
                label: "WebSocket 地址",
                secret: false,
                hint: "企业微信 AI Bot（第三方 wecom-aibot-sdk），ws_url 非 websocket_url",
            },
        ],
        Some(ChannelKind::Qq) => vec![
            CredentialField {
                key: "app_id",
                label: "App ID",
                secret: false,
                hint: "QQ 开放平台 Bot v2，clientSecret 映射为 secret",
            },
            CredentialField {
                key: "secret",
                label: "Client Secret",
                secret: true,
                hint: "QQ 开放平台 Bot v2，clientSecret 映射为 secret",
            },
        ],
        Some(ChannelKind::Weixin) => vec![
            CredentialField {
                key: "token",
                label: "Token",
                secret: true,
                hint: "微信 iLink Bot 扫码绑定所得 token；非个人微信号",
            },
            CredentialField {
                key: "account_id",
                label: "账号 ID (UIN)",
                secret: false,
                hint: "微信 iLink Bot 扫码绑定所得 token；非个人微信号",
            },
        ],
        None => Vec::new(),
    }
}

/// Normalized message handed from a channel adapter to the agent bridge.
#[derive(Debug, Clone, PartialEq)]
pub struct InboundMessage {
    pub kind: String,
    pub account: String,
    pub chat_id: String,
    pub sender_id: String,
    pub text: String,
    pub raw: Value,
}

impl InboundMessage {
    pub fn new(
        kind: impl Into<String>,
        account: impl Into<String>,
        chat_id: impl Into<String>,
        sender_id: impl Into<String>,
        text: impl Into<String>,
        raw: Value,
    ) -> Self {
        Self {
            kind: kind.into(),
            account: account.into(),
            chat_id: chat_id.into(),
            sender_id: sender_id.into(),
            text: text.into(),
            raw,
        }
    }

    /// True when there is no non-whitespace text to send to the agent.
    pub fn is_empty_text(&self) -> bool {
        self.text.trim().is_empty()
    }
}

/// Feishu tenant access token request body (JSON).
pub fn feishu_tenant_token_body(app_id: &str, app_secret: &str) -> Value {
    json!({"app_id": app_id, "app_secret": app_secret})
}

/// DingTalk access token request body (JSON).
pub fn dingtalk_access_token_body(app_key: &str, app_secret: &str) -> Value {
    json!({"appKey": app_key, "appSecret": app_secret})
}

/// QQ Bot v2 app access token request body (JSON).
pub fn qq_app_token_body(app_id: &str, secret: &str) -> Value {
    json!({"appId": app_id, "clientSecret": secret})
}

/// Headers for the WeChat iLink Bot gateway. `X-WECHAT-UIN` is the base64
/// encoding of the little-endian bytes of the numeric UIN.
pub fn ilink_headers(token: &str, uin: u32) -> Vec<(String, String)> {
    let uin_b64 = base64::engine::general_purpose::STANDARD.encode(uin.to_le_bytes());
    vec![
        ("AuthorizationType".to_string(), "ilink_bot_token".to_string()),
        ("Authorization".to_string(), format!("Bearer {token}")),
        ("X-WECHAT-UIN".to_string(), uin_b64),
        ("iLink-App-Id".to_string(), "bot".to_string()),
        ("iLink-App-ClientVersion".to_string(), "1.0.0".to_string()),
    ]
}

/// QQ Bot v2 gateway identify payload (opcode 2).
pub fn qq_identify_payload(token: &str, intents: u64) -> Value {
    json!({
        "op": 2,
        "d": {
            "token": format!("QQBot {token}"),
            "intents": intents,
            "shard": [0, 1],
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_kind_parse_and_labels() {
        assert_eq!(ChannelKind::from_str("feishu"), Some(ChannelKind::Feishu));
        assert_eq!(ChannelKind::from_str("dingtalk"), Some(ChannelKind::Dingtalk));
        assert_eq!(ChannelKind::from_str("wecom"), Some(ChannelKind::Wecom));
        assert_eq!(ChannelKind::from_str("qq"), Some(ChannelKind::Qq));
        assert_eq!(ChannelKind::from_str("weixin"), Some(ChannelKind::Weixin));
        // persisted config keeps `wechat`
        assert_eq!(ChannelKind::from_str("wechat"), Some(ChannelKind::Weixin));
        assert_eq!(ChannelKind::from_str(" FEISHU "), Some(ChannelKind::Feishu));
        assert_eq!(ChannelKind::from_str("telegram"), None);

        let expected = [
            ("feishu", "飞书", "feishu"),
            ("dingtalk", "钉钉", "dingtalk"),
            ("wecom", "企业微信", "wecom"),
            ("qq", "QQ", "qq"),
            ("weixin", "微信", "wechat"),
        ];
        for (raw, label, key) in expected {
            let k = ChannelKind::from_str(raw).unwrap();
            assert_eq!(k.as_str(), raw);
            assert_eq!(k.label(), label);
            assert_eq!(k.config_str(), key);
        }
        assert_eq!(canonical_kind("wechat"), Some("wechat"));
        assert_eq!(canonical_kind("weixin"), Some("wechat"));
        assert_eq!(canonical_kind("nope"), None);
    }

    #[test]
    fn credential_specs_have_correct_keys_and_secret_flags() {
        let feishu = credential_spec("feishu");
        assert_eq!(feishu.iter().map(|f| f.key).collect::<Vec<_>>(), ["app_id", "app_secret"]);
        assert!(!feishu[0].secret);
        assert!(feishu[1].secret);
        assert!(feishu[0].hint.contains("飞书开放平台"));

        let dingtalk = credential_spec("dingtalk");
        assert_eq!(dingtalk.iter().map(|f| f.key).collect::<Vec<_>>(), ["app_key", "app_secret"]);
        assert!(!dingtalk[0].secret);
        assert!(dingtalk[1].secret);
        assert!(dingtalk[0].hint.contains("Stream"));

        let wecom = credential_spec("wecom");
        assert_eq!(wecom.iter().map(|f| f.key).collect::<Vec<_>>(), ["bot_id", "secret", "ws_url"]);
        assert_eq!(wecom.iter().map(|f| f.secret).collect::<Vec<_>>(), [false, true, false]);
        assert!(wecom[0].hint.contains("ws_url"));

        let qq = credential_spec("qq");
        assert_eq!(qq.iter().map(|f| f.key).collect::<Vec<_>>(), ["app_id", "secret"]);
        assert_eq!(qq.iter().map(|f| f.secret).collect::<Vec<_>>(), [false, true]);
        assert!(qq[0].hint.contains("clientSecret"));

        // both spellings resolve to the iLink Bot schema
        for key in ["weixin", "wechat"] {
            let wx = credential_spec(key);
            assert_eq!(wx.iter().map(|f| f.key).collect::<Vec<_>>(), ["token", "account_id"]);
            assert_eq!(wx.iter().map(|f| f.secret).collect::<Vec<_>>(), [true, false]);
            assert!(wx[0].hint.contains("iLink Bot"));
        }
        assert!(credential_spec("telegram").is_empty());
    }

    #[test]
    fn token_bodies_use_upstream_key_names() {
        let feishu = feishu_tenant_token_body("cli_a", "sec_a");
        assert_eq!(feishu["app_id"], "cli_a");
        assert_eq!(feishu["app_secret"], "sec_a");
        assert_eq!(feishu.as_object().unwrap().len(), 2);

        let dingtalk = dingtalk_access_token_body("key_a", "sec_b");
        assert_eq!(dingtalk["appKey"], "key_a");
        assert_eq!(dingtalk["appSecret"], "sec_b");
        assert!(dingtalk.get("app_key").is_none());

        let qq = qq_app_token_body("1020", "cs");
        assert_eq!(qq["appId"], "1020");
        assert_eq!(qq["clientSecret"], "cs");
        assert!(qq.get("secret").is_none());
    }

    #[test]
    fn ilink_headers_encode_uin_le_bytes() {
        let headers = ilink_headers("tok-123", 0x0102_0304);
        let map: std::collections::HashMap<&str, &str> = headers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(map["AuthorizationType"], "ilink_bot_token");
        assert_eq!(map["Authorization"], "Bearer tok-123");
        assert_eq!(map["X-WECHAT-UIN"], "BAMCAQ==");
        assert_eq!(map["iLink-App-Id"], "bot");
        assert_eq!(map["iLink-App-ClientVersion"], "1.0.0");
        assert_eq!(headers.len(), 5);
    }

    #[test]
    fn qq_identify_payload_shape() {
        let p = qq_identify_payload("abc", 1 << 10);
        assert_eq!(p["op"], 2);
        assert_eq!(p["d"]["token"], "QQBot abc");
        assert_eq!(p["d"]["intents"], 1024);
        assert_eq!(p["d"]["shard"], json!([0, 1]));
    }
}
