//! User-defined slash commands for the personal edition.
//!
//! Stored as `<OCTOP_HOME>/slash-commands.json`:
//! `{"commands":[{"slug","name","description","template","created_at","updated_at"}]}`.
//!
//! A template may contain `{{args}}`; when the user runs `/slug some text`
//! the placeholder is replaced with the remaining input (or the input is
//! appended when no placeholder is present).

use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_COMMANDS: usize = 100;
const MAX_TEMPLATE_CHARS: usize = 8000;
const MAX_NAME_CHARS: usize = 60;
const MAX_DESC_CHARS: usize = 200;
/// Slugs handled by the client itself; custom commands must not shadow them.
const BUILTIN_SLUGS: &[&str] = &["help", "new", "clear", "export", "title", "model", "cron"];

#[derive(Debug, Clone)]
pub struct SlashError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}

impl SlashError {
    fn new(code: &'static str, status: u16, message: impl Into<String>) -> Self {
        Self { code, status, message: message.into() }
    }
}

impl std::fmt::Display for SlashError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

pub type SlashResult<T> = Result<T, SlashError>;

pub fn commands_file() -> PathBuf {
    crate::personal::personal_root().join("slash-commands.json")
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn load_commands() -> Vec<Value> {
    let raw = match std::fs::read_to_string(commands_file()) {
        Ok(raw) => raw,
        Err(_) => return Vec::new(),
    };
    let parsed: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    parsed
        .get("commands")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter(|v| v.is_object()).cloned().collect())
        .unwrap_or_default()
}

fn save_commands(commands: &[Value]) -> SlashResult<()> {
    let path = commands_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| SlashError::new("SLASH_WRITE_FAILED", 500, e.to_string()))?;
    }
    std::fs::write(&path, json!({"commands": commands}).to_string())
        .map_err(|e| SlashError::new("SLASH_WRITE_FAILED", 500, e.to_string()))
}

pub fn validate_slug(raw: &str) -> SlashResult<String> {
    let slug = raw.trim().trim_start_matches('/').to_lowercase();
    if slug.is_empty()
        || slug.len() > 32
        || !slug.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        || slug.starts_with('-')
        || slug.starts_with('_')
    {
        return Err(SlashError::new(
            "SLASH_SLUG_INVALID",
            400,
            format!("invalid command name: {raw:?} (use a-z, 0-9, - and _, up to 32 chars)"),
        ));
    }
    if BUILTIN_SLUGS.contains(&slug.as_str()) {
        return Err(SlashError::new(
            "SLASH_SLUG_RESERVED",
            400,
            format!("{slug} is a built-in command"),
        ));
    }
    Ok(slug)
}

struct Fields {
    name: String,
    description: String,
    template: String,
}

fn parse_fields(body: &Value, name_required: bool) -> SlashResult<Fields> {
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let description = body
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let template = body
        .get("template")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if name_required && name.is_empty() {
        return Err(SlashError::new("SLASH_NAME_REQUIRED", 400, "name is required"));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(SlashError::new("SLASH_NAME_TOO_LONG", 400, "name is too long"));
    }
    if description.chars().count() > MAX_DESC_CHARS {
        return Err(SlashError::new("SLASH_DESC_TOO_LONG", 400, "description is too long"));
    }
    if template.is_empty() {
        return Err(SlashError::new("SLASH_TEMPLATE_REQUIRED", 400, "template is required"));
    }
    if template.chars().count() > MAX_TEMPLATE_CHARS {
        return Err(SlashError::new("SLASH_TEMPLATE_TOO_LONG", 400, "template is too long"));
    }
    Ok(Fields { name, description, template })
}

fn public_view(command: &Value) -> Value {
    json!({
        "slug": command.get("slug").cloned().unwrap_or(Value::Null),
        "name": command.get("name").cloned().unwrap_or(Value::Null),
        "description": command.get("description").cloned().unwrap_or(Value::Null),
        "template": command.get("template").cloned().unwrap_or(Value::Null),
        "created_at": command.get("created_at").cloned().unwrap_or(Value::Null),
        "updated_at": command.get("updated_at").cloned().unwrap_or(Value::Null),
    })
}

