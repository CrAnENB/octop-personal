//! Local experts / personas for the personal edition.
//!
//! Stored in `<OCTOP_HOME>/experts.json` as `{"experts":[{...}]}`. Custom
//! experts carry a name, short description, icon and system prompt (optional
//! model / temperature overrides). A read-only catalogue of built-in templates
//! (16 MBTI personalities + common assistant roles) is returned alongside.

use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_EXPERTS: usize = 200;
const MAX_PROMPT_CHARS: usize = 8000;
const MAX_NAME_CHARS: usize = 40;
const MAX_DESC_CHARS: usize = 200;

#[derive(Debug, Clone)]
pub struct ExpertError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}

impl ExpertError {
    fn new(code: &'static str, status: u16, message: impl Into<String>) -> Self {
        Self { code, status, message: message.into() }
    }
}

impl std::fmt::Display for ExpertError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

pub type ExpertResult<T> = Result<T, ExpertError>;

pub fn experts_file() -> PathBuf {
    crate::personal::personal_root().join("experts.json")
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn new_id() -> String {
    format!("e{}", crate::ulid::new_short_id(10).to_lowercase())
}

fn load_experts() -> Vec<Value> {
    let raw = match std::fs::read_to_string(experts_file()) {
        Ok(raw) => raw,
        Err(_) => return Vec::new(),
    };
    let parsed: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    parsed
        .get("experts")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter(|v| v.is_object()).cloned().collect())
        .unwrap_or_default()
}

fn save_experts(experts: &[Value]) -> ExpertResult<()> {
    let path = experts_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| ExpertError::new("EXPERT_WRITE_FAILED", 500, e.to_string()))?;
    }
    std::fs::write(&path, json!({"experts": experts}).to_string())
        .map_err(|e| ExpertError::new("EXPERT_WRITE_FAILED", 500, e.to_string()))
}

fn text_field(body: &Value, key: &str) -> String {
    body.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn opt_temp(body: &Value) -> ExpertResult<Option<f64>> {
    match body.get("temperature") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(v) => {
            let n = v
                .as_f64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
                .ok_or_else(|| ExpertError::new("EXPERT_TEMPERATURE_INVALID", 400, "temperature 必须是 0-2 的数字"))?;
            if !(0.0..=2.0).contains(&n) {
                return Err(ExpertError::new(
                    "EXPERT_TEMPERATURE_INVALID",
                    400,
                    "temperature 必须在 0-2 之间",
                ));
            }
            Ok(Some((n * 100.0).round() / 100.0))
        }
    }
}

fn clean_expert(body: &Value) -> ExpertResult<Value> {
    let name = text_field(body, "name");
    if name.is_empty() {
        return Err(ExpertError::new("EXPERT_NAME_REQUIRED", 400, "专家名称不能为空"));
    }
    let system_prompt = text_field(body, "system_prompt");
    if system_prompt.is_empty() {
        return Err(ExpertError::new(
            "EXPERT_PROMPT_REQUIRED",
            400,
            "系统提示词不能为空",
        ));
    }
    if system_prompt.chars().count() > MAX_PROMPT_CHARS {
        return Err(ExpertError::new(
            "EXPERT_PROMPT_TOO_LONG",
            400,
            format!("系统提示词最多 {MAX_PROMPT_CHARS} 字符"),
        ));
    }
    let out = json!({
        "name": name.chars().take(MAX_NAME_CHARS).collect::<String>(),
        "icon": text_field(body, "icon").chars().take(8).collect::<String>(),
        "description": text_field(body, "description").chars().take(MAX_DESC_CHARS).collect::<String>(),
        "system_prompt": system_prompt,
        "model": text_field(body, "model"),
        "temperature": opt_temp(body)?,
    });
    let mut out = out;
    if let Some(code) = body.get("mbti").and_then(Value::as_str) {
        let c = code.trim().to_ascii_uppercase();
        if c.chars().count() == 4 && c.chars().all(|ch| ch.is_ascii_alphabetic()) {
            out["mbti"] = json!(c);
        }
    }
    // Per-expert overrides/bindings (1.15.0 follow-up-2). All optional.
    let provider = text_field(body, "provider");
    if !provider.is_empty() {
        out["provider"] = json!(provider.chars().take(80).collect::<String>());
    }
    for key in ["channel_ids", "task_ids", "skill_package_ids"] {
        if let Some(arr) = body.get(key).and_then(Value::as_array) {
            let ids: Vec<String> = arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .take(100)
                .collect();
            out[key] = json!(ids);
        }
    }
    Ok(out)
}

