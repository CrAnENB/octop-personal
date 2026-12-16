//! `octop-rs` — personal-edition CLI.
//!
//! Thin client over the local loopback API (`octop-api`). The old control-plane
//! subcommands (token / fernet / password / email / permissions / mfa / db /
//! config) were removed with the personal-edition cut and are NOT restored.
//! Commands here are aligned with the single-machine personal edition:
//! read-only / operational views over the loopback API plus a few safe local
//! text primitives reused from `octop-core`.
//!
//! Usage: octop-rs [--json] [--host H] [--port P] <command> [options]
//! Use `octop-rs help` for the full command list.

use octop_core::{envfile, frontmatter, pyjson, secrets, ulid};
use serde_json::{json, Map, Value};
use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = "\
octop-rs — personal-edition CLI over the local loopback API

USAGE:
    octop-rs [--json] [--host H] [--port P] <command> [options]

GLOBAL OPTIONS (must come BEFORE the command):
    --json              Compact machine-readable JSON output
    --host H            API host (default: OCTOP_BIND_HOST or 127.0.0.1)
    --port P            API port (default: OCTOP_PORT or 8088)
    --version           Print version and exit
    -h, --help          Print this help and exit
    help                Print this help and exit

LOOPBACK API COMMANDS:
    health                          GET  /api/health
    status                          GET  /api/personal/status (active account / counts)
    credits                         GET  /api/personal/credits
    credits usage [--tz MINUTES]    GET  /api/personal/credits/usage
    task list                       GET  /api/personal/tasks
    task run <id>                   POST /api/personal/tasks/{id}/run
    workspace tree <id>             GET  /api/personal/workspace/{id}/tree
    workspace read <id> <rel>       GET  /api/personal/workspace/{id}/file/{rel}
    experts                         GET  /api/personal/experts
    chat --model M --message T      POST /api/personal/chat (single-shot, non-stream)

LOCAL TEXT PRIMITIVES (no API call, safe core functions):
    frontmatter parse (--text T | --file F)
    env parse (--text T | --file F)
    env format --json J
    secret redact --json J [--extra k1,k2]
    ulid                            Generate a 26-char ULID

REMOVED in personal edition (not restored):
    token / fernet / password / email / permissions / mfa / db / config
    (all required the deleted multi-user / JWT / admin control plane)

EXIT CODES:
    0 success | 1 API or runtime error | 2 connection failure | 64 usage error
";

// ───────────────────────────────── errors ─────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
enum CliError {
    Usage(String),
    Api(i32, String),
    Transport(String),
    Io(String),
    Parse(String),
}

impl CliError {
    fn exit_code(&self) -> u8 {
        match self {
            CliError::Usage(_) => 64,
            CliError::Transport(_) => 2,
            _ => 1,
        }
    }
    fn render(&self) -> String {
        match self {
            CliError::Usage(m) => format!("usage error: {m}"),
            CliError::Api(code, m) => format!("api error ({code}): {m}"),
            CliError::Transport(m) => format!("connection error: {m}"),
            CliError::Io(m) => format!("io error: {m}"),
            CliError::Parse(m) => format!("parse error: {m}"),
        }
    }
}

/// Extract a human-readable message from an API error body. Pure + testable.
fn extract_err(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return "empty error response".into();
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(v) => {
            for key in ["message", "detail", "error"] {
                if let Some(s) = v.get(key).and_then(Value::as_str) {
                    if !s.is_empty() {
                        let code = v.get("code").and_then(Value::as_str).unwrap_or("");
                        return if code.is_empty() {
                            s.to_string()
                        } else {
                            format!("{code}: {s}")
                        };
                    }
                }
            }
            if let Some(code) = v.get("code").and_then(Value::as_str) {
                if !code.is_empty() {
                    return code.to_string();
                }
            }
            trimmed.chars().take(400).collect()
        }
        Err(_) => trimmed.chars().take(400).collect(),
    }
}

