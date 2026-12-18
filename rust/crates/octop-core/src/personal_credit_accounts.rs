//! Per-model credit accounts for the personal edition.
//!
//! Every selectable chat model (`official/<id>` or `<provider>/<id>`) can own
//! exactly one local credit account. The binding lives in the account itself
//! (`model`, `model_id`, `provider`, `group`, `credits_rate`) so a balance can
//! never be attributed to the wrong model.
//!
//! Data lives in `<OCTOP_HOME>/credit_accounts.json`:
//!
//! ```json
//! {"version":1,"accounts":[{"id":"ca...","model":"official/foo",
//!   "ledger":[{"id":"cl...","ts":0,"kind":"grant","units":1000000,
//!              "balance_after":1000000,"note":"","request_id":""}]}]}
//! ```
//!
//! Accuracy rules (the reason the ledger is the single source of truth):
//! * Amounts are stored as **integer micro-credits** (`UNITS_PER_CREDIT`),
//!   never as floating point money; display values are derived on read.
//! * `granted_units`, `used_units` and `remaining_units` are *derived* by
//!   replaying the ledger: `remaining = granted - used`. Nothing caches a
//!   balance, so a partial write or a hand-edited file cannot desynchronise
//!   "consumed" from "remaining".
//! * Every entry carries `balance_after`, verified on each read by
//!   [`check_account`]; a corrupt chain is reported instead of silently
//!   trusting the numbers.
//! * All reads and writes go through one process-wide mutex, and writes are
//!   atomic (temp file + rename), so concurrent chat completions cannot lose
//!   a debit.
//! * `request_id` makes a debit idempotent (retry after a network error does
//!   not charge twice), and a debit is rejected when it would overdraw.

use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// One credit = 1_000_000 micro-credits. Six decimal places are plenty for
/// upstream multipliers such as `x0.17` while keeping every amount an i64.
pub const UNITS_PER_CREDIT: i64 = 1_000_000;
const MAX_ACCOUNTS: usize = 200;
const MAX_LEDGER_PER_ACCOUNT: usize = 5000;
const MAX_AMOUNT_CREDITS: f64 = 1_000_000.0;
const MAX_NOTE_CHARS: usize = 200;
const MAX_REQUEST_ID_CHARS: usize = 128;
const MAX_MODEL_CHARS: usize = 200;
const MAX_LABEL_CHARS: usize = 120;
const STORE_VERSION: i64 = 1;

static STORE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone)]
pub struct CreditError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}

impl CreditError {
    fn new(code: &'static str, status: u16, message: impl Into<String>) -> Self {
        Self { code, status, message: message.into() }
    }
}

impl std::fmt::Display for CreditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

pub type CreditResult<T> = Result<T, CreditError>;

pub fn store_file() -> PathBuf {
    crate::personal::personal_root().join("credit_accounts.json")
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn new_id(prefix: &str) -> String {
    format!("{prefix}{}", crate::ulid::new_short_id(12).to_lowercase())
}

// ─────────────────────────── amount conversion ───────────────────────────

/// Parse a human amount (number or numeric string) into integer units.
/// Rejects NaN/infinity, negatives, zero, more than 6 decimals and overflow.
pub fn parse_amount(raw: &Value) -> CreditResult<i64> {
    let text = match raw {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.trim().to_string(),
        _ => return Err(CreditError::new("CREDIT_AMOUNT_INVALID", 400, "积分数量必须是数字")),
    };
    if text.is_empty() || !text.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return Err(CreditError::new("CREDIT_AMOUNT_INVALID", 400, "积分数量格式无效"));
    }
    let (int_part, frac_part) = match text.split_once('.') {
        Some((a, b)) => (a, b),
        None => (text.as_str(), ""),
    };
    if int_part.is_empty() || frac_part.len() > 6 || text.matches('.').count() > 1 {
        return Err(CreditError::new("CREDIT_AMOUNT_INVALID", 400, "积分数量最多支持 6 位小数"));
    }
    let units: i64 = format!("{int_part}{:0<6}", frac_part)
        .parse()
        .map_err(|_| CreditError::new("CREDIT_AMOUNT_INVALID", 400, "积分数量超出范围"))?;
    if units <= 0 {
        return Err(CreditError::new("CREDIT_AMOUNT_INVALID", 400, "积分数量必须大于 0"));
    }
    if units as f64 > MAX_AMOUNT_CREDITS * UNITS_PER_CREDIT as f64 {
        return Err(CreditError::new("CREDIT_AMOUNT_INVALID", 400, "积分数量超出上限"));
    }
    Ok(units)
}

fn parse_amount_field(body: &Value) -> CreditResult<i64> {
    parse_amount(body.get("amount").unwrap_or(&Value::Null))
}

/// Units → exact decimal string, e.g. `12_340_000` → `"12.34"`.
pub fn units_to_string(units: i64) -> String {
    let sign = if units < 0 { "-" } else { "" };
    let n = units.unsigned_abs();
    let int = n / UNITS_PER_CREDIT as u64;
    let frac = n % UNITS_PER_CREDIT as u64;
    if frac == 0 { return format!("{sign}{int}"); }
    let mut s = format!("{sign}{int}.{frac:06}");
    while s.ends_with('0') { s.pop(); }
    s
}

/// Units → display number (only ever used for JSON convenience; the exact
/// value is always available as `*_units`).
pub fn units_to_number(units: i64) -> Value {
    let s = units_to_string(units);
    match s.parse::<f64>() {
        Ok(v) => json!(v),
        Err(_) => Value::String(s),
    }
}

// ─────────────────────────── store I/O ───────────────────────────

fn parse_store(raw: &str) -> CreditResult<Value> {
    let parsed: Value = serde_json::from_str(raw)
        .map_err(|e| CreditError::new("CREDIT_STORE_CORRUPT", 500, format!("积分账户文件损坏：{e}")))?;
    let accounts: Vec<Value> = parsed
        .get("accounts")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|v| v.is_object()).cloned().collect())
        .unwrap_or_default();
    Ok(json!({"version": STORE_VERSION, "accounts": accounts}))
}