pub fn list() -> Value {
    let commands: Vec<Value> = load_commands().iter().map(public_view).collect();
    json!({
        "ok": true,
        "commands": commands,
        "builtin": [
            {"slug": "help", "name": "命令帮助", "description": "列出全部可用斜杠命令"},
            {"slug": "new", "name": "新对话", "description": "新建一个对话"},
            {"slug": "clear", "name": "清空当前对话", "description": "清空当前会话的全部消息"},
            {"slug": "export", "name": "导出当前对话", "description": "将当前会话导出为 Markdown"},
            {"slug": "title", "name": "重命名会话", "description": "用法：/title 新标题"},
            {"slug": "model", "name": "选择模型", "description": "打开模型选择器"},
            {"slug": "cron", "name": "创建定时任务", "description": "用法：/cron <时间描述> | <任务内容>，如 /cron 每天早上8点 | 播报今日新闻"}
        ],
    })
}

/// Parse `/cron <时间描述> | <任务内容>` into a task draft consumed by the
/// client (which then calls `POST /api/personal/tasks`). The time part is
/// validated through `personal_tasks::parse_natural_trigger`; the prompt is
/// everything after the `|` separator (or the whole argument when absent).
pub fn parse_cron(text: &str) -> SlashResult<Value> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(SlashError::new("SLASH_CRON_ARGS_REQUIRED", 400, "用法：/cron <时间描述> | <任务内容>"));
    }
    let (when, prompt) = match trimmed.split_once('|') {
        Some((w, p)) => (w.trim(), p.trim()),
        None => (trimmed, ""),
    };
    if when.is_empty() {
        return Err(SlashError::new("SLASH_CRON_SCHEDULE_REQUIRED", 400, "缺少时间描述"));
    }
    let parsed = crate::personal_tasks::parse_natural_trigger(when);
    if parsed.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(SlashError::new(
            "SLASH_CRON_SCHEDULE_INVALID",
            400,
            "无法识别时间描述，例如「每天早上8点」「每30分钟」「每周一10:00」",
        ));
    }
    if prompt.is_empty() {
        return Err(SlashError::new("SLASH_CRON_PROMPT_REQUIRED", 400, "缺少任务内容（| 后填写要执行的内容）"));
    }
    Ok(json!({
        "ok": true,
        "schedule": parsed.get("schedule").cloned().unwrap_or(Value::Null),
        "prompt": prompt,
        "name": prompt.chars().take(40).collect::<String>(),
        "when": when,
    }))
}

pub fn create(body: &Value) -> SlashResult<Value> {
    let slug = validate_slug(body.get("slug").and_then(Value::as_str).unwrap_or(""))?;
    let fields = parse_fields(body, true)?;
    let mut commands = load_commands();
    if commands.iter().any(|c| c.get("slug").and_then(Value::as_str) == Some(slug.as_str())) {
        return Err(SlashError::new("SLASH_EXISTS", 409, format!("command /{slug} already exists")));
    }
    if commands.len() >= MAX_COMMANDS {
        return Err(SlashError::new(
            "SLASH_LIMIT_REACHED",
            400,
            format!("at most {MAX_COMMANDS} custom commands are allowed"),
        ));
    }
    let ts = now_ms() as u64;
    let command = json!({
        "slug": slug,
        "name": fields.name,
        "description": fields.description,
        "template": fields.template,
        "created_at": ts,
        "updated_at": ts,
    });
    commands.push(command.clone());
    save_commands(&commands)?;
    Ok(json!({"ok": true, "command": public_view(&command)}))
}