// ───────────────────────────── global flags ─────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
struct Global {
    json: bool,
    host: Option<String>,
    port: Option<i64>,
}

/// Split leading global flags from the command tokens. Pure + testable.
/// Global flags are only recognized BEFORE the command token, so that
/// subcommand-level `--json` (e.g. `env format --json J`) stays untouched.
fn split_global(args: &[String]) -> Result<(Global, Vec<String>), CliError> {
    let mut g = Global {
        json: false,
        host: None,
        port: None,
    };
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => {
                g.json = true;
                i += 1;
            }
            "--host" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| CliError::Usage("--host requires a value".into()))?;
                g.host = Some(v.clone());
                i += 2;
            }
            "--port" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| CliError::Usage("--port requires a value".into()))?;
                let p = v
                    .parse::<i64>()
                    .map_err(|_| CliError::Usage(format!("invalid --port: {v}")))?;
                if !(1..=65535).contains(&p) {
                    return Err(CliError::Usage(format!("--port out of range: {v}")));
                }
                g.port = Some(p);
                i += 2;
            }
            "--version" => {
                return Ok((g, vec!["__version__".into()]));
            }
            "-h" | "--help" => {
                return Ok((g, vec!["__help__".into()]));
            }
            _ => break,
        }
    }
    Ok((g, args[i..].to_vec()))
}

/// Pure base URL builder.
fn base_url(host: &str, port: i64) -> String {
    format!("http://{host}:{port}")
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn resolve_base(g: &Global) -> String {
    let host = g
        .host
        .clone()
        .or_else(|| env_nonempty("OCTOP_BIND_HOST"))
        .unwrap_or_else(|| "127.0.0.1".into());
    let port = g
        .port
        .or_else(|| env_nonempty("OCTOP_PORT").and_then(|v| v.parse::<i64>().ok()))
        .unwrap_or(8088);
    base_url(&host, port)
}

// ───────────────────────────── commands ─────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
enum Command {
    Version,
    Help,
    Health,
    Status,
    Credits,
    CreditsUsage { tz: Option<i32> },
    TaskList,
    TaskRun { id: String },
    WorkspaceTree { id: String },
    WorkspaceRead { id: String, rel: String },
    Experts,
    Chat { model: String, message: String },
    FrontmatterParse { text: String },
    EnvParse { text: String },
    EnvFormat { json_text: String },
    SecretRedact { json_text: String, extra: Vec<String> },
    Ulid,
}

/// Read a `--text` / `--file` style value from subcommand args (pure apart from file IO).
fn take_text_value(args: &[String]) -> Result<String, CliError> {
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--text" => {
                return args
                    .get(i + 1)
                    .cloned()
                    .ok_or_else(|| CliError::Usage("--text requires a value".into()));
            }
            "--file" => {
                let path = args
                    .get(i + 1)
                    .ok_or_else(|| CliError::Usage("--file requires a value".into()))?;
                let mut s = String::new();
                std::fs::File::open(PathBuf::from(path))
                    .map_err(|e| CliError::Io(format!("{path}: {e}")))?
                    .read_to_string(&mut s)
                    .map_err(|e| CliError::Io(format!("{path}: {e}")))?;
                return Ok(s);
            }
            _ => i += 1,
        }
    }
    Err(CliError::Usage("expected --text or --file".into()))
}

fn take_flag_value(args: &[String], flag: &str) -> Result<String, CliError> {
    let mut i = 0usize;
    while i < args.len() {
        if args[i] == flag {
            return args
                .get(i + 1)
                .cloned()
                .ok_or_else(|| CliError::Usage(format!("{flag} requires a value")));
        }
        i += 1;
    }
    Err(CliError::Usage(format!("expected {flag}")))
}

