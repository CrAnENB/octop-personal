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
use std::sync::Arc;
use tower::ServiceExt;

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
fn mock_openai() -> (String, std::thread::JoinHandle<()>) {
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
    (format!("http://127.0.0.1:{port}/v1"), handle)
}

#[tokio::test]
async fn personal_edition_account_providers_and_no_admin() {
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