pub fn update(slug_raw: &str, body: &Value) -> SlashResult<Value> {
    let slug = validate_slug(slug_raw)?;
    let mut commands = load_commands();
    let Some(pos) = commands
        .iter()
        .position(|c| c.get("slug").and_then(Value::as_str) == Some(slug.as_str()))
    else {
        return Err(SlashError::new("SLASH_NOT_FOUND", 404, "command not found"));
    };
    let fields = parse_fields(body, false)?;
    let cur = &mut commands[pos];
    if !fields.name.is_empty() {
        cur["name"] = Value::String(fields.name);
    }
    if body.get("description").is_some() {
        cur["description"] = Value::String(fields.description);
    }
    cur["template"] = Value::String(fields.template);
    cur["updated_at"] = json!(now_ms() as u64);
    let out = cur.clone();
    save_commands(&commands)?;
    Ok(json!({"ok": true, "command": public_view(&out)}))
}

pub fn remove(slug_raw: &str) -> SlashResult<()> {
    let slug = slug_raw.trim().trim_start_matches('/').to_lowercase();
    let mut commands = load_commands();
    let before = commands.len();
    commands.retain(|c| c.get("slug").and_then(Value::as_str) != Some(slug.as_str()));
    if commands.len() == before {
        return Err(SlashError::new("SLASH_NOT_FOUND", 404, "command not found"));
    }
    save_commands(&commands)
}

/// Expand `/slug args` using a template. Returns `None` when the template has
/// no content. Exposed for the API parity test and potential server-side use.
pub fn expand_template(template: &str, args: &str) -> String {
    let args = args.trim();
    if template.contains("{{args}}") {
        template.replace("{{args}}", args)
    } else if args.is_empty() {
        template.to_string()
    } else {
        format!("{}\n{}", template.trim_end(), args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_rules() {
        assert_eq!(validate_slug(" /Review ").unwrap(), "review");
        assert_eq!(validate_slug("code-review_2").unwrap(), "code-review_2");
        assert!(validate_slug("../x").is_err());
        assert!(validate_slug("").is_err());
        assert!(validate_slug("has space").is_err());
        assert!(validate_slug("-dash").is_err());
        assert_eq!(validate_slug("help").unwrap_err().code, "SLASH_SLUG_RESERVED");
    }

    #[test]
    fn field_validation() {
        let ok = json!({"name": "审查", "description": "desc", "template": "请审查：{{args}}"});
        let f = parse_fields(&ok, true).unwrap();
        assert_eq!(f.template, "请审查：{{args}}");
        assert!(parse_fields(&json!({"template": "x"}), true).is_err());
        assert!(parse_fields(&json!({"name": "n", "template": "  "}), true).is_err());
        assert!(parse_fields(&json!({"name": "n", "template": "x".repeat(MAX_TEMPLATE_CHARS + 1)}), true).is_err());
    }

    #[test]
    fn template_expansion() {
        assert_eq!(expand_template("请审查：{{args}}", " let x = 1; "), "请审查：let x = 1;");
        assert_eq!(expand_template("固定模板", "附加内容"), "固定模板\n附加内容");
        assert_eq!(expand_template("固定模板", "  "), "固定模板");
    }

    #[test]
    fn cron_is_builtin_not_shadowable() {
        assert_eq!(validate_slug("cron").unwrap_err().code, "SLASH_SLUG_RESERVED");
        assert!(list()["builtin"].as_array().unwrap().iter().any(|b| b["slug"] == "cron"));
    }

    #[test]
    fn parse_cron_command() {
        let ok = parse_cron("每天早上8点 | 播报今日新闻").unwrap();
        assert_eq!(ok["schedule"]["kind"], "daily");
        assert_eq!(ok["schedule"]["time"], "08:00");
        assert_eq!(ok["prompt"], "播报今日新闻");
        assert_eq!(ok["name"], "播报今日新闻");
        let ok2 = parse_cron("每30分钟 | 检查服务状态").unwrap();
        assert_eq!(ok2["schedule"]["kind"], "interval");
        assert_eq!(ok2["schedule"]["minutes"], 30);
        assert_eq!(parse_cron("随便一句话 | 做点什么").unwrap_err().code, "SLASH_CRON_SCHEDULE_INVALID");
        assert_eq!(parse_cron("每天早上8点").unwrap_err().code, "SLASH_CRON_PROMPT_REQUIRED");
        assert_eq!(parse_cron("  ").unwrap_err().code, "SLASH_CRON_ARGS_REQUIRED");
    }
}