fn load_store() -> CreditResult<Value> {
    match std::fs::read_to_string(store_file()) {
        Ok(raw) => parse_store(&raw),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({"version": STORE_VERSION, "accounts": []})),
        Err(e) => Err(CreditError::new("CREDIT_STORE_READ_FAILED", 500, e.to_string())),
    }
}

/// Atomic write: a temp file is fully written before it replaces the store,
/// so a crash can never leave a half-written ledger behind.
fn save_store(store: &Value) -> CreditResult<()> {
    let path = store_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| CreditError::new("CREDIT_STORE_WRITE_FAILED", 500, e.to_string()))?;
    }
    let text = serde_json::to_string(store)
        .map_err(|e| CreditError::new("CREDIT_STORE_WRITE_FAILED", 500, e.to_string()))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text.as_bytes())
        .map_err(|e| CreditError::new("CREDIT_STORE_WRITE_FAILED", 500, e.to_string()))?;
    match std::fs::rename(&tmp, &path) {
        Ok(()) => Ok(()),
        Err(_) => {
            // Windows may refuse to replace a target held by a reader; fall
            // back to an in-place write and clean up the temp file.
            let r = std::fs::write(&path, text.as_bytes())
                .map_err(|e| CreditError::new("CREDIT_STORE_WRITE_FAILED", 500, e.to_string()));
            let _ = std::fs::remove_file(&tmp);
            r
        }
    }
}

fn with_store<T>(f: impl FnOnce(&mut Vec<Value>) -> CreditResult<T>) -> CreditResult<T> {
    let _guard = STORE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let store = load_store()?;
    let mut accounts = store
        .get("accounts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let out = f(&mut accounts)?;
    save_store(&json!({"version": STORE_VERSION, "accounts": accounts}))?;
    Ok(out)
}

// ─────────────────────────── helpers ───────────────────────────

fn text_field(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).map(|s| s.trim().to_string()).unwrap_or_default()
}

fn clean_note(value: Option<&Value>) -> String {
    let mut s = text_field(value);
    s.truncate(MAX_NOTE_CHARS.min(s.len()));
    s
}

fn clean_request_id(value: Option<&Value>) -> String {
    let mut s = text_field(value);
    s.truncate(MAX_REQUEST_ID_CHARS.min(s.len()));
    s
}

/// WorkBuddy account id this model account is bound to. Empty means "follow
/// the global login". The id is validated against the local account store at
/// chat time by the API layer (`account_for`), so here we only bound its shape.
fn clean_account_id(value: Option<&Value>) -> String {
    let mut s = text_field(value);
    if s == "guest" { return String::new(); }
    s.truncate(MAX_REQUEST_ID_CHARS.min(s.len()));
    s
}

/// Split the selector value into `(provider, model_id)`.
/// `official/foo` and `workbuddy/foo` are the official namespace; a bare id
/// is treated as official as well (the chat router does the same).
pub fn split_model(model: &str) -> (String, String) {
    match model.split_once('/') {
        Some(("official" | "workbuddy", id)) => ("official".into(), id.to_string()),
        Some((p, id)) => (p.to_string(), id.to_string()),
        None => ("official".into(), model.to_string()),
    }
}

fn clean_model(value: Option<&Value>) -> CreditResult<String> {
    let model = text_field(value);
    if model.is_empty() || model.chars().count() > MAX_MODEL_CHARS {
        return Err(CreditError::new("CREDIT_MODEL_INVALID", 400, "模型标识不能为空且不超过 200 字符"));
    }
    let (provider, model_id) = split_model(&model);
    if provider.is_empty() || model_id.is_empty() {
        return Err(CreditError::new("CREDIT_MODEL_INVALID", 400, "模型标识格式无效"));
    }
    // Canonical binding key: chat/debit lookups always use the namespaced form.
    Ok(if model.contains('/') { model } else { format!("official/{model_id}") })
}

/// Only numeric official multipliers are stored; never invent a rate.
fn rate_body(raw: &str) -> &str {
    raw.strip_prefix('x')
        .or_else(|| raw.strip_prefix('X'))
        .or_else(|| raw.strip_prefix('×'))
        .unwrap_or(raw)
}

pub fn clean_rate(value: Option<&Value>) -> Option<f64> {
    let rate = rate_body(&text_field(value)).parse::<f64>().ok()?;
    if !rate.is_finite() || rate <= 0.0 || rate > 1000.0 { return None; }
    Some(rate)
}

/// Canonical stored form is `x0.17`; the UI renders it as `×0.17`.
fn rate_label(raw: Option<&Value>) -> String {
    let s = text_field(raw);
    let body = rate_body(&s);
    match body.parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0 && *v <= 1000.0) {
        Some(_) => format!("x{body}"),
        None => String::new(),
    }
}