/// Parse command tokens into a Command. The only IO performed is reading a
/// `--file` for local text primitives; API commands are pure.
fn parse_command(rest: &[String]) -> Result<Command, CliError> {
    if rest.is_empty() {
        return Err(CliError::Usage("missing command (try `octop-rs help`)".into()));
    }
    let cmd = rest[0].as_str();
    let a = &rest[1..];
    match cmd {
        "__version__" | "version" => Ok(Command::Version),
        "__help__" | "help" => Ok(Command::Help),
        "health" => Ok(Command::Health),
        "status" => Ok(Command::Status),
        "credits" => match a.first().map(|s| s.as_str()) {
            None => Ok(Command::Credits),
            Some("usage") => {
                let tz = {
                    let mut found = None;
                    let mut i = 0;
                    while i < a.len() {
                        if a[i] == "--tz" {
                            let v = a
                                .get(i + 1)
                                .ok_or_else(|| CliError::Usage("--tz requires a value".into()))?;
                            found = Some(
                                v.parse::<i32>()
                                    .map_err(|_| CliError::Usage(format!("invalid --tz: {v}")))?,
                            );
                            break;
                        }
                        i += 1;
                    }
                    found
                };
                Ok(Command::CreditsUsage { tz })
            }
            Some(other) => Err(CliError::Usage(format!("unknown credits subcommand: {other}"))),
        },
        "task" => match (a.first().map(|s| s.as_str()), a.get(1)) {
            (Some("list"), _) => Ok(Command::TaskList),
            (Some("run"), Some(id)) => Ok(Command::TaskRun { id: id.clone() }),
            (Some("run"), None) => Err(CliError::Usage("task run requires <id>".into())),
            (Some(other), _) => Err(CliError::Usage(format!("unknown task subcommand: {other}"))),
            (None, _) => Err(CliError::Usage("task requires list|run".into())),
        },
        "workspace" => match (a.first().map(|s| s.as_str()), a.get(1), a.get(2)) {
            (Some("tree"), Some(id), _) => Ok(Command::WorkspaceTree { id: id.clone() }),
            (Some("tree"), None, _) => Err(CliError::Usage("workspace tree requires <id>".into())),
            (Some("read"), Some(id), Some(rel)) => Ok(Command::WorkspaceRead {
                id: id.clone(),
                rel: rel.clone(),
            }),
            (Some("read"), _, None) => {
                Err(CliError::Usage("workspace read requires <id> <rel>".into()))
            }
            (Some(other), _, _) => {
                Err(CliError::Usage(format!("unknown workspace subcommand: {other}")))
            }
            (None, _, _) => Err(CliError::Usage("workspace requires tree|read".into())),
        },
        "experts" => Ok(Command::Experts),
        "chat" => {
            let model = take_flag_value(a, "--model")?;
            let message = take_flag_value(a, "--message")?;
            if model.trim().is_empty() {
                return Err(CliError::Usage("--model must not be empty".into()));
            }
            Ok(Command::Chat { model, message })
        }
        "frontmatter" => match a.first().map(|s| s.as_str()) {
            Some("parse") => Ok(Command::FrontmatterParse {
                text: take_text_value(&a[1..])?,
            }),
            Some(other) => Err(CliError::Usage(format!("unknown frontmatter subcommand: {other}"))),
            None => Err(CliError::Usage("frontmatter requires parse".into())),
        },
        "env" => match a.first().map(|s| s.as_str()) {
            Some("parse") => Ok(Command::EnvParse {
                text: take_text_value(&a[1..])?,
            }),
            Some("format") => Ok(Command::EnvFormat {
                json_text: take_flag_value(&a[1..], "--json")?,
            }),
            Some(other) => Err(CliError::Usage(format!("unknown env subcommand: {other}"))),
            None => Err(CliError::Usage("env requires parse|format".into())),
        },
        "secret" => match a.first().map(|s| s.as_str()) {
            Some("redact") => {
                let json_text = take_flag_value(&a[1..], "--json")?;
                let extra = {
                    let mut out = Vec::new();
                    let mut i = 0;
                    while i < a.len() {
                        if a[i] == "--extra" {
                            if let Some(v) = a.get(i + 1) {
                                out.extend(v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()));
                            }
                            break;
                        }
                        i += 1;
                    }
                    out
                };
                Ok(Command::SecretRedact { json_text, extra })
            }
            Some(other) => Err(CliError::Usage(format!("unknown secret subcommand: {other}"))),
            None => Err(CliError::Usage("secret requires redact".into())),
        },
        "ulid" => Ok(Command::Ulid),
        // Explicitly removed control-plane commands: give a clear, actionable error.
        "token" | "fernet" | "password" | "email" | "permissions" | "mfa" | "db" | "config" => {
            Err(CliError::Usage(format!(
                "`{cmd}` was removed in the personal edition (admin / multi-user / JWT control plane). See `octop-rs help`."
            )))
        }
        other => Err(CliError::Usage(format!(
            "unknown command: {other} (try `octop-rs help`)"
        ))),
    }
}