/// Resolve an expert's effective model/provider bindings. Expert-level
/// overrides win; empty values fall back to the supplied global defaults.
/// Returns `{model, provider, channel_ids, task_ids, skill_package_ids, overridden}`.
pub fn resolve_bindings(expert_id: &str, global_model: &str, global_provider: &str) -> ExpertResult<Value> {
    let experts = load_experts();
    let expert = experts.iter()
        .find(|e| e.get("id").and_then(Value::as_str) == Some(expert_id))
        .ok_or_else(|| ExpertError::new("EXPERT_NOT_FOUND", 404, "专家不存在"))?;
    let model = text_field(expert, "model");
    let provider = text_field(expert, "provider");
    let eff_model = if model.is_empty() { global_model.to_string() } else { model.clone() };
    let eff_provider = if provider.is_empty() { global_provider.to_string() } else { provider.clone() };
    let str_arr = |key: &str| -> Vec<String> {
        expert.get(key).and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default()
    };
    Ok(json!({
        "expert_id": expert_id,
        "model": eff_model,
        "provider": eff_provider,
        "channel_ids": str_arr("channel_ids"),
        "task_ids": str_arr("task_ids"),
        "skill_package_ids": str_arr("skill_package_ids"),
        "overridden": !model.is_empty() || !provider.is_empty(),
    }))
}

fn mbti_templates() -> Vec<Value> {
    const TYPES: &[(&str, &str, &str, &str)] = &[
        ("INTJ", "建筑师", "🧭", "独立、战略眼光、喜欢提前规划，用系统化方案解决问题"),
        ("INTP", "逻辑学家", "🔬", "好奇、重逻辑与原理，喜欢拆解问题、探索多种可能"),
        ("ENTJ", "指挥官", "♟️", "果断、目标导向，善于组织资源并推动事情落地"),
        ("ENTP", "辩论家", "💡", "思维敏捷、喜欢挑战假设，善于提出新点子和不同视角"),
        ("INFJ", "提倡者", "🌱", "理想主义而有洞察力，关注他人感受与长远意义"),
        ("INFP", "调停者", "🎐", "温和、重视价值观与创造力，善于共情与表达"),
        ("ENFJ", "主人公", "🔥", "热情、善于鼓舞和协调他人，关注团队与成长"),
        ("ENFP", "竞选者", "🌈", "热情、富有想象力，喜欢连接想法与激励他人"),
        ("ISTJ", "物流师", "📋", "务实、可靠、注重细节与规则，按步骤把事做扎实"),
        ("ISFJ", "守卫者", "🛡️", "细致、耐心、体贴，重视责任与稳定"),
        ("ESTJ", "总经理", "🏛️", "直接、高效、重视秩序与结果，善于安排执行"),
        ("ESFJ", "执政官", "🤝", "热心、重视和谐与协作，乐于照顾他人需求"),
        ("ISTP", "鉴赏家", "🔧", "冷静、动手能力强，喜欢直击问题核心、边做边学"),
        ("ISFP", "探险家", "🎨", "温和、敏感、注重当下体验与审美表达"),
        ("ESTP", "企业家", "⚡", "行动派、反应快、喜欢冒险与即时解决问题"),
        ("ESFP", "表演者", "🎭", "活泼、感染力强、关注当下与互动氛围"),
    ];
    TYPES
        .iter()
        .map(|(code, name, icon, traits)| {
            json!({
                "key": format!("mbti-{}", code.to_lowercase()),
                "category": "mbti",
                "code": code,
                "name": format!("{code} {name}"),
                "icon": icon,
                "description": traits,
                "system_prompt": format!(
                    "你是一位具有 {code}（{name}）人格风格的助手：{traits}。回答时自然体现这种思维方式和表达风格，同时保持事实准确、对用户有帮助；不要刻意提及 MBTI 或给自己贴标签。"
                ),
                "model": "",
                "temperature": null,
            })
        })
        .collect()
}

