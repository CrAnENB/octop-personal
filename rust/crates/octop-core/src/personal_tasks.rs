//! Local scheduled tasks (Cron-lite) for the personal edition.
//!
//! Stored in `<OCTOP_HOME>/tasks.json` as `{"tasks":[{...}]}`. A task holds a
//! prompt, a model (`official/<id>` or `<provider>/<model>`), and a schedule:
//!
//! * `{"kind":"interval","minutes":N}` — run every N minutes (1..=10080);
//! * `{"kind":"daily","time":"HH:MM","tz_offset":-480}` — run once a day at
//!   local time; `tz_offset` is the JS `getTimezoneOffset()` value (UTC - local
//!   in minutes) captured when the task was saved, so no timezone database is
//!   needed.
//!
//! The HTTP sidecar polls [`due`] every 20 seconds and persists the outcome via
//! [`record_run`].

use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_TASKS: usize = 100;
const MAX_PROMPT_CHARS: usize = 8000;
const MAX_NAME_CHARS: usize = 60;
const MAX_RESULT_CHARS: usize = 4000;

#[derive(Debug, Clone)]
pub struct TaskError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}

impl TaskError {
    fn new(code: &'static str, status: u16, message: impl Into<String>) -> Self {
        Self { code, status, message: message.into() }
    }
}

impl std::fmt::Display for TaskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

pub type TaskResult<T> = Result<T, TaskError>;

pub fn tasks_file() -> PathBuf {
    crate::personal::personal_root().join("tasks.json")
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn new_id() -> String {
    format!("t{}", crate::ulid::new_short_id(10).to_lowercase())
}

fn load_tasks() -> Vec<Value> {
    let raw = match std::fs::read_to_string(tasks_file()) {
        Ok(raw) => raw,
        Err(_) => return Vec::new(),
    };
    let parsed: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    parsed
        .get("tasks")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter(|v| v.is_object()).cloned().collect())
        .unwrap_or_default()
}

fn save_tasks(tasks: &[Value]) -> TaskResult<()> {
    let path = tasks_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| TaskError::new("TASK_WRITE_FAILED", 500, e.to_string()))?;
    }
    std::fs::write(&path, json!({"tasks": tasks}).to_string())
        .map_err(|e| TaskError::new("TASK_WRITE_FAILED", 500, e.to_string()))
}

fn text_field(body: &Value, key: &str) -> String {
    body.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Validate and normalise a schedule object.
pub fn clean_schedule(raw: &Value) -> TaskResult<Value> {
    let kind = raw.get("kind").and_then(Value::as_str).unwrap_or("");
    match kind {
        "interval" => {
            let minutes = raw
                .get("minutes")
                .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok())))
                .unwrap_or(0);
            if !(1..=10080).contains(&minutes) {
                return Err(TaskError::new(
                    "TASK_SCHEDULE_INVALID",
                    400,
                    "间隔分钟数需在 1 到 10080 之间",
                ));
            }
            Ok(json!({"kind": "interval", "minutes": minutes}))
        }
        "daily" => {
            let time = raw.get("time").and_then(Value::as_str).unwrap_or("").trim();
            let Some((hh, mm)) = time.split_once(':') else {
                return Err(TaskError::new(
                    "TASK_SCHEDULE_INVALID",
                    400,
                    "每日执行时间格式应为 HH:MM",
                ));
            };
            let h: i64 = hh.trim().parse().unwrap_or(-1);
            let m: i64 = mm.trim().parse().unwrap_or(-1);
            if !(0..=23).contains(&h) || !(0..=59).contains(&m) {
                return Err(TaskError::new(
                    "TASK_SCHEDULE_INVALID",
                    400,
                    "每日执行时间格式应为 HH:MM",
                ));
            }
            let tz = raw.get("tz_offset").and_then(Value::as_i64).unwrap_or(0).clamp(-840, 840);
            Ok(json!({
                "kind": "daily",
                "time": format!("{h:02}:{m:02}"),
                "tz_offset": tz,
            }))
        }
        "cron" => {
            // Upstream `infra/cron/trigger.py`: standard 5-field cron.
            let expr = raw.get("expr").and_then(Value::as_str).unwrap_or("").trim();
            let fields: Vec<&str> = expr.split_whitespace().collect();
            if fields.len() != 5 || !fields.iter().all(|f| cron_field_valid(f)) {
                return Err(TaskError::new(
                    "TASK_SCHEDULE_INVALID",
                    400,
                    "cron 表达式应为 5 段（分 时 日 月 周）",
                ));
            }
            Ok(json!({"kind": "cron", "expr": fields.join(" ")}))
        }
        "natural" => {
            // Upstream natural-language / slash trigger: parse a Chinese/English
            // phrase into a concrete schedule now, then store it as such.
            let text = raw.get("text").and_then(Value::as_str).unwrap_or("").trim();
            let parsed = parse_natural(text).ok_or_else(|| TaskError::new(
                "TASK_SCHEDULE_INVALID",
                400,
                "无法识别的自然语言时间，例如「每天早上8点」「每30分钟」「每周一10:00」",
            ))?;
            Ok(parsed)
        }
        _ => Err(TaskError::new(
            "TASK_SCHEDULE_INVALID",
            400,
            "schedule.kind 应为 interval / daily / cron / natural",
        )),
    }
}