// ───────────────────────── API request plan ─────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
struct ApiReq {
    method: &'static str,
    path: String,
    body: Option<Value>,
}

/// Turn an API command into an HTTP plan. Pure + testable.
fn plan(cmd: &Command) -> Option<ApiReq> {
    let req = match cmd {
        Command::Health => ApiReq {
            method: "GET",
            path: "/api/health".into(),
            body: None,
        },
        Command::Status => ApiReq {
            method: "GET",
            path: "/api/personal/status".into(),
            body: None,
        },
        Command::Credits => ApiReq {
            method: "GET",
            path: "/api/personal/credits".into(),
            body: None,
        },
        Command::CreditsUsage { tz } => {
            let suffix = tz.map(|t| format!("?tz={t}")).unwrap_or_default();
            ApiReq {
                method: "GET",
                path: format!("/api/personal/credits/usage{suffix}"),
                body: None,
            }
        }
        Command::TaskList => ApiReq {
            method: "GET",
            path: "/api/personal/tasks".into(),
            body: None,
        },
        Command::TaskRun { id } => ApiReq {
            method: "POST",
            path: format!("/api/personal/tasks/{id}/run"),
            body: Some(json!({})),
        },
        Command::WorkspaceTree { id } => ApiReq {
            method: "GET",
            path: format!("/api/personal/workspace/{id}/tree"),
            body: None,
        },
        Command::WorkspaceRead { id, rel } => ApiReq {
            method: "GET",
            path: format!("/api/personal/workspace/{id}/file/{rel}"),
            body: None,
        },
        Command::Experts => ApiReq {
            method: "GET",
            path: "/api/personal/experts".into(),
            body: None,
        },
        Command::Chat { model, message } => ApiReq {
            method: "POST",
            path: "/api/personal/chat".into(),
            body: Some(json!({
                "model": model,
                "messages": [{ "role": "user", "content": message }],
                "stream": false,
                "request_id": ulid::new_ulid(),
            })),
        },
        _ => return None,
    };
    Some(req)
}

fn call_api(base: &str, req: &ApiReq) -> Result<Value, CliError> {
    let url = format!("{base}{}", req.path);
    let resp = match req.method {
        "POST" => ureq::post(&url)
            .timeout(Duration::from_secs(30))
            .set("Content-Type", "application/json")
            .send_json(&req.body.clone().unwrap_or_else(|| json!({}))),
        "PUT" => ureq::put(&url)
            .timeout(Duration::from_secs(30))
            .set("Content-Type", "application/json")
            .send_json(&req.body.clone().unwrap_or_else(|| json!({}))),
        "DELETE" => ureq::delete(&url).timeout(Duration::from_secs(30)).call(),
        _ => ureq::get(&url).timeout(Duration::from_secs(30)).call(),
    };

    match resp {
        Ok(r) => {
            let text = r
                .into_string()
                .map_err(|e| CliError::Transport(format!("failed to read response: {e}")))?;
            serde_json::from_str::<Value>(&text)
                .map_err(|e| CliError::Parse(format!("invalid JSON response: {e}")))
        }
        Err(ureq::Error::Status(code, r)) => {
            let text = r.into_string().unwrap_or_default();
            Err(CliError::Api(i32::from(code), extract_err(&text)))
        }
        Err(e) => Err(CliError::Transport(e.to_string())),
    }
}