fn ledger_of(account: &Value) -> Vec<Value> {
    account.get("ledger").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn units_of(entry: &Value) -> i64 {
    entry.get("units").and_then(Value::as_i64).unwrap_or(0)
}

fn kind_of(entry: &Value) -> &str {
    entry.get("kind").and_then(Value::as_str).unwrap_or("")
}

/// Replay the ledger. Returns `(granted_units, used_units, remaining_units)`.
/// `adjust` changes the granted budget (signed); `refund` reverses a consume.
pub fn totals(ledger: &[Value]) -> (i64, i64, i64) {
    let mut granted: i64 = 0;
    let mut used: i64 = 0;
    for e in ledger {
        let u = units_of(e);
        match kind_of(e) {
            "grant" => granted = granted.saturating_add(u),
            "adjust" => granted = granted.saturating_add(u), // signed
            "consume" => used = used.saturating_add(u),
            "refund" => used = used.saturating_sub(u),
            _ => {}
        }
    }
    (granted, used, granted.saturating_sub(used))
}

/// Verify the `balance_after` chain of one account. A mismatch means the file
/// was edited by hand or an older build wrote an inconsistent entry.
pub fn check_account(account: &Value) -> (bool, Vec<String>) {
    let mut issues = Vec::new();
    let mut granted: i64 = 0;
    let mut used: i64 = 0;
    for (i, e) in ledger_of(account).iter().enumerate() {
        let u = units_of(e);
        match kind_of(e) {
            "grant" | "adjust" => granted = granted.saturating_add(u),
            "consume" => used = used.saturating_add(u),
            "refund" => used = used.saturating_sub(u),
            other => issues.push(format!("第 {} 笔流水类型未知：{other}", i + 1)),
        }
        let remaining = granted.saturating_sub(used);
        let recorded = e.get("balance_after").and_then(Value::as_i64);
        if recorded != Some(remaining) {
            issues.push(format!(
                "第 {} 笔流水余额不一致（记录 {:?}，重算 {}）",
                i + 1, recorded, remaining
            ));
        }
    }
    let (g, u, r) = totals(&ledger_of(account));
    if r < 0 { issues.push(format!("账户余额为负：{}", units_to_string(r))); }
    if g < 0 { issues.push("账户发放额度为负".into()); }
    if u < 0 { issues.push("账户已消耗积分为负".into()); }
    (issues.is_empty(), issues)
}

fn public_account(account: &Value, with_ledger: bool) -> Value {
    let ledger = ledger_of(account);
    let (granted, used, remaining) = totals(&ledger);
    let (ok, issues) = check_account(account);
    let mut map = Map::new();
    for key in ["id", "model", "model_id", "provider", "group", "label", "credits_rate", "account_id"] {
        if let Some(v) = account.get(key) { map.insert(key.into(), v.clone()); }
    }
    // Empty string means "not bound": fall back to the global login at chat time.
    if !map.contains_key("account_id") {
        map.insert("account_id".into(), json!(""));
    }
    map.insert("rate_value".into(), json!(clean_rate(account.get("credits_rate"))));
    map.insert("auto_debit".into(), json!(account.get("auto_debit").and_then(Value::as_bool).unwrap_or(true)));
    map.insert("created_at".into(), json!(account.get("created_at").and_then(Value::as_i64).unwrap_or(0)));
    map.insert("updated_at".into(), json!(account.get("updated_at").and_then(Value::as_i64).unwrap_or(0)));
    map.insert("granted_units".into(), json!(granted));
    map.insert("used_units".into(), json!(used));
    map.insert("remaining_units".into(), json!(remaining));
    map.insert("granted".into(), units_to_number(granted));
    map.insert("used".into(), units_to_number(used));
    map.insert("remaining".into(), units_to_number(remaining));
    map.insert("granted_text".into(), json!(units_to_string(granted)));
    map.insert("used_text".into(), json!(units_to_string(used)));
    map.insert("remaining_text".into(), json!(units_to_string(remaining)));
    map.insert("ledger_count".into(), json!(ledger.len()));
    map.insert("last_activity_at".into(), json!(ledger.last().and_then(|e| e.get("ts")).and_then(Value::as_i64).unwrap_or(0)));
    map.insert("consistency".into(), json!({"ok": ok, "issues": issues}));
    if with_ledger { map.insert("ledger".into(), json!(ledger)); }
    Value::Object(map)
}

fn summary_of(accounts: &[Value]) -> Value {
    let mut granted: i64 = 0;
    let mut used: i64 = 0;
    let mut inconsistent: Vec<String> = Vec::new();
    for a in accounts {
        let (g, u, _) = totals(&ledger_of(a));
        granted = granted.saturating_add(g);
        used = used.saturating_add(u);
        let (ok, issues) = check_account(a);
        if !ok {
            inconsistent.push(format!(
                "{}：{}",
                text_field(a.get("model")),
                issues.first().cloned().unwrap_or_default()
            ));
        }
    }
    let remaining = granted.saturating_sub(used);
    json!({
        "accounts": accounts.len(),
        "granted_units": granted, "used_units": used, "remaining_units": remaining,
        "granted_text": units_to_string(granted), "used_text": units_to_string(used),
        "remaining_text": units_to_string(remaining),
        "granted": units_to_number(granted), "used": units_to_number(used),
        "remaining": units_to_number(remaining),
        "consistent": inconsistent.is_empty(),
        "issues": inconsistent,
        "units_per_credit": UNITS_PER_CREDIT,
    })
}

fn find_index(accounts: &[Value], id: &str) -> Option<usize> {
    accounts.iter().position(|a| text_field(a.get("id")) == id)
}

fn find_by_model(accounts: &[Value], model: &str) -> Option<usize> {
    accounts.iter().position(|a| text_field(a.get("model")) == model)
}

// ─────────────────────────── public API ───────────────────────────

/// List all bound accounts with derived balances and a global cross-check.
pub fn list() -> CreditResult<Value> {
    let _guard = STORE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let store = load_store()?;
    let accounts = store.get("accounts").and_then(Value::as_array).cloned().unwrap_or_default();
    let summary = summary_of(&accounts);
    Ok(json!({
        "ok": true,
        "accounts": accounts.iter().map(|a| public_account(a, false)).collect::<Vec<_>>(),
        "summary": summary,
        "units_per_credit": UNITS_PER_CREDIT,
        "store_file": store_file().to_string_lossy(),
    }))
}

/// One account, including its full ledger (newest first when `limit` is set).
pub fn get(id: &str, limit: usize) -> CreditResult<Value> {
    let _guard = STORE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let store = load_store()?;
    let accounts = store.get("accounts").and_then(Value::as_array).cloned().unwrap_or_default();
    let idx = find_index(&accounts, id)
        .ok_or_else(|| CreditError::new("CREDIT_ACCOUNT_NOT_FOUND", 404, "积分账户不存在"))?;
    let mut out = public_account(&accounts[idx], true);
    if let Some(map) = out.as_object_mut() {
        if limit > 0 {
            if let Some(ledger) = map.get_mut("ledger").and_then(Value::as_array_mut) {
                let keep = limit.min(ledger.len());
                let tail = ledger.split_off(ledger.len() - keep);
                *ledger = tail;
                ledger.reverse();
            }
        }
    }
    Ok(json!({"ok": true, "account": out, "units_per_credit": UNITS_PER_CREDIT}))
}

/// Bind a new account to one model. The model selector is the unique key.
pub fn create(body: &Value) -> CreditResult<Value> {
    let model = clean_model(body.get("model"))?;
    let (provider, model_id) = split_model(&model);
    let label = {
        let mut s = text_field(body.get("label"));
        if s.is_empty() { s = model_id.clone(); }
        s.truncate(MAX_LABEL_CHARS.min(s.len()));
        s
    };
    let group = {
        let mut s = text_field(body.get("group"));
        if s.is_empty() {
            s = if provider == "official" { "官方模型".into() } else { format!("第三方 · {provider}") };
        }
        s.truncate(MAX_LABEL_CHARS.min(s.len()));
        s
    };
    let credits_rate = rate_label(body.get("credits_rate"));
    let account_id = clean_account_id(body.get("account_id"));
    let initial = match body.get("initial") {
        Some(v) if !matches!(v, Value::Null) => parse_amount(v)?,
        _ => 0,
    };
    let auto_debit = body.get("auto_debit").and_then(Value::as_bool).unwrap_or(true);
    let note = clean_note(body.get("note"));
    let now = now_ms();
    with_store(|accounts| {
        if find_by_model(accounts, &model).is_some() {
            return Err(CreditError::new("CREDIT_ACCOUNT_EXISTS", 409, "该模型已绑定积分账户"));
        }
        if accounts.len() >= MAX_ACCOUNTS {
            return Err(CreditError::new("CREDIT_ACCOUNT_LIMIT", 400, "积分账户数量已达上限"));
        }
        let mut ledger = Vec::new();
        if initial > 0 {
            ledger.push(json!({
                "id": new_id("cl"), "ts": now, "kind": "grant", "units": initial,
                "balance_after": initial, "note": if note.is_empty() { "初始额度".into() } else { note.clone() },
                "request_id": "",
            }));
        }
        let account = json!({
            "id": new_id("ca"), "model": model, "model_id": model_id, "provider": provider,
            "group": group, "label": label, "credits_rate": credits_rate,
            "account_id": account_id,
            "auto_debit": auto_debit, "created_at": now, "updated_at": now, "ledger": ledger,
        });
        let out = public_account(&account, false);
        accounts.push(account);
        Ok(json!({"ok": true, "account": out}))
    })
}

/// Create missing accounts for every model in the supplied selector list.
/// `models` is an array of `{model,label,group,credits_rate}` objects; this is
/// how the UI guarantees "one account per chat model" without the sidecar
/// having to re-fetch the upstream catalog.
pub fn sync(body: &Value) -> CreditResult<Value> {
    let raw = body.get("models").and_then(Value::as_array).cloned().unwrap_or_default();
    if raw.len() > MAX_ACCOUNTS {
        return Err(CreditError::new("CREDIT_SYNC_LIMIT", 400, "模型清单超过账户数量上限"));
    }
    let mut items: Vec<(String, String, String, String, String)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for item in &raw {
        let Ok(model) = clean_model(item.get("model")) else { continue };
        if !seen.insert(model.clone()) { continue; }
        let (provider, model_id) = split_model(&model);
        let label = {
            let mut s = text_field(item.get("label"));
            if s.is_empty() { s = model_id.clone(); }
            s.truncate(MAX_LABEL_CHARS.min(s.len()));
            s
        };
        let group = {
            let mut s = text_field(item.get("group"));
            if s.is_empty() {
                s = if provider == "official" { "官方模型".into() } else { format!("第三方 · {provider}") };
            }
            s.truncate(MAX_LABEL_CHARS.min(s.len()));
            s
        };
        items.push((model, label, group, rate_label(item.get("credits_rate")), clean_account_id(item.get("account_id"))));
    }
    let now = now_ms();
    with_store(|accounts| {
        let mut created = Vec::new();
        for (model, label, group, rate, account_id) in items {
            if find_by_model(accounts, &model).is_some() || accounts.len() >= MAX_ACCOUNTS { continue; }
            let (provider, model_id) = split_model(&model);
            let a = json!({
                "id": new_id("ca"), "model": model, "model_id": model_id, "provider": provider,
                "group": group, "label": label, "credits_rate": rate, "account_id": account_id,
                "auto_debit": true, "created_at": now, "updated_at": now, "ledger": [],
            });
            created.push(text_field(a.get("model")));
            accounts.push(a);
        }
        Ok(json!({
            "ok": true, "created": created, "created_count": created.len(),
            "total": accounts.len(), "summary": summary_of(accounts),
        }))
    })
}

/// Update non-balance metadata. `model` is immutable once bound: re-binding
/// would silently move a balance to another model, so it is rejected.
pub fn update(id: &str, body: &Value) -> CreditResult<Value> {
    with_store(|accounts| {
        let idx = find_index(accounts, id)
            .ok_or_else(|| CreditError::new("CREDIT_ACCOUNT_NOT_FOUND", 404, "积分账户不存在"))?;
        let a = accounts[idx].as_object_mut().expect("account is object");
        if body.get("model").is_some()
            && text_field(body.get("model")) != text_field(a.get("model"))
        {
            return Err(CreditError::new("CREDIT_BINDING_IMMUTABLE", 400, "账户与模型的绑定关系不可修改"));
        }
        if let Some(v) = body.get("label") {
            let mut s = text_field(Some(v));
            s.truncate(MAX_LABEL_CHARS.min(s.len()));
            if !s.is_empty() { a.insert("label".into(), json!(s)); }
        }
        if let Some(v) = body.get("auto_debit").and_then(Value::as_bool) {
            a.insert("auto_debit".into(), json!(v));
        }
        if let Some(v) = body.get("credits_rate") {
            a.insert("credits_rate".into(), json!(rate_label(Some(v))));
        }
        if let Some(v) = body.get("account_id") {
            a.insert("account_id".into(), json!(clean_account_id(Some(v))));
        }
        a.insert("updated_at".into(), json!(now_ms()));
        let out = public_account(&accounts[idx], false);
        Ok(json!({"ok": true, "account": out}))
    })
}

pub fn remove(id: &str) -> CreditResult<Value> {
    with_store(|accounts| {
        let idx = find_index(accounts, id)
            .ok_or_else(|| CreditError::new("CREDIT_ACCOUNT_NOT_FOUND", 404, "积分账户不存在"))?;
        let model = text_field(accounts[idx].get("model"));
        accounts.remove(idx);
        Ok(json!({"ok": true, "removed": model}))
    })
}

/// Append one ledger entry. `delta` is the signed effect on `remaining`.
fn append_entry(
    accounts: &mut [Value],
    id: &str,
    kind: &str,
    units: i64,
    note: &str,
    request_id: &str,
) -> CreditResult<Value> {
    let idx = find_index(accounts, id)
        .ok_or_else(|| CreditError::new("CREDIT_ACCOUNT_NOT_FOUND", 404, "积分账户不存在"))?;
    let ledger = ledger_of(&accounts[idx]);
    if !request_id.is_empty() {
        if let Some(existing) = ledger.iter().find(|e| text_field(e.get("request_id")) == request_id) {
            // Idempotent replay: return the original entry, never double-charge.
            return Ok(json!({
                "ok": true, "idempotent": true, "entry": existing.clone(),
                "account": public_account(&accounts[idx], false),
            }));
        }
    }
    if ledger.len() >= MAX_LEDGER_PER_ACCOUNT {
        return Err(CreditError::new("CREDIT_LEDGER_FULL", 400, "该账户流水已达上限，请新建账户或清理"));
    }
    let (_, _, remaining) = totals(&ledger);
    let signed = match kind {
        "grant" | "refund" => units,
        "consume" => -units,
        "adjust" => units, // caller passes a signed value
        _ => return Err(CreditError::new("CREDIT_KIND_INVALID", 400, "流水类型无效")),
    };
    let next = remaining.saturating_add(signed);
    if next < 0 {
        return Err(CreditError::new(
            "CREDIT_INSUFFICIENT", 409,
            format!("积分不足：剩余 {}，需扣减 {}", units_to_string(remaining), units_to_string(units.abs())),
        ));
    }
    // `units` is an unsigned magnitude for grant/consume/refund; for `adjust`
    // it carries the sign because totals() adds it to the granted budget.
    let stored_units = if kind == "adjust" { signed } else { units.abs() };
    let entry = json!({
        "id": new_id("cl"), "ts": now_ms(), "kind": kind, "units": stored_units,
        "balance_after": next, "note": note, "request_id": request_id,
        "delta_units": signed,
    });
    let mut new_ledger = ledger;
    new_ledger.push(entry.clone());
    if let Some(a) = accounts[idx].as_object_mut() {
        a.insert("ledger".into(), json!(new_ledger));
        a.insert("updated_at".into(), json!(now_ms()));
    }
    Ok(json!({
        "ok": true, "idempotent": false, "entry": entry,
        "account": public_account(&accounts[idx], false),
    }))
}

pub fn grant(id: &str, body: &Value) -> CreditResult<Value> {
    let units = parse_amount_field(body)?;
    let note = {
        let s = clean_note(body.get("note"));
        if s.is_empty() { "手动充值".into() } else { s }
    };
    let rid = clean_request_id(body.get("request_id"));
    with_store(|accounts| append_entry(accounts, id, "grant", units, &note, &rid))
}

pub fn consume(id: &str, body: &Value) -> CreditResult<Value> {
    let units = parse_amount_field(body)?;
    let note = {
        let s = clean_note(body.get("note"));
        if s.is_empty() { "手动扣减".into() } else { s }
    };
    let rid = clean_request_id(body.get("request_id"));
    with_store(|accounts| append_entry(accounts, id, "consume", units, &note, &rid))
}

/// Reverse a previous consume (e.g. an upstream call that failed after debit).
pub fn refund(id: &str, body: &Value) -> CreditResult<Value> {
    let units = parse_amount_field(body)?;
    let note = {
        let s = clean_note(body.get("note"));
        if s.is_empty() { "扣减冲正".into() } else { s }
    };
    let rid = clean_request_id(body.get("request_id"));
    with_store(|accounts| append_entry(accounts, id, "refund", units, &note, &rid))
}

/// Signed correction of the granted budget (`amount` may be negative).
pub fn adjust(id: &str, body: &Value) -> CreditResult<Value> {
    let raw = body.get("amount").cloned().unwrap_or(Value::Null);
    let negative = match &raw {
        Value::String(s) => s.trim().starts_with('-'),
        Value::Number(n) => n.as_f64().is_some_and(|v| v < 0.0),
        _ => false,
    };
    let abs = match &raw {
        Value::String(s) => Value::String(s.trim().trim_start_matches('-').to_string()),
        Value::Number(n) => Value::String(n.to_string().trim_start_matches('-').to_string()),
        other => other.clone(),
    };
    let units = parse_amount(&abs)?;
    let signed = if negative { -units } else { units };
    let note = {
        let s = clean_note(body.get("note"));
        if s.is_empty() { "额度校正".into() } else { s }
    };
    let rid = clean_request_id(body.get("request_id"));
    with_store(|accounts| append_entry(accounts, id, "adjust", signed, &note, &rid))
}

// ─────────────────────────── chat debit ───────────────────────────

/// Compute the debit for one completed chat from the bound multiplier and the
/// upstream `usage` object. Priority: an explicit upstream credit figure,
/// otherwise `tokens / 1000 × rate` (the same shape as the catalog multiplier).
pub fn debit_units_for_usage(rate: Option<f64>, usage: &Value) -> Option<i64> {
    let explicit = ["credits", "credit", "credit_cost", "cost", "consume_credits"]
        .iter()
        .find_map(|k| {
            let v = usage.get(*k)?;
            match v {
                Value::Number(n) => n.as_f64(),
                Value::String(s) => s.trim().parse::<f64>().ok(),
                _ => None,
            }
        })
        .filter(|v| v.is_finite() && *v > 0.0);
    let amount = if let Some(v) = explicit {
        v
    } else {
        let num = |keys: &[&str]| -> f64 {
            keys.iter().find_map(|k| {
                let v = usage.get(*k)?;
                match v {
                    Value::Number(n) => n.as_f64(),
                    Value::String(s) => s.trim().parse::<f64>().ok(),
                    _ => None,
                }
            }).filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(0.0)
        };
        let tokens = num(&["total_tokens", "totalTokens"])
            + if usage.get("total_tokens").is_none() && usage.get("totalTokens").is_none() {
                num(&["prompt_tokens", "input_tokens", "promptTokens"])
                    + num(&["completion_tokens", "output_tokens", "completionTokens"])
            } else { 0.0 };
        if tokens <= 0.0 { return None; }
        let r = rate?;
        (tokens / 1000.0) * r
    };
    if !amount.is_finite() || amount <= 0.0 { return None; }
    let units = (amount * UNITS_PER_CREDIT as f64).round();
    if units <= 0.0 || units > i64::MAX as f64 { return None; }
    Some(units as i64)
}

/// Debit the account bound to `model` after a successful chat completion.
/// Returns `None` when there is no bound account, auto-debit is off, the rate
/// is unknown, or the usage carries no usable figure — i.e. never blocks chat.
pub fn apply_chat_debit(model: &str, usage: &Value, request_id: &str) -> Option<Value> {
    let canonical = if model.contains('/') { model.to_string() } else { format!("official/{model}") };
    let model = canonical.as_str();
    let _guard = STORE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut store = load_store().ok()?;
    let accounts = store.get_mut("accounts").and_then(Value::as_array_mut)?;
    let idx = find_by_model(accounts, model)?;
    if !accounts[idx].get("auto_debit").and_then(Value::as_bool).unwrap_or(true) { return None; }
    let rate = clean_rate(accounts[idx].get("credits_rate"));
    let units = debit_units_for_usage(rate, usage)?;
    let (_, _, remaining) = totals(&ledger_of(&accounts[idx]));
    if remaining < units { return Some(json!({
        "model": model, "account_id": text_field(accounts[idx].get("id")),
        "debited_units": 0, "requested_units": units,
        "remaining_units": remaining, "skipped": "insufficient",
    })); }
    let note = format!("对话自动扣减 · {}", model);
    let account_id = text_field(accounts[idx].get("id"));
    let res = append_entry(accounts, &account_id, "consume", units, &note, request_id).ok()?;
    let _ = save_store(&store);
    let account = res.get("account")?;
    Some(json!({
        "model": model,
        "account_id": text_field(account.get("id")),
        "debited_units": units,
        "debited_text": units_to_string(units),
        "remaining_units": account.get("remaining_units").cloned().unwrap_or(json!(0)),
        "remaining_text": account.get("remaining_text").cloned().unwrap_or(json!("0")),
        "used_units": account.get("used_units").cloned().unwrap_or(json!(0)),
        "idempotent": res.get("idempotent").and_then(Value::as_bool).unwrap_or(false),
    }))
}

// ─────────────────────────── usage aggregation (1.15.0) ───────────────────────────

/// Convert epoch milliseconds to a `YYYY-MM-DD` key in a fixed UTC offset.
/// `tz_offset_minutes` follows the JS `getTimezoneOffset()` convention
/// (UTC − local, in minutes), matching the client's local usage day keys.
fn usage_day_key(ts_ms: i64, tz_offset_minutes: i64) -> String {
    let shifted = ts_ms.saturating_sub(tz_offset_minutes.saturating_mul(60_000));
    let days = shifted.div_euclid(86_400_000);
    // civil_from_days (Howard Hinnant), epoch 1970-01-01.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    if m <= 2 { y += 1; }
    format!("{y:04}-{m:02}-{d:02}")
}

/// Aggregate consumed credits from the ledger (the single source of truth)
/// by model and by local day. `consume` adds to usage, `refund` reverses it;
/// grants and adjustments never count as usage. Fee conversion is expressed
/// as credit units → credits (`units / 1,000,000`), keeping the model's bound
/// multiplier alongside for reference. Never blocks chat and never writes.
pub fn usage_report(tz_offset_minutes: i64) -> Value {
    let _guard = STORE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let store = match load_store() { Ok(s) => s, Err(e) => {
        return json!({"ok": false, "error": {"code": e.code, "message": e.message}});
    }};
    let accounts = store.get("accounts").and_then(Value::as_array).cloned().unwrap_or_default();
    // model -> aggregate
    let mut by_model: std::collections::BTreeMap<String, Value> = std::collections::BTreeMap::new();
    // day -> (units, requests)
    let mut by_day: std::collections::BTreeMap<String, (i64, i64)> = std::collections::BTreeMap::new();
    let mut total_units: i64 = 0;
    let mut total_requests: i64 = 0;

    for account in &accounts {
        let model = text_field(account.get("model"));
        if model.is_empty() { continue; }
        let label = text_field(account.get("label"));
        let group = text_field(account.get("group"));
        let rate = clean_rate(account.get("credits_rate"));
        let rate_text = rate_label(account.get("credits_rate"));
        for entry in ledger_of(account) {
            let kind = kind_of(&entry);
            if kind != "consume" && kind != "refund" { continue; }
            let units = units_of(&entry).abs();
            if units == 0 { continue; }
            let signed = if kind == "consume" { units } else { -units };
            let ts = entry.get("ts").and_then(Value::as_i64).unwrap_or(0);
            let day = usage_day_key(ts, tz_offset_minutes);

            let row = by_model.entry(model.clone()).or_insert_with(|| json!({
                "model": model,
                "label": label,
                "group": group,
                "rate": rate,
                "rate_text": rate_text,
                "used_units": 0i64,
                "refund_units": 0i64,
                "requests": 0i64,
            }));
            let used = row.get("used_units").and_then(Value::as_i64).unwrap_or(0);
            let refunded = row.get("refund_units").and_then(Value::as_i64).unwrap_or(0);
            let reqs = row.get("requests").and_then(Value::as_i64).unwrap_or(0);
            if kind == "consume" {
                row["used_units"] = json!(used.saturating_add(units));
                row["requests"] = json!(reqs.saturating_add(1));
                let d = by_day.entry(day).or_insert((0, 0));
                d.0 = d.0.saturating_add(units);
                d.1 = d.1.saturating_add(1);
                total_requests = total_requests.saturating_add(1);
            } else {
                row["refund_units"] = json!(refunded.saturating_add(units));
                let d = by_day.entry(day).or_insert((0, 0));
                d.0 = d.0.saturating_sub(units);
            }
            total_units = total_units.saturating_add(signed);
        }
    }

    let mut models: Vec<Value> = by_model.into_values().collect();
    for row in &mut models {
        let used = row.get("used_units").and_then(Value::as_i64).unwrap_or(0)
            .saturating_sub(row.get("refund_units").and_then(Value::as_i64).unwrap_or(0));
        row["net_units"] = json!(used);
        row["credits"] = units_to_number(used);
        row["credits_text"] = json!(units_to_string(used));
    }
    models.sort_by(|a, b| {
        b.get("net_units").and_then(Value::as_i64).unwrap_or(0)
            .cmp(&a.get("net_units").and_then(Value::as_i64).unwrap_or(0))
    });

    let days: Vec<Value> = by_day.into_iter().map(|(day, (units, requests))| json!({
        "day": day,
        "used_units": units,
        "credits": units_to_number(units),
        "credits_text": units_to_string(units),
        "requests": requests,
    })).collect();

    json!({
        "ok": true,
        "summary": {
            "total_units": total_units,
            "total_credits": units_to_number(total_units),
            "total_credits_text": units_to_string(total_units),
            "requests": total_requests,
            "account_count": accounts.len(),
        },
        "by_model": models,
        "by_day": days,
        "units_per_credit": UNITS_PER_CREDIT,
        "tz_offset_minutes": tz_offset_minutes,
    })
}

// ─────────────────────────── tests ───────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::personal::TEST_HOME_LOCK;

    fn with_tmp_home<T>(f: impl FnOnce() -> T) -> T {
        let _g = TEST_HOME_LOCK.lock().unwrap();
        let previous = std::env::var("OCTOP_HOME").ok();
        let root = std::env::temp_dir().join(format!("octop-credit-test-{}", crate::ulid::new_short_id(8)));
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

    fn create_account(model: &str, initial: i64) -> String {
        let body = json!({
            "model": model, "label": "Test model", "group": "官方模型",
            "credits_rate": "x0.17", "initial": units_to_string(initial),
        });
        let v = create(&body).unwrap();
        text_field(v.pointer("/account/id"))
    }

    #[test]
    fn amount_conversion_is_exact() {
        assert_eq!(parse_amount(&json!(1)).unwrap(), UNITS_PER_CREDIT);
        assert_eq!(parse_amount(&json!("0.000001")).unwrap(), 1);
        assert_eq!(parse_amount(&json!("12.34")).unwrap(), 12_340_000);
        assert!(parse_amount(&json!("0.0000001")).is_err());
        assert!(parse_amount(&json!(0)).is_err());
        assert!(parse_amount(&json!(-1)).is_err());
        assert!(parse_amount(&json!("abc")).is_err());
        assert_eq!(units_to_string(12_340_000), "12.34");
        assert_eq!(units_to_string(1), "0.000001");
        assert_eq!(units_to_string(-5), "-0.000005");
    }

    #[test]
    fn binding_is_unique_and_immutable() {
        with_tmp_home(|| {
            let id = create_account("official/alpha", 10 * UNITS_PER_CREDIT);
            assert_eq!(create(&json!({"model": "official/alpha"})).unwrap_err().code, "CREDIT_ACCOUNT_EXISTS");
            assert_eq!(update(&id, &json!({"model": "official/beta"})).unwrap_err().code, "CREDIT_BINDING_IMMUTABLE");
            let v = list().unwrap();
            let a = &v["accounts"][0];
            assert_eq!(a["model"], "official/alpha");
            assert_eq!(a["model_id"], "alpha");
            assert_eq!(a["provider"], "official");
            assert_eq!(a["credits_rate"], "x0.17");
            assert_eq!(a["granted_units"], 10 * UNITS_PER_CREDIT);
            assert_eq!(a["remaining_units"], 10 * UNITS_PER_CREDIT);
            assert_eq!(a["used_units"], 0);
            assert_eq!(a["consistency"]["ok"], true);
        });
    }

    #[test]
    fn debit_is_exact_idempotent_and_never_overdraws() {
        with_tmp_home(|| {
            let id = create_account("p1/beta", 2 * UNITS_PER_CREDIT);
            let c = consume(&id, &json!({"amount": "0.3", "request_id": "req-1"})).unwrap();
            assert_eq!(c["account"]["used_units"], 300_000);
            assert_eq!(c["account"]["remaining_units"], 1_700_000);
            assert_eq!(c["entry"]["balance_after"], 1_700_000);
            let replay = consume(&id, &json!({"amount": "9", "request_id": "req-1"})).unwrap();
            assert_eq!(replay["idempotent"], true);
            assert_eq!(replay["account"]["used_units"], 300_000); // unchanged
            let err = consume(&id, &json!({"amount": "5"})).unwrap_err();
            assert_eq!(err.code, "CREDIT_INSUFFICIENT");
            assert_eq!(list().unwrap()["accounts"][0]["used_units"], 300_000);
            assert_eq!(list().unwrap()["summary"]["used_units"], 300_000);
            assert_eq!(list().unwrap()["summary"]["remaining_units"], 1_700_000);
        });
    }

    #[test]
    fn account_binding_is_stored_and_rebindable() {
        with_tmp_home(|| {
            let v = create(&json!({"model": "official/bound", "account_id": "acc-aaa", "initial": "1"})).unwrap();
            let id = text_field(v.pointer("/account/id"));
            assert_eq!(v.pointer("/account/account_id").and_then(Value::as_str), Some("acc-aaa"));
            assert_eq!(list().unwrap()["accounts"][0]["account_id"], "acc-aaa");
            // rebind to another WorkBuddy account
            let u = update(&id, &json!({"account_id": "acc-bbb"})).unwrap();
            assert_eq!(u.pointer("/account/account_id").and_then(Value::as_str), Some("acc-bbb"));
            // guest is normalised to unbound
            update(&id, &json!({"account_id": "guest"})).unwrap();
            assert_eq!(list().unwrap()["accounts"][0]["account_id"], "");
        });
    }

    #[test]
    fn grant_refund_adjust_keep_identities() {
        with_tmp_home(|| {
            let id = create_account("official/gamma", UNITS_PER_CREDIT);
            grant(&id, &json!({"amount": "2.5"})).unwrap();
            consume(&id, &json!({"amount": "1.2"})).unwrap();
            refund(&id, &json!({"amount": "0.2"})).unwrap();
            let v = get(&id, 0).unwrap();
            let a = &v["account"];
            assert_eq!(a["granted_units"], 3_500_000);
            assert_eq!(a["used_units"], 1_000_000);
            assert_eq!(a["remaining_units"], 2_500_000);
            assert_eq!(a["consistency"]["ok"], true);
            adjust(&id, &json!({"amount": "-0.5"})).unwrap();
            let a = &get(&id, 3).unwrap()["account"];
            assert_eq!(a["granted_units"], 3_000_000);
            assert_eq!(a["remaining_units"], 2_000_000);
            assert_eq!(a["ledger"].as_array().unwrap().len(), 3); // newest first, limited
        });
    }

    #[test]
    fn sync_creates_one_account_per_model() {
        with_tmp_home(|| {
            let models = json!([
                {"model": "official/a", "label": "A", "credits_rate": "x0.2"},
                {"model": "official/b", "label": "B"},
                {"model": "official/a", "label": "A again"},
                {"model": "p2/c", "label": "C", "group": "第三方 · p2"},
            ]);
            let r = sync(&json!({"models": models})).unwrap();
            assert_eq!(r["created_count"], 3);
            assert_eq!(sync(&json!({"models": json!([{"model": "official/a"}])})).unwrap()["created_count"], 0);
            assert_eq!(list().unwrap()["accounts"].as_array().unwrap().len(), 3);
        });
    }

    #[test]
    fn chat_debit_uses_rate_and_usage_and_is_idempotent() {
        with_tmp_home(|| {
            let id = create_account("official/delta", 100 * UNITS_PER_CREDIT);
            let usage = json!({"prompt_tokens": 1000, "completion_tokens": 500});
            // tokens/1000 * 0.17 = 0.255
            let d = apply_chat_debit("official/delta", &usage, "chat-1").unwrap();
            assert_eq!(d["debited_units"], 255_000);
            assert_eq!(d["remaining_units"], 99_745_000);
            let again = apply_chat_debit("official/delta", &usage, "chat-1").unwrap();
            assert_eq!(again["idempotent"], true);
            assert_eq!(get(&id, 0).unwrap()["account"]["used_units"], 255_000);
            // explicit upstream credits win over the rate-derived estimate
            let explicit = apply_chat_debit("official/delta", &json!({"credits": 0.4}), "chat-2").unwrap();
            assert_eq!(explicit["debited_units"], 400_000);
            // unknown model / no usage => no debit
            assert!(apply_chat_debit("official/unknown", &usage, "chat-3").is_none());
            assert!(apply_chat_debit("official/delta", &json!({}), "chat-4").is_none());
        });
    }

    #[test]
    fn consistency_detects_a_broken_chain() {
        with_tmp_home(|| {
            let _id = create_account("official/epsilon", UNITS_PER_CREDIT);
            let mut store = load_store().unwrap();
            let accounts = store.get_mut("accounts").and_then(Value::as_array_mut).unwrap();
            let ledger = accounts[0].get_mut("ledger").and_then(Value::as_array_mut).unwrap();
            ledger[0].as_object_mut().unwrap().insert("balance_after".into(), json!(999));
            save_store(&store).unwrap();
            let v = list().unwrap();
            assert_eq!(v["summary"]["consistent"], false);
            assert_eq!(v["accounts"][0]["consistency"]["ok"], false);
            // A corrupt chain never silently changes numbers: totals still replay
            assert_eq!(v["accounts"][0]["remaining_units"], UNITS_PER_CREDIT);
        });
    }

    #[test]
    fn corrupt_store_fails_closed() {
        with_tmp_home(|| {
            std::fs::write(store_file(), "{broken").unwrap();
            assert_eq!(list().unwrap_err().code, "CREDIT_STORE_CORRUPT");
            assert_eq!(create(&json!({"model": "official/x"})).unwrap_err().code, "CREDIT_STORE_CORRUPT");
        });
    }

    #[test]
    fn usage_report_aggregates_by_model_and_day() {
        with_tmp_home(|| {
            let id1 = create_account("official/alpha", UNITS_PER_CREDIT * 10);
            let id2 = create_account("official/beta", UNITS_PER_CREDIT * 10);
            consume(&id1, &json!({"amount": "1.5"})).unwrap();
            consume(&id1, &json!({"amount": 0.5})).unwrap();
            consume(&id2, &json!({"amount": 2})).unwrap();
            refund(&id2, &json!({"amount": 0.5})).unwrap();
            let r = usage_report(0);
            assert_eq!(r["ok"], true);
            // consume 1.5+0.5+2 = 4 credits, minus refund 0.5 = 3.5
            assert_eq!(r["summary"]["total_units"], 3_500_000);
            assert_eq!(r["summary"]["requests"], 3);
            assert_eq!(r["by_model"].as_array().unwrap().len(), 2);
            let alpha = r["by_model"].as_array().unwrap().iter().find(|m| m["model"] == "official/alpha").unwrap();
            assert_eq!(alpha["net_units"], 2_000_000);
            assert_eq!(alpha["requests"], 2);
            let beta = r["by_model"].as_array().unwrap().iter().find(|m| m["model"] == "official/beta").unwrap();
            assert_eq!(beta["refund_units"], 500_000);
            assert_eq!(beta["net_units"], 1_500_000);
            // all entries share today's day key (UTC+0)
            assert_eq!(r["by_day"].as_array().unwrap().len(), 1);
        });
    }

    #[test]
    fn usage_day_key_matches_utc_and_offset() {
        // 2023-11-14 22:13 UTC
        let ts = 1_700_000_000_000i64;
        assert_eq!(usage_day_key(ts, 0), "2023-11-14");
        // UTC+8 (JS offset -480) shifts local time to 2023-11-15 06:13
        assert_eq!(usage_day_key(ts, -480), "2023-11-15");
    }
}
