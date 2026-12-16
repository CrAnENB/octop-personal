//! Per-channel adapter implementations.
//!
//! The gateway skeleton (`ChannelAdapter`, `RuntimeContext`, `ChannelManager`)
//! lives in [`crate::channels_runtime`]. Concrete protocol code goes in one
//! file per channel; each file implements `ChannelAdapter` and is registered
//! from `channels_runtime::register_builtin`.
//!
//! Module layout reserved for parallel implementation:
//! - `feishu`  - Feishu tenant token + long connection (`app_id`, `app_secret`)
//! - `dingtalk` - DingTalk Stream mode (`app_key`, `app_secret`)
//! - `wecom`  - WeCom AI Bot wecom-aibot-sdk (`bot_id`, `secret`, `ws_url`)
//! - `qq`     - QQ Bot v2 gateway (`app_id`, `secret`)
//! - `weixin` - WeChat iLink Bot (`token`, `account_id`); config key `wechat`
//!
//! Uncomment the matching line when the adapter file is added. The adapter's
//! `kind()` must return the persisted config key, so the WeChat adapter
//! returns `"wechat"` (not the internal identifier `"weixin"`).
//! `tokio-tungstenite` and `reqwest` are already declared in Cargo.toml for
//! these adapters; the temporary unused-dependency warning disappears once
//! the first adapter uses them.
//!
pub mod feishu;
pub mod dingtalk;
pub mod wecom;
pub mod qq;
pub mod weixin;