// ───────────────────────── local primitives ─────────────────────────

fn run_local(cmd: &Command) -> Result<Value, CliError> {
    match cmd {
        Command::Version => Ok(json!({
            "ok": true,
            "name": "octop-rs",
            "version": VERSION,
            "edition": "personal",
        })),
        Command::FrontmatterParse { text } => {
            let (meta, body) = frontmatter::parse_frontmatter(text);
            Ok(json!({
                "ok": true,
                "is_agent_file": frontmatter::is_agent_file(text),
                "frontmatter": Value::Object(meta),
                "body": body,
            }))
        }
        Command::EnvParse { text } => {
            let pairs = envfile::parse_env_text(text);
            let map: Map<String, Value> = pairs
                .into_iter()
                .map(|(k, v)| (k, Value::String(v)))
                .collect();
            Ok(json!({"ok": true, "env": Value::Object(map)}))
        }
        Command::EnvFormat { json_text } => {
            let v: Value = serde_json::from_str(json_text)
                .map_err(|e| CliError::Parse(format!("--json is not valid JSON: {e}")))?;
            let pairs: Vec<(String, String)> = match v {
                Value::Object(map) => map
                    .into_iter()
                    .map(|(k, v)| {
                        let s = match v {
                            Value::String(s) => s,
                            other => pyjson::dumps(&other),
                        };
                        (k, s)
                    })
                    .collect(),
                _ => return Err(CliError::Usage("env format --json expects an object".into())),
            };
            Ok(json!({"ok": true, "text": envfile::format_env_file(&pairs)}))
        }
        Command::SecretRedact {
            json_text,
            extra,
        } => {
            let v: Value = serde_json::from_str(json_text)
                .map_err(|e| CliError::Parse(format!("--json is not valid JSON: {e}")))?;
            let map = match v {
                Value::Object(m) => m,
                _ => return Err(CliError::Usage("secret redact --json expects an object".into())),
            };
            let (kept, present) = secrets::redact_mapping(&map, extra);
            Ok(json!({
                "ok": true,
                "redacted": Value::Object(kept),
                "secret_fields_present": present,
            }))
        }
        Command::Ulid => Ok(json!({"ok": true, "ulid": ulid::new_ulid()})),
        _ => Err(CliError::Usage("command is not a local primitive".into())),
    }
}

// ───────────────────────────── output ─────────────────────────────

fn emit(value: &Value, compact: bool) {
    let out = if compact {
        pyjson::dumps(value)
    } else {
        pyjson::dumps_indent(value, 2)
    };
    println!("{out}");
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = run(args);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("octop-rs: {}", e.render());
            ExitCode::from(e.exit_code())
        }
    }
}

fn run(args: Vec<String>) -> Result<(), CliError> {
    let (global, rest) = split_global(&args)?;
    let cmd = parse_command(&rest)?;

    if matches!(cmd, Command::Help) {
        print!("{HELP}");
        return Ok(());
    }

    match plan(&cmd) {
        Some(req) => {
            let base = resolve_base(&global);
            let value = call_api(&base, &req)?;
            emit(&value, global.json);
        }
        None => {
            let value = run_local(&cmd)?;
            emit(&value, global.json);
        }
    }
    Ok(())
}