fn cron_field_match(field: &str, value: u32) -> bool {
    field.split(',').any(|part| {
        let (base, step) = match part.split_once('/') {
            Some((b, s)) => (b, s.parse::<u32>().unwrap_or(1).max(1)),
            None => (part, 1),
        };
        if !value.is_multiple_of(step) { return false; }
        if base == "*" { return true; }
        if let Some((a, b)) = base.split_once('-') {
            let lo: u32 = a.parse().unwrap_or(0);
            let hi: u32 = b.parse().unwrap_or(u32::MAX);
            (lo..=hi).contains(&value)
        } else {
            base.parse::<u32>().map(|v| v == value).unwrap_or(false)
        }
    })
}

fn cron_field_valid(field: &str) -> bool {
    if field.is_empty() { return false; }
    field.split(',').all(|part| {
        if part.is_empty() { return false; }
        let (base, step) = match part.split_once('/') {
            Some((b, s)) => (b, s.parse::<u32>().ok()),
            None => (part, Some(1)),
        };
        if step.is_none() { return false; }
        if base == "*" { return true; }
        if let Some((a, b)) = base.split_once('-') {
            a.parse::<u32>().is_ok() && b.parse::<u32>().is_ok()
        } else {
            base.parse::<u32>().is_ok()
        }
    })
}

/// Parse a small set of natural-language time phrases (ported semantics from
/// upstream `infra/cron/trigger.py`). Returns a concrete schedule value.
fn parse_natural(text: &str) -> Option<Value> {
    let t = text.trim().to_ascii_lowercase();
    // Every N minutes: 每30分钟 / every 30 minutes
    if let Some(idx) = t.find("分钟") {
        let prefix = &t[..idx];
        let num: i64 = prefix.chars().rev().take_while(|c| c.is_ascii_digit()).collect::<String>()
            .chars().rev().collect::<String>().parse().ok()?;
        if (1..=10080).contains(&num) { return Some(json!({"kind":"interval","minutes":num})); }
    }
    if t.contains("every") && t.contains("minute") {
        let num: i64 = t.split_whitespace().find(|w| w.chars().all(|c| c.is_ascii_digit()))
            .and_then(|w| w.parse().ok())?;
        if (1..=10080).contains(&num) { return Some(json!({"kind":"interval","minutes":num})); }
    }
    // Daily at HH:MM: 每天早上8点 / 每天 09:30 / daily at 8:00
    if t.contains("每天") || t.contains("daily") || t.contains("每早") {
        let (h, m) = extract_time(&t)?;
        return Some(json!({"kind":"daily","time":format!("{h:02}:{m:02}"),"tz_offset":0}));
    }
    // Weekly: 每周一10:00 / weekly on monday 9:00
    if t.contains("每周") || t.contains("weekly") {
        let (h, m) = extract_time(&t).unwrap_or((9, 0));
        let day = ["日", "一", "二", "三", "四", "五", "六"].iter().position(|d| t.contains(&format!("周{d}")))
            .or_else(|| ["sun","mon","tue","wed","thu","fri","sat"].iter().position(|d| t.contains(d)))
            .unwrap_or(1);
        let expr = format!("{m} {h} * * {day}");
        return Some(json!({"kind":"cron","expr":expr}));
    }
    None
}

