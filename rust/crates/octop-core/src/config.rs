//! Port of `octop.config` (process-level `config.json` + env overrides).

use crate::pyio;
use crate::pyjson;
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const DEFAULT_MAX_UPLOAD_MB: i64 = 100;
pub const MIN_MAX_UPLOAD_MB: i64 = 1;
pub const MAX_MAX_UPLOAD_MB: i64 = 1024;
pub const DEFAULT_BROWSER_IDLE_TIMEOUT_MINUTES: i64 = 30;
pub const DEFAULT_THEME: &str = "default";

const DATABASE_ENV_KEYS: [&str; 8] = [
    "OCTOP_DATABASE_URL",
    "OCTOP_DATABASE_DRIVER",
    "OCTOP_DATABASE_SQLITE_PATH",
    "OCTOP_DATABASE_HOST",
    "OCTOP_DATABASE_PORT",
    "OCTOP_DATABASE_NAME",
    "OCTOP_DATABASE_USER",
    "OCTOP_DATABASE_PASSWORD",
];

fn theme_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$").unwrap())
}

fn tz_names() -> &'static HashSet<&'static str> {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SET.get_or_init(|| {
        include_str!("../assets/tz_names.txt")
            .lines()
            .filter(|l| !l.is_empty())
            .collect()
    })
}

/// True when `name` is a known IANA timezone name (same table as Python's zoneinfo).
pub fn is_valid_timezone(name: &str) -> bool {
    !name.is_empty() && tz_names().contains(name)
}

fn env_nonempty(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

fn env_present(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

/// Python truthiness for JSON values (`bool(x)`).
fn truthy(v: Option<&Value>, default: bool) -> bool {
    match v {
        None | Some(Value::Null) => default,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(m)) => !m.is_empty(),
    }
}

/// Python `str(value)` for JSON scalars (used where the original code calls `str()`).
fn py_str(v: Option<&Value>, default: &str) -> String {
    match v {
        None | Some(Value::Null) => default.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(true)) => "True".into(),
        Some(Value::Bool(false)) => "False".into(),
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => pyjson::dumps(other),
    }
}

/// Python `type(raw).__name__` for JSON values.
fn py_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                "int"
            } else {
                "float"
            }
        }
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// Python `int(x)` for JSON values / strings.
fn py_int(v: &Value) -> Result<i64, String> {
    match v {
        Value::Bool(b) => Ok(if *b { 1 } else { 0 }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i)
            } else if let Some(u) = n.as_u64() {
                i64::try_from(u).map_err(|_| "integer overflow".to_string())
            } else if let Some(f) = n.as_f64() {
                Ok(f.trunc() as i64)
            } else {
                Err("invalid int".into())
            }
        }
        Value::String(s) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("invalid literal for int() with base 10: '{s}'")),
        other => Err(format!(
            "int() argument must be a string or a number, not '{}'",
            py_type_name(other)
        )),
    }
}

fn normalize_theme_id_value(value: Option<&Value>) -> Result<String, String> {
    match value {
        None | Some(Value::Null) => Ok(DEFAULT_THEME.to_string()),
        Some(Value::String(s)) => {
            let text = s.trim();
            if text.is_empty() {
                return Ok(DEFAULT_THEME.to_string());
            }
            if !theme_id_re().is_match(text) {
                return Err(
                    "theme must be 1-64 characters of letters, digits, '.', '_', or '-'".into(),
                );
            }
            Ok(text.to_string())
        }
        Some(_) => Err("theme must be a string".into()),
    }
}

/// Return a validated theme id, defaulting empty/None to `default`.
pub fn normalize_theme_id(value: Option<&str>) -> Result<String, String> {
    match value {
        None => Ok(DEFAULT_THEME.to_string()),
        Some(s) => normalize_theme_id_value(Some(&Value::String(s.to_string()))),
    }
}

/// True when any `OCTOP_DATABASE_*` env var is set (non-empty).
pub fn database_env_configured() -> bool {
    DATABASE_ENV_KEYS
        .iter()
        .any(|k| std::env::var(k).map(|v| !v.is_empty()).unwrap_or(false))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseConfig {
    pub driver: String,
    pub sqlite_path: String,
    pub host: String,
    pub port: i64,
    pub database: String,
    pub user: String,
    pub password: Option<String>,
    pub url: Option<String>,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        DatabaseConfig {
            driver: "sqlite".into(),
            sqlite_path: "octop.db".into(),
            host: "127.0.0.1".into(),
            port: 5432,
            database: "octop".into(),
            user: "octop".into(),
            password: None,
            url: None,
        }
    }
}