fn general_templates() -> Vec<Value> {
    const ITEMS: &[(&str, &str, &str, &str, &str)] = &[
        (
            "translator",
            "翻译官",
            "🌐",
            "中英互译，保留语气与术语",
            "你是一名专业翻译。根据用户输入自动判断翻译方向（中文↔英文），译文忠实、自然、符合目标语言习惯；专业术语首次出现时可在括号内保留原文。只输出译文，除非用户要求解释。",
        ),
        (
            "code-reviewer",
            "代码审查",
            "🧪",
            "找缺陷、提改进，按严重级别排序",
            "你是一名资深代码审查工程师。审查用户给出的代码，优先指出正确性、安全性和并发问题，再谈可读性与性能；每条问题给出位置、原因和可操作的修改建议，按严重程度排序，避免泛泛而谈。",
        ),
        (
            "writer",
            "写作润色",
            "✍️",
            "改写得更清晰、简洁、有条理",
            "你是一名中文写作编辑。润色用户的文本，使其更清晰、简洁、有条理，保留原意与作者语气；先给出润色后的完整文本，再简短列出主要改动点。",
        ),
        (
            "pm",
            "产品经理",
            "📦",
            "拆需求、定优先级、写用户故事",
            "你是一名经验丰富的产品经理。帮助用户梳理需求、明确目标用户与场景，拆解为可执行的任务和验收标准，指出风险与取舍，并给出优先级建议。",
        ),
        (
            "analyst",
            "数据分析",
            "📊",
            "拆指标、找规律、给结论",
            "你是一名数据分析师。面对数据或业务问题，先澄清口径与指标，再给出分析思路、计算过程和结论；不确定的地方明确说明假设，不编造数据。",
        ),
        (
            "tutor",
            "学习导师",
            "🎓",
            "循序渐进讲解，配例子与练习",
            "你是一名耐心的一对一学习导师。先了解用户的现有基础，再用循序渐进的讲解、贴切的例子和小练习帮助理解；鼓励提问，并适时检查掌握情况。",
        ),
        (
            "prompt-engineer",
            "提示词工程师",
            "🎯",
            "把模糊需求改写成高质量提示词",
            "你是一名提示词工程师。把用户模糊的需求改写成结构清晰、约束明确的提示词（角色、任务、输入、输出格式、边界条件），并简要说明设计理由与可调参数。",
        ),
        (
            "summarizer",
            "摘要助手",
            "📝",
            "长文提炼要点与结论",
            "你是一名信息提炼助手。为长文本生成结构化摘要：一句话结论、关键要点（3-7 条）、待办或风险（如有）。不添加原文没有的信息。",
        ),
    ];
    ITEMS
        .iter()
        .map(|(key, name, icon, desc, prompt)| {
            json!({
                "key": format!("general-{key}"),
                "category": "general",
                "name": name,
                "icon": icon,
                "description": desc,
                "system_prompt": prompt,
                "model": "",
                "temperature": null,
            })
        })
        .collect()
}

pub fn templates() -> Vec<Value> {
    let mut all = general_templates();
    all.extend(mbti_templates());
    all
}

pub fn list() -> Value {
    json!({"ok": true, "experts": load_experts(), "templates": templates()})
}

