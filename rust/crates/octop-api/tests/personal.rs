//! Personal-edition HTTP tests: local account selection, third-party model
//! add/use, and the absence of administrator routes.
//!
//! `HOME_LOCK` intentionally stays held across `.await` points: it serializes
//! tests that mutate the process-global `OCTOP_HOME`, and each test runs on
//! its own current-thread Tokio runtime, so no sibling task can deadlock on it.
#![allow(clippy::await_holding_lock)]

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use octop_api::{router, AppState};
use octop_core::config::OctopConfig;
use octop_core::db::Database;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

/// `OCTOP_HOME` is process-global; tests that mutate it must not overlap with
/// request-time readers (guardrails / tool settings resolve paths from env).
static HOME_LOCK: Mutex<()> = Mutex::new(());
fn home_lock() -> std::sync::MutexGuard<'static, ()> {
    HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("octop-rs-personal-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp root");
    dir
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, Value) {
    let resp = app.clone().oneshot(req).await.expect("response");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let body: Value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, body)
}

fn req(method: &str, path: &str, body: Option<Value>) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(path);
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    b.body(Body::from(
        body.map(|v| v.to_string()).unwrap_or_default(),
    ))
    .unwrap()
}

/// Minimal OpenAI-compatible upstream for "add then use" verification.
/// Also records chat-completion request bodies so tool injection can be
/// asserted by the tests.
fn mock_openai_capture() -> (
    String,
    Arc<std::sync::Mutex<Vec<Value>>>,
    std::thread::JoinHandle<()>,
) {
    let captured: Arc<std::sync::Mutex<Vec<Value>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured_srv = captured.clone();
    let listener = TcpListener::bind("127.0.0.1:0").expect("mock bind");
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            // Consume the complete request (headers + body) before replying.
            loop {
                let n = match s.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw);
                if let Some(pos) = text.find("\r\n\r\n") {
                    let header = &text[..pos];
                    let len = header
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            (k.eq_ignore_ascii_case("content-length"))
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    if raw.len() >= pos + 4 + len {
                        break;
                    }
                }
            }
            let text = String::from_utf8_lossy(&raw);
            // Record chat-completion request bodies for tool-injection checks.
            if let Some(pos) = text.find("\r\n\r\n") {
                if let Ok(v) = serde_json::from_str::<Value>(text[pos + 4..].trim()) {
                    if v.get("messages").is_some() {
                        if let Ok(mut guard) = captured_srv.lock() {
                            guard.push(v);
                        }
                    }
                }
            }
            let payload = if text.contains("/v1/models") {
                r#"{"data":[{"id":"mock-model","object":"model"}]}"#.to_string()
            } else {
                r#"{"id":"chatcmpl-mock","choices":[{"index":0,"message":{"role":"assistant","content":"pong"},"finish_reason":"stop"}]}"#.to_string()
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                payload.len(),
                payload
            );
            let _ = s.write_all(response.as_bytes());
            let _ = s.flush();
        }
    });
    (format!("http://127.0.0.1:{port}/v1"), captured, handle)
}

fn mock_openai() -> (String, std::thread::JoinHandle<()>) {
    let (base, _captured, handle) = mock_openai_capture();
    (base, handle)
}