fn extract_time(t: &str) -> Option<(i64, i64)> {
    if let Some(idx) = t.find(':') {
        let h: i64 = t[..idx].chars().rev().take_while(|c| c.is_ascii_digit()).collect::<String>()
            .chars().rev().collect::<String>().parse().ok()?;
        let m: i64 = t[idx+1..].chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok()?;
        if (0..=23).contains(&h) && (0..=59).contains(&m) { return Some((h, m)); }
    }
    // 中文「8点」「8点半」
    if let Some(idx) = t.find('点') {
        let h: i64 = t[..idx].chars().rev().take_while(|c| c.is_ascii_digit()).collect::<String>()
            .chars().rev().collect::<String>().parse().ok()?;
        let after = &t[idx + '点'.len_utf8()..];
        let m = if after.starts_with("半") { 30 } else { 0 };
        if (0..=23).contains(&h) { return Some((h, m)); }
    }
    None
}

/// Public wrapper for the natural-language trigger (used by the API preview).
pub fn parse_natural_trigger(text: &str) -> Value {
    match parse_natural(text) {
        Some(s) => json!({ "ok": true, "schedule": s }),
        None => json!({ "ok": false, "error": "NATURAL_TRIGGER_UNRECOGNISED" }),
    }
}

/// Cron examples catalogue (ported from upstream `/cron/examples`).
pub fn cron_examples() -> Value {
    json!({
        "ok": true,
        "examples": [
            {"text": "每天早上8点", "schedule": {"kind":"daily","time":"08:00","tz_offset":0}},
            {"text": "每30分钟", "schedule": {"kind":"interval","minutes":30}},
            {"text": "每周一9点", "schedule": {"kind":"cron","expr":"0 9 * * 1"}},
            {"text": "每分钟第5分", "schedule": {"kind":"cron","expr":"5 * * * *"}}
        ]
    })
}

/// Unix milliseconds of the next run after `now_ms`.
pub fn compute_next(schedule: &Value, now_ms: i64) -> i64 {
    let kind = schedule.get("kind").and_then(Value::as_str).unwrap_or("interval");
    if kind == "cron" {
        let expr = schedule.get("expr").and_then(Value::as_str).unwrap_or("* * * * *");
        // Minute-granularity scan over the next 366 days, capped to keep it cheap.
        let fields: Vec<&str> = expr.split_whitespace().collect();
        let mut t = now_ms - now_ms.rem_euclid(60_000) + 60_000;
        for _ in 0..(366 * 24 * 60) {
            let mins = t.div_euclid(60_000);
            let local = mins.rem_euclid(1440);
            let minute = local % 60;
            let hour = local / 60;
            if fields.len() == 5
                && cron_field_match(fields[0], minute as u32)
                && cron_field_match(fields[1], hour as u32)
            {
                return t;
            }
            t += 60_000;
        }
        return now_ms + 86_400_000;
    }
    if kind == "daily" {
        let time = schedule.get("time").and_then(Value::as_str).unwrap_or("00:00");
        let (hh, mm) = time
            .split_once(':')
            .map(|(a, b)| (a.parse::<i64>().unwrap_or(0), b.parse::<i64>().unwrap_or(0)))
            .unwrap_or((0, 0));
        let target = hh * 60 + mm;
        let tz = schedule.get("tz_offset").and_then(Value::as_i64).unwrap_or(0);
        let local_min = (now_ms.div_euclid(60_000) - tz).rem_euclid(1440);
        let mut delta = (target - local_min).rem_euclid(1440);
        if delta == 0 {
            delta = 1440;
        }
        let aligned = now_ms - now_ms.rem_euclid(60_000);
        aligned + delta * 60_000
    } else {
        let minutes = schedule.get("minutes").and_then(Value::as_i64).unwrap_or(60).max(1);
        now_ms + minutes * 60_000
    }
}