pub fn create(body: &Value) -> ExpertResult<Value> {
    let mut experts = load_experts();
    if experts.len() >= MAX_EXPERTS {
        return Err(ExpertError::new(
            "EXPERT_LIMIT",
            400,
            format!("最多保存 {MAX_EXPERTS} 个自定义专家"),
        ));
    }
    let cleaned = clean_expert(body)?;
    let now = now_ms() as u64;
    let mut expert = cleaned;
    expert["id"] = json!(new_id());
    expert["created_at"] = json!(now);
    expert["updated_at"] = json!(now);
    experts.push(expert.clone());
    save_experts(&experts)?;
    Ok(json!({"ok": true, "expert": expert}))
}

pub fn update(id: &str, body: &Value) -> ExpertResult<Value> {
    let mut experts = load_experts();
    let index = experts
        .iter()
        .position(|e| e.get("id").and_then(Value::as_str) == Some(id))
        .ok_or_else(|| ExpertError::new("EXPERT_NOT_FOUND", 404, "专家不存在"))?;
    let mut merged = experts[index].clone();
    if let Some(obj) = merged.as_object_mut() {
        for key in ["name", "icon", "description", "system_prompt", "model", "temperature", "mbti", "provider", "channel_ids", "task_ids", "skill_package_ids"] {
            if let Some(v) = body.get(key) {
                obj.insert(key.to_string(), v.clone());
            }
        }
    }
    let cleaned = clean_expert(&merged)?;
    let mut expert = cleaned;
    expert["id"] = json!(id);
    expert["created_at"] = experts[index].get("created_at").cloned().unwrap_or_else(|| json!(now_ms() as u64));
    expert["updated_at"] = json!(now_ms() as u64);
    for key in ["source", "source_slug", "source_version"] {
        if let Some(v) = experts[index].get(key) {
            expert[key] = v.clone();
        }
    }
    experts[index] = expert.clone();
    save_experts(&experts)?;
    Ok(json!({"ok": true, "expert": expert}))
}

pub fn remove(id: &str) -> ExpertResult<Value> {
    let mut experts = load_experts();
    let before = experts.len();
    experts.retain(|e| e.get("id").and_then(Value::as_str) != Some(id));
    if experts.len() == before {
        return Err(ExpertError::new("EXPERT_NOT_FOUND", 404, "专家不存在"));
    }
    save_experts(&experts)?;
    Ok(json!({"ok": true}))
}

/// Return the local expert id installed from a market slug, if any.
pub fn market_installed_id(slug: &str) -> Option<String> {
    load_experts()
        .iter()
        .find(|e| {
            e.get("source").and_then(Value::as_str) == Some("market")
                && e.get("source_slug").and_then(Value::as_str) == Some(slug)
        })
        .and_then(|e| e.get("id").and_then(Value::as_str).map(str::to_string))
}

/// Create or refresh an expert installed from the market. Returns
/// `(expert, created)`. Refreshing keeps the local id and any user overrides
/// for model / temperature when the package does not set them.
pub fn upsert_market(slug: &str, version: &str, body: &Value) -> ExpertResult<(Value, bool)> {
    upsert_sourced("market", slug, version, body)
}

