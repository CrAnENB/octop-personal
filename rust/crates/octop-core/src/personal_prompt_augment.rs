//! One-pass chat prompt augmentation.
//!
//! The three local prompt sources (skills / memory / knowledge) used to each
//! call `augment_chat_body`, and every call rebuilt the leading system message
//! with `format!("{text}\n\n{prompt}")`. With a ~100KB injected system prompt
//! that meant three full-length copies per chat message. Here the three
//! fragments are collected first and appended in a single pass, so the output
//! is byte-identical while only one copy is paid.

/// Collect the three prompt fragments, then append them to the system message
/// in one pass. A no-op when every source is empty.
pub fn augment_chat_prompts(body: &mut serde_json::Value) {
    let mut parts: Vec<String> = Vec::with_capacity(3);
    if let Some(p) = crate::personal_skills::skills_prompt() {
        parts.push(p);
    }
    if let Some(p) = crate::personal_memory::prompt_for_body(body) {
        parts.push(p);
    }
    if let Some(p) = crate::personal_knowledge::prompt_for_body(body) {
        parts.push(p);
    }
    append_system_parts(body, &parts);
}

/// Append pre-joined fragments to the leading system message (or insert one).
fn append_system(body: &mut serde_json::Value, joined: &str) {
    use serde_json::{json, Value};
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    if let Some(first) = messages.first_mut() {
        if first.get("role").and_then(Value::as_str) == Some("system") {
            if let Some(content) = first.get_mut("content") {
                if let Some(text) = content.as_str() {
                    let mut merged = String::with_capacity(text.len() + 2 + joined.len());
                    merged.push_str(text);
                    merged.push_str("\n\n");
                    merged.push_str(joined);
                    *content = Value::String(merged);
                    return;
                }
            }
        }
    }
    messages.insert(0, json!({"role": "system", "content": joined}));
}

/// Append pre-joined prompt fragments in a single pass. Kept public for the
/// regression test so it can compare against the original three-call path.
pub fn append_system_parts(body: &mut serde_json::Value, parts: &[String]) {
    if parts.is_empty() {
        return;
    }
    append_system(body, &parts.join("\n\n"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// Reference: the append step shared by the three original
    /// `augment_chat_body` implementations, applied once per fragment.
    fn reference_three_appends(body: &mut Value, parts: &[String]) {
        for p in parts {
            let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
                return;
            };
            if let Some(first) = messages.first_mut() {
                if first.get("role").and_then(Value::as_str) == Some("system") {
                    if let Some(content) = first.get_mut("content") {
                        if let Some(text) = content.as_str() {
                            *content = Value::String(format!("{text}\n\n{p}"));
                            continue;
                        }
                    }
                }
            }
            messages.insert(0, json!({"role": "system", "content": p}));
        }
    }

    fn parts() -> Vec<String> {
        vec![
            "## 已启用技能\nSKILLS".into(),
            "## 记忆\nMEMORY".into(),
            "## 知识库\nKNOWLEDGE".into(),
        ]
    }

    #[test]
    fn one_pass_matches_three_serial_appends() {
        let p = parts();

        // No initial system message: one insert, then appends.
        let mut a = json!({"messages": [{"role":"user","content":"hi"}]});
        let mut b = a.clone();
        reference_three_appends(&mut a, &p);
        append_system_parts(&mut b, &p);
        assert_eq!(a, b);
        assert_eq!(
            b["messages"][0]["content"].as_str().unwrap(),
            "## 已启用技能\nSKILLS\n\n## 记忆\nMEMORY\n\n## 知识库\nKNOWLEDGE"
        );

        // Existing system message: three appends onto the same base.
        let mut a = json!({"messages": [
            {"role":"system","content":"BASE"},
            {"role":"user","content":"hi"}
        ]});
        let mut b = a.clone();
        reference_three_appends(&mut a, &p);
        append_system_parts(&mut b, &p);
        assert_eq!(a, b);

        // Empty fragment list: both are no-ops.
        let mut a = json!({"messages": [{"role":"user","content":"hi"}]});
        let mut b = a.clone();
        reference_three_appends(&mut a, &[]);
        append_system_parts(&mut b, &[]);
        assert_eq!(a, b);

        // Single fragment (only knowledge enabled).
        let only = vec!["## 知识库\nK".to_string()];
        let mut a = json!({"messages": [{"role":"user","content":"hi"}]});
        let mut b = a.clone();
        reference_three_appends(&mut a, &only);
        append_system_parts(&mut b, &only);
        assert_eq!(a, b);

        // Leading system with a non-string content: both insert a new message.
        let mut a = json!({"messages": [
            {"role":"system","content":[{"type":"text","text":"x"}]},
            {"role":"user","content":"hi"}
        ]});
        let mut b = a.clone();
        reference_three_appends(&mut a, &p);
        append_system_parts(&mut b, &p);
        assert_eq!(a, b);

        // No messages key: both no-op without panic.
        let mut a = json!({});
        let mut b = a.clone();
        reference_three_appends(&mut a, &p);
        append_system_parts(&mut b, &p);
        assert_eq!(a, b);
    }
}