fn clean_task(body: &Value) -> TaskResult<Value> {
    let name = text_field(body, "name");
    let prompt = text_field(body, "prompt");
    let model = text_field(body, "model");
    if name.is_empty() {
        return Err(TaskError::new("TASK_NAME_REQUIRED", 400, "任务名称不能为空"));
    }
    if prompt.is_empty() {
        return Err(TaskError::new("TASK_PROMPT_REQUIRED", 400, "任务提示词不能为空"));
    }
    if prompt.chars().count() > MAX_PROMPT_CHARS {
        return Err(TaskError::new(
            "TASK_PROMPT_TOO_LONG",
            400,
            format!("任务提示词最多 {MAX_PROMPT_CHARS} 字符"),
        ));
    }
    if model.is_empty() {
        return Err(TaskError::new("TASK_MODEL_REQUIRED", 400, "请选择任务使用的模型"));
    }
    let schedule = clean_schedule(body.get("schedule").unwrap_or(&Value::Null))?;
    let retry_limit = body.get("retry_limit").and_then(|v| v.as_i64())
        .unwrap_or(0).clamp(0, 10);
    Ok(json!({
        "name": name.chars().take(MAX_NAME_CHARS).collect::<String>(),
        "prompt": prompt,
        "model": model,
        "schedule": schedule,
        "enabled": body.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        "retry_limit": retry_limit,
        "notify_on_failure": body.get("notify_on_failure").and_then(Value::as_bool).unwrap_or(false),
    }))
}

/// Decide whether a failed run should be retried and/or notified. Ported from
/// upstream `infra/cron/delivery.py` (failure notification) + `job.py` (retry).
pub fn failure_policy(task: &Value) -> Value {
    let limit = task.get("retry_limit").and_then(Value::as_i64).unwrap_or(0).max(0);
    let consecutive = task.get("consecutive_failures").and_then(Value::as_i64).unwrap_or(0).max(0);
    let should_retry = consecutive < limit;
    let should_notify = task.get("notify_on_failure").and_then(Value::as_bool).unwrap_or(false)
        && consecutive >= limit;
    json!({
        "should_retry": should_retry,
        "should_notify": should_notify,
        "retry_limit": limit,
        "consecutive_failures": consecutive,
    })
}

pub fn list() -> Value {
    json!({"ok": true, "tasks": load_tasks(), "now": now_ms()})
}

pub fn get(id: &str) -> TaskResult<Value> {
    load_tasks()
        .into_iter()
        .find(|t| t.get("id").and_then(Value::as_str) == Some(id))
        .ok_or_else(|| TaskError::new("TASK_NOT_FOUND", 404, "任务不存在"))
}