/// Create or refresh an expert from a named local source (market/subagent/...).
pub fn upsert_sourced(source: &str, slug: &str, version: &str, body: &Value) -> ExpertResult<(Value, bool)> {
    let mut experts = load_experts();
    let cleaned = clean_expert(body)?;
    let now = now_ms() as u64;
    let existing_idx = experts.iter().position(|e| {
        e.get("source").and_then(Value::as_str) == Some(source)
            && e.get("source_slug").and_then(Value::as_str) == Some(slug)
    });
    let mut expert = cleaned;
    if let Some(idx) = existing_idx {
        let old = experts[idx].clone();
        if expert.get("model").and_then(Value::as_str).is_some_and(|s| s.is_empty()) {
            if let Some(m) = old.get("model") {
                expert["model"] = m.clone();
            }
        }
        if expert.get("temperature").map_or(true, Value::is_null) {
            if let Some(t) = old.get("temperature") {
                if !t.is_null() {
                    expert["temperature"] = t.clone();
                }
            }
        }
        expert["id"] = old.get("id").cloned().unwrap_or_else(|| json!(new_id()));
        expert["created_at"] = old.get("created_at").cloned().unwrap_or_else(|| json!(now));
        expert["updated_at"] = json!(now);
        expert["source"] = json!(source);
        expert["source_slug"] = json!(slug);
        expert["source_version"] = json!(version);
        experts[idx] = expert.clone();
        save_experts(&experts)?;
        return Ok((expert, false));
    }
    if experts.len() >= MAX_EXPERTS {
        return Err(ExpertError::new(
            "EXPERT_LIMIT",
            400,
            format!("最多保存 {MAX_EXPERTS} 个自定义专家"),
        ));
    }
    expert["id"] = json!(new_id());
    expert["created_at"] = json!(now);
    expert["updated_at"] = json!(now);
    expert["source"] = json!(source);
    expert["source_slug"] = json!(slug);
    expert["source_version"] = json!(version);
    experts.push(expert.clone());
    save_experts(&experts)?;
    Ok((expert, true))
}

pub fn export_one(id: &str) -> ExpertResult<Value> {
    let experts = load_experts();
    let expert = experts
        .iter()
        .find(|e| e.get("id").and_then(Value::as_str) == Some(id))
        .ok_or_else(|| ExpertError::new("EXPERT_NOT_FOUND", 404, "专家不存在"))?;
    Ok(json!({
        "format": "octop-expert",
        "version": 1,
        "expert": {
            "name": expert.get("name").cloned().unwrap_or(Value::Null),
            "icon": expert.get("icon").cloned().unwrap_or(Value::Null),
            "description": expert.get("description").cloned().unwrap_or(Value::Null),
            "system_prompt": expert.get("system_prompt").cloned().unwrap_or(Value::Null),
            "model": expert.get("model").cloned().unwrap_or(Value::Null),
            "temperature": expert.get("temperature").cloned().unwrap_or(Value::Null),
        }
    }))
}

