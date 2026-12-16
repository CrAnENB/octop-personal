//! Personal-edition HTTP tests: local account selection, third-party model
//! add/use, and the absence of administrator routes.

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
use std::path::PathBuf;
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
    assert_eq!(cat::catalog().len(), 47);
    assert_eq!(cat::available_tools().len(), 10);
    assert_eq!(cat::unavailable_tool_names().len(), 37);
    assert_eq!(
        cat::critical_tools(),
        &["ls", "read_file", "glob", "grep", "write_todos", "task"]
    );
    let a_names: Vec<&str> = cat::available_tools().iter().map(|t| t.name).collect();
    for n in [
        "ls", "read_file", "write_file", "edit_file", "delete", "glob", "grep",
        "current_time", "web_fetch", "search_knowledge",
    ] {
        assert!(a_names.contains(&n), "missing A-class tool {n}");
    }
    for t in cat::available_tools() {
        assert_eq!(t.input_schema["type"], "object", "{} schema", t.name);
        assert!(t.input_schema.get("properties").is_some(), "{}", t.name);
        assert!(t.input_schema.get("required").is_some(), "{}", t.name);
    }
    let wire = cat::openai_tools(&cat::available_tools());
    assert_eq!(wire.as_array().unwrap().len(), 10);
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

fn tool_injection_app(root: &PathBuf) -> Router {
    let db = Database::open_in_memory().expect("memory db");
    let state =
        Arc::new(AppState::with_root(db, OctopConfig::default(), root.clone()).expect("state"));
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
    assert_eq!(tools.len(), 10);
    assert_eq!(tools[0]["type"], "function");
    let names: Vec<&str> = tools
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"ls") && names.contains(&"search_knowledge"));
    assert!(!names.iter().any(|n| *n == "task"), "B-class task must not be injected");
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
    assert_eq!(tools.len(), 9, "{names:?}");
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
    assert_eq!(tools.len(), 47);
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
    assert_eq!(available, 10, "A-class count");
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
        .filter(|m| m["role"] == "user")
        .last()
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
        .filter(|m| m["role"] == "user")
        .last()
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
