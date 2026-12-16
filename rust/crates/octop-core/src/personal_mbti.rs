//! MBTI personality types, 28-question test and scoring — personal edition.
//!
//! Ported from upstream `infra/agents/persona/mbti_profiles.py` and
//! `api/routers/mbti.py`. The profile/question data is extracted verbatim from
//! the upstream Python at build time (see `docs/parity-port-plan.md`) and
//! embedded via `include_str!`, so wording and ordering stay identical.
//!
//! No user / JWT / multi-agent headers: the active target is a local expert id.

use crate::personal_experts as experts;
use serde_json::{json, Value};
use std::sync::OnceLock;

const PROFILES_JSON: &str = include_str!("data/mbti_profiles.json");
const QUESTIONS_JSON: &str = include_str!("data/mbti_questions.json");

static PROFILES: OnceLock<Vec<Value>> = OnceLock::new();
static QUESTIONS: OnceLock<Vec<Value>> = OnceLock::new();

fn profiles() -> &'static Vec<Value> {
    PROFILES.get_or_init(|| {
        let root: Value = serde_json::from_str(PROFILES_JSON).unwrap_or(json!({"profiles": []}));
        root.get("profiles")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    })
}

fn questions() -> &'static Vec<Value> {
    QUESTIONS.get_or_init(|| {
        let root: Value = serde_json::from_str(QUESTIONS_JSON).unwrap_or(json!({"questions": []}));
        root.get("questions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    })
}

fn profile(code: &str) -> Option<&'static Value> {
    let upper = code.trim().to_ascii_uppercase();
    profiles().iter().find(|p| p.get("code").and_then(Value::as_str) == Some(upper.as_str()))
}

/// Public list of all 16 types (order identical to upstream).
pub fn types() -> Value {
    json!({ "ok": true, "types": profiles() })
}

/// A single type by code.
pub fn get_type(code: &str) -> Value {
    match profile(code) {
        Some(p) => json!({ "ok": true, "type": p }),
        None => json!({ "ok": false, "error": "UNKNOWN_MBTI_TYPE", "message": format!("未知的人格类型：{code}") }),
    }
}

/// The 28 test questions.
pub fn test_questions() -> Value {
    json!({ "ok": true, "questions": questions() })
}

/// Human-readable persona preview for a type, used by the UI before apply.
pub fn preview(code: &str, language: &str) -> Value {
    let Some(p) = profile(code) else {
        return json!({ "ok": false, "error": "UNKNOWN_MBTI_TYPE", "message": format!("未知的人格类型：{code}") });
    };
    let zh = !language.eq_ignore_ascii_case("en");
    let name = p.get(if zh { "name_zh" } else { "name_en" }).and_then(Value::as_str).unwrap_or("");
    let summary = p.get(if zh { "summary_zh" } else { "summary_en" }).and_then(Value::as_str).unwrap_or("");
    let behavior = p.get("behavior").cloned().unwrap_or(json!({}));
    let suffix = if zh { "_zh" } else { "" };
    let lines: Vec<String> = ["answer_style", "casual_chat", "conflict", "creativity", "emotion", "planning"]
        .iter()
        .filter_map(|k| behavior.get(format!("{k}{suffix}")).and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    let system_prompt = format!(
        "你是一位具有 {}（{}）人格风格的助手：{}。回答时自然体现这种思维方式和表达风格，同时保持事实准确、对用户有帮助；不要刻意提及 MBTI 或给自己贴标签。行为倾向：{}",
        p.get("code").and_then(Value::as_str).unwrap_or(""),
        name,
        summary,
        lines.join("；")
    );
    json!({
        "ok": true,
        "code": p.get("code").cloned().unwrap_or(Value::Null),
        "name": name,
        "summary": summary,
        "system_prompt": system_prompt,
    })
}

/// Score answers `{ "question_id": "A"|"B" }`. Mirrors upstream `_score_answers`:
/// "A" votes the question's `a_pole`, "B" votes `b_pole`; at least 20 answers
/// required; each axis dominant pole gets `clamp(50 + dominant/total*35, 50, 85)`.
pub fn score(answers: &Value) -> Result<Value, (u16, String)> {
    let map = answers.as_object().ok_or((400, "答案格式无效".to_string()))?;
    let q_by_id: std::collections::HashMap<String, &Value> = questions()
        .iter()
        .filter_map(|q| q.get("id").map(|id| (id.to_string(), q)))
        .collect();
    // (first_pole_votes, second_pole_votes) keyed by axis; upstream poles are
    // fixed per axis (E/I, S/N, T/F, J/P), and a_pole is always the first.
    let mut counts: std::collections::HashMap<String, (i32, i32)> = std::collections::HashMap::new();
    for axis in ["EI", "SN", "TF", "JP"] {
        counts.insert(axis.to_string(), (0, 0));
    }
    let mut answered = 0;
    for (qid, choice) in map {
        let Some(q) = q_by_id.get(qid) else { continue; };
        let Some(dim) = q.get("dimension").and_then(Value::as_str) else { continue; };
        let entry = counts.entry(dim.to_string()).or_insert((0, 0));
        match choice.as_str().map(|s| s.to_ascii_uppercase()) {
            Some(c) if c == "A" => { entry.0 += 1; answered += 1; }
            Some(c) if c == "B" => { entry.1 += 1; answered += 1; }
            _ => {}
        }
    }
    if answered < 20 {
        return Err((400, format!("作答过少（{answered}/28），至少需要 20 题")));
    }

    let mut code = String::new();
    let mut dims = serde_json::Map::new();
    for (axis, first, second) in [
        ("EI", "E", "I"),
        ("SN", "S", "N"),
        ("TF", "T", "F"),
        ("JP", "J", "P"),
    ] {
        let (a_count, b_count) = *counts.get(axis).unwrap_or(&(0, 0));
        let total = a_count + b_count;
        let (dominant, pct) = if total == 0 {
            (first, 50)
        } else {
            let dom = if a_count >= b_count { first } else { second };
            let dom_count = a_count.max(b_count);
            let raw = 50.0 + (dom_count as f64 / total as f64) * 35.0;
            let pct = raw.round().max(50.0).min(85.0) as i32;
            (dom, pct)
        };
        code.push_str(dominant);
        dims.insert(axis.to_string(), json!([dominant, pct]));
    }
    let Some(p) = profile(&code) else {
        return Err((500, format!("未找到类型 {code} 的档案")));
    };
    Ok(json!({
        "ok": true,
        "code": code,
        "profile": p,
        "dimensions": {
            "ei": dims.get("EI").cloned().unwrap_or(Value::Null),
            "sn": dims.get("SN").cloned().unwrap_or(Value::Null),
            "tf": dims.get("TF").cloned().unwrap_or(Value::Null),
            "jp": dims.get("JP").cloned().unwrap_or(Value::Null),
        },
        "applied": false,
    }))
}

/// Apply a type to a local expert: write its persona into the expert record so
/// downstream chat uses the MBTI-flavoured system prompt (upstream renders this
/// into `SOUL.md`; the personal edition stores it as `system_prompt`).
pub fn apply(expert_id: &str, code: &str, language: &str) -> Result<Value, (u16, String)> {
    profile(code).ok_or_else(|| (404, format!("未知的人格类型：{code}")))?;
    let preview = preview(code, language);
    let prompt = preview.get("system_prompt").and_then(Value::as_str).unwrap_or("");
    let listing = experts::list();
    let expert = listing
        .get("experts")
        .and_then(Value::as_array)
        .and_then(|all| all.iter().find(|e| e.get("id").and_then(Value::as_str) == Some(expert_id)))
        .cloned()
        .ok_or_else(|| (404, format!("专家不存在：{expert_id}")))?;
    let mut body = json!({
        "name": expert.get("name").cloned().unwrap_or(json!("")),
        "description": expert.get("description").cloned().unwrap_or(json!("")),
        "system_prompt": prompt,
        "mbti": code.to_ascii_uppercase(),
    });
    if let Some(model) = expert.get("model") { body["model"] = model.clone(); }
    if let Some(temp) = expert.get("temperature") { body["temperature"] = temp.clone(); }
    if let Some(icon) = expert.get("icon") { body["icon"] = icon.clone(); }
    let out = experts::update(expert_id, &body).map_err(|e| (e.status, e.message))?;
    Ok(json!({
        "ok": true,
        "success": true,
        "code": code.to_ascii_uppercase(),
        "message": format!("已将 {} 人格应用到专家", code.to_ascii_uppercase()),
        "expert": out.get("expert").cloned().unwrap_or(Value::Null),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_is_complete() {
        assert_eq!(profiles().len(), 16);
        assert_eq!(questions().len(), 28);
        let mut dims: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for q in questions() {
            let axis = q.get("dimension").and_then(Value::as_str).unwrap_or("").to_string();
            *dims.entry(axis).or_insert(0) += 1;
        }
        for axis in ["EI", "SN", "TF", "JP"] {
            assert_eq!(dims[axis], 7, "axis {axis} should have 7 questions");
        }
    }

    #[test]
    fn score_all_a_is_extroverted_intuitive_thinking_judging() {
        let mut answers = serde_json::Map::new();
        for q in questions() {
            answers.insert(q.get("id").unwrap().to_string(), json!("A"));
        }
        let out = score(&Value::Object(answers)).expect("score all A");
        assert_eq!(out["code"], "ESTJ");
        // a_pole of each axis: E, S, T, J
        assert_eq!(out["dimensions"]["ei"][0], "E");
        assert_eq!(out["dimensions"]["sn"][0], "S");
        assert_eq!(out["dimensions"]["tf"][0], "T");
        assert_eq!(out["dimensions"]["jp"][0], "J");
    }

    #[test]
    fn score_all_b_is_inverted() {
        let mut answers = serde_json::Map::new();
        for q in questions() {
            answers.insert(q.get("id").unwrap().to_string(), json!("B"));
        }
        let out = score(&Value::Object(answers)).expect("score all B");
        assert_eq!(out["code"], "INFP");
    }

    #[test]
    fn score_requires_twenty_answers() {
        let mut answers = serde_json::Map::new();
        for q in questions().iter().take(19) {
            answers.insert(q.get("id").unwrap().to_string(), json!("A"));
        }
        assert!(score(&Value::Object(answers)).is_err());
    }

    #[test]
    fn percentage_is_clamped() {
        let mut answers = serde_json::Map::new();
        for q in questions() {
            answers.insert(q.get("id").unwrap().to_string(), json!("A"));
        }
        let out = score(&Value::Object(answers)).expect("score");
        for axis in ["ei", "sn", "tf", "jp"] {
            let pct = out["dimensions"][axis][1].as_i64().unwrap();
            assert!((50..=85).contains(&pct));
        }
    }
}
