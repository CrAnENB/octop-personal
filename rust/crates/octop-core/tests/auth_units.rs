//! Parity vectors for the SSO / LDAP / agent-access units ported from
//! `octop.infra.auth.{sso,ldap,agent_access}`. Expected values come from running
//! the Python modules directly (see conversation log).

use octop_core::auth::agent_access;
use octop_core::auth::ldap::throttle::LdapBindThrottle;
use octop_core::auth::sso::{crypto, discovery, pkce, public_base, redirect_after};
use octop_core::auth::tokens;
use octop_core::crypto::fernet::PURPOSE_SSO;
use octop_core::crypto::secrets_store::{SecretStore, SqliteSecretRepo};
use octop_core::db::{self, Database};
use octop_core::users::manager::{CreateUser, UserManager};
use octop_core::config::OctopConfig;
use serde_json::json;

// ───────────────────────────── sso::redirect_after ─────────────────────────────

#[test]
fn redirect_after_vectors() {
    let cases: &[(Option<&str>, &str)] = &[
        (None, "/chat"),
        (Some(""), "/chat"),
        (Some("chat"), "/chat"),
        (Some("/ok"), "/ok"),
        (Some("/chat?x=1#f"), "/chat?x=1#f"),
        (Some("//evil.com"), "/chat"),
        (Some("/a\\b"), "/chat"),
        (Some("/x://y"), "/chat"),
        (Some("http://x"), "/chat"),
        (Some("/\n/evil.test"), "/chat"),
        (Some("/a\tb"), "/chat"),
        (Some("/ok/../x"), "/ok/../x"),
        (Some("/%2f%2fevil"), "/%2f%2fevil"),
    ];
    for (input, want) in cases {
        assert_eq!(redirect_after::sanitize_redirect_after(*input), *want, "input={input:?}");
    }
    assert_eq!(
        redirect_after::sanitize_redirect_after_with_default(Some("bad"), "/home"),
        "/home"
    );
}

// ───────────────────────────── sso::public_base ─────────────────────────────

#[test]
fn public_base_vectors() {
    assert_eq!(public_base::oidc_callback_path(), "/api/auth/oidc/callback");
    assert_eq!(public_base::oauth_callback_path(), "/api/auth/oauth/callback");

    assert_eq!(
        public_base::build_redirect_uri("https://x.com", public_base::oidc_callback_path()),
        "https://x.com/api/auth/oidc/callback"
    );
    assert_eq!(
        public_base::build_redirect_uri("https://x.com/", public_base::oidc_callback_path()),
        "https://x.com/api/auth/oidc/callback"
    );
    assert_eq!(
        public_base::build_redirect_uri("https://x.com///", "cb"),
        "https://x.com/cb"
    );
    assert_eq!(
        public_base::build_redirect_uri("https://x.com/base", "/cb"),
        "https://x.com/base/cb"
    );

    let ok: &[(Option<&str>, Option<&str>)] = &[
        (None, None),
        (Some(""), None),
        (Some("   "), None),
        (Some("https://example.com"), Some("https://example.com")),
        (Some("https://example.com/"), Some("https://example.com")),
        (Some("https://example.com:8443"), Some("https://example.com:8443")),
        (Some("http://example.com"), Some("http://example.com")),
        (Some("HTTPS://Example.com"), Some("https://Example.com")),
    ];
    for (input, want) in ok {
        assert_eq!(
            public_base::parse_strict_origin(*input).unwrap(),
            want.map(str::to_string),
            "input={input:?}"
        );
    }
    for bad in [
        "ftp://example.com",
        "https://user@example.com",
        "https://example.com/path",
        "https://example.com?q=1",
        "https://example.com#f",
        "example.com",
        "https://",
    ] {
        assert_eq!(
            public_base::parse_strict_origin(Some(bad)).unwrap_err(),
            "dashboard_origin must be an origin (scheme + host)",
            "input={bad}"
        );
    }
}

// ───────────────────────────── sso::pkce ─────────────────────────────