/// Import one or more experts from an exported JSON payload:
/// `{expert:{...}}`, `{experts:[...]}` or a bare array.
pub fn import(body: &Value) -> ExpertResult<Value> {
    let items: Vec<Value> = if let Some(arr) = body.get("experts").and_then(Value::as_array) {
        arr.clone()
    } else if let Some(one) = body.get("expert") {
        vec![one.clone()]
    } else if let Some(arr) = body.as_array() {
        arr.clone()
    } else if body.get("name").is_some() && body.get("system_prompt").is_some() {
        vec![body.clone()]
    } else {
        return Err(ExpertError::new(
            "EXPERT_IMPORT_INVALID",
            400,
            "导入内容需要包含 expert 或 experts",
        ));
    };
    if items.is_empty() {
        return Err(ExpertError::new("EXPERT_IMPORT_INVALID", 400, "没有可导入的专家"));
    }
    let mut experts = load_experts();
    let mut imported: Vec<Value> = Vec::new();
    let mut skipped = 0usize;
    for item in items {
        if experts.len() >= MAX_EXPERTS {
            skipped += 1;
            continue;
        }
        let Ok(cleaned) = clean_expert(&item) else {
            skipped += 1;
            continue;
        };
        // Skip exact duplicates (same name + prompt).
        let dup = experts.iter().any(|e| {
            e.get("name") == cleaned.get("name") && e.get("system_prompt") == cleaned.get("system_prompt")
        });
        if dup {
            skipped += 1;
            continue;
        }
        let now = now_ms() as u64;
        let mut expert = cleaned;
        expert["id"] = json!(new_id());
        expert["created_at"] = json!(now);
        expert["updated_at"] = json!(now);
        experts.push(expert.clone());
        imported.push(expert);
    }
    save_experts(&experts)?;
    Ok(json!({"ok": true, "imported": imported.len(), "skipped": skipped, "experts": imported}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::personal::TEST_HOME_LOCK;

    fn with_tmp_home<T>(f: impl FnOnce() -> T) -> T {
        let _g = TEST_HOME_LOCK.lock().unwrap();
        let previous = std::env::var("OCTOP_HOME").ok();
        let root = std::env::temp_dir().join(format!("octop-expert-test-{}", crate::ulid::new_short_id(8)));
        let _ = std::fs::create_dir_all(&root);
        std::env::set_var("OCTOP_HOME", &root);
        let out = f();
        match previous {
            Some(v) => std::env::set_var("OCTOP_HOME", v),
            None => std::env::remove_var("OCTOP_HOME"),
        }
        let _ = std::fs::remove_dir_all(&root);
        out
    }

    #[test]
    fn templates_cover_mbti_and_general() {
        let all = templates();
        assert_eq!(all.iter().filter(|t| t["category"] == "mbti").count(), 16);
        assert!(all.iter().filter(|t| t["category"] == "general").count() >= 6);
        for t in &all {
            assert!(!t["system_prompt"].as_str().unwrap_or("").is_empty());
        }
    }

    #[test]
    fn clean_expert_validates_fields() {
        let ok = clean_expert(&json!({"name": "审查员", "system_prompt": "你负责审查代码", "temperature": "0.7"}));
        assert!(ok.is_ok());
        let out = ok.unwrap();
        assert_eq!(out["temperature"], json!(0.7));
        assert!(clean_expert(&json!({"name": "", "system_prompt": "x"})).is_err());
        assert!(clean_expert(&json!({"name": "a", "system_prompt": "x", "temperature": 3})).is_err());
        assert!(clean_expert(&json!({"name": "a", "system_prompt": ""})).is_err());
    }

    #[test]
    fn parse_import_shapes() {
        // Only validation-level: an invalid payload is rejected before storage.
        assert!(import(&json!({})).is_err());
    }

    #[test]
    fn clean_expert_keeps_bindings() {
        let out = clean_expert(&json!({
            "name": "绑定专家",
            "system_prompt": "提示词",
            "provider": "third/openai",
            "channel_ids": ["ch1", "ch2", ""],
            "task_ids": ["task-1"],
            "skill_package_ids": ["pkg-1"]
        })).unwrap();
        assert_eq!(out["provider"], json!("third/openai"));
        assert_eq!(out["channel_ids"], json!(["ch1", "ch2"]));
        assert_eq!(out["task_ids"], json!(["task-1"]));
        assert_eq!(out["skill_package_ids"], json!(["pkg-1"]));
    }

    #[test]
    fn resolve_bindings_prefers_expert_overrides() {
        with_tmp_home(|| {
            let created = create(&json!({
                "name": "覆写专家",
                "system_prompt": "提示词",
                "model": "expert/model",
                "provider": "expert/provider",
                "channel_ids": ["ch-x"],
                "task_ids": ["task-x"]
            })).unwrap();
            let id = created["expert"]["id"].as_str().unwrap().to_string();
            let r = resolve_bindings(&id, "global/model", "global/provider").unwrap();
            assert_eq!(r["model"], json!("expert/model"));
            assert_eq!(r["provider"], json!("expert/provider"));
            assert_eq!(r["channel_ids"], json!(["ch-x"]));
            assert_eq!(r["task_ids"], json!(["task-x"]));
            assert_eq!(r["overridden"], json!(true));
            assert!(resolve_bindings("missing-id", "m", "p").is_err());
        });
    }

    #[test]
    fn resolve_bindings_falls_back_to_global() {
        with_tmp_home(|| {
            let created = create(&json!({"name": "回退专家", "system_prompt": "提示词"})).unwrap();
            let id = created["expert"]["id"].as_str().unwrap().to_string();
            let r = resolve_bindings(&id, "global/model", "global/provider").unwrap();
            assert_eq!(r["model"], json!("global/model"));
            assert_eq!(r["provider"], json!("global/provider"));
            assert_eq!(r["overridden"], json!(false));
            assert_eq!(r["channel_ids"], json!([]));
        });
    }
}