pub fn create(body: &Value) -> TaskResult<Value> {
    let mut tasks = load_tasks();
    if tasks.len() >= MAX_TASKS {
        return Err(TaskError::new(
            "TASK_LIMIT",
            400,
            format!("最多创建 {MAX_TASKS} 个定时任务"),
        ));
    }
    let cleaned = clean_task(body)?;
    let now = now_ms();
    let mut task = cleaned;
    let next = if task.get("enabled").and_then(Value::as_bool).unwrap_or(true) {
        compute_next(&task["schedule"], now)
    } else {
        0
    };
    task["id"] = json!(new_id());
    task["created_at"] = json!(now);
    task["updated_at"] = json!(now);
    task["last_run_at"] = json!(0);
    task["last_status"] = json!("");
    task["last_error"] = json!("");
    task["last_result"] = json!("");
    task["run_count"] = json!(0);
    task["next_run_at"] = json!(next);
    tasks.push(task.clone());
    save_tasks(&tasks)?;
    Ok(json!({"ok": true, "task": task}))
}

pub fn update(id: &str, body: &Value) -> TaskResult<Value> {
    let mut tasks = load_tasks();
    let index = tasks
        .iter()
        .position(|t| t.get("id").and_then(Value::as_str) == Some(id))
        .ok_or_else(|| TaskError::new("TASK_NOT_FOUND", 404, "任务不存在"))?;
    let old = tasks[index].clone();
    let mut merged = old.clone();
    if let Some(obj) = merged.as_object_mut() {
        for key in ["name", "prompt", "model", "schedule", "enabled", "retry_limit", "notify_on_failure"] {
            if let Some(v) = body.get(key) {
                obj.insert(key.to_string(), v.clone());
            }
        }
    }
    let cleaned = clean_task(&merged)?;
    let now = now_ms();
    let enabled = cleaned.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let schedule_changed = body.get("schedule").is_some();
    let was_disabled = !old.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let old_next = old.get("next_run_at").and_then(Value::as_i64).unwrap_or(0);
    let next = if !enabled {
        0
    } else if schedule_changed || was_disabled || old_next <= 0 {
        compute_next(&cleaned["schedule"], now)
    } else {
        old_next
    };
    let mut task = cleaned;
    task["id"] = json!(id);
    for key in [
        "created_at",
        "last_run_at",
        "last_status",
        "last_error",
        "last_result",
        "run_count",
        "consecutive_failures",
    ] {
        task[key] = old.get(key).cloned().unwrap_or(Value::Null);
    }
    task["updated_at"] = json!(now);
    task["next_run_at"] = json!(next);
    tasks[index] = task.clone();
    save_tasks(&tasks)?;
    Ok(json!({"ok": true, "task": task}))
}

pub fn remove(id: &str) -> TaskResult<Value> {
    let mut tasks = load_tasks();
    let before = tasks.len();
    tasks.retain(|t| t.get("id").and_then(Value::as_str) != Some(id));
    if tasks.len() == before {
        return Err(TaskError::new("TASK_NOT_FOUND", 404, "任务不存在"));
    }
    save_tasks(&tasks)?;
    Ok(json!({"ok": true}))
}

/// Enabled tasks whose `next_run_at` is due at `now_ms`.
pub fn due(now_ms: i64) -> Vec<Value> {
    load_tasks()
        .into_iter()
        .filter(|t| {
            t.get("enabled").and_then(Value::as_bool).unwrap_or(false)
                && t.get("next_run_at").and_then(Value::as_i64).unwrap_or(0) > 0
                && t.get("next_run_at").and_then(Value::as_i64).unwrap_or(i64::MAX) <= now_ms
        })
        .collect()
}

fn truncate_chars(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}