#[test]
fn pkce_vectors() {
    // base64.urlsafe_b64encode(sha256(b"abc")).rstrip("=")
    assert_eq!(
        pkce::pkce_challenge("abc"),
        "ungWv48Bz-pBQUDeXa4iI7ADYaOWF3qctBD_YfIAFa0"
    );
    let (verifier, challenge) = pkce::new_pkce_pair().unwrap();
    assert_eq!(verifier.len(), 86, "token_urlsafe(64) length");
    assert!(verifier
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    assert_eq!(challenge.len(), 43);
    assert_eq!(pkce::pkce_challenge(&verifier), challenge);
}

// ───────────────────────────── sso::crypto ─────────────────────────────

#[test]
fn sso_crypto_roundtrip_uses_sso_purpose_key() {
    let repo = SqliteSecretRepo::from_connection(
        rusqlite::Connection::open_in_memory().unwrap(),
    );
    repo.ensure_schema().unwrap();
    let blob = crypto::encrypt_secret(&repo, "client-secret-xyz").unwrap();
    assert!(std::str::from_utf8(&blob).unwrap().starts_with("gAAAAA"));
    let key = repo.get(PURPOSE_SSO).unwrap();
    assert!(key.is_some(), "sso_fernet key must be created on first use");
    assert_eq!(repo.get("jwt").unwrap(), None);
    assert_eq!(
        crypto::decrypt_secret(&repo, &blob).unwrap(),
        "client-secret-xyz"
    );
}

// ───────────────────────────── sso::discovery ─────────────────────────────

#[test]
fn discovery_url_validation_and_cache() {
    assert_eq!(
        discovery::discovery_url("https://idp.example.com/"),
        "https://idp.example.com/.well-known/openid-configuration"
    );
    let good = json!({"issuer": "https://idp.example.com", "authorization_endpoint": "https://idp.example.com/auth"});
    let bad = json!({"issuer": "https://evil.example.com"});
    assert!(discovery::validate_discovery("https://idp.example.com/", &good).is_ok());
    assert_eq!(
        discovery::validate_discovery("https://idp.example.com", &bad).unwrap_err(),
        "OIDC discovery issuer does not match configured issuer"
    );
    assert_eq!(
        discovery::validate_discovery("https://idp.example.com", &json!({})).unwrap_err(),
        "OIDC discovery issuer does not match configured issuer"
    );

    let mut cache = discovery::DiscoveryCache::new();
    let calls = std::cell::Cell::new(0usize);
    let mut fetch = |issuer: &str| -> Result<serde_json::Value, String> {
        calls.set(calls.get() + 1);
        assert_eq!(issuer, "https://idp.example.com");
        Ok(good.clone())
    };
    // first call fetches and caches
    assert!(cache.get("https://idp.example.com/", 1000.0, &mut fetch).is_ok());
    assert_eq!(calls.get(), 1);
    // still fresh within TTL (3600s)
    assert!(cache.get("https://idp.example.com", 4599.0, &mut fetch).is_ok());
    assert_eq!(calls.get(), 1);
    // expired → refetch
    assert!(cache.get("https://idp.example.com/", 4600.0, &mut fetch).is_ok());
    assert_eq!(calls.get(), 2);
    // invalidate → refetch
    cache.invalidate("https://idp.example.com/");
    assert!(cache.get("https://idp.example.com", 4601.0, &mut fetch).is_ok());
    assert_eq!(calls.get(), 3);

    // mismatched issuer is rejected and NOT cached
    let mut bad_fetch = |_: &str| -> Result<serde_json::Value, String> { Ok(bad.clone()) };
    assert!(cache.get("https://idp.example.com", 9000.0, &mut bad_fetch).is_err());
}

// ───────────────────────────── agent_access ─────────────────────────────

#[test]
fn routed_path_vectors() {
    let cases: &[(&str, Option<&str>)] = &[
        ("/api/agents", Some("/api/agents")),
        ("/api/%61uth/login", Some("/api/auth/login")),
        ("/api/auth/me", Some("/api/auth/me")),
        ("/api/auth/me?x=1", Some("/api/auth/me")),
        ("/api/a#frag", Some("/api/a")),
        ("/api/%2e%2e/x", None),
        ("/api/a\x01b", None),
        ("/api//agents", None),
        ("/api/./agents", None),
        ("/api/../x", None),
        ("/api/agents\\x", None),
    ];
    for (input, want) in cases {
        assert_eq!(agent_access::routed_path(input).as_deref(), *want, "input={input:?}");
    }
}

#[test]
fn agent_request_allowed_vectors() {
    // (raw path, GET, POST, DELETE) — allowed() is evaluated on routed_path or raw when None.
    let cases: &[(&str, bool, bool, bool)] = &[
        ("/api/agents", true, true, true),
        ("/api/%61uth/login", false, false, false),
        ("/api/auth/me", true, false, false),
        ("/api/auth/login", false, false, false),
        ("/api/auth/me?x=1", true, false, false),
        ("/api//agents", true, true, true),
        ("/api/./agents", true, true, true),
        ("/api/../x", false, false, false),
        ("/api/agents\\x", true, true, true),
        ("/api/users/1/reset-password", false, false, false),
        ("/api/users/1/mfa", false, false, false),
        ("/api/users/1/passkey", false, false, false),
        ("/api/settings/captcha", true, false, false),
        ("/api/settings/webauthn", true, false, false),
        ("/api/admin/app-config", true, false, false),
        ("/api/admin/audit-log", true, true, true),
        ("/api/admin/security/x", false, false, false),
        ("/api/terminal/ws", false, false, false),
        ("/api/internal/x", false, false, false),
        ("/api/setup", false, false, false),
        ("/api/setup/x", false, false, false),
        ("/healthz", false, false, false),
        ("/api/", true, true, true),
        ("/api/auth/ME", false, false, false),
        ("/api/auth/me/", false, false, false),
    ];
    for (raw, get, post, delete) in cases {
        let path = agent_access::routed_path(raw).unwrap_or_else(|| raw.to_string());
        assert_eq!(
            agent_access::agent_request_allowed("GET", &path),
            *get,
            "GET {raw}"
        );
        assert_eq!(
            agent_access::agent_request_allowed("POST", &path),
            *post,
            "POST {raw}"
        );
        assert_eq!(
            agent_access::agent_request_allowed("DELETE", &path),
            *delete,
            "DELETE {raw}"
        );
    }
    // HEAD is a read method like GET; PATCH/PUT are write methods
    assert!(agent_access::agent_request_allowed("HEAD", "/api/agents"));
    assert!(agent_access::agent_request_allowed("PATCH", "/api/agents"));
    assert!(agent_access::agent_request_allowed("PUT", "/api/agents"));
    assert!(!agent_access::agent_request_allowed("OPTIONS", "/api/agents"));
    assert!(!agent_access::agent_request_allowed("GET", "/api/agents/../auth"));
}

#[test]
fn mint_agent_token_binds_user_and_versions() {
    let path = std::env::temp_dir().join(format!(
        "octop-agent-token-{}.db",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let db = Database::open_sqlite(&path).unwrap();
    db::initialize(&db).unwrap();
    let cfg = OctopConfig::default();
    let manager = UserManager::new(&db, &cfg);
    let user = manager
        .create(CreateUser {
            username: "agent-owner".into(),
            password: Some("Str0ng!Passw0rd".into()),
            role: "user".into(),
            display_name: None,
            locale: None,
            permissions: vec![],
            email: None,
            role_name: None,
        })
        .unwrap();
    let secret_repo = SqliteSecretRepo::open(&path).unwrap();
    // no jwt secret yet
    assert_eq!(
        agent_access::mint_agent_token(&db, &secret_repo, user.id, "ag-1").unwrap_err(),
        "jwt secret missing"
    );
    secret_repo.put("jwt", b"test-jwt-secret-0123456789abcdef").unwrap();

    let token = agent_access::mint_agent_token(&db, &secret_repo, user.id, "ag-1").unwrap();
    let payload = tokens::decode_token(b"test-jwt-secret-0123456789abcdef", &token).unwrap();
    assert_eq!(payload.get("purpose").and_then(|v| v.as_str()), Some("agent"));
    assert_eq!(payload.get("agent_id").and_then(|v| v.as_str()), Some("ag-1"));
    assert_eq!(payload.get("sub").and_then(|v| v.as_i64()), Some(user.id));
    assert_eq!(payload.get("uname").and_then(|v| v.as_str()), Some("agent-owner"));
    // TTL = AGENT_TOKEN_TTL_SECONDS (120)
    let exp = payload.get("exp").and_then(|v| v.as_i64()).unwrap();
    let iat = payload.get("iat").and_then(|v| v.as_i64()).unwrap();
    assert_eq!(exp - iat, tokens::AGENT_TOKEN_TTL_SECONDS);

    // disabled user → refused
    manager.disable("agent-owner").unwrap();
    assert_eq!(
        agent_access::mint_agent_token(&db, &secret_repo, user.id, "ag-1").unwrap_err(),
        "user not active"
    );
    // missing user → refused
    assert_eq!(
        agent_access::mint_agent_token(&db, &secret_repo, 999_999, "ag-1").unwrap_err(),
        "user not active"
    );
    let _ = std::fs::remove_file(&path);
}

// ───────────────────────────── ldap::throttle ─────────────────────────────

#[test]
fn ldap_throttle_vectors() {
    // max_attempts=3, window=60, block=120
    let mut t = LdapBindThrottle::new(3, 60, 120, 16);
    assert_eq!(t.retry_after_at("alice", "1.1.1.1", 100.0), 0);
    assert_eq!(t.record_failure_at("alice", "1.1.1.1", 100.0), 0);
    assert_eq!(t.record_failure_at("alice", "1.1.1.1", 100.0), 0);
    assert_eq!(t.record_failure_at("alice", "1.1.1.1", 100.0), 121);
    assert_eq!(t.record_failure_at("alice", "1.1.1.1", 100.0), 121);
    assert_eq!(t.retry_after_at("alice", "1.1.1.1", 110.0), 111);
    assert_eq!(t.retry_after_at("bob", "1.1.1.1", 110.0), 0);
    // after the block expires the identifier may try again
    assert_eq!(t.retry_after_at("alice", "1.1.1.1", 220.0), 0);
    assert_eq!(t.record_failure_at("alice", "1.1.1.1", 220.0), 0);

    // Identifier is normalized (trim + lowercase) and empty client ip → "unknown"
    let mut tn = LdapBindThrottle::new(2, 60, 30, 16);
    assert_eq!(tn.record_failure_at("  Alice ", "", 0.0), 0);
    assert_eq!(tn.record_failure_at("alice", "unknown", 0.0), 31);
    assert_eq!(tn.retry_after_at("ALICE", "", 10.0), 21);

    // IP spray guard: max_attempts=2 → per-IP limit 12 (12th failure blocks)
    let mut spray = LdapBindThrottle::new(2, 60, 30, 16);
    let got: Vec<i64> = (0..13)
        .map(|i| spray.record_failure_at(&format!("user{i}"), "9.9.9.9", 0.0))
        .collect();
    let mut want = vec![0i64; 11];
    want.push(31);
    want.push(31);
    assert_eq!(got, want);
    assert_eq!(spray.retry_after_at("user0", "8.8.8.8", 0.0), 0);

    // clear(): removes the identifier bucket, keeps the per-IP counter
    let mut c = LdapBindThrottle::new(2, 60, 30, 16);
    assert_eq!(c.record_failure_at("alice", "1.1.1.1", 0.0), 0);
    assert_eq!(c.record_failure_at("alice", "1.1.1.1", 0.0), 31);
    c.clear("alice", "1.1.1.1");
    assert_eq!(c.retry_after_at("alice", "1.1.1.1", 0.0), 0);
    // the per-IP bucket still holds one failure (not blocked yet)
    assert_eq!(c.record_failure_at("bob", "1.1.1.1", 0.0), 0);

    // window reset: failures outside the window do not accumulate
    let mut w = LdapBindThrottle::new(2, 10, 30, 16);
    assert_eq!(w.record_failure_at("u", "1.1.1.1", 0.0), 0);
    assert_eq!(w.record_failure_at("u", "1.1.1.1", 20.0), 0);
    assert_eq!(w.record_failure_at("u", "1.1.1.1", 40.0), 0);

    // max_keys floor is 16; eviction drops oldest unblocked buckets
    let mut big = LdapBindThrottle::new(5, 600, 600, 16);
    for i in 0..20 {
        big.record_failure_at(&format!("u{i}"), &format!("10.0.0.{i}"), i as f64);
    }
    // 20 ids + 20 ips = 40 keys → capped near max_keys
    let mut evicted = LdapBindThrottle::new(5, 600, 600, 16);
    for i in 0..40 {
        evicted.record_failure_at("same", &format!("10.0.1.{i}"), i as f64);
    }
    // oldest per-id buckets beyond max_keys are gone: an old, unblocked key resets
    assert_eq!(evicted.retry_after_at("same", "10.0.1.0", 100.0), 0);
}