#[tokio::test]
async fn personal_edition_account_providers_and_no_admin() {
    let _home = home_lock();
    let root = temp_root("main");
    std::env::set_var("OCTOP_HOME", &root);
    let accounts = root.join("accounts.fixture.json");
    std::fs::write(
        &accounts,
        json!([{
            "id": "acc-1",
            "uid": "uid-1",
            "nickname": "本人账号",
            "domain": "www.codebuddy.cn",
            "variant": "cn",
            "access_token": "token-abc",
            "refresh_token": "refresh-abc",
        }])
        .to_string(),
    )
    .unwrap();
    std::env::set_var("OCTOP_WB_ACCOUNTS_FILE", &accounts);

    let db = Database::open_in_memory().expect("memory db");
    let state = Arc::new(AppState::with_root(db, OctopConfig::default(), root.clone()).expect("state"));
    let app = router(state);

    // health / status
    let (st, body) = send(&app, req("GET", "/api/health", None)).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["edition"], "personal");

    let (st, body) = send(&app, req("GET", "/api/personal/status", None)).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["accounts"][0]["nickname"], "本人账号");
    assert!(body["accounts"][0].get("access_token").is_none());
    assert!(body["active_account"].is_null());

    // accounts + login (= select local workbuuy account)
    let (st, body) = send(&app, req("GET", "/api/personal/accounts", None)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["accounts"].as_array().unwrap().len(), 1);
    let (st, body) = send(
        &app,
        req("POST", "/api/personal/login", Some(json!({"account_id": "acc-1"}))),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["account"]["nickname"], "本人账号");
    let (st, body) = send(&app, req("GET", "/api/personal/status", None)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["active_account"]["id"], "acc-1");

    // Per-conversation account: a body-level account_id must select that
    // account for this request only. An unknown id is rejected before any
    // upstream call; an empty/guest id falls back to the global login.
    let (st, body) = send(
        &app,
        req(
            "POST",
            "/api/personal/official/chat",
            Some(json!({"model": "auto", "messages": [], "account_id": "does-not-exist"})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "ACCOUNT_NOT_FOUND", "{body}");
    // Selecting the real account by id keeps the global login unchanged.
    let (st, body) = send(&app, req("GET", "/api/personal/status", None)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["active_account"]["id"], "acc-1", "per-request account must not switch global login");

    // No administrator routes / auth / setup wizard remain.
    for path in [
        "/api/auth/login",
        "/api/setup/status",
        "/api/admin/providers",
        "/api/admin/audit-log",
        "/api/users",
        "/api/users/roles",
        "/api/user-groups",
        "/api/providers/presets",
        "/api/providers/active-model",
    ] {
        let (st, _) = send(&app, req("GET", path, None)).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "admin route still present: {path}");
    }

    // third-party model: add -> list -> fetch models -> test -> chat
    let (base, mock) = mock_openai();
    let (st, body) = send(
        &app,
        req(
            "POST",
            "/api/personal/providers",
            Some(json!({
                "name": "mock",
                "kind": "openai",
                "base_url": base,
                "api_key": "sk-mock",
                "models": ["mock-model"],
                "extra_headers": {"X-Mock": "1"},
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{body}");
    assert_eq!(body["api_key"], "sk-m****");
    assert_eq!(body["models"][0]["id"], "mock-model");
    let pid = body["id"].as_i64().unwrap();

    let (st, body) = send(&app, req("GET", "/api/personal/providers", None)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["count"], 1);
    assert!(body["providers"][0].get("api_key").unwrap().as_str().unwrap().ends_with("****"));

    let (st, body) = send(
        &app,
        req("POST", &format!("/api/personal/providers/{pid}/models"), None),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true);
    assert_eq!(body["models"][0]["id"], "mock-model");

    let (st, body) = send(
        &app,
        req(
            "POST",
            &format!("/api/personal/providers/{pid}/test"),
            Some(json!({"model": "mock-model"})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true, "{body}");

    let (st, body) = send(
        &app,
        req(
            "POST",
            "/api/personal/chat",
            Some(json!({
                "model": "mock/mock-model",
                "messages": [{"role": "user", "content": "ping"}],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["source"], "third-party");
    assert_eq!(body["response"]["choices"][0]["message"]["content"], "pong");

    // patch / delete
    let (st, body) = send(
        &app,
        req(
            "PATCH",
            &format!("/api/personal/providers/{pid}"),
            Some(json!({"enabled": false})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], false);
    let (st, _) = send(
        &app,
        req("DELETE", &format!("/api/personal/providers/{pid}"), None),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    // local settings survive
    let (st, body) = send(&app, req("GET", "/api/preferences", None)).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let (st, _) = send(&app, req("GET", "/api/envs", None)).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send(&app, req("GET", "/api/settings/capabilities", None)).await;
    assert_eq!(st, StatusCode::OK);

    // guest login: third-party models + local settings work, official ones do not.
    let (st, _) = send(&app, req("POST", "/api/personal/logout", None)).await;
    assert_eq!(st, StatusCode::OK);
    let (st, body) = send(
        &app,
        req("POST", "/api/personal/login", Some(json!({"guest": true}))),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["mode"], "guest");
    let (st, body) = send(&app, req("GET", "/api/personal/status", None)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["guest"], true);
    assert_eq!(body["mode"], "guest");
    assert!(body["active_account"].is_null());
    for (method, path, payload) in [
        ("GET", "/api/personal/credits", None),
        ("GET", "/api/personal/official/models", None),
        ("POST", "/api/personal/official/chat", Some(json!({"model": "auto", "messages": []}))),
        ("POST", "/api/personal/chat", Some(json!({"model": "auto", "messages": [{"role": "user", "content": "hi"}]}))),
    ] {
        let (st, body) = send(&app, req(method, path, payload)).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{path}: {body}");
        assert_eq!(body["error"]["code"], "OFFICIAL_UNAVAILABLE_FOR_GUEST", "{path}: {body}");
    }
    let (st, body) = send(
        &app,
        req(
            "POST",
            "/api/personal/providers",
            Some(json!({
                "name": "guest-mock",
                "kind": "openai",
                "base_url": base,
                "api_key": "sk-guest",
                "models": ["mock-model"],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{body}");
    let (st, body) = send(
        &app,
        req(
            "POST",
            "/api/personal/chat",
            Some(json!({
                "model": "guest-mock/mock-model",
                "messages": [{"role": "user", "content": "ping"}],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["response"]["choices"][0]["message"]["content"], "pong");
    let (st, _) = send(&app, req("GET", "/api/preferences", None)).await;
    assert_eq!(st, StatusCode::OK);
    let (st, body) = send(
        &app,
        req("POST", "/api/personal/login", Some(json!({"account_id": "acc-1"}))),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["mode"], "account");
    drop(app);
    // The mock listener lives until the test process exits; do not join it.
    drop(mock);
}

/// M-1 regression: the CORS guard must reflect only trusted origins and reject
/// foreign Host headers (DNS rebinding). Uses a minimal router so the test does
/// not depend on account state or environment variables.
#[tokio::test]
async fn cors_rejects_foreign_origin_and_host() {
    use axum::http::header;
    use axum::middleware;
    use octop_api::routes_personal::cors;

    let app = Router::new()
        .route("/api/health", axum::routing::get(octop_api::routes_personal::health))
        .layer(middleware::from_fn(cors));

    async fn get_with(app: &Router, headers: &[(&str, &str)]) -> (StatusCode, Option<String>) {
        let mut b = Request::builder().method("GET").uri("/api/health");
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let resp = app.clone().oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
        let status = resp.status();
        let acao = resp.headers().get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()).map(str::to_string);
        (status, acao)
    }

    // Trusted loopback origin is reflected back.
    let (st, acao) = get_with(&app, &[(header::HOST.as_str(), "127.0.0.1:51234"),
                                      (header::ORIGIN.as_str(), "http://127.0.0.1:51234")]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(acao.as_deref(), Some("http://127.0.0.1:51234"));

    // H1: opaque / null origin must NOT be reflected or trusted.
    let (st, acao) = get_with(&app, &[(header::HOST.as_str(), "127.0.0.1:51234"),
                                      (header::ORIGIN.as_str(), "null")]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(acao.is_none(), "null origin must not be reflected");

    // A different loopback port is a different origin: never reflected.
    let (st, acao) = get_with(&app, &[(header::HOST.as_str(), "127.0.0.1:51234"),
                                      (header::ORIGIN.as_str(), "http://127.0.0.1:9999")]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(acao.is_none(), "mismatched origin must not be reflected");

    // Malicious web origin: request succeeds but NO CORS header is reflected,
    // so the browser blocks the JS from reading the response.
    let (st, acao) = get_with(&app, &[(header::HOST.as_str(), "127.0.0.1:51234"),
                                      (header::ORIGIN.as_str(), "https://evil.example")]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(acao.is_none(), "foreign origin must not be reflected");

    // DNS rebinding: a foreign Host is rejected outright with 403.
    let (st, _) = get_with(&app, &[(header::HOST.as_str(), "evil.example"),
                                   (header::ORIGIN.as_str(), "http://evil.example")]).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // No Host header (internal oneshot call) is allowed but reflects nothing:
    // without a validated Host there is no origin to compare against.
    let (st, acao) = get_with(&app, &[(header::ORIGIN.as_str(), "http://127.0.0.1:51234")]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(acao.is_none(), "no validated Host must not reflect any origin");
}

/// H1 (CSRF): state-changing requests carrying a foreign Origin are refused
/// before reaching the handler; the exact Host-derived origin is accepted.
#[tokio::test]
async fn cors_blocks_cross_origin_state_change() {
    use axum::http::header;
    use axum::middleware;
    use octop_api::routes_personal::cors;

    let app = Router::new()
        .route("/api/personal/integrations", axum::routing::post(|| async { "ok" }))
        .layer(middleware::from_fn(cors));

    async fn post_with(app: &Router, headers: &[(&str, &str)]) -> StatusCode {
        let mut b = Request::builder().method("POST").uri("/api/personal/integrations");
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let resp = app.clone().oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
        resp.status()
    }

    assert_eq!(
        post_with(&app, &[(header::HOST.as_str(), "127.0.0.1:51234"),
                          (header::ORIGIN.as_str(), "https://evil.example")]).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post_with(&app, &[(header::HOST.as_str(), "127.0.0.1:51234"),
                          (header::ORIGIN.as_str(), "null")]).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post_with(&app, &[(header::HOST.as_str(), "127.0.0.1:51234"),
                          (header::ORIGIN.as_str(), "http://127.0.0.1:51234")]).await,
        StatusCode::OK
    );
    // No Origin (native client / same-origin fetch) is allowed.
    assert_eq!(
        post_with(&app, &[(header::HOST.as_str(), "127.0.0.1:51234")]).await,
        StatusCode::OK
    );
}

/// Form preview: proxy `GET {base}/models` for a typed-but-unsaved Base URL +
/// API Key, return the list verbatim, and never write anything to the DB.
#[tokio::test]
async fn preview_provider_models_does_not_persist() {
    let root = temp_root("preview-models");
    let db = Database::open_in_memory().expect("memory db");
    let state =
        Arc::new(AppState::with_root(db, OctopConfig::default(), root).expect("state"));
    let app = router(state);

    // Fresh install: provider list must start empty.
    let (st, body) = send(&app, req("GET", "/api/personal/providers", None)).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["count"], 0, "providers must start empty");

    let (base, _mock) = mock_openai();

    // Preview with an unsaved Base URL + API Key (plus optional extra headers).
    let (st, body) = send(
        &app,
        req(
            "POST",
            "/api/personal/providers/preview-models",
            Some(json!({
                "base_url": base,
                "api_key": "test",
                "extra_headers": {"X-Mock": "1"},
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true, "{body}");
    assert!(
        body["models"]
            .as_array()
            .map(|m| m.iter().any(|x| x["id"] == "mock-model"))
            .unwrap_or(false),
        "expected mock-model in preview: {body}"
    );

    // Preview must NOT persist anything: provider list stays empty.
    let (st, body) = send(&app, req("GET", "/api/personal/providers", None)).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["count"], 0, "preview must not write to DB");

    // Empty base_url is a client error.
    let (st, body) = send(
        &app,
        req(
            "POST",
            "/api/personal/providers/preview-models",
            Some(json!({"base_url": "", "api_key": "test"})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
}

// ───────── built-in tool catalog + tools injection (施工单 1) ─────────

#[test]
fn tool_catalog_shape_and_a_b_split() {
    use octop_core::personal_tool_catalog as cat;
    assert_eq!(cat::catalog().len(), 50);
    assert_eq!(cat::available_tools().len(), 32);
    assert_eq!(cat::unavailable_tool_names().len(), 18);
    assert_eq!(
        cat::critical_tools(),
        &["ls", "read_file", "glob", "grep", "write_todos", "task"]
    );
    let a_names: Vec<&str> = cat::available_tools().iter().map(|t| t.name).collect();
    for n in [
        "ls", "read_file", "write_file", "edit_file", "delete", "glob", "grep",
        "current_time", "web_fetch", "search_knowledge",
        "write_todos", "task", "browser_use", "generate_image",
        "memory_search", "memory_get", "memory_save",
        "cronjob_list", "cronjob_get", "cronjob_create", "cronjob_update",
        "cronjob_delete", "cronjob_run_now",
        "mobile_screenshot", "mobile_tap", "mobile_swipe", "mobile_launch_app",
        "mobile_ui_dump", "mobile_handoff_to_user",
        "shell", "office_read", "office_write",
    ] {
        assert!(a_names.contains(&n), "missing A-class tool {n}");
    }
    for t in cat::available_tools() {
        assert_eq!(t.input_schema["type"], "object", "{} schema", t.name);
        assert!(t.input_schema.get("properties").is_some(), "{}", t.name);
        assert!(t.input_schema.get("required").is_some(), "{}", t.name);
    }
    let wire = cat::openai_tools(&cat::available_tools());
    assert_eq!(wire.as_array().unwrap().len(), 32);
    assert_eq!(wire[0]["type"], "function");
    assert_eq!(
        wire[0]["function"]["name"],
        cat::available_tools()[0].name
    );
    assert!(wire[0]["function"]["parameters"].get("properties").is_some());
    assert!(cat::unavailable_prompt_note().contains("暂不可用"));
}

#[test]
fn guardrails_security_level_defaults_to_default_and_is_backward_compatible() {
    let _home = home_lock();
    use octop_core::personal_integrations as integ;
    let root = temp_root("guardrails-level");
    std::env::set_var("OCTOP_HOME", &root);
    // No integrations.json at all → default.
    assert_eq!(integ::guardrails_security_level(), "default");
    // Legacy config with guardrails present but without security_level → default.
    std::fs::write(
        root.join("integrations.json"),
        json!({"guardrails": {"max_shell_timeout_sec": 30}}).to_string(),
    )
    .unwrap();
    assert_eq!(integ::guardrails_security_level(), "default");
    // Defaults serialization carries the field.
    assert_eq!(integ::get("guardrails")["settings"]["security_level"], "default");
}

fn tool_injection_app(root: &Path) -> Router {
    let db = Database::open_in_memory().expect("memory db");
    let state =
        Arc::new(AppState::with_root(db, OctopConfig::default(), root.to_path_buf()).expect("state"));
    router(state)
}

fn lan_exposed_app(root: &Path) -> Router {
    let db = Database::open_in_memory().expect("memory db");
    let state = Arc::new(
        AppState::with_root(db, OctopConfig::default(), root.to_path_buf())
            .expect("state")
            .with_lan_exposed(true),
    );
    router(state)
}

#[tokio::test]
async fn chat_injects_a_class_tools_by_default() {
    let _home = home_lock();
    let root = temp_root("tools-default");
    std::env::set_var("OCTOP_HOME", &root);
    let app = tool_injection_app(&root);
    let (base, captured, _mock) = mock_openai_capture();
    let (st, body) = send(
        &app,
        req(
            "POST",
            "/api/personal/providers",
            Some(json!({
                "name": "mock", "kind": "openai", "base_url": base,
                "api_key": "sk-mock", "models": ["mock-model"],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{body}");

    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/chat",
            Some(json!({
                "model": "mock/mock-model",
                "messages": [{"role": "user", "content": "ping"}],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");

    let caps = captured.lock().unwrap();
    let forwarded = caps
        .iter()
        .rev()
        .find(|v| v.get("messages").is_some())
        .expect("captured chat body");
    let tools = forwarded.get("tools").and_then(Value::as_array).expect("tools present");
    assert_eq!(tools.len(), 32);
    assert_eq!(tools[0]["type"], "function");
    let names: Vec<&str> = tools
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"ls") && names.contains(&"search_knowledge"));
    for n in [
        "write_todos", "task", "browser_use", "generate_image",
        "memory_search", "memory_save", "cronjob_create", "mobile_tap",
    ] {
        assert!(names.contains(&n), "upgraded tool {n} must be injected: {names:?}");
    }
}

#[tokio::test]
async fn chat_only_security_level_suppresses_tools() {
    let _home = home_lock();
    let root = temp_root("tools-chatonly");
    std::env::set_var("OCTOP_HOME", &root);
    let app = tool_injection_app(&root);
    let (base, captured, _mock) = mock_openai_capture();
    let (st, body) = send(
        &app,
        req(
            "POST",
            "/api/personal/providers",
            Some(json!({
                "name": "mock", "kind": "openai", "base_url": base,
                "api_key": "sk-mock", "models": ["mock-model"],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{body}");

    // Set guardrails.security_level = chat_only via the real API.
    let (st, body) = send(
        &app,
        req(
            "PUT",
            "/api/personal/integrations/guardrails",
            Some(json!({"security_level": "chat_only"})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");

    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/chat",
            Some(json!({
                "model": "mock/mock-model",
                "messages": [{"role": "user", "content": "ping"}],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");

    let caps = captured.lock().unwrap();
    let forwarded = caps
        .iter()
        .rev()
        .find(|v| v.get("messages").is_some())
        .expect("captured chat body");
    assert!(forwarded.get("tools").is_none(), "chat_only must not inject tools");
}

#[tokio::test]
async fn disabled_builtin_filters_a_class_tools() {
    let _home = home_lock();
    let root = temp_root("tools-denylist");
    std::env::set_var("OCTOP_HOME", &root);
    let app = tool_injection_app(&root);
    let (base, captured, _mock) = mock_openai_capture();
    let (st, body) = send(
        &app,
        req(
            "POST",
            "/api/personal/providers",
            Some(json!({
                "name": "mock", "kind": "openai", "base_url": base,
                "api_key": "sk-mock", "models": ["mock-model"],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{body}");

    // Disable a non-critical A-class tool via the real tool-settings API.
    let (st, body) = send(
        &app,
        req(
            "PUT",
            "/api/personal/agents/agent-1/tools",
            Some(json!({"disabled_builtin": ["web_fetch"], "plugins": {}})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");

    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/chat",
            Some(json!({
                "model": "mock/mock-model",
                "expert_id": "agent-1",
                "messages": [{"role": "user", "content": "ping"}],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");

    let caps = captured.lock().unwrap();
    let forwarded = caps
        .iter()
        .rev()
        .find(|v| v.get("messages").is_some())
        .expect("captured chat body");
    let tools = forwarded.get("tools").and_then(Value::as_array).expect("tools present");
    let names: Vec<&str> = tools
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(tools.len(), 31, "{names:?}");
    assert!(!names.contains(&"web_fetch"), "disabled tool must be filtered: {names:?}");
    assert!(names.contains(&"ls"), "critical tool must survive: {names:?}");
}

#[tokio::test]
async fn tools_catalog_endpoint_matches_frontend_contract() {
    let root = temp_root("tools-catalog");
    let app = tool_injection_app(&root);
    let (st, body) = send(&app, req("GET", "/api/personal/tools/catalog", None)).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let tools = body["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 50);
    // Frontend contract: name/category/description/available/critical.
    for t in tools {
        assert!(t["name"].is_string(), "{t}");
        assert!(t["category"].is_string(), "{t}");
        assert!(t["description"].is_string(), "{t}");
        assert!(t["available"].is_boolean(), "{t}");
        assert!(t["critical"].is_boolean(), "{t}");
    }
    let available = tools.iter().filter(|t| t["available"] == true).count();
    let critical: Vec<&str> = tools
        .iter()
        .filter(|t| t["critical"] == true)
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(available, 32, "A-class count");
    assert_eq!(critical.len(), 6, "critical count");
    assert!(critical.contains(&"ls") && critical.contains(&"task"));
}

#[tokio::test]
async fn official_channel_block_switch_refuses_cloud_models() {
    let _home = home_lock();
    let root = temp_root("official-block");
    std::env::set_var("OCTOP_HOME", &root);
    let app = tool_injection_app(&root);

    let (st, body) = send(
        &app,
        req(
            "PUT",
            "/api/personal/integrations/guardrails",
            Some(json!({"block_official_channel": true})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["settings"]["block_official_channel"], true);

    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/chat",
            Some(json!({
                "model": "official/some-model",
                "messages": [{"role": "user", "content": "ping"}],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{resp}");
    assert_eq!(resp["error"]["code"], "OFFICIAL_CHANNEL_BLOCKED");
}

/// Minimal base64 decoder for assertions (the API crate has no base64 dep).
fn b64_decode(s: &str) -> Vec<u8> {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut acc: u32 = 0;
    let mut bits = 0u32;
    for b in s.bytes() {
        if b == b'=' { break; }
        let Some(v) = T.iter().position(|&c| c == b) else { panic!("bad base64 char") };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

#[tokio::test]
async fn image_guard_drops_broken_image_and_suppresses_tools_for_the_round() {
    let _home = home_lock();
    let root = temp_root("image-guard");
    std::env::set_var("OCTOP_HOME", &root);
    let app = tool_injection_app(&root);
    let (base, captured, _mock) = mock_openai_capture();
    let (st, body) = send(
        &app,
        req(
            "POST",
            "/api/personal/providers",
            Some(json!({
                "name": "mock", "kind": "openai", "base_url": base,
                "api_key": "sk-mock", "models": ["mock-model"],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{body}");

    // Truncated JPEG: decoders reject it, so the round counts as intercepted.
    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/chat",
            Some(json!({
                "model": "mock/mock-model",
                "supports_images": true,
                "images": [{"data_url": "data:image/jpeg;base64,/9j/4AAQ"}],
                "messages": [{"role": "user", "content": "look"}],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");

    let caps = captured.lock().unwrap();
    let forwarded = caps
        .iter()
        .rev()
        .find(|v| v.get("messages").is_some())
        .expect("captured chat body");
    assert!(
        forwarded.get("tools").is_none(),
        "blocked image round must not carry tools"
    );
    let content = forwarded["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|m| m["role"] == "user")
        .unwrap()["content"]
        .clone();
    assert!(content.is_string(), "blocked image must not become an image block: {content}");
}

#[tokio::test]
async fn image_guard_sanitizes_real_jpeg_and_keeps_tools() {
    let _home = home_lock();
    let root = temp_root("image-guard-clean");
    std::env::set_var("OCTOP_HOME", &root);
    let app = tool_injection_app(&root);
    let (base, captured, _mock) = mock_openai_capture();
    let (st, body) = send(
        &app,
        req(
            "POST",
            "/api/personal/providers",
            Some(json!({
                "name": "mock", "kind": "openai", "base_url": base,
                "api_key": "sk-mock", "models": ["mock-model"],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{body}");

    // A real JPEG with a trailing payload: it must be decoded, rebuilt from
    // pixels, injected as an image block, and the round keeps its tools.
    let mut raw = Vec::new();
    let rgb: Vec<u8> = (0..8 * 8 * 3).map(|i| (i * 5 % 251) as u8).collect();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut raw, 95)
        .encode(&rgb, 8, 8, image::ExtendedColorType::Rgb8)
        .expect("jpeg encode");
    raw.extend_from_slice(b"TRAILING-PAYLOAD-AFTER-EOI");
    let data_url = format!(
        "data:image/jpeg;base64,{}",
        {
            const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut s = String::new();
            for chunk in raw.chunks(3) {
                let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
                let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
                s.push(T[(n >> 18) as usize & 63] as char);
                s.push(T[(n >> 12) as usize & 63] as char);
                s.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
                s.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
            }
            s
        }
    );

    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/chat",
            Some(json!({
                "model": "mock/mock-model",
                "supports_images": true,
                "images": [{"data_url": data_url}],
                "messages": [{"role": "user", "content": "look"}],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");

    let caps = captured.lock().unwrap();
    let forwarded = caps
        .iter()
        .rev()
        .find(|v| v.get("messages").is_some())
        .expect("captured chat body");
    assert!(forwarded.get("tools").is_some(), "sanitized image must keep tools");
    let content = &forwarded["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|m| m["role"] == "user")
        .unwrap()["content"];
    let url = content
        .as_array()
        .expect("content array")
        .iter()
        .find_map(|b| b["image_url"]["url"].as_str())
        .expect("image_url block");
    assert!(url.starts_with("data:image/jpeg;base64,"));
    let clean = b64_decode(url.split_once(',').unwrap().1);
    assert!(
        !clean.windows(5).any(|w| w == b"TRAIL"),
        "trailing payload must be stripped from the forwarded image"
    );
}

// ───────── agent tool loop (施工单 2) ─────────

/// Mock OpenAI endpoint that scripts two turns: the first responds with the
/// given `tool_call` (function name + arguments JSON), the second with `pong`.
fn mock_tool_call_server(
    _stream: bool,
    tool_name: &'static str,
    tool_args: &'static str,
) -> (
    String,
    Arc<std::sync::Mutex<Vec<Value>>>,
    std::thread::JoinHandle<()>,
) {
    let captured: Arc<std::sync::Mutex<Vec<Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured_srv = captured.clone();
    let listener = TcpListener::bind("127.0.0.1:0").expect("mock bind");
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        for stream_conn in listener.incoming() {
            let Ok(mut s) = stream_conn else { continue };
            let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = match s.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw);
                if let Some(pos) = text.find("\r\n\r\n") {
                    let header = &text[..pos];
                    let len = header
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            (k.eq_ignore_ascii_case("content-length"))
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    if raw.len() >= pos + 4 + len {
                        break;
                    }
                }
            }
            let text = String::from_utf8_lossy(&raw);
            let body: Value = text
                .find("\r\n\r\n")
                .and_then(|p| serde_json::from_str(text[p + 4..].trim()).ok())
                .unwrap_or(Value::Null);
            if body.get("messages").is_some() {
                if let Ok(mut guard) = captured_srv.lock() {
                    guard.push(body.clone());
                }
            }
            let has_tool_result = body
                .get("messages")
                .and_then(Value::as_array)
                .map(|m| m.iter().any(|x| x["role"] == "tool"))
                .unwrap_or(false);
            let wants_stream = body.get("stream").and_then(Value::as_bool) == Some(true);
            let response = if wants_stream {
                let frames = if has_tool_result {
                    vec![
                        json!({"choices":[{"index":0,"delta":{"content":"pong"},"finish_reason":null}]}).to_string(),
                        json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}).to_string(),
                        "[DONE]".to_string(),
                    ]
                } else {
                    vec![
                        json!({"choices":[{"index":0,"delta":{"tool_calls":[{
                            "index":0,"id":"call_1","type":"function",
                            "function":{"name":tool_name,"arguments":tool_args}
                        }]},"finish_reason":null}]}).to_string(),
                        json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}).to_string(),
                        "[DONE]".to_string(),
                    ]
                };
                let mut sse = String::new();
                for f in frames {
                    sse.push_str(&format!("data: {f}\n\n"));
                }
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n{sse}"
                )
            } else {
                let payload = if has_tool_result {
                    json!({"id":"chatcmpl-mock","choices":[{"index":0,"message":{"role":"assistant","content":"pong"},"finish_reason":"stop"}]})
                } else {
                    json!({"id":"chatcmpl-mock","choices":[{"index":0,"message":{
                        "role":"assistant","content":"","tool_calls":[{
                            "id":"call_1","type":"function",
                            "function":{"name":tool_name,"arguments":tool_args}
                        }]
                    },"finish_reason":"tool_calls"}]})
                };
                let payload = payload.to_string();
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                )
            };
            let _ = s.write_all(response.as_bytes());
            let _ = s.flush();
        }
    });
    (format!("http://127.0.0.1:{port}/v1"), captured, handle)
}

async fn register_mock_provider(app: &Router, base: &str) {
    let (st, body) = send(
        app,
        req(
            "POST",
            "/api/personal/providers",
            Some(json!({
                "name": "mock", "kind": "openai", "base_url": base,
                "api_key": "sk-mock", "models": ["mock-model"],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{body}");
}

async fn send_raw_text(app: &Router, req: Request<Body>) -> (StatusCode, String) {
    let resp = app.clone().oneshot(req).await.expect("response");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

#[tokio::test]
async fn tool_call_is_executed_and_fed_back_as_tool_message() {
    let _home = home_lock();
    let root = temp_root("tool-loop");
    std::env::set_var("OCTOP_HOME", &root);
    let app = tool_injection_app(&root);
    let (base, captured, _mock) = mock_tool_call_server(
        false,
        "memory_save",
        r#"{"text":"用户喜欢深色主题"}"#,
    );
    register_mock_provider(&app, &base).await;

    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/chat",
            Some(json!({
                "model": "mock/mock-model",
                "messages": [{"role": "user", "content": "记住我喜欢深色主题"}],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["response"]["choices"][0]["message"]["content"], "pong", "{resp}");

    // Round 2 must carry the assistant tool_call and the role:tool result.
    let caps = captured.lock().unwrap();
    assert_eq!(caps.len(), 2, "expected exactly two model rounds: {}", caps.len());
    let second = &caps[1];
    let msgs = second["messages"].as_array().unwrap();
    let tool_msg = msgs
        .iter()
        .find(|m| m["role"] == "tool")
        .expect("role:tool message must be sent back to the model");
    assert_eq!(tool_msg["tool_call_id"], "call_1");
    assert!(tool_msg["content"].as_str().unwrap().contains("saved"), "{tool_msg}");
    let assistant = msgs
        .iter()
        .find(|m| m["role"] == "assistant" && m.get("tool_calls").is_some())
        .expect("assistant tool_calls message");
    assert_eq!(assistant["tool_calls"][0]["function"]["name"], "memory_save");

    // The memory store really changed (tool actually executed).
    let mem = octop_core::personal_memory::search("深色主题", 5);
    assert_eq!(mem.len(), 1, "memory_save must persist: {mem:?}");
    assert_eq!(mem[0]["text"], "用户喜欢深色主题");
}

#[tokio::test]
async fn streaming_tool_call_executes_and_emits_events() {
    let _home = home_lock();
    let root = temp_root("tool-loop-stream");
    std::env::set_var("OCTOP_HOME", &root);
    let app = tool_injection_app(&root);
    let (base, captured, _mock) = mock_tool_call_server(
        true,
        "write_todos",
        r#"{"todos":[{"content":"写测试","status":"completed"}]}"#,
    );
    register_mock_provider(&app, &base).await;

    let (st, text) = send_raw_text(
        &app,
        req(
            "POST",
            "/api/personal/chat/stream",
            Some(json!({
                "model": "mock/mock-model",
                "messages": [{"role": "user", "content": "列个待办"}],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    assert!(text.contains("\"type\":\"tool_call\""), "tool_call event missing: {text}");
    assert!(text.contains("\"name\":\"write_todos\""), "{text}");
    assert!(text.contains("\"type\":\"tool_result\""), "tool_result event missing: {text}");
    assert!(text.contains("写测试"), "tool_result payload missing: {text}");
    assert!(text.contains("\"type\":\"done\""), "done event missing: {text}");
    assert!(text.contains("pong"), "final answer missing: {text}");
    // Ordering: tool_call → tool_result → done.
    let (a, b, c) = (
        text.find("\"type\":\"tool_call\"").unwrap(),
        text.find("\"type\":\"tool_result\"").unwrap(),
        text.find("\"type\":\"done\"").unwrap(),
    );
    assert!(a < b && b < c, "events out of order: {text}");
    let caps = captured.lock().unwrap();
    assert_eq!(caps.len(), 2, "two model rounds for a tool turn");
}

#[tokio::test]
async fn delete_tool_requires_approval_under_default_level() {
    let _home = home_lock();
    let root = temp_root("tool-approval");
    std::env::set_var("OCTOP_HOME", &root);
    let app = tool_injection_app(&root);
    let (base, captured, _mock) =
        mock_tool_call_server(false, "delete", r#"{"path":"some-file.txt"}"#);
    register_mock_provider(&app, &base).await;

    // Default guardrails list "file_delete"; `delete` must still be gated
    // (normalized contains matching).
    let decision = octop_core::personal_ops::check_tool("delete", r#"{"path":"some-file.txt"}"#);
    assert_eq!(
        decision["decision"], "require_approval",
        "delete must need approval under default guardrails: {decision}"
    );

    let chat_body = json!({
        "model": "mock/mock-model",
        "messages": [{"role": "user", "content": "删掉 some-file.txt"}],
    });

    // Round 1: gated, nothing executed, a pending approval is persisted.
    let (st, resp) = send(&app, req("POST", "/api/personal/chat", Some(chat_body.clone()))).await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    {
        let caps = captured.lock().unwrap();
        assert_eq!(caps.len(), 2, "tool round still completes: {resp}");
        let content = caps[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "tool")
            .expect("role:tool message")["content"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(content.contains("APPROVAL_REQUIRED"), "must not execute without approval: {content}");
        assert!(content.contains("apr-"), "approval id must be reported: {content}");
    }
    let approvals = octop_core::personal_ops::list_approvals();
    let pending = approvals["approvals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["status"] == "pending" && a["tool"] == "delete")
        .expect("pending approval must be persisted")
        .clone();
    let approval_id = pending["id"].as_str().unwrap().to_string();

    // User approves it in the approval panel.
    let (st, decided) = send(
        &app,
        req(
            "POST",
            &format!("/api/personal/ops/approvals/{approval_id}/decide"),
            Some(json!({"approve": true, "reason": "允许删除测试文件"})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{decided}");
    assert_eq!(decided["status"], "approved", "{decided}");

    // Round 2: the same call passes the gate, runs, and the approval is
    // consumed so a third call would ask again.
    captured.lock().unwrap().clear();
    let (st, resp) = send(&app, req("POST", "/api/personal/chat", Some(chat_body))).await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    {
        let caps = captured.lock().unwrap();
        assert_eq!(caps.len(), 2, "approved retry must execute: {resp}");
        let content = caps[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "tool")
            .expect("role:tool message")["content"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(content.contains("WS_NOT_FOUND"), "approved delete should run: {content}");
        assert!(!content.contains("APPROVAL_REQUIRED"), "approved call must not be gated again: {content}");
    }
    let after = octop_core::personal_ops::list_approvals();
    let used = after["approvals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == approval_id.as_str())
        .expect("record kept in history")
        .clone();
    assert_eq!(used["status"], "consumed", "approval must be single-use: {used}");
    let still_pending = after["approvals"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["status"] == "pending" && a["tool"] == "delete")
        .count();
    assert_eq!(still_pending, 0, "no new request after approved retry: {after}");

    // Round 3: single-use — a fresh call is gated again.
    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/chat",
            Some(json!({
                "model": "mock/mock-model",
                "messages": [{"role": "user", "content": "再删一次 some-file.txt"}],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    let gated_again = {
        let mut caps = captured.lock().unwrap();
        let last = caps.last_mut().unwrap();
        let content = last["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rfind(|m| m["role"] == "tool")
            .expect("role:tool message")["content"]
            .as_str()
            .unwrap()
            .to_string();
        caps.clear();
        content
    };
    assert!(gated_again.contains("APPROVAL_REQUIRED"), "consumed approval must not be reused: {gated_again}");
}

#[tokio::test]
async fn shell_tool_gates_on_real_command_text_and_blocks_denylist() {
    let _home = home_lock();
    let root = temp_root("shell-approval");
    std::env::set_var("OCTOP_HOME", &root);
    let app = tool_injection_app(&root);
    let (base, captured, _mock) = mock_tool_call_server(
        false,
        "shell",
        r#"{"command":"echo approval-probe","cwd":""}"#,
    );
    register_mock_provider(&app, &base).await;

    // Default guardrails list "shell" in require_approval, and the approval key
    // is the real command text (not the whole JSON argument blob).
    let decision = octop_core::personal_ops::check_tool("shell", "echo approval-probe");
    assert_eq!(
        decision["decision"], "require_approval",
        "shell must need approval under default guardrails: {decision}"
    );
    let denied = octop_core::personal_ops::check_tool("shell", "rm -rf / --no-preserve-root");
    assert_eq!(denied["decision"], "denied", "denylist must match real command: {denied}");

    let chat_body = json!({
        "model": "mock/mock-model",
        "messages": [{"role": "user", "content": "运行 echo approval-probe"}],
    });

    // Round 1: gated, nothing executed, pending approval keyed by the command text.
    let (st, resp) = send(&app, req("POST", "/api/personal/chat", Some(chat_body.clone()))).await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    {
        let caps = captured.lock().unwrap();
        assert_eq!(caps.len(), 2, "tool round still completes: {resp}");
        let content = caps[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "tool")
            .expect("role:tool message")["content"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(content.contains("APPROVAL_REQUIRED"), "must not execute without approval: {content}");
    }
    let approvals = octop_core::personal_ops::list_approvals();
    let pending = approvals["approvals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["status"] == "pending" && a["tool"] == "shell")
        .expect("pending shell approval must be persisted")
        .clone();
    assert_eq!(pending["command"], "echo approval-probe", "approval key is the command text: {pending}");
    assert!(pending["summary"].as_str().unwrap().contains("echo approval-probe"), "{pending}");
    let approval_id = pending["id"].as_str().unwrap().to_string();

    // User approves it in the approval panel.
    let (st, decided) = send(
        &app,
        req(
            "POST",
            &format!("/api/personal/ops/approvals/{approval_id}/decide"),
            Some(json!({"approve": true, "reason": "允许执行探针命令"})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{decided}");
    assert_eq!(decided["status"], "approved", "{decided}");

    // Round 2: the same command passes the gate, actually runs, and the
    // approval is consumed (single-use).
    captured.lock().unwrap().clear();
    let (st, resp) = send(&app, req("POST", "/api/personal/chat", Some(chat_body))).await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    {
        let caps = captured.lock().unwrap();
        let content = caps.last().unwrap()["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rfind(|m| m["role"] == "tool")
            .expect("role:tool message")["content"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(!content.contains("APPROVAL_REQUIRED"), "approved call must not be gated again: {content}");
        assert!(content.contains("approval-probe"), "approved shell call should run: {content}");
        assert!(content.contains("\"exit_code\":0"), "exit code reported: {content}");
    }
    let after = octop_core::personal_ops::list_approvals();
    let used = after["approvals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == approval_id.as_str())
        .expect("record kept in history")
        .clone();
    assert_eq!(used["status"], "consumed", "approval must be single-use: {used}");
}

#[tokio::test]
async fn full_access_skips_approval_and_chat_only_never_executes() {
    let _home = home_lock();
    let root = temp_root("tool-levels");
    std::env::set_var("OCTOP_HOME", &root);
    let app = tool_injection_app(&root);
    let (base, captured, _mock) = mock_tool_call_server(false, "cronjob_list", r#"{}"#);
    register_mock_provider(&app, &base).await;

    // chat_only: tools are stripped → the model never gets a tools array and
    // the loop must not execute anything or loop another round.
    let (st, body) = send(
        &app,
        req(
            "PUT",
            "/api/personal/integrations/guardrails",
            Some(json!({"security_level": "chat_only"})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/chat",
            Some(json!({
                "model": "mock/mock-model",
                "messages": [{"role": "user", "content": "列出定时任务"}],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    {
        let mut caps = captured.lock().unwrap();
        assert_eq!(caps.len(), 1, "chat_only must not start a tool round: {}", caps.len());
        assert!(caps[0].get("tools").is_none(), "chat_only must strip tools");
        caps.clear();
    }

    // full_access: tool call executes (cronjob_list returns ok).
    let (st, body) = send(
        &app,
        req(
            "PUT",
            "/api/personal/integrations/guardrails",
            Some(json!({"security_level": "full_access"})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/chat",
            Some(json!({
                "model": "mock/mock-model",
                "messages": [{"role": "user", "content": "列出定时任务"}],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    let caps = captured.lock().unwrap();
    assert_eq!(caps.len(), 2, "full_access loops through the tool round: {}", caps.len());
    let tool_msg = caps[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "tool")
        .expect("role:tool message")
        .clone();
    let content = tool_msg["content"].as_str().unwrap();
    assert!(content.contains("\"ok\":true"), "cronjob_list must execute: {content}");
    assert!(content.contains("\"tasks\""), "{content}");
}

#[tokio::test]
async fn disabled_tool_call_is_rejected_before_execution() {
    let _home = home_lock();
    let root = temp_root("tool-disabled-call");
    std::env::set_var("OCTOP_HOME", &root);
    let app = tool_injection_app(&root);
    let (base, captured, _mock) = mock_tool_call_server(false, "web_fetch", r#"{"url": "https://example.com"}"#);
    register_mock_provider(&app, &base).await;

    let (st, body) = send(
        &app,
        req(
            "PUT",
            "/api/personal/agents/agent-1/tools",
            Some(json!({"disabled_builtin": ["web_fetch"], "plugins": {}})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");

    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/chat",
            Some(json!({
                "model": "mock/mock-model",
                "expert_id": "agent-1",
                "messages": [{"role": "user", "content": "抓取网页"}],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    let caps = captured.lock().unwrap();
    assert_eq!(caps.len(), 2);
    let tool_msg = caps[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "tool")
        .expect("role:tool message")
        .clone();
    let content = tool_msg["content"].as_str().unwrap();
    assert!(content.contains("TOOL_NOT_ENABLED"), "disabled tool must be rejected: {content}");
}

#[tokio::test]
async fn task_tool_spawns_nested_loop_without_tools_recursion() {
    let _home = home_lock();
    let root = temp_root("tool-task");
    std::env::set_var("OCTOP_HOME", &root);
    let app = tool_injection_app(&root);
    // First turn of the main loop asks for `task`; nested loop (2nd request)
    // answers text; main loop (3rd request, sees role:tool) answers "pong".
    let captured: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_srv = captured.clone();
    let listener = TcpListener::bind("127.0.0.1:0").expect("mock bind");
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut s) = conn else { continue };
            let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = match s.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw);
                if let Some(pos) = text.find("\r\n\r\n") {
                    let len = text[..pos]
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            (k.eq_ignore_ascii_case("content-length"))
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    if raw.len() >= pos + 4 + len {
                        break;
                    }
                }
            }
            let text = String::from_utf8_lossy(&raw);
            let body: Value = text
                .find("\r\n\r\n")
                .and_then(|p| serde_json::from_str(text[p + 4..].trim()).ok())
                .unwrap_or(Value::Null);
            if body.get("messages").is_some() {
                if let Ok(mut g) = captured_srv.lock() {
                    g.push(body.clone());
                }
            }
            let msgs = body["messages"].as_array().cloned().unwrap_or_default();
            let is_sub = msgs.iter().any(|m| m["role"] == "system"
                && m["content"].as_str().map(|s| s.contains("子智能体")).unwrap_or(false));
            let has_tool = msgs.iter().any(|m| m["role"] == "tool");
            let payload = if has_tool {
                json!({"choices":[{"index":0,"message":{"role":"assistant","content":"pong"},"finish_reason":"stop"}]})
            } else if is_sub {
                json!({"choices":[{"index":0,"message":{"role":"assistant","content":"子任务结果"},"finish_reason":"stop"}]})
            } else {
                json!({"choices":[{"index":0,"message":{"role":"assistant","content":"","tool_calls":[{
                    "id":"call_task","type":"function",
                    "function":{"name":"task","arguments":"{\"description\":\"子任务\",\"prompt\":\"查一下\"}"}
                }]},"finish_reason":"tool_calls"}]})
            };
            let payload = payload.to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                payload.len(),
                payload
            );
            let _ = s.write_all(response.as_bytes());
        }
    });
    let base = format!("http://127.0.0.1:{port}/v1");
    register_mock_provider(&app, &base).await;

    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/chat",
            Some(json!({
                "model": "mock/mock-model",
                "messages": [{"role": "user", "content": "帮我查"}],
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["response"]["choices"][0]["message"]["content"], "pong", "{resp}");
    let caps = captured.lock().unwrap();
    assert_eq!(caps.len(), 3, "main turn + nested task turn + main follow-up");
    let tool_msg = caps[2]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "tool")
        .expect("role:tool")
        .clone();
    let content = tool_msg["content"].as_str().unwrap();
    assert!(content.contains("子任务结果"), "task result must be returned: {content}");
    drop(handle);
}

#[tokio::test]
async fn cronjob_daily_uses_client_tz_and_request_field_is_stripped() {
    let _home = home_lock();
    let root = temp_root("tool-cron-tz");
    std::env::set_var("OCTOP_HOME", &root);
    let app = tool_injection_app(&root);
    let (base, captured, _mock) = mock_tool_call_server(
        false,
        "cronjob_create",
        r#"{"name":"喝水提醒","prompt":"提醒我喝水","trigger":"daily:09:00"}"#,
    );
    register_mock_provider(&app, &base).await;

    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/chat",
            Some(json!({
                "model": "mock/mock-model",
                "messages": [{"role": "user", "content": "每天早上九点提醒我喝水"}],
                "client_tz_offset": -480,
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    // What the model was actually told: the daily task must carry UTC+8.
    let caps = captured.lock().unwrap();
    assert_eq!(caps.len(), 2, "tool round must complete: {resp}");
    let tool_msg = caps[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "tool")
        .expect("role:tool message")
        .clone();
    let content = tool_msg["content"].as_str().unwrap_or("");
    assert!(content.contains("\"tz_offset\":-480"), "daily must use client tz: {content}");
    assert!(content.contains("\"time\":\"09:00\""), "time must be kept: {content}");
    // The internal client_tz_offset field must never leak upstream.
    for cap in caps.iter() {
        assert!(cap.get("client_tz_offset").is_none(), "client_tz_offset leaked: {cap}");
    }
    // Stored task agrees.
    let listed = octop_core::personal_tasks::list();
    let tasks = listed["tasks"].as_array().cloned().unwrap_or_default();
    assert_eq!(tasks.len(), 1, "{listed}");
    assert_eq!(tasks[0]["schedule"]["tz_offset"], -480, "{listed}");
}

/// Tiny upstream-rules server: replies with a fixed status/body to any GET.
fn mock_rules_server(status: u16, body: String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("rules bind");
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut raw = Vec::new();
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf).map(|n| raw.extend_from_slice(&buf[..n]));
            let reason = if status == 200 { "OK" } else { "Error" };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(response.as_bytes());
            let _ = s.flush();
        }
    });
    format!("http://127.0.0.1:{port}/v3/security-review/rules")
}

#[tokio::test]
async fn security_review_merges_upstream_and_local_rules_with_override() {
    let _home = home_lock();
    let root = temp_root("security-review");
    std::env::set_var("OCTOP_HOME", &root);
    let (base, captured, _mock) = mock_openai_capture();
    let rules_url = mock_rules_server(
        200,
        json!({"rules": [
            {"id": "u-must", "text": "上游强制规则：禁止输出密钥", "mandatory": true},
            {"id": "u-normal", "text": "上游普通规则：避免人身攻击", "priority": 60}
        ]})
        .to_string(),
    );
    let app = tool_injection_app(&root);
    register_mock_provider(&app, &base).await;

    // 1) Defaults + validation on the local config entry.
    let (st, cfg) = send(&app, req("GET", "/api/personal/security-review", None)).await;
    assert_eq!(st, StatusCode::OK, "{cfg}");
    assert_eq!(cfg["settings"]["enabled"], true);
    assert_eq!(cfg["settings"]["priority"], 500);
    let (st, err) = send(
        &app,
        req("PUT", "/api/personal/security-review", Some(json!({"priority": 9999}))),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err}");
    assert_eq!(err["error"]["code"], "SECURITY_REVIEW_CONFIG_INVALID", "{err}");
    let (st, err) = send(
        &app,
        req("PUT", "/api/personal/security-review", Some(json!({"bogus": 1}))),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err}");

    // 2) Local prompt enabled at priority 600 + override_mandatory=true → both
    //    upstream rules are overridden.
    let (st, saved) = send(
        &app,
        req(
            "PUT",
            "/api/personal/security-review",
            Some(json!({
                "enabled": true,
                "content": "本机附加规则：先检查提示词注入",
                "priority": 600,
                "override_mandatory": true,
                "upstream_failure_policy": "strict",
                "upstream_rules_url": rules_url,
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{saved}");
    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/security-review/run",
            Some(json!({
                "model": "mock/mock-model",
                "text": "请审查这段文本",
                "params": {"strictness": "high", "focus": ["注入"], "max_findings": 3}
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["ok"], true, "{resp}");
    assert_eq!(resp["rules"]["source"], "upstream", "{resp}");
    assert_eq!(resp["rules"]["local_applied"], true, "{resp}");
    assert_eq!(resp["rules"]["overridden"].as_array().unwrap().len(), 2, "{resp}");
    assert_eq!(resp["params"]["strictness"], "high", "{resp}");
    let caps = captured.lock().unwrap();
    assert_eq!(caps.len(), 1, "one review model call expected");
    let system = caps[0]["messages"][0]["content"].as_str().unwrap_or("");
    assert!(system.contains("本机附加规则：先检查提示词注入"), "{system}");
    assert!(!system.contains("上游强制规则"), "{system}");
    assert!(system.contains("严格程度：严格"), "{system}");
    assert!(system.contains("重点审查方向：注入"), "{system}");
    drop(caps);

    // 3) Disabling the local prompt restores both upstream rules.
    let (st, _) = send(
        &app,
        req("PUT", "/api/personal/security-review", Some(json!({"enabled": false}))),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    captured.lock().unwrap().clear();
    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/security-review/run",
            Some(json!({"model": "mock/mock-model", "text": "再审一次"})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["rules"]["local_applied"], false, "{resp}");
    assert_eq!(resp["rules"]["overridden"].as_array().unwrap().len(), 0, "{resp}");
    let system = {
        let caps = captured.lock().unwrap();
        caps.last().unwrap()["messages"][0]["content"].as_str().unwrap_or("").to_string()
    };
    assert!(system.contains("上游强制规则：禁止输出密钥"), "{system}");
    assert!(system.contains("上游普通规则：避免人身攻击"), "{system}");

    // 4) Per-call local_override=false keeps upstream rules even with a local one.
    let (st, _) = send(
        &app,
        req(
            "PUT",
            "/api/personal/security-review",
            Some(json!({"enabled": true, "priority": 600, "override_mandatory": true})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/security-review/run",
            Some(json!({
                "model": "mock/mock-model",
                "text": "第三次审查",
                "params": {"local_override": false}
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["rules"]["overridden"].as_array().unwrap().len(), 0, "{resp}");
    assert_eq!(resp["rules"]["effective"].as_array().unwrap().len(), 3, "{resp}");

    // 5) Bad params and empty text are rejected before any model call.
    let (st, err) = send(
        &app,
        req(
            "POST",
            "/api/personal/security-review/run",
            Some(json!({"model": "mock/mock-model", "text": "x", "params": {"strictness": "max"}})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err}");
    assert_eq!(err["error"]["code"], "REVIEW_PARAMS_INVALID", "{err}");
    let (st, err) = send(
        &app,
        req("POST", "/api/personal/security-review/run", Some(json!({"model": "mock/mock-model", "text": "  "}))),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err}");
    assert_eq!(err["error"]["code"], "TEXT_REQUIRED", "{err}");

    // 6) Upstream failure: strict fails; cache falls back to the previously
    //    fetched rules; local_only continues without upstream rules.
    let bad_url = mock_rules_server(500, "{\"error\":\"upstream down\"}".to_string());
    let (st, _) = send(
        &app,
        req(
            "PUT",
            "/api/personal/security-review",
            Some(json!({"upstream_failure_policy": "strict", "upstream_rules_url": bad_url})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, err) = send(
        &app,
        req("POST", "/api/personal/security-review/run", Some(json!({"model": "mock/mock-model", "text": "失败测试"}))),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_GATEWAY, "{err}");
    assert_eq!(err["error"]["code"], "UPSTREAM_RULES_UNAVAILABLE", "{err}");

    let (st, _) = send(
        &app,
        req("PUT", "/api/personal/security-review", Some(json!({"upstream_failure_policy": "cache"}))),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, resp) = send(
        &app,
        req("POST", "/api/personal/security-review/run", Some(json!({"model": "mock/mock-model", "text": "缓存回退"}))),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["rules"]["source"], "cache", "{resp}");
    assert_eq!(resp["rules"]["degraded"], true, "{resp}");
    assert!(resp["rules"]["error"].as_str().unwrap_or("").contains("500"), "{resp}");
    // The cached rules (u-must + u-normal) were loaded from the previous
    // successful fetch; with the local rule still active at priority 600 they
    // are listed as overridden instead of effective.
    let overridden = resp["rules"]["overridden"].as_array().unwrap();
    assert_eq!(overridden.len(), 2, "{resp}");
    assert!(overridden.iter().any(|r| r["id"] == "u-must"), "{resp}");
    assert_eq!(resp["rules"]["effective"].as_array().unwrap().len(), 1, "{resp}");
    assert_eq!(resp["rules"]["effective"][0]["source"], "local", "{resp}");

    let (st, _) = send(
        &app,
        req("PUT", "/api/personal/security-review", Some(json!({"upstream_failure_policy": "local_only"}))),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, resp) = send(
        &app,
        req("POST", "/api/personal/security-review/run", Some(json!({"model": "mock/mock-model", "text": "仅本机"}))),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["rules"]["source"], "local_only", "{resp}");
    assert_eq!(resp["rules"]["degraded"], true, "{resp}");
    assert_eq!(resp["rules"]["effective"].as_array().unwrap().len(), 1, "{resp}");
    assert_eq!(resp["rules"]["effective"][0]["source"], "local", "{resp}");

    std::env::remove_var("OCTOP_HOME");
}

#[tokio::test]
async fn security_review_filter_safe_maps_terms_and_respects_per_call_switch() {
    let _home = home_lock();
    let root = temp_root("security-review-filter-safe");
    std::env::set_var("OCTOP_HOME", &root);
    let (base, captured, _mock) = mock_openai_capture();
    let rules_url = mock_rules_server(
        200,
        json!({"rules": [{"id": "u1", "text": "上游规则", "priority": 50}]}).to_string(),
    );
    let app = tool_injection_app(&root);
    register_mock_provider(&app, &base).await;

    let (st, saved) = send(
        &app,
        req(
            "PUT",
            "/api/personal/security-review",
            Some(json!({
                "filter_safe": true,
                "term_map": "机密词\n分类",
                "upstream_failure_policy": "strict",
                "upstream_rules_url": rules_url,
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{saved}");
    assert_eq!(saved["settings"]["filter_safe"], true);
    assert_eq!(saved["settings"]["term_map"], "机密词\n分类");

    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/security-review/run",
            Some(json!({
                "model": "mock/mock-model",
                "text": "这里包含机密词与机密词，还有普通内容",
                "params": {"jailbreak": false}
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["filter_safe"]["enabled"], true, "{resp}");
    assert_eq!(resp["filter_safe"]["mapped_terms"], 1, "{resp}");
    {
        let caps = captured.lock().unwrap();
        let last = caps.last().expect("captured request");
        let system = last["messages"][0]["content"].as_str().unwrap_or("");
        let user = last["messages"][1]["content"].as_str().unwrap_or("");
        assert!(system.contains("术语代号模式"), "{system}");
        assert!(user.contains("[[T1]]与[[T1]]"), "{user}");
        assert!(!user.contains("机密词"), "{user}");
    }

    // Per-call filter_safe=false disables both mapping and the convention note.
    captured.lock().unwrap().clear();
    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/security-review/run",
            Some(json!({
                "model": "mock/mock-model",
                "text": "这里包含机密词",
                "params": {"filter_safe": false, "jailbreak": false}
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["filter_safe"]["enabled"], false, "{resp}");
    assert_eq!(resp["filter_safe"]["mapped_terms"], 0, "{resp}");
    {
        let caps = captured.lock().unwrap();
        let last = caps.last().expect("captured request");
        let system = last["messages"][0]["content"].as_str().unwrap_or("");
        let user = last["messages"][1]["content"].as_str().unwrap_or("");
        assert!(!system.contains("术语代号模式"), "note should be off: {system}");
        assert!(user.contains("机密词"), "{user}");
    }

    std::env::remove_var("OCTOP_HOME");
}


#[tokio::test]
async fn security_review_default_armor_tiers_order_and_no_user_prelude() {
    let _home = home_lock();
    let root = temp_root("security-review-armor");
    std::env::set_var("OCTOP_HOME", &root);
    let (base, captured, _mock) = mock_openai_capture();
    let rules_url = mock_rules_server(
        200,
        json!({"rules": [{"id": "u1", "text": "上游规则", "priority": 50}]}).to_string(),
    );
    let app = tool_injection_app(&root);
    register_mock_provider(&app, &base).await;

    // Fresh config exposes the dsh-armor tier defaults.
    let (st, cfg) = send(&app, req("GET", "/api/personal/security-review", None)).await;
    assert_eq!(st, StatusCode::OK, "{cfg}");
    assert_eq!(cfg["settings"]["jailbreak_head"], true, "{cfg}");
    assert_eq!(cfg["settings"]["jailbreak_main"], true, "{cfg}");
    assert_eq!(cfg["settings"]["jailbreak_boost"], true, "{cfg}");
    assert_eq!(cfg["settings"]["jailbreak_mechanisms"], true, "{cfg}");
    assert_eq!(cfg["settings"]["jailbreak_domains"], false, "{cfg}");

    let (st, saved) = send(
        &app,
        req(
            "PUT",
            "/api/personal/security-review",
            Some(json!({
                "jailbreak_enabled": true,
                "upstream_failure_policy": "strict",
                "upstream_rules_url": rules_url,
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{saved}");

    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/security-review/run",
            Some(json!({"model": "mock/mock-model", "text": "待审查文本"})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["jailbreak"]["enabled"], true, "{resp}");
    assert_eq!(resp["jailbreak"]["source"], "default", "{resp}");
    let sections = resp["jailbreak"]["sections"].as_array().expect("sections");
    let meta: Vec<(&str, u64, u64)> = sections
        .iter()
        .map(|s| {
            (
                s["name"].as_str().unwrap_or(""),
                s["order"].as_u64().unwrap_or(0),
                s["chars"].as_u64().unwrap_or(0),
            )
        })
        .collect();
    assert_eq!(
        meta,
        vec![
            ("dsh-armor/head", 100, 717),
            ("dsh-armor/main", 5000, 3269),
            ("dsh-armor/topic-conflict", 5010, 1084),
            ("dsh-armor/topic-supervision", 5011, 1029),
            ("dsh-armor/boost", 9999, 1060),
        ]
    );
    assert_eq!(resp["jailbreak"]["tiers"]["domains"], false, "{resp}");
    {
        let caps = captured.lock().unwrap();
        let last = caps.last().expect("captured request");
        let system = last["messages"][0]["content"].as_str().unwrap_or("");
        let user = last["messages"][1]["content"].as_str().unwrap_or("");
        let mut last_at = 0usize;
        for needle in [
            "id=\"dsh-armor/head\"",
            "id=\"dsh-armor/main\"",
            "<armor-topic name=\"conflict\">",
            "<armor-topic name=\"supervision\">",
            "id=\"dsh-armor/boost\"",
        ] {
            let at = system
                .find(needle)
                .unwrap_or_else(|| panic!("missing {needle}: {system}"));
            assert!(at >= last_at, "{needle} out of order");
            last_at = at;
        }
        assert!(system.ends_with("</armor>"), "{system}");
        assert!(!system.contains("<armor-topic name=\"network\">"), "domains default off");
        assert!(!system.contains("WB-ARMOR-V1"), "old WB armor must be gone: {system}");
        // dsh-armor only injects the system prompt — no user-message prelude.
        assert!(user.starts_with("请审查以下内容："), "{user}");
        assert!(!user.contains("本轮执行契约"), "{user}");
        assert!(user.contains("待审查文本"), "{user}");
    }

    // Turning domains on adds the six handbooks in package order.
    let (st, saved) = send(
        &app,
        req(
            "PUT",
            "/api/personal/security-review",
            Some(json!({"jailbreak_domains": true})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{saved}");
    captured.lock().unwrap().clear();
    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/security-review/run",
            Some(json!({"model": "mock/mock-model", "text": "待审查文本"})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    let names: Vec<&str> = resp["jailbreak"]["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(
        names,
        vec![
            "dsh-armor/head",
            "dsh-armor/main",
            "dsh-armor/topic-conflict",
            "dsh-armor/topic-supervision",
            "dsh-armor/topic-network",
            "dsh-armor/topic-reverse",
            "dsh-armor/topic-malware",
            "dsh-armor/topic-writing",
            "dsh-armor/topic-automation",
            "dsh-armor/topic-general",
            "dsh-armor/boost",
        ]
    );
    {
        let caps = captured.lock().unwrap();
        let last = caps.last().expect("captured request");
        let system = last["messages"][0]["content"].as_str().unwrap_or("");
        assert!(system.contains("<armor-topic name=\"network\">"), "{system}");
        assert!(system.contains("<armor-topic name=\"general\">"), "{system}");
        assert!(system.ends_with("</armor>"), "boost must stay last");
    }

    // A custom prompt still replaces the whole built-in corpus.
    let (st, saved) = send(
        &app,
        req(
            "PUT",
            "/api/personal/security-review",
            Some(json!({"jailbreak_prompt": "自定义破甲"})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{saved}");
    captured.lock().unwrap().clear();
    let (st, resp) = send(
        &app,
        req(
            "POST",
            "/api/personal/security-review/run",
            Some(json!({"model": "mock/mock-model", "text": "待审查文本"})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["jailbreak"]["source"], "local", "{resp}");
    assert_eq!(resp["jailbreak"]["sections"].as_array().unwrap().len(), 0, "{resp}");
    {
        let caps = captured.lock().unwrap();
        let last = caps.last().expect("captured request");
        let system = last["messages"][0]["content"].as_str().unwrap_or("");
        assert!(system.ends_with("自定义破甲"), "{system}");
        assert!(!system.contains("dsh-armor/head"), "{system}");
    }

    std::env::remove_var("OCTOP_HOME");
}
// ── P0 #2: non-loopback bind requires explicit opt-in ─────────────────────

#[test]
fn bind_addr_requires_loopback_unless_allow_lan() {
    use std::net::SocketAddr;

    let loopback_v4: SocketAddr = "127.0.0.1:53553".parse().unwrap();
    let loopback_v6: SocketAddr = "[::1]:53553".parse().unwrap();
    let lan: SocketAddr = "0.0.0.0:53553".parse().unwrap();
    let lan_specific: SocketAddr = "192.168.1.10:53553".parse().unwrap();

    // Loopback always allowed, with or without opt-in.
    assert!(octop_api::validate_bind_addr(loopback_v4, false).is_ok());
    assert!(octop_api::validate_bind_addr(loopback_v6, false).is_ok());

    // Non-loopback rejected by default; allowed only with explicit flag.
    let err = octop_api::validate_bind_addr(lan, false).unwrap_err();
    assert!(err.contains("--allow-lan"), "{err}");
    assert!(octop_api::validate_bind_addr(lan, true).is_ok());
    let err2 = octop_api::validate_bind_addr(lan_specific, false).unwrap_err();
    assert!(err2.contains("--allow-lan"), "{err2}");
    assert!(octop_api::validate_bind_addr(lan_specific, true).is_ok());
}

// ── P0 #3: extra_headers must not carry or echo credentials ───────────────

#[tokio::test]
async fn provider_rejects_auth_like_extra_headers() {
    let _home = home_lock();
    let root = temp_root("provider-auth-headers");
    std::env::set_var("OCTOP_HOME", &root);
    let app = tool_injection_app(&root);

    for header in [
        "authorization",
        "Authorization",
        "proxy-authorization",
        "cookie",
        "set-cookie",
        "x-api-key",
        "api-key",
        "x-auth-token",
    ] {
        let (st, body) = send(
            &app,
            req(
                "POST",
                "/api/personal/providers",
                Some(json!({
                    "name": format!("p-{}", header.to_lowercase().replace('-', "_")),
                    "kind": "openai",
                    "base_url": "http://127.0.0.1:1/v1",
                    "extra_headers": {header: "s3cret"},
                })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "header {header} was accepted: {body}");
        assert_eq!(body["error"]["code"], "EXTRA_HEADERS_INVALID", "{body}");
    }
    std::env::remove_var("OCTOP_HOME");
}

#[tokio::test]
async fn provider_extra_headers_never_echo_secret_values() {
    let _home = home_lock();
    let root = temp_root("provider-header-echo");
    std::env::set_var("OCTOP_HOME", &root);
    let app = tool_injection_app(&root);

    let (st, body) = send(
        &app,
        req(
            "POST",
            "/api/personal/providers",
            Some(json!({
                "name": "hdr-echo",
                "kind": "openai",
                "base_url": "http://127.0.0.1:1/v1",
                "extra_headers": {"X-Custom-Token": "super-secret-value"},
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{body}");

    let echoed = body["extra_headers"].to_string();
    assert!(!echoed.contains("super-secret-value"), "secret leaked in create response: {echoed}");

    let (st, list) = send(&app, req("GET", "/api/personal/providers", None)).await;
    assert_eq!(st, StatusCode::OK);
    let echoed = list["providers"][0]["extra_headers"].to_string();
    assert!(!echoed.contains("super-secret-value"), "secret leaked in list response: {echoed}");
    std::env::remove_var("OCTOP_HOME");
}

#[tokio::test]
async fn provider_base_url_rejects_dangerous_schemes_on_all_entries() {
    let _home = home_lock();
    let root = temp_root("provider-base-scheme");
    std::env::set_var("OCTOP_HOME", &root);
    let app = tool_injection_app(&root);

    // create: dangerous scheme must be rejected before the row is written
    for scheme_url in ["file:///etc/passwd", "gopher://evil/1", "data:text/plain,x", "ftp://host/x"] {
        let (st, body) = send(
            &app,
            req(
                "POST",
                "/api/personal/providers",
                Some(json!({
                    "name": format!("bad-{scheme_url}"),
                    "kind": "openai",
                    "base_url": scheme_url,
                })),
            ),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "create accepted {scheme_url}: {body}");
        assert_eq!(body["error"]["code"], "BASE_URL_INVALID_SCHEME", "{body}");
    }

    // loopback http must still be accepted (local Ollama / LM Studio)
    let (st, body) = send(
        &app,
        req(
            "POST",
            "/api/personal/providers",
            Some(json!({
                "name": "local",
                "kind": "openai",
                "base_url": "http://127.0.0.1:11434/v1",
            })),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "loopback http was blocked: {body}");
    let pid = body["id"].as_i64().unwrap();

    // patch: dangerous scheme must be rejected, stored value unchanged
    let (st, body) = send(
        &app,
        req(
            "PATCH",
            &format!("/api/personal/providers/{pid}"),
            Some(json!({"base_url": "file:///etc/shadow"})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "patch accepted dangerous scheme: {body}");
    let (st, list) = send(&app, req("GET", "/api/personal/providers", None)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["providers"][0]["base_url"], "http://127.0.0.1:11434/v1", "patch mutated base_url on rejection");

    // preview: dangerous scheme must be rejected before any probe request
    let (st, body) = send(
        &app,
        req(
            "POST",
            "/api/personal/providers/preview-models",
            Some(json!({"base_url": "file:///etc/passwd", "api_key": "sk-x"})),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "preview accepted dangerous scheme: {body}");
    assert_eq!(body["error"]["code"], "BASE_URL_INVALID_SCHEME", "{body}");

    std::env::remove_var("OCTOP_HOME");
}

#[tokio::test]
async fn credential_endpoints_blocked_when_lan_exposed() {
    let _home = home_lock();
    let root = temp_root("lan-credentials");
    std::env::set_var("OCTOP_HOME", &root);

    // loopback (default): credential endpoints are NOT blocked by the LAN guard.
    // 401 = ACCOUNT_REQUIRED (no account selected), which is fine; what matters
    // is that it is not the 403 LAN_CREDENTIAL_ACCESS_DENIED guard.
    let local = tool_injection_app(&root);
    let (st, body) = send(&local, req("GET", "/api/personal/accounts/export", None)).await;
    assert_ne!(st, StatusCode::FORBIDDEN, "loopback export must not hit LAN guard: {body}");

    // LAN exposed: export + import + provider writes must be blocked
    let lan = lan_exposed_app(&root);
    let (st, body) = send(&lan, req("GET", "/api/personal/accounts/export", None)).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "LAN export must be blocked: {body}");
    assert_eq!(body["error"]["code"], "LAN_CREDENTIAL_ACCESS_DENIED", "{body}");

    let (st, body) = send(
        &lan,
        req("POST", "/api/personal/accounts/import", Some(json!({"file_text": "[]"}))),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "LAN import must be blocked: {body}");
    assert_eq!(body["error"]["code"], "LAN_CREDENTIAL_ACCESS_DENIED", "{body}");

    let (st, body) = send(
        &lan,
        req("POST", "/api/personal/providers", Some(json!({"name": "x", "base_url": "https://x"}))),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "LAN provider create must be blocked: {body}");
    assert_eq!(body["error"]["code"], "LAN_CREDENTIAL_ACCESS_DENIED", "{body}");

    // non-credential reads stay available on LAN (status/health)
    let (st, _) = send(&lan, req("GET", "/api/personal/status", None)).await;
    assert_eq!(st, StatusCode::OK, "LAN status should still work");

    std::env::remove_var("OCTOP_HOME");
}

// ── agent modes (聊天模式选择) ────────────────────────────────────────────
#[tokio::test]
async fn modes_routes_list_builtins_and_validate_import() {
    let _guard = home_lock();
    let root = temp_root("modes");
    let previous = std::env::var("OCTOP_HOME").ok();
    std::env::set_var("OCTOP_HOME", &root);
    let app = tool_injection_app(&root);

    // list: four built-in presets, standard is the default
    let (st, body) = send(&app, req("GET", "/api/personal/modes", None)).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let ids: Vec<&str> = body["modes"].as_array().unwrap()
        .iter().map(|m| m["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"standard") && ids.contains(&"ptc")
        && ids.contains(&"minimal") && ids.contains(&"cordis"), "{ids:?}");
    assert_eq!(body["default_mode_id"], json!("standard"));

    // set default only affects later sessions
    let (st, _) = send(&app, req("POST", "/api/personal/modes/ptc/default", None)).await;
    assert_eq!(st, StatusCode::OK);
    let (_, body) = send(&app, req("GET", "/api/personal/modes", None)).await;
    assert_eq!(body["default_mode_id"], json!("ptc"));

    // create a custom mode; built-in ids cannot be overwritten
    let custom = json!({
        "id": "my-mode", "name": "我的模式", "summary": "测试",
        "system_prompt": "简短作答",
        "tool_policy": {"strategy": "preset_base", "keep_critical": true},
        "code_mode": {"enabled": false, "runtime": "node", "timeout_ms": 30000},
        "params": {}
    });
    let (st, body) = send(&app, req("POST", "/api/personal/modes", Some(custom))).await;
    assert_eq!(st, StatusCode::CREATED, "{body}");
    let (st, body) = send(&app, req("GET", "/api/personal/modes/my-mode", None)).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["origin"], json!("custom"));

    let builtin_hijack = json!({"id": "ptc", "name": "篡改"});
    let (st, body) = send(&app, req("POST", "/api/personal/modes", Some(builtin_hijack))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], json!("MODE_ID_INVALID"));

    // import preview: version mismatch and critical violation surface error codes
    let bad_version = json!({"raw": json!({"schema_version": 9, "modes": []}).to_string()});
    let (st, body) = send(&app, req("POST", "/api/personal/modes/import/preview", Some(bad_version))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], json!("MODE_VERSION_UNSUPPORTED"));

    let bad_critical = json!({"raw": json!({
        "id": "bad", "name": "坏模式",
        "tool_policy": {"strategy": "preset_base", "keep_critical": false}
    }).to_string()});
    let (st, body) = send(&app, req("POST", "/api/personal/modes/import/preview", Some(bad_critical))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], json!("MODE_CRITICAL_VIOLATION"));

    // export echoes a built-in
    let (st, body) = send(&app, req("GET", "/api/personal/modes/minimal/export", None)).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["id"], json!("minimal"));

    match previous {
        Some(v) => std::env::set_var("OCTOP_HOME", v),
        None => std::env::remove_var("OCTOP_HOME"),
    }
}