// ───────────────────────────── tests ─────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn s(x: &str) -> String {
        x.to_string()
    }

    #[test]
    fn base_url_builds_local_address() {
        assert_eq!(base_url("127.0.0.1", 8088), "http://127.0.0.1:8088");
        assert_eq!(base_url("0.0.0.0", 58140), "http://0.0.0.0:58140");
    }

    #[test]
    fn split_global_parses_flags_before_command() {
        let args = vec![s("--json"), s("--host"), s("127.0.0.1"), s("--port"), s("9000"), s("status")];
        let (g, rest) = split_global(&args).unwrap();
        assert_eq!(
            g,
            Global {
                json: true,
                host: Some(s("127.0.0.1")),
                port: Some(9000)
            }
        );
        assert_eq!(rest, vec![s("status")]);
    }

    #[test]
    fn split_global_keeps_subcommand_json_flag() {
        let args = vec![s("env"), s("format"), s("--json"), s("{}")];
        let (g, rest) = split_global(&args).unwrap();
        assert!(!g.json);
        assert_eq!(rest, vec![s("env"), s("format"), s("--json"), s("{}")]);
    }

    #[test]
    fn split_global_rejects_bad_port() {
        assert!(split_global(&[s("--port"), s("0"), s("status")]).is_err());
        assert!(split_global(&[s("--port"), s("abc"), s("status")]).is_err());
        assert!(split_global(&[s("--host")]).is_err());
    }

    #[test]
    fn split_global_version_and_help() {
        let (_, rest) = split_global(&[s("--version")]).unwrap();
        assert_eq!(rest, vec![s("__version__")]);
        let (_, rest) = split_global(&[s("--help")]).unwrap();
        assert_eq!(rest, vec![s("__help__")]);
    }

    #[test]
    fn parse_command_api_variants() {
        assert_eq!(parse_command(&[s("health")]).unwrap(), Command::Health);
        assert_eq!(parse_command(&[s("status")]).unwrap(), Command::Status);
        assert_eq!(parse_command(&[s("credits")]).unwrap(), Command::Credits);
        assert_eq!(
            parse_command(&[s("credits"), s("usage"), s("--tz"), s("480")]).unwrap(),
            Command::CreditsUsage { tz: Some(480) }
        );
        assert_eq!(parse_command(&[s("task"), s("list")]).unwrap(), Command::TaskList);
        assert_eq!(
            parse_command(&[s("task"), s("run"), s("t1")]).unwrap(),
            Command::TaskRun { id: s("t1") }
        );
        assert_eq!(
            parse_command(&[s("workspace"), s("tree"), s("ws1")]).unwrap(),
            Command::WorkspaceTree { id: s("ws1") }
        );
        assert_eq!(
            parse_command(&[s("workspace"), s("read"), s("ws1"), s("a.md")]).unwrap(),
            Command::WorkspaceRead {
                id: s("ws1"),
                rel: s("a.md")
            }
        );
        assert_eq!(parse_command(&[s("experts")]).unwrap(), Command::Experts);
    }

    #[test]
    fn parse_command_local_variants() {
        assert_eq!(
            parse_command(&[s("chat"), s("--model"), s("official/x"), s("--message"), s("hi")]).unwrap(),
            Command::Chat {
                model: s("official/x"),
                message: s("hi")
            }
        );
        assert_eq!(
            parse_command(&[s("frontmatter"), s("parse"), s("--text"), s("---\na: 1\n---\nbody")]).unwrap(),
            Command::FrontmatterParse { text: s("---\na: 1\n---\nbody") }
        );
        assert_eq!(
            parse_command(&[s("env"), s("format"), s("--json"), s("{\"A\":\"1\"}")]).unwrap(),
            Command::EnvFormat { json_text: s("{\"A\":\"1\"}") }
        );
        assert_eq!(
            parse_command(&[s("secret"), s("redact"), s("--json"), s("{\"api_key\":\"x\"}")]).unwrap(),
            Command::SecretRedact {
                json_text: s("{\"api_key\":\"x\"}"),
                extra: vec![]
            }
        );
        assert_eq!(parse_command(&[s("ulid")]).unwrap(), Command::Ulid);
    }

    #[test]
    fn parse_command_rejects_removed_control_plane() {
        for cmd in ["token", "fernet", "password", "email", "permissions", "mfa", "db", "config"] {
            let err = parse_command(&[s(cmd)]).unwrap_err();
            assert!(matches!(err, CliError::Usage(_)), "{cmd} should be a usage error");
            assert!(err.render().contains("removed"), "{cmd}: {}", err.render());
        }
    }

    #[test]
    fn parse_command_rejects_unknown_and_missing() {
        assert!(parse_command(&[]).is_err());
        assert!(parse_command(&[s("bogus")]).is_err());
        assert!(parse_command(&[s("task")]).is_err());
        assert!(parse_command(&[s("task"), s("run")]).is_err());
        assert!(parse_command(&[s("workspace"), s("read"), s("ws1")]).is_err());
        assert!(parse_command(&[s("credits"), s("bogus")]).is_err());
        assert!(parse_command(&[s("chat"), s("--model"), s("m")]).is_err());
    }

    #[test]
    fn plan_builds_api_requests() {
        let p = plan(&Command::CreditsUsage { tz: Some(480) }).unwrap();
        assert_eq!(p.method, "GET");
        assert_eq!(p.path, "/api/personal/credits/usage?tz=480");
        assert!(p.body.is_none());

        let p = plan(&Command::TaskRun { id: s("t1") }).unwrap();
        assert_eq!(p.method, "POST");
        assert_eq!(p.path, "/api/personal/tasks/t1/run");

        let p = plan(&Command::WorkspaceRead { id: s("ws1"), rel: s("a.md") }).unwrap();
        assert_eq!(p.path, "/api/personal/workspace/ws1/file/a.md");

        let p = plan(&Command::Chat { model: s("official/x"), message: s("hi") }).unwrap();
        assert_eq!(p.method, "POST");
        let body = p.body.unwrap();
        assert_eq!(body.get("model").and_then(Value::as_str), Some("official/x"));
        let msgs = body.get("messages").and_then(Value::as_array).unwrap();
        assert_eq!(msgs[0].get("content").and_then(Value::as_str), Some("hi"));
        assert!(body.get("request_id").and_then(Value::as_str).is_some());
    }

    #[test]
    fn plan_local_commands_have_no_http_request() {
        for cmd in [
            Command::Version,
            Command::Help,
            Command::Ulid,
            Command::EnvParse { text: s("") },
        ] {
            assert!(plan(&cmd).is_none());
        }
    }

    #[test]
    fn extract_err_reads_code_and_message() {
        assert_eq!(
            extract_err(r#"{"ok":false,"code":"MODEL_REQUIRED","message":"model is required"}"#),
            "MODEL_REQUIRED: model is required"
        );
        assert_eq!(extract_err("plain text error"), "plain text error");
        assert_eq!(extract_err("   "), "empty error response");
    }

    #[test]
    fn local_frontmatter_env_secret_ulid() {
        let fm = run_local(&Command::FrontmatterParse {
            text: s("---\nname: X\n---\nhello"),
        })
        .unwrap();
        assert_eq!(fm.get("is_agent_file").and_then(Value::as_bool), Some(true));
        assert_eq!(fm["frontmatter"]["name"], s("X"));
        assert_eq!(fm.get("body").and_then(Value::as_str), Some("hello"));

        let env = run_local(&Command::EnvParse { text: s("A=1\nB=two\n") }).unwrap();
        assert_eq!(env["env"]["A"], s("1"));
        assert_eq!(env["env"]["B"], s("two"));

        let red = run_local(&Command::SecretRedact {
            json_text: s(r#"{"api_key":"SECRET","name":"n"}"#),
            extra: vec![],
        })
        .unwrap();
        assert!(red.get("redacted").unwrap().get("api_key").is_none());
        assert_eq!(red["redacted"]["name"], s("n"));
        let present = red["secret_fields_present"].as_array().unwrap();
        assert!(present.iter().any(|v| v.as_str() == Some("api_key")));

        let u = run_local(&Command::Ulid).unwrap();
        assert_eq!(u["ulid"].as_str().unwrap().len(), 26);
    }

    #[test]
    fn error_exit_codes() {
        assert_eq!(CliError::Usage(s("x")).exit_code(), 64);
        assert_eq!(CliError::Transport(s("x")).exit_code(), 2);
        assert_eq!(CliError::Api(500, s("x")).exit_code(), 1);
    }
}