/// Persist the outcome of a run and schedule the next occurrence.
pub fn record_run(id: &str, now: i64, ok: bool, payload: &str) -> TaskResult<Value> {
    let mut tasks = load_tasks();
    let index = tasks
        .iter()
        .position(|t| t.get("id").and_then(Value::as_str) == Some(id))
        .ok_or_else(|| TaskError::new("TASK_NOT_FOUND", 404, "任务不存在"))?;
    let next = compute_next(&tasks[index]["schedule"], now);
    let task = tasks[index].as_object_mut().expect("task object");
    task.insert("last_run_at".into(), json!(now));
    task.insert("last_status".into(), json!(if ok { "ok" } else { "error" }));
    task.insert("last_result".into(), json!(if ok { truncate_chars(payload, MAX_RESULT_CHARS) } else { String::new() }));
    task.insert("last_error".into(), json!(if ok { String::new() } else { truncate_chars(payload, 1000) }));
    let count = task.get("run_count").and_then(Value::as_i64).unwrap_or(0) + 1;
    task.insert("run_count".into(), json!(count));
    let consecutive = if ok {
        0
    } else {
        task.get("consecutive_failures").and_then(Value::as_i64).unwrap_or(0) + 1
    };
    task.insert("consecutive_failures".into(), json!(consecutive));
    task.insert("next_run_at".into(), json!(next));
    task.insert("updated_at".into(), json!(now));
    let out = tasks[index].clone();
    save_tasks(&tasks)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_validation() {
        assert!(clean_schedule(&json!({"kind": "interval", "minutes": 15})).is_ok());
        assert!(clean_schedule(&json!({"kind": "interval", "minutes": 0})).is_err());
        assert!(clean_schedule(&json!({"kind": "daily", "time": "08:30", "tz_offset": -480})).is_ok());
        assert!(clean_schedule(&json!({"kind": "daily", "time": "24:00"})).is_err());
        assert!(clean_schedule(&json!({"kind": "weekly"})).is_err());
        assert!(clean_schedule(&json!({"kind": "cron", "expr": "0 9 * * 1"})).is_ok());
        assert!(clean_schedule(&json!({"kind": "cron", "expr": "bad"})).is_err());
    }

    #[test]
    fn natural_trigger_parsing() {
        assert_eq!(parse_natural("每30分钟").unwrap()["minutes"], 30);
        assert_eq!(parse_natural("每天早上8点").unwrap()["time"], "08:00");
        assert_eq!(parse_natural("每周一10:00").unwrap()["expr"], "0 10 * * 1");
        assert!(parse_natural("随便一句话").is_none());
    }

    #[test]
    fn cron_next_run_advances() {
        let s = json!({"kind": "cron", "expr": "* * * * *"});
        let now = 1_700_000_000_000i64;
        let next = compute_next(&s, now);
        assert!(next > now);
        assert!((next - now) <= 60_000, "next minute should be within one minute");
    }

    #[test]
    fn failure_policy_retry_then_notify() {
        let mut t = json!({"retry_limit": 2, "notify_on_failure": true, "consecutive_failures": 0});
        assert_eq!(failure_policy(&t)["should_retry"], true);
        t["consecutive_failures"] = json!(2);
        assert_eq!(failure_policy(&t)["should_retry"], false);
        assert_eq!(failure_policy(&t)["should_notify"], true);
    }

    #[test]
    fn next_interval_is_now_plus_minutes() {
        let s = clean_schedule(&json!({"kind": "interval", "minutes": 30})).unwrap();
        let now = 1_700_000_000_000i64;
        assert_eq!(compute_next(&s, now), now + 30 * 60_000);
    }

    #[test]
    fn next_daily_uses_local_offset() {
        // 2023-11-14 22:13:20 UTC = 2023-11-15 06:13:20 at UTC+8 (tz_offset -480)
        let now = 1_700_000_000_000i64;
        let s = clean_schedule(&json!({"kind": "daily", "time": "07:00", "tz_offset": -480})).unwrap();
        let next = compute_next(&s, now);
        let delta_min = (next - now) / 60_000;
        // 06:13:20 local -> 07:00 local is ~46 minutes (aligned to the minute).
        assert!((44..=47).contains(&delta_min), "delta={delta_min}");
        // After firing at exactly the scheduled local minute, the next run is a day later.
        let again = compute_next(&s, next);
        assert_eq!(again - next, 1440 * 60_000);
    }
}
