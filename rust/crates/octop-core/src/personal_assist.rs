//! Assist kinds for the personal edition (ported semantics from upstream
//! `api/routers/text_assist.py`). 1.5.0 shipped only `chat.prompt`; this module
//! adds the remaining one-shot text kinds used by the composer.
//!
//! Every kind owns its own system instruction and user-prompt wrapper. The
//! caller (API layer) still applies the configured prompt-enhance model and
//! strips `<think>` blocks after the model responds.

use serde_json::{json, Value};

const POLISH_SYSTEM: &str = "你是提示词编辑器，不是回答问题的助手。\n用户消息是一份稍后会发给另一个 AI 的「草稿提示词」。你的唯一任务是改写这份草稿，让另一个 AI 更容易理解——提升清晰度、具体性、结构和可执行细节。\n硬性规则：\n- 不要回答草稿、不要解题、不要提供草稿所要求的内容。\n- 不要添加解释、问候或元评论。\n- 保留用户原意和语言（例如草稿是中文则保持中文）。\n- 只输出改写后的提示词正文——不要前言、标签、引号、思考块或 XML 标签。";
const CONTINUE_SYSTEM: &str = "你是文本续写助手。用户给出一段文字，你只输出紧接其后的续写内容。\n硬性规则：\n- 延续原文的语言、语气和风格。\n- 不重复原文，不加解释、标题或元评论。\n- 只输出续写正文。";
const REWRITE_SYSTEM: &str = "你是文本改写助手。用户给出一段文字，你在保留原意的前提下改写。\n硬性规则：\n- 保持原文语言，改善表达、结构与流畅度，不新增事实。\n- 不加解释、问候或元评论。\n- 只输出改写后的正文。";
const SUMMARY_SYSTEM: &str = "你是摘要助手。用户给出一段文字，你输出精炼摘要。\n硬性规则：\n- 使用与原文相同的语言。\n- 保留关键结论、数字与实体，不臆测。\n- 只输出摘要正文，不加前言或标签。";
const COMPRESS_SYSTEM: &str = "你是对话压缩助手。用户给出一段历史对话记录（可能还带有更早的摘要），你把它压缩成可以续接对话的要点摘要。\n硬性规则：\n- 使用与对话相同的语言。\n- 必须保留：用户的目标与约束、已确认的事实与决定、关键数字/路径/文件名/代码标识符、未解决的问题、当前进展。\n- 丢弃寒暄、重复和过程性废话。\n- 不要回答对话中的问题，不要编造未出现的信息。\n- 用简洁的条列输出，只输出摘要正文，不加前言或标签。";

/// Kinds exposed to the UI. `chat.prompt` keeps the historical behaviour.
pub const KINDS: &[&str] = &["chat.prompt", "continue", "rewrite", "summary", "context.compress"];

pub fn kinds() -> Value {
    json!({
        "ok": true,
        "kinds": [
            {"kind": "chat.prompt", "label": "润色提示词", "description": "让草稿更易被 AI 理解，不回答草稿内容"},
            {"kind": "continue", "label": "续写", "description": "沿原文语气续写后续内容"},
            {"kind": "rewrite", "label": "改写", "description": "保留原意改善表达与结构"},
            {"kind": "summary", "label": "摘要", "description": "提炼关键结论与要点"},
            {"kind": "context.compress", "label": "上下文压缩", "description": "把较早的对话压成要点摘要，节省后续请求的上下文开销"}
        ]
    })
}

pub fn is_supported(kind: &str) -> bool {
    KINDS.contains(&kind)
}

/// System instruction for a supported kind. `None` for unknown kinds.
pub fn system_for(kind: &str) -> Option<&'static str> {
    match kind {
        "chat.prompt" => Some(POLISH_SYSTEM),
        "continue" => Some(CONTINUE_SYSTEM),
        "rewrite" => Some(REWRITE_SYSTEM),
        "summary" => Some(SUMMARY_SYSTEM),
        "context.compress" => Some(COMPRESS_SYSTEM),
        _ => None,
    }
}

/// Wrap the user draft with a kind-specific instruction. The historical
/// `chat.prompt` wording is preserved byte-for-byte for compatibility.
pub fn user_for(kind: &str, draft: &str) -> Option<String> {
    match kind {
        "chat.prompt" => Some(format!("请改写以下草稿提示词。不要回答它。\n\n---\n{draft}\n---")),
        "continue" => Some(format!("请续写下面这段文字，只输出续写正文。\n\n---\n{draft}\n---")),
        "rewrite" => Some(format!("请改写下面这段文字，只输出改写后的正文。\n\n---\n{draft}\n---")),
        "summary" => Some(format!("请摘要下面这段文字，只输出摘要正文。\n\n---\n{draft}\n---")),
        "context.compress" => Some(format!("请把下面这段对话记录压缩成要点摘要，只输出摘要正文。\n\n---\n{draft}\n---")),
        _ => None,
    }
}

/// Default system instruction used when no kind is supplied.
pub fn default_system() -> &'static str {
    POLISH_SYSTEM
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_kinds_have_prompts() {
        for kind in KINDS {
            assert!(system_for(kind).is_some(), "missing system for {kind}");
            assert!(user_for(kind, "草稿").is_some(), "missing user prompt for {kind}");
        }
        assert!(system_for("unknown").is_none());
        assert!(user_for("unknown", "x").is_none());
    }

    #[test]
    fn chat_prompt_keeps_legacy_wording() {
        assert_eq!(
            user_for("chat.prompt", "草稿").unwrap(),
            "请改写以下草稿提示词。不要回答它。\n\n---\n草稿\n---"
        );
        assert_eq!(system_for("chat.prompt").unwrap(), POLISH_SYSTEM);
    }

    #[test]
    fn kinds_catalog_is_stable() {
        let v = kinds();
        let arr = v.get("kinds").and_then(Value::as_array).unwrap();
        assert_eq!(arr.len(), KINDS.len());
        assert_eq!(arr[0].get("kind").and_then(Value::as_str), Some("chat.prompt"));
    }
}