/// `urllib.parse.quote(s, safe="")`.
pub fn url_quote(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | '~') {
            out.push(c);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// `urllib.parse.unquote(s)` (UTF-8 percent decoding; `+` is preserved).
pub fn url_unquote(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl DatabaseConfig {
    pub fn is_sqlite(&self) -> bool {
        self.driver == "sqlite"
    }

    pub fn is_postgresql(&self) -> bool {
        self.driver == "postgresql"
    }

    /// Absolute path to the SQLite file (relative paths are under `octop_root`).
    pub fn resolve_sqlite_path(&self, octop_root: &Path) -> PathBuf {
        let p = Path::new(&self.sqlite_path);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            octop_root.join(p)
        }
    }

    /// libpq/psycopg conninfo URL for PostgreSQL.
    pub fn postgresql_conninfo(&self) -> Result<String, String> {
        if self.driver != "postgresql" {
            return Err("postgresql_conninfo() requires driver=postgresql".into());
        }
        if let Some(url) = &self.url {
            if !url.is_empty() {
                return Ok(url.clone());
            }
        }
        let user = url_quote(&self.user);
        let auth = match &self.password {
            Some(p) if !p.is_empty() => format!("{user}:{}", url_quote(p)),
            _ => user,
        };
        Ok(format!(
            "postgresql://{auth}@{}:{}/{}",
            self.host, self.port, self.database
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsConfig {
    pub enabled: bool,
    pub mode: String,
    pub domains: Vec<String>,
    pub cert_file: String,
    pub key_file: String,
    pub issued_at: String,
    pub expires_at: String,
    pub acme_staging: bool,
    pub http_port: i64,
}

impl Default for TlsConfig {
    fn default() -> Self {
        TlsConfig {
            enabled: false,
            mode: String::new(),
            domains: Vec::new(),
            cert_file: String::new(),
            key_file: String::new(),
            issued_at: String::new(),
            expires_at: String::new(),
            acme_staging: false,
            http_port: 80,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupConfig {
    pub auto_enabled: bool,
    pub schedule: String,
    pub retention_count: i64,
    pub include_config: bool,
    pub include_workspaces: bool,
    pub include_skill_packages: bool,
    pub include_plugins: bool,
    pub include_knowledge: bool,
    pub include_chats: bool,
    pub remote_enabled: bool,
    pub remote_backend_id: Option<i64>,
}

impl Default for BackupConfig {
    fn default() -> Self {
        BackupConfig {
            auto_enabled: false,
            schedule: "cron:0 4 * * *".into(),
            retention_count: 7,
            include_config: true,
            include_workspaces: true,
            include_skill_packages: true,
            include_plugins: true,
            include_knowledge: true,
            include_chats: false,
            remote_enabled: false,
            remote_backend_id: None,
        }
    }
}

const VALID_MOBILE_BACKENDS: [&str; 4] = ["emulator", "none", "physical", "redroid"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MobileCapabilities {
    pub enabled: bool,
    pub backend: String,
    pub probed_at: String,
    pub reason: String,
}

impl Default for MobileCapabilities {
    fn default() -> Self {
        MobileCapabilities {
            enabled: false,
            backend: "none".into(),
            probed_at: String::new(),
            reason: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CapabilitiesConfig {
    pub mobile: MobileCapabilities,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OctopConfig {
    pub bind_host: String,
    pub port: i64,
    pub log_level: String,
    pub access_token_ttl_seconds: i64,
    pub login_max_attempts: i64,
    pub login_lockout_seconds: i64,
    pub cors_origins: Vec<String>,
    pub default_timezone: String,
    pub git_binary: String,
    pub enable_dashboard: bool,
    pub theme: String,
    pub enable_api_docs: bool,
    pub require_setup_password: bool,
    pub database: DatabaseConfig,
    pub database_in_file: bool,
    pub tls: TlsConfig,
    pub backup: BackupConfig,
    pub capabilities: CapabilitiesConfig,
    pub max_upload_mb: i64,
    pub browser_idle_timeout_minutes: i64,
    pub public_base_url: String,
}

impl Default for OctopConfig {
    fn default() -> Self {
        OctopConfig {
            bind_host: "127.0.0.1".into(),
            port: 8088,
            log_level: "info".into(),
            access_token_ttl_seconds: 86400,
            login_max_attempts: 5,
            login_lockout_seconds: 900,
            cors_origins: Vec::new(),
            default_timezone: "Asia/Shanghai".into(),
            git_binary: String::new(),
            enable_dashboard: true,
            theme: DEFAULT_THEME.into(),
            enable_api_docs: false,
            require_setup_password: true,
            database: DatabaseConfig::default(),
            database_in_file: false,
            tls: TlsConfig::default(),
            backup: BackupConfig::default(),
            capabilities: CapabilitiesConfig::default(),
            max_upload_mb: DEFAULT_MAX_UPLOAD_MB,
            browser_idle_timeout_minutes: DEFAULT_BROWSER_IDLE_TIMEOUT_MINUTES,
            public_base_url: String::new(),
        }
    }
}

impl OctopConfig {
    pub fn max_upload_bytes(&self) -> i64 {
        upload_mb_to_bytes(self.max_upload_mb)
    }
}

/// Serialise the default `config.json` document in Python's `asdict` order.
pub fn defaults_for_file_value() -> Value {
    let mut root = Map::new();
    root.insert("bind_host".into(), Value::String("127.0.0.1".into()));
    root.insert("port".into(), Value::from(8088));
    root.insert("log_level".into(), Value::String("info".into()));
    root.insert("access_token_ttl_seconds".into(), Value::from(86400));
    root.insert("login_max_attempts".into(), Value::from(5));
    root.insert("login_lockout_seconds".into(), Value::from(900));
    root.insert("cors_origins".into(), Value::Array(vec![]));
    root.insert(
        "default_timezone".into(),
        Value::String("Asia/Shanghai".into()),
    );
    root.insert("git_binary".into(), Value::String(String::new()));
    root.insert("enable_dashboard".into(), Value::Bool(true));
    root.insert("theme".into(), Value::String(DEFAULT_THEME.into()));
    root.insert("enable_api_docs".into(), Value::Bool(false));
    root.insert("require_setup_password".into(), Value::Bool(true));

    let mut db = Map::new();
    db.insert("driver".into(), Value::String("sqlite".into()));
    db.insert("sqlite_path".into(), Value::String("octop.db".into()));
    db.insert("host".into(), Value::String("127.0.0.1".into()));
    db.insert("port".into(), Value::from(5432));
    db.insert("database".into(), Value::String("octop".into()));
    db.insert("user".into(), Value::String("octop".into()));
    root.insert("database".into(), Value::Object(db));

    let mut tls = Map::new();
    tls.insert("enabled".into(), Value::Bool(false));
    tls.insert("mode".into(), Value::String(String::new()));
    tls.insert("domains".into(), Value::Array(vec![]));
    tls.insert("cert_file".into(), Value::String(String::new()));
    tls.insert("key_file".into(), Value::String(String::new()));
    tls.insert("issued_at".into(), Value::String(String::new()));
    tls.insert("expires_at".into(), Value::String(String::new()));
    tls.insert("acme_staging".into(), Value::Bool(false));
    tls.insert("http_port".into(), Value::from(80));
    root.insert("tls".into(), Value::Object(tls));

    let mut backup = Map::new();
    backup.insert("auto_enabled".into(), Value::Bool(false));
    backup.insert("schedule".into(), Value::String("cron:0 4 * * *".into()));
    backup.insert("retention_count".into(), Value::from(7));
    backup.insert("include_config".into(), Value::Bool(true));
    backup.insert("include_workspaces".into(), Value::Bool(true));
    backup.insert("include_skill_packages".into(), Value::Bool(true));
    backup.insert("include_plugins".into(), Value::Bool(true));
    backup.insert("include_knowledge".into(), Value::Bool(true));
    backup.insert("include_chats".into(), Value::Bool(false));
    backup.insert("remote_enabled".into(), Value::Bool(false));
    backup.insert("remote_backend_id".into(), Value::Null);
    root.insert("backup".into(), Value::Object(backup));

    let mut mobile = Map::new();
    mobile.insert("enabled".into(), Value::Bool(false));
    mobile.insert("backend".into(), Value::String("none".into()));
    mobile.insert("probed_at".into(), Value::String(String::new()));
    mobile.insert("reason".into(), Value::String(String::new()));
    let mut caps = Map::new();
    caps.insert("mobile".into(), Value::Object(mobile));
    root.insert("capabilities".into(), Value::Object(caps));

    root.insert("max_upload_mb".into(), Value::from(DEFAULT_MAX_UPLOAD_MB));
    root.insert(
        "browser_idle_timeout_minutes".into(),
        Value::from(DEFAULT_BROWSER_IDLE_TIMEOUT_MINUTES),
    );
    root.insert("public_base_url".into(), Value::String(String::new()));
    Value::Object(root)
}

fn parse_tls_section(raw: Option<&Value>) -> Result<TlsConfig, String> {
    let Some(raw) = raw else {
        return Ok(TlsConfig::default());
    };
    if raw.is_null() {
        return Ok(TlsConfig::default());
    }
    let Some(obj) = raw.as_object() else {
        return Err(format!(
            "config.tls must be an object, got {}",
            py_type_name(raw)
        ));
    };
    let domains_raw: Vec<Value> = match obj.get("domains") {
        Some(v) if truthy(Some(v), false) => match v {
            Value::Array(items) => items.clone(),
            _ => return Err("config.tls.domains must be a list".into()),
        },
        _ => Vec::new(),
    };
    let mut domains = Vec::new();
    for d in domains_raw {
        let s = py_str(Some(&d), "").trim().to_string();
        if !s.is_empty() {
            domains.push(s);
        }
    }
    let http_port = match obj.get("http_port") {
        None => 80,
        Some(v) => py_int(v)?,
    };
    Ok(TlsConfig {
        enabled: truthy(obj.get("enabled"), false),
        mode: py_str(obj.get("mode"), ""),
        domains,
        cert_file: py_str(obj.get("cert_file"), ""),
        key_file: py_str(obj.get("key_file"), ""),
        issued_at: py_str(obj.get("issued_at"), ""),
        expires_at: py_str(obj.get("expires_at"), ""),
        acme_staging: truthy(obj.get("acme_staging"), false),
        http_port,
    })
}

fn parse_mobile_capabilities(raw: Option<&Value>) -> Result<MobileCapabilities, String> {
    let Some(raw) = raw else {
        return Ok(MobileCapabilities {
            backend: "none".into(),
            ..Default::default()
        });
    };
    if raw.is_null() {
        return Ok(MobileCapabilities {
            backend: "none".into(),
            ..Default::default()
        });
    }
    let Some(obj) = raw.as_object() else {
        return Err("config.capabilities.mobile must be an object".into());
    };
    let backend_raw = match obj.get("backend") {
        None => "none".to_string(),
        Some(v) => py_str(Some(v), "none"),
    };
    let backend_lower = backend_raw.trim().to_lowercase();
    let backend = if backend_lower.is_empty() {
        "none".to_string()
    } else {
        backend_lower
    };
    if !VALID_MOBILE_BACKENDS.contains(&backend.as_str()) {
        return Err(format!(
            "capabilities.mobile.backend must be one of {}, got '{}'",
            VALID_MOBILE_BACKENDS.join(", "),
            backend
        ));
    }
    Ok(MobileCapabilities {
        enabled: truthy(obj.get("enabled"), false),
        backend,
        probed_at: py_str(obj.get("probed_at"), ""),
        reason: py_str(obj.get("reason"), ""),
    })
}

fn parse_capabilities_section(raw: Option<&Value>) -> Result<CapabilitiesConfig, String> {
    let Some(raw) = raw else {
        return Ok(CapabilitiesConfig::default());
    };
    if raw.is_null() {
        return Ok(CapabilitiesConfig::default());
    }
    let Some(obj) = raw.as_object() else {
        return Err("config.capabilities must be an object".into());
    };
    Ok(CapabilitiesConfig {
        mobile: parse_mobile_capabilities(obj.get("mobile"))?,
    })
}

fn parse_optional_int(raw: Option<&Value>, field: &str) -> Result<Option<i64>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    match raw {
        Value::Null => Ok(None),
        Value::Bool(_) => Err(format!("{field} must be an integer or null")),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(Some(i))
            } else if let Some(u) = n.as_u64() {
                i64::try_from(u)
                    .map(Some)
                    .map_err(|_| format!("{field} must be an integer or null"))
            } else {
                Err(format!("{field} must be an integer or null"))
            }
        }
        Value::String(s) => {
            let text = s.trim();
            if text.is_empty() {
                return Ok(None);
            }
            text.parse::<i64>()
                .map(Some)
                .map_err(|_| format!("{field} must be an integer or null"))
        }
        _ => Err(format!("{field} must be an integer or null")),
    }
}

fn parse_backup_section(raw: Option<&Value>) -> Result<BackupConfig, String> {
    let Some(raw) = raw else {
        return Ok(BackupConfig::default());
    };
    if raw.is_null() {
        return Ok(BackupConfig::default());
    }
    let Some(obj) = raw.as_object() else {
        return Err("config.backup must be an object".into());
    };
    let defaults = BackupConfig::default();
    let schedule = match obj.get("schedule") {
        None => defaults.schedule.clone(),
        Some(v) => {
            let s = py_str(Some(v), &defaults.schedule).trim().to_string();
            if s.is_empty() {
                defaults.schedule.clone()
            } else {
                s
            }
        }
    };
    let retention = match obj.get("retention_count") {
        None => defaults.retention_count,
        Some(v) => {
            py_int(v).map_err(|_| "config.backup.retention_count must be an integer".to_string())?
        }
    };
    if retention < 1 {
        return Err("config.backup.retention_count must be >= 1".into());
    }
    let remote_backend_id = parse_optional_int(
        obj.get("remote_backend_id"),
        "config.backup.remote_backend_id",
    )?;
    if let Some(id) = remote_backend_id {
        if id < 1 {
            return Err("config.backup.remote_backend_id must be >= 1 when set".into());
        }
    }
    let remote_enabled = truthy(obj.get("remote_enabled"), defaults.remote_enabled);
    if remote_enabled && remote_backend_id.is_none() {
        return Err("config.backup.remote_enabled requires remote_backend_id to be set".into());
    }
    Ok(BackupConfig {
        auto_enabled: truthy(obj.get("auto_enabled"), defaults.auto_enabled),
        schedule,
        retention_count: retention,
        include_config: truthy(obj.get("include_config"), defaults.include_config),
        include_workspaces: truthy(obj.get("include_workspaces"), defaults.include_workspaces),
        include_skill_packages: truthy(
            obj.get("include_skill_packages"),
            defaults.include_skill_packages,
        ),
        include_plugins: truthy(obj.get("include_plugins"), defaults.include_plugins),
        include_knowledge: truthy(obj.get("include_knowledge"), defaults.include_knowledge),
        include_chats: truthy(obj.get("include_chats"), defaults.include_chats),
        remote_enabled,
        remote_backend_id,
    })
}

pub fn upload_mb_to_bytes(mb: i64) -> i64 {
    mb * 1024 * 1024
}

/// Coerce a config/env value to a sane megabyte limit.
pub fn parse_max_upload_mb(raw: Option<&Value>, default: i64) -> i64 {
    let mb = match raw {
        None | Some(Value::Null) => return default,
        Some(Value::Bool(_)) => return default,
        Some(Value::Number(n)) => match n.as_i64() {
            Some(i) => i,
            None => return default,
        },
        Some(Value::String(s)) => match s.trim().parse::<i64>() {
            Ok(i) => i,
            Err(_) => return default,
        },
        Some(_) => return default,
    };
    if mb < MIN_MAX_UPLOAD_MB {
        return default;
    }
    if mb > MAX_MAX_UPLOAD_MB {
        return MAX_MAX_UPLOAD_MB;
    }
    mb
}

/// `_coerce_bool`: 1/true/yes/on -> true, 0/false/no/off -> false, else default.
pub fn coerce_bool(value: &str, default: bool) -> bool {
    match value.trim().to_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => true,
        "0" | "false" | "no" | "off" => false,
        _ => default,
    }
}

/// `_coerce_int`: parse or keep default.
pub fn coerce_int(value: &str, default: i64) -> i64 {
    value.trim().parse::<i64>().unwrap_or(default)
}

/// Parse a PostgreSQL URL into the config fields, mirroring `_parse_database_url`.
pub fn parse_database_url(url: &str) -> Result<Map<String, Value>, String> {
    // scheme://[user[:pass]@]host[:port]/database[?query]
    let scheme_end = url
        .find(':')
        .filter(|i| {
            let candidate = &url[..*i];
            !candidate.is_empty()
                && candidate
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_alphabetic())
                    .unwrap_or(false)
                && candidate
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        })
        .ok_or_else(|| "OCTOP_DATABASE_URL scheme must be postgresql, got ''".to_string())?;
    let scheme = url[..scheme_end].to_lowercase();
    if scheme != "postgresql" && scheme != "postgres" {
        return Err(format!(
            "OCTOP_DATABASE_URL scheme must be postgresql, got '{scheme}'"
        ));
    }
    let after_scheme = &url[scheme_end + 1..];
    let Some(rest) = after_scheme.strip_prefix("//") else {
        return Err("OCTOP_DATABASE_URL missing host".into());
    };
    let (authority, path_and_rest) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let (userinfo, hostport) = match authority.rfind('@') {
        Some(i) => (Some(&authority[..i]), &authority[i + 1..]),
        None => (None, authority),
    };
    let (host, port_str) = if let Some(stripped) = hostport.strip_prefix('[') {
        // IPv6 literal
        let Some(close) = stripped.find(']') else {
            return Err("Invalid IPv6 URL".into());
        };
        let host = &stripped[..close];
        let after = &stripped[close + 1..];
        let port_str = after.strip_prefix(':').unwrap_or("");
        (host.to_string(), port_str.to_string())
    } else {
        match hostport.rfind(':') {
            Some(i) => (hostport[..i].to_string(), hostport[i + 1..].to_string()),
            None => (hostport.to_string(), String::new()),
        }
    };
    let host_lower = host.to_lowercase();
    if host_lower.is_empty() {
        return Err("OCTOP_DATABASE_URL missing host".into());
    }
    let port: i64 = if port_str.is_empty() {
        5432
    } else {
        port_str
            .parse::<i64>()
            .map_err(|_| format!("Port could not be cast to integer value as '{port_str}'"))?
    };
    // Strip query/fragment before reading the path.
    let path_only = path_and_rest.split(['?', '#']).next().unwrap_or("");
    if path_only.is_empty() || path_only == "/" {
        return Err("OCTOP_DATABASE_URL missing database name in path".into());
    }
    let mut out = Map::new();
    out.insert("driver".into(), Value::String("postgresql".into()));
    out.insert("host".into(), Value::String(host_lower));
    out.insert("port".into(), Value::from(port));
    out.insert(
        "database".into(),
        Value::String(path_only.trim_start_matches('/').to_string()),
    );
    out.insert("url".into(), Value::String(url.to_string()));
    if let Some(info) = userinfo {
        let (user, password) = match info.find(':') {
            Some(i) => (&info[..i], Some(&info[i + 1..])),
            None => (info, None),
        };
        if !user.is_empty() {
            out.insert("user".into(), Value::String(url_unquote(user)));
        }
        if let Some(p) = password {
            if !p.is_empty() {
                out.insert("password".into(), Value::String(url_unquote(p)));
            }
        }
    }
    Ok(out)
}

fn parse_database_section(raw: Option<&Value>) -> Result<Map<String, Value>, String> {
    let Some(raw) = raw else {
        return Ok(Map::new());
    };
    if raw.is_null() {
        return Ok(Map::new());
    }
    let Some(obj) = raw.as_object() else {
        return Err(format!(
            "config.database must be an object, got {}",
            py_type_name(raw)
        ));
    };
    Ok(obj.clone())
}

/// Validate and build `DatabaseConfig` from a merged dict (file + env).
pub fn parse_database_config(merged: &Map<String, Value>) -> Result<DatabaseConfig, String> {
    let driver = py_str(merged.get("driver"), "sqlite").trim().to_lowercase();
    if driver != "postgresql" && driver != "sqlite" {
        return Err(format!(
            "database.driver must be one of postgresql, sqlite, got '{driver}'"
        ));
    }
    if driver == "sqlite" {
        let sqlite_path = py_str(merged.get("sqlite_path"), "octop.db")
            .trim()
            .to_string();
        if sqlite_path.is_empty() {
            return Err("database.sqlite_path must not be empty".into());
        }
        return Ok(DatabaseConfig {
            driver,
            sqlite_path,
            ..DatabaseConfig::default()
        });
    }
    let host = py_str(merged.get("host"), "").trim().to_string();
    let database = py_str(merged.get("database"), "").trim().to_string();
    let user = py_str(merged.get("user"), "");
    let port = match merged.get("port") {
        None => 5432,
        Some(v) => py_int(v)?,
    };
    if host.is_empty() {
        return Err("database.host is required for postgresql".into());
    }
    if database.is_empty() {
        return Err("database.database is required for postgresql".into());
    }
    if user.is_empty() {
        return Err("database.user is required for postgresql".into());
    }
    if !(1..=65535).contains(&port) {
        return Err(format!("database.port must be 1-65535, got {port}"));
    }
    let password = match merged.get("password") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let s = py_str(Some(v), "");
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        }
    };
    let url = match merged.get("url") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let s = py_str(Some(v), "").trim().to_string();
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        }
    };
    Ok(DatabaseConfig {
        driver,
        sqlite_path: "octop.db".into(),
        host,
        port,
        database,
        user,
        password,
        url,
    })
}

fn apply_database_env(merged_db: &Map<String, Value>) -> Result<Map<String, Value>, String> {
    let mut out = merged_db.clone();
    if let Some(v) = env_nonempty("OCTOP_DATABASE_URL") {
        for (k, val) in parse_database_url(&v)? {
            out.insert(k, val);
        }
    }
    if let Some(v) = env_nonempty("OCTOP_DATABASE_DRIVER") {
        out.insert("driver".into(), Value::String(v.trim().to_lowercase()));
    }
    if let Some(v) = env_nonempty("OCTOP_DATABASE_SQLITE_PATH") {
        out.insert("sqlite_path".into(), Value::String(v));
    }
    if let Some(v) = env_nonempty("OCTOP_DATABASE_HOST") {
        out.insert("host".into(), Value::String(v));
    }
    if let Some(v) = env_nonempty("OCTOP_DATABASE_PORT") {
        let default = match out.get("port") {
            Some(p) => py_int(p).unwrap_or(5432),
            None => 5432,
        };
        out.insert("port".into(), Value::from(coerce_int(&v, default)));
    }
    if let Some(v) = env_nonempty("OCTOP_DATABASE_NAME") {
        out.insert("database".into(), Value::String(v));
    }
    if let Some(v) = env_nonempty("OCTOP_DATABASE_USER") {
        out.insert("user".into(), Value::String(v));
    }
    if let Some(v) = env_nonempty("OCTOP_DATABASE_PASSWORD") {
        out.insert("password".into(), Value::String(v));
    }
    Ok(out)
}

/// `OCTOP_BIND_HOST` / `OCTOP_PORT` overrides shared by config and CLI.
pub fn env_bind_overrides() -> (Option<String>, Option<i64>) {
    let host = env_nonempty("OCTOP_BIND_HOST");
    let mut port: Option<i64> = None;
    if let Some(v) = env_nonempty("OCTOP_PORT") {
        port = v.trim().parse::<i64>().ok();
        if let Some(p) = port {
            if !(0..=65535).contains(&p) {
                port = None;
            }
        }
    }
    (host, port)
}

fn optional_int(raw: &Map<String, Value>, key: &str) -> Result<Option<i64>, String> {
    let Some(value) = raw.get(key) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    match value {
        Value::Bool(_) => Err(format!("{key} must be an integer")),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(Some(i))
            } else {
                Err(format!("{key} must be an integer"))
            }
        }
        Value::String(s) => s
            .trim()
            .parse::<i64>()
            .map(Some)
            .map_err(|_| format!("{key} must be an integer")),
        _ => Err(format!("{key} must be an integer")),
    }
}

fn optional_bool(raw: &Map<String, Value>, key: &str) -> Result<(), String> {
    match raw.get(key) {
        None | Some(Value::Null) => Ok(()),
        Some(Value::Bool(_)) => Ok(()),
        Some(_) => Err(format!("{key} must be a boolean")),
    }
}

fn optional_str(raw: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match raw.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

/// Return an `http(s)` origin, or `""` when unset.
pub fn normalize_public_base_url(raw: Option<&Value>) -> Result<String, String> {
    let Some(raw) = raw else {
        return Ok(String::new());
    };
    let Value::String(s) = raw else {
        if raw.is_null() {
            return Ok(String::new());
        }
        return Err("public_base_url must be a string".into());
    };
    let text = s.trim();
    if text.is_empty() {
        return Ok(String::new());
    }
    let Some(scheme_end) = text.find("://") else {
        return Err("public_base_url must be an absolute http(s) origin".into());
    };
    let scheme_raw = &text[..scheme_end];
    let scheme = scheme_raw.to_lowercase();
    if !scheme_raw
        .chars()
        .next()
        .map(|c| c.is_ascii_alphabetic())
        .unwrap_or(false)
        || !scheme_raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return Err("public_base_url must be an absolute http(s) origin".into());
    }
    if scheme != "http" && scheme != "https" {
        return Err("public_base_url must be an absolute http(s) origin".into());
    }
    let rest = &text[scheme_end + 3..];
    let netloc_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let netloc = &rest[..netloc_end];
    if netloc.is_empty() {
        return Err("public_base_url must be an absolute http(s) origin".into());
    }
    let remainder = &rest[netloc_end..];
    if remainder.contains('?') || remainder.contains('#') || remainder.contains(';') {
        return Err("public_base_url must be an origin without a path".into());
    }
    if !remainder.is_empty() && remainder != "/" {
        return Err("public_base_url must be an origin without a path".into());
    }
    Ok(format!("{scheme}://{netloc}"))
}

/// Raise `Err(ValueError message)` when `raw` cannot be stored as `config.json`.
pub fn validate_persisted_config(raw: &Map<String, Value>) -> Result<(), String> {
    let bind_host = optional_str(raw, "bind_host")?;
    if let Some(v) = &bind_host {
        if v.trim().is_empty() {
            return Err("bind_host must not be empty".into());
        }
    }
    if let Some(port) = optional_int(raw, "port")? {
        if !(0..=65535).contains(&port) {
            return Err("port must be 0-65535".into());
        }
    }
    if let Some(level) = optional_str(raw, "log_level")? {
        if !["debug", "info", "warning", "error"].contains(&level.trim().to_lowercase().as_str()) {
            return Err("log_level must be one of debug, info, warning, error".into());
        }
    }
    if let Some(ttl) = optional_int(raw, "access_token_ttl_seconds")? {
        if ttl < 1 {
            return Err("access_token_ttl_seconds must be >= 1".into());
        }
    }
    if let Some(a) = optional_int(raw, "login_max_attempts")? {
        if a < 1 {
            return Err("login_max_attempts must be >= 1".into());
        }
    }
    if let Some(l) = optional_int(raw, "login_lockout_seconds")? {
        if l < 0 {
            return Err("login_lockout_seconds must be >= 0".into());
        }
    }
    if let Some(origins) = raw.get("cors_origins") {
        if !origins.is_null() {
            let ok = matches!(origins, Value::Array(items) if items.iter().all(|i| i.is_string()));
            if !ok {
                return Err("cors_origins must be a list of strings".into());
            }
        }
    }
    if let Some(timezone) = optional_str(raw, "default_timezone")? {
        let tz = timezone.trim();
        if tz.is_empty() {
            return Err("default_timezone must not be empty".into());
        }
        if !tz_names().contains(tz) {
            return Err("default_timezone must be an IANA timezone name".into());
        }
    }
    optional_str(raw, "git_binary")?;
    if let Some(theme) = raw.get("theme") {
        normalize_theme_id_value(Some(theme))?;
    }
    optional_bool(raw, "enable_dashboard")?;
    optional_bool(raw, "enable_api_docs")?;
    optional_bool(raw, "require_setup_password")?;
    if let Some(upload) = optional_int(raw, "max_upload_mb")? {
        if !(MIN_MAX_UPLOAD_MB..=MAX_MAX_UPLOAD_MB).contains(&upload) {
            return Err(format!(
                "max_upload_mb must be {MIN_MAX_UPLOAD_MB}-{MAX_MAX_UPLOAD_MB}"
            ));
        }
    }
    if let Some(idle) = optional_int(raw, "browser_idle_timeout_minutes")? {
        if idle < 0 {
            return Err("browser_idle_timeout_minutes must be >= 0".into());
        }
    }
    if let Some(v) = raw.get("public_base_url") {
        normalize_public_base_url(Some(v))?;
    }

    if let Some(db_val) = raw.get("database") {
        let section = parse_database_section(Some(db_val))?;
        let driver = py_str(section.get("driver"), "sqlite")
            .trim()
            .to_lowercase();
        if driver == "postgresql" {
            let has_port = section.contains_key("port");
            let db_port = optional_int(&section, "port")?;
            if has_port && (db_port.is_none() || !(1..=65535).contains(&db_port.unwrap())) {
                return Err("database.port must be 1-65535".into());
            }
        }
        let defaults_obj = defaults_for_file_value();
        let defaults_db = defaults_obj
            .get("database")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let mut merged = defaults_db;
        for (k, v) in section {
            merged.insert(k, v);
        }
        parse_database_config(&merged)?;
    }

    if let Some(tls_val) = raw.get("tls") {
        if !tls_val.is_null() {
            let Some(tls_obj) = tls_val.as_object() else {
                return Err("tls must be an object".into());
            };
            if tls_obj.contains_key("http_port") {
                let parsed = optional_int(tls_obj, "http_port")?;
                match parsed {
                    Some(p) if (1..=65535).contains(&p) => {}
                    _ => return Err("tls.http_port must be 1-65535".into()),
                }
            }
            parse_tls_section(Some(tls_val))?;
        }
    }
    if let Some(backup_val) = raw.get("backup") {
        parse_backup_section(Some(backup_val))?;
    }
    if let Some(caps_val) = raw.get("capabilities") {
        parse_capabilities_section(Some(caps_val))?;
    }
    Ok(())
}

/// Load `config.json`; write defaults if absent. Apply env overrides.
///
/// A corrupt file raises with the path and parser position named, and is never
/// treated as empty.
pub fn load_config(path: &Path) -> Result<OctopConfig, String> {
    let file_defaults = defaults_for_file_value();
    let defaults_obj = file_defaults
        .as_object()
        .cloned()
        .expect("defaults are an object");

    let (raw, database_in_file): (Map<String, Value>, bool) = if path.exists() {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let parsed: Value = serde_json::from_str(&text).map_err(|e| {
            format!(
                "{} is not valid JSON (line {}, column {}); fix it and retry — no settings were changed",
                path.display(),
                e.line(),
                e.column()
            )
        })?;
        let Value::Object(map) = parsed else {
            return Err(format!(
                "{} must contain a JSON object, got {}; fix it and retry — no settings were changed",
                path.display(),
                py_type_name(&parsed)
            ));
        };
        let has_db = map.contains_key("database");
        (map, has_db)
    } else {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("{}: {e}", parent.display()))?;
            }
        }
        let content = pyjson::dumps_indent(&file_defaults, 2);
        pyio::write_text(path, &content).map_err(|e| format!("{}: {e}", path.display()))?;
        (Map::new(), false)
    };

    // merged = {**file_defaults, **raw}
    let mut merged = defaults_obj.clone();
    for (k, v) in &raw {
        merged.insert(k.clone(), v.clone());
    }
    if !raw.contains_key("default_timezone") {
        if let Some(cron_tz) = raw.get("cron_timezone") {
            merged.insert("default_timezone".into(), cron_tz.clone());
        }
    }
    merged.remove("cron_timezone");

    let defaults_db = defaults_obj
        .get("database")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    let mut merged_db = defaults_db;
    for (k, v) in parse_database_section(raw.get("database"))? {
        merged_db.insert(k, v);
    }
    let merged_db = apply_database_env(&merged_db)?;

    let (env_host, env_port) = env_bind_overrides();
    if let Some(host) = env_host {
        merged.insert("bind_host".into(), Value::String(host));
    }
    if let Some(port) = env_port {
        merged.insert("port".into(), Value::from(port));
    }
    if let Some(v) = env_nonempty("OCTOP_LOG_LEVEL") {
        merged.insert("log_level".into(), Value::String(v));
    }
    if let Some(v) = env_nonempty("OCTOP_ACCESS_TOKEN_TTL") {
        let default = merged
            .get("access_token_ttl_seconds")
            .and_then(|x| py_int(x).ok())
            .unwrap_or(86400);
        merged.insert(
            "access_token_ttl_seconds".into(),
            Value::from(coerce_int(&v, default)),
        );
    }
    if let Some(v) = env_nonempty("OCTOP_LOGIN_MAX_ATTEMPTS") {
        let default = merged
            .get("login_max_attempts")
            .and_then(|x| py_int(x).ok())
            .unwrap_or(5);
        merged.insert(
            "login_max_attempts".into(),
            Value::from(coerce_int(&v, default)),
        );
    }
    if let Some(v) = env_nonempty("OCTOP_LOGIN_LOCKOUT_SECONDS") {
        let default = merged
            .get("login_lockout_seconds")
            .and_then(|x| py_int(x).ok())
            .unwrap_or(900);
        merged.insert(
            "login_lockout_seconds".into(),
            Value::from(coerce_int(&v, default)),
        );
    }
    if let Some(v) =
        env_nonempty("OCTOP_DEFAULT_TIMEZONE").or_else(|| env_nonempty("OCTOP_CRON_TIMEZONE"))
    {
        merged.insert("default_timezone".into(), Value::String(v));
    }
    if let Some(v) = env_nonempty("OCTOP_CORS_ORIGINS") {
        let items: Vec<Value> = v
            .split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| Value::String(s.to_string()))
            .collect();
        merged.insert("cors_origins".into(), Value::Array(items));
    }
    if let Some(v) = env_nonempty("OCTOP_ENABLE_DASHBOARD") {
        let default = truthy(merged.get("enable_dashboard"), false);
        merged.insert(
            "enable_dashboard".into(),
            Value::Bool(coerce_bool(&v, default)),
        );
    }
    let mut theme = normalize_theme_id_value(merged.get("theme"))?;
    if let Some(v) = env_nonempty("OCTOP_THEME") {
        theme = normalize_theme_id(Some(&v))?;
    }
    if let Some(v) = env_nonempty("OCTOP_ENABLE_API_DOCS") {
        let default = truthy(merged.get("enable_api_docs"), false);
        merged.insert(
            "enable_api_docs".into(),
            Value::Bool(coerce_bool(&v, default)),
        );
    }
    if let Some(v) = env_nonempty("OCTOP_REQUIRE_SETUP_PASSWORD") {
        let default = truthy(merged.get("require_setup_password"), true);
        merged.insert(
            "require_setup_password".into(),
            Value::Bool(coerce_bool(&v, default)),
        );
    }
    let default_upload = merged
        .get("max_upload_mb")
        .cloned()
        .map(|v| parse_max_upload_mb(Some(&v), DEFAULT_MAX_UPLOAD_MB))
        .unwrap_or(DEFAULT_MAX_UPLOAD_MB);
    let upload_mb = match env_nonempty("OCTOP_MAX_UPLOAD_MB") {
        Some(v) => parse_max_upload_mb(Some(&Value::String(v)), default_upload),
        None => parse_max_upload_mb(merged.get("max_upload_mb"), DEFAULT_MAX_UPLOAD_MB),
    };
    merged.insert("max_upload_mb".into(), Value::from(upload_mb));

    let mut public_base_url = normalize_public_base_url(merged.get("public_base_url"))?;
    if let Some(v) = env_present("OCTOP_PUBLIC_BASE_URL") {
        public_base_url = normalize_public_base_url(Some(&Value::String(v)))?;
    }

    if let Some(v) = env_nonempty("OCTOP_BROWSER_IDLE_TIMEOUT_MINUTES") {
        let default = merged
            .get("browser_idle_timeout_minutes")
            .and_then(|x| py_int(x).ok())
            .unwrap_or(DEFAULT_BROWSER_IDLE_TIMEOUT_MINUTES);
        merged.insert(
            "browser_idle_timeout_minutes".into(),
            Value::from(coerce_int(&v, default)),
        );
    }

    let mut capabilities = parse_capabilities_section(raw.get("capabilities"))?;
    if let Some(v) = env_nonempty("OCTOP_ENABLE_MOBILE") {
        let forced = coerce_bool(&v, capabilities.mobile.enabled);
        capabilities.mobile.enabled = forced;
    }

    let mut backup = parse_backup_section(raw.get("backup"))?;
    if let Some(v) = env_nonempty("OCTOP_BACKUP_AUTO_ENABLED") {
        backup.auto_enabled = coerce_bool(&v, backup.auto_enabled);
    }
    if let Some(v) = env_nonempty("OCTOP_BACKUP_SCHEDULE") {
        let schedule = v.trim().to_string();
        if !schedule.is_empty() {
            backup.schedule = schedule;
        }
    }
    if let Some(v) = env_nonempty("OCTOP_BACKUP_RETENTION_COUNT") {
        let retention = coerce_int(&v, backup.retention_count);
        if retention >= 1 {
            backup.retention_count = retention;
        }
    }
    if let Some(v) = env_nonempty("OCTOP_BACKUP_INCLUDE_CONFIG") {
        backup.include_config = coerce_bool(&v, backup.include_config);
    }
    if let Some(v) = env_nonempty("OCTOP_BACKUP_INCLUDE_WORKSPACES") {
        backup.include_workspaces = coerce_bool(&v, backup.include_workspaces);
    }
    if let Some(v) = env_nonempty("OCTOP_BACKUP_INCLUDE_SKILL_PACKAGES") {
        backup.include_skill_packages = coerce_bool(&v, backup.include_skill_packages);
    }
    if let Some(v) = env_nonempty("OCTOP_BACKUP_INCLUDE_PLUGINS") {
        backup.include_plugins = coerce_bool(&v, backup.include_plugins);
    }
    if let Some(v) = env_nonempty("OCTOP_BACKUP_INCLUDE_KNOWLEDGE") {
        backup.include_knowledge = coerce_bool(&v, backup.include_knowledge);
    }
    if let Some(v) = env_nonempty("OCTOP_BACKUP_INCLUDE_CHATS") {
        backup.include_chats = coerce_bool(&v, backup.include_chats);
    }
    if let Some(v) = env_nonempty("OCTOP_BACKUP_REMOTE_ENABLED") {
        backup.remote_enabled = coerce_bool(&v, backup.remote_enabled);
    }
    if let Some(v) = env_nonempty("OCTOP_BACKUP_REMOTE_BACKEND_ID") {
        let text = v.trim();
        if text.is_empty() {
            backup.remote_backend_id = None;
        } else {
            let parsed: i64 = text.parse().map_err(|_| {
                "OCTOP_BACKUP_REMOTE_BACKEND_ID must be an integer or empty".to_string()
            })?;
            if parsed < 1 {
                return Err("OCTOP_BACKUP_REMOTE_BACKEND_ID must be >= 1 when set".into());
            }
            backup.remote_backend_id = Some(parsed);
        }
    }
    if backup.remote_enabled && backup.remote_backend_id.is_none() {
        return Err("config.backup.remote_enabled requires remote_backend_id to be set".into());
    }

    // `cors_origins` items go through `str()` in the final constructor only when
    // the value came from a non-list source; Python does `list(...)` directly.
    let cors_origins = match merged.get("cors_origins") {
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| py_str(Some(v), ""))
            .collect::<Vec<String>>(),
        _ => Vec::new(),
    };
    let merged_port = merged
        .get("port")
        .and_then(|v| py_int(v).ok())
        .unwrap_or(8088);
    let access_ttl = merged
        .get("access_token_ttl_seconds")
        .and_then(|v| py_int(v).ok())
        .unwrap_or(86400);
    let login_max_attempts = merged
        .get("login_max_attempts")
        .and_then(|v| py_int(v).ok())
        .unwrap_or(5);
    let login_lockout_seconds = merged
        .get("login_lockout_seconds")
        .and_then(|v| py_int(v).ok())
        .unwrap_or(900);
    let browser_idle = merged
        .get("browser_idle_timeout_minutes")
        .and_then(|v| py_int(v).ok())
        .unwrap_or(DEFAULT_BROWSER_IDLE_TIMEOUT_MINUTES)
        .max(0);
    let log_level = match merged.get("log_level") {
        Some(Value::String(s)) => s.clone(),
        Some(other) => py_str(Some(other), "info"),
        None => "info".into(),
    };
    let default_timezone = match merged.get("default_timezone") {
        Some(v) if truthy(Some(v), false) => py_str(Some(v), "Asia/Shanghai"),
        _ => "Asia/Shanghai".into(),
    };
    let git_binary = match merged.get("git_binary") {
        Some(v) if truthy(Some(v), false) => py_str(Some(v), "").trim().to_string(),
        _ => String::new(),
    };
    let database = parse_database_config(&merged_db)?;

    Ok(OctopConfig {
        bind_host: py_str(merged.get("bind_host"), "127.0.0.1"),
        port: merged_port,
        log_level,
        access_token_ttl_seconds: access_ttl,
        login_max_attempts,
        login_lockout_seconds,
        cors_origins,
        default_timezone,
        git_binary,
        enable_dashboard: truthy(merged.get("enable_dashboard"), true),
        theme,
        enable_api_docs: truthy(merged.get("enable_api_docs"), false),
        require_setup_password: truthy(merged.get("require_setup_password"), true),
        database,
        database_in_file,
        tls: parse_tls_section(raw.get("tls"))?,
        backup,
        capabilities,
        max_upload_mb: upload_mb,
        browser_idle_timeout_minutes: browser_idle,
        public_base_url,
    })
}
