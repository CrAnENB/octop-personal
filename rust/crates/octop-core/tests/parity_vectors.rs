//! Regression vectors captured from the Python implementation.
//!
//! Every expected value here was produced by running the original Python
//! module (PyJWT / cryptography / `octop.*`) — see `rust/parity/run_parity.py`
//! for the live differential harness.

use octop_core::auth::tokens::{self, SignOptions, TokenError};
use octop_core::config::{self, OctopConfig};
use octop_core::crypto::fernet::{self, Fernet};
use octop_core::crypto::{SecretStore, SqliteSecretRepo};
use octop_core::envfile;
use octop_core::errors::{self, OctopError};
use octop_core::frontmatter;
use octop_core::i18n;
use octop_core::locale::{self, Locale};
use octop_core::pyjson;
use octop_core::secrets;
use octop_core::ulid;
use octop_core::url;
use octop_core::utf8;
use serde_json::{json, Map, Value};
use std::sync::Mutex;

/// Serialises tests that mutate process env vars.
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn obj(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => panic!("expected object"),
    }
}

// ───────────────────────────── tokens ─────────────────────────────

#[test]
fn jwt_access_token_matches_pyjwt_bytes() {
    let secret = b"secret-key";
    let opts = SignOptions {
        sub: 7,
        uname: "alice",
        role: "admin",
        purpose: tokens::PURPOSE_ACCESS,
        ttl_seconds: 3600,
        mfa_version: 2,
        password_version: 3,
        amr: None,
        jti: None,
        agent_id: None,
    };
    let token = tokens::sign_token_at(secret, &opts, 1_700_000_000).unwrap();
    assert_eq!(
        token,
        "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiI3IiwidW5hbWUiOiJhbGljZSIsInJvbGUiOiJhZG1pbiIsInB1cnBvc2UiOiJhY2Nlc3MiLCJpYXQiOjE3MDAwMDAwMDAsImV4cCI6MTcwMDAwMzYwMCwibWZhX3ZlcnNpb24iOjIsInBhc3N3b3JkX3ZlcnNpb24iOjN9.AiW-PAjhsEuEiBxxK0jt86u4TAUwIaqe8egS2y7EguU"
    );
}

#[test]
fn jwt_decode_roundtrip_expiry_and_purpose() {
    let secret = b"octop-test-secret-key-0123456789";
    let opts = SignOptions::access(5, "alice", "admin");
    let token = tokens::sign_token_at(secret, &opts, 1_700_000_000).unwrap();
    let payload = tokens::decode_token_at(secret, &token, 1_700_000_100.0).unwrap();
    assert_eq!(payload["sub"], json!(5));
    assert_eq!(payload["uname"], json!("alice"));
    assert_eq!(payload["purpose"], json!("access"));
    assert_eq!(payload["exp"], json!(1_700_086_400i64));
    assert_eq!(tokens::token_mfa_version(&payload).unwrap(), 0);
    assert_eq!(tokens::token_password_version(&payload).unwrap(), 0);
    assert_eq!(
        tokens::token_purpose(&payload).unwrap().as_deref(),
        Some("access")
    );

    // exp <= now => expired (boundary included)
    assert_eq!(
        tokens::decode_token_at(secret, &token, 1_700_086_400.0),
        Err(TokenError::Expired)
    );
    // signature tampering
    let mut bad = token.clone();
    bad.pop();
    bad.push('A');
    assert!(matches!(
        tokens::decode_token_at(secret, &bad, 1_700_000_100.0),
        Err(TokenError::Invalid(_))
    ));
    // wrong secret
    assert!(matches!(
        tokens::decode_token_at(b"other", &token, 1_700_000_100.0),
        Err(TokenError::Invalid(_))
    ));
    // signed_token_purpose ignores expiry
    assert_eq!(
        tokens::signed_token_purpose(secret, &token).as_deref(),
        Some("access")
    );
    assert_eq!(tokens::signed_token_purpose(b"other", &token), None);
}

#[test]
fn jwt_purpose_specific_claims() {
    let secret = b"octop-test-secret-key-0123456789";
    let mut mfa = SignOptions::access(2, "bob", "user");
    mfa.purpose = tokens::PURPOSE_MFA;
    mfa.ttl_seconds = 300;
    mfa.mfa_version = 5;
    mfa.amr = Some("otp");
    mfa.jti = Some("fixedjti1");
    let tok = tokens::sign_token_at(secret, &mfa, 1_700_000_000).unwrap();
    let p = tokens::decode_token_at(secret, &tok, 1_700_000_001.0).unwrap();
    assert_eq!(p["amr"], json!("otp"));
    assert_eq!(p["jti"], json!("fixedjti1"));
    assert_eq!(p["mfa_version"], json!(5));
    assert!(!p.contains_key("password_version"));

    // Python's `if not agent_id` rejects empty agent ids too.
    let mut agent = SignOptions::access(1, "bot", "agent");
    agent.purpose = tokens::PURPOSE_AGENT;
    agent.agent_id = Some("");
    assert!(matches!(
        tokens::sign_token_at(secret, &agent, 0),
        Err(TokenError::Value(_))
    ));
    agent.agent_id = Some("agent-1");
    agent.jti = None;
    let tok = tokens::sign_token_at(secret, &agent, 1_700_000_000).unwrap();
    let p = tokens::decode_token_at(secret, &tok, 1_700_000_001.0).unwrap();
    assert_eq!(p["agent_id"], json!("agent-1"));
    // token_urlsafe(16) => 22 chars, no padding
    let jti = p["jti"].as_str().unwrap();
    assert_eq!(jti.len(), 22);
    assert!(!jti.contains('='));

    // non-ASCII uname is \u-escaped in the payload segment (PyJWT default)
    let mut non_ascii = SignOptions::access(1, "张三 😀", "user");
    non_ascii.ttl_seconds = 60;
    let tok = tokens::sign_token_at(secret, &non_ascii, 1_700_000_000).unwrap();
    let payload_b64 = tok.split('.').nth(1).unwrap();
    let raw = base64::Engine::decode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        payload_b64,
    )
    .unwrap();
    let raw_text = String::from_utf8(raw).unwrap();
    assert!(raw_text.contains("\\u5f20\\u4e09 \\ud83d\\ude00"));
    let p = tokens::decode_token_at(secret, &tok, 1_700_000_010.0).unwrap();
    assert_eq!(p["uname"], json!("张三 😀"));
}

#[test]
fn jwt_non_integer_sub_is_invalid_not_a_panic() {
    use base64::Engine;
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    let secret = b"octop-test-secret-key-0123456789";
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let sign = |payload_json: &str| {
        let input = format!(
            "{}.{}",
            b64.encode(r#"{"alg":"HS256","typ":"JWT"}"#),
            b64.encode(payload_json)
        );
        let mut mac = Hmac::<Sha256>::new_from_slice(secret).unwrap();
        mac.update(input.as_bytes());
        format!("{}.{}", input, b64.encode(mac.finalize().into_bytes()))
    };

    // Upstream Python raises an unwrapped ValueError here (a 500). Rust turns it
    // into InvalidToken (401) on purpose; keep that decision locked down.
    let bad = sign(r#"{"sub":"abc","uname":"u","role":"user","purpose":"access","iat":1700000000,"exp":1700003600}"#);
    assert!(matches!(
        tokens::decode_token_at(secret, &bad, 1_700_000_100.0),
        Err(TokenError::Invalid(_))
    ));
    // Integer strings still decode to an integer sub, as upstream does.
    let good = sign(r#"{"sub":"7","uname":"u","role":"user","purpose":"access","iat":1700000000,"exp":1700003600}"#);
    let payload = tokens::decode_token_at(secret, &good, 1_700_000_100.0).unwrap();
    assert_eq!(payload["sub"], json!(7));
}

// ───────────────────────────── fernet ─────────────────────────────

const FERNET_KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
const FERNET_TOKEN_1700000000: &str = "gAAAAABlU_EAVyaJ1TzlAVALcsqdU6xvLO9CwNbmX7wQx4C6LrCatX4a9HftlfgSPcS4DtxobA_p5EvkrJjF3wkYgWxrh9wfaXNeKfNDey6z8FBalS3iAxw=";

#[test]
fn fernet_decrypts_cryptography_token_and_roundtrips() {
    let f = Fernet::new(FERNET_KEY.as_bytes()).unwrap();
    let plain = f.decrypt(FERNET_TOKEN_1700000000).unwrap();
    assert_eq!(String::from_utf8(plain).unwrap(), "hello octop 中文");
    assert_eq!(
        f.extract_timestamp(FERNET_TOKEN_1700000000).unwrap(),
        1_700_000_000
    );

    // encrypt -> decrypt round-trip incl. empty payload and timestamp embedding
    for data in [&b""[..], b"abc", &[0u8, 1, 2, 255]] {
        let tok = f.encrypt_at(data, 1_700_000_000);
        assert_eq!(f.extract_timestamp(&tok).unwrap(), 1_700_000_000);
        assert_eq!(f.decrypt(&tok).unwrap(), data);
    }

    // tampered token / bad version / wrong key / garbage
    let mut tok = FERNET_TOKEN_1700000000.to_string();
    tok.pop();
    tok.push('A');
    assert!(f.decrypt(&tok).is_err() || f.decrypt(&tok).unwrap() != "hello octop 中文".as_bytes());
    let wrong_key = fernet::generate_key();
    let g = Fernet::new(wrong_key.as_bytes()).unwrap();
    assert_eq!(
        g.decrypt(FERNET_TOKEN_1700000000),
        Err(fernet::FernetError::InvalidToken)
    );
    assert_eq!(
        f.decrypt("not-a-token"),
        Err(fernet::FernetError::InvalidToken)
    );
}

#[test]
fn fernet_key_validation() {
    assert!(Fernet::new(b"!!!!").is_err());
    assert!(Fernet::new(b"").is_err());
    let short = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE, b"x".repeat(16));
    assert!(Fernet::new(short.as_bytes()).is_err());
    let k = fernet::generate_key();
    assert_eq!(k.len(), 44);
    assert!(k.ends_with('='));
    assert!(Fernet::new(k.as_bytes()).is_ok());
}

#[test]
fn fernet_sqlite_store_flow_and_legacy_fallbacks() {
    let dir = std::env::temp_dir().join(format!("octop-fernet-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("octop.db");
    let repo = SqliteSecretRepo::open(&db).unwrap();
    repo.ensure_schema().unwrap();

    // open_text: None / empty / non-ASCII / legacy plaintext pass through
    assert_eq!(fernet::open_text(&repo, "p", None).unwrap(), None);
    assert_eq!(
        fernet::open_text(&repo, "p", Some("")).unwrap(),
        Some(String::new())
    );
    assert_eq!(
        fernet::open_text(&repo, "p", Some("旧明文")).unwrap(),
        Some("旧明文".into())
    );
    assert_eq!(
        fernet::open_text(&repo, "p", Some("legacy plain")).unwrap(),
        Some("legacy plain".into())
    );
    assert_eq!(fernet::seal_text(&repo, "p", None).unwrap(), None);

    let sealed = fernet::seal_text(&repo, "p", Some("top-secret-中文"))
        .unwrap()
        .unwrap();
    // key created on first use and reused afterwards
    let key1 = repo.get("p").unwrap().unwrap();
    assert_eq!(key1.len(), 44);
    assert_eq!(
        fernet::open_text(&repo, "p", Some(&sealed)).unwrap(),
        Some("top-secret-中文".into())
    );
    assert_eq!(repo.get("p").unwrap().unwrap(), key1);

    // encrypt_json / decrypt_json
    let payload = obj(json!({"api_key": "k", "中文": "值", "list": [1, "a", null, true]}));
    let blob = fernet::encrypt_json(&repo, "connector_fernet", &payload).unwrap();
    let f = fernet::get_fernet(&repo, "connector_fernet").unwrap();
    let decrypted_text =
        String::from_utf8(f.decrypt(std::str::from_utf8(&blob).unwrap()).unwrap()).unwrap();
    assert_eq!(
        decrypted_text,
        pyjson::dumps(&Value::Object(payload.clone()))
    );
    assert_eq!(
        fernet::decrypt_json(&repo, "connector_fernet", &blob).unwrap(),
        payload
    );
    // non-object JSON decrypts to {}
    let arr = f.encrypt(b"[1,2,3]").into_bytes();
    assert!(fernet::decrypt_json(&repo, "connector_fernet", &arr)
        .unwrap()
        .is_empty());

    // open_secret_bytes: legacy plaintext bytes returned as-is
    assert_eq!(
        fernet::open_secret_bytes(&repo, "p", b"legacy-bytes").unwrap(),
        b"legacy-bytes"
    );

    // store ops: put / put_if_absent / rotate / delete
    repo.put("k1", b"v1").unwrap();
    assert_eq!(repo.get("k1").unwrap(), Some(b"v1".to_vec()));
    assert!(!repo.put_if_absent("k1", b"v2").unwrap());
    assert!(repo.put_if_absent("k2", b"v2").unwrap());
    repo.rotate("k1", b"v1b").unwrap();
    assert_eq!(repo.get("k1").unwrap(), Some(b"v1b".to_vec()));
    assert!(repo.delete("k1").unwrap());
    assert!(!repo.delete("k1").unwrap());
    assert_eq!(repo.get("k1").unwrap(), None);

    let _ = std::fs::remove_dir_all(&dir);
}

// ───────────────────────────── secrets ─────────────────────────────

#[test]
fn secret_helpers_match_python_vectors() {
    // blank_secret
    assert!(secrets::blank_secret(None));
    for v in [
        json!(""),
        json!("  "),
        json!("****"),
        json!("••••"),
        json!("ab****"),
        json!("abcd****"),
    ] {
        assert!(secrets::blank_secret(Some(&v)), "{v} should be blank");
    }
    for v in [
        json!("real"),
        json!("abcde****"),
        json!("ab_c****"),
        json!("sk-****"),
        json!(0),
        json!(5),
        json!("***a"),
    ] {
        assert!(!secrets::blank_secret(Some(&v)), "{v} should not be blank");
    }

    // is_secret_field
    for name in [
        "api_key",
        " API_KEY ",
        "password",
        "my_password",
        "bot_token",
        "secret",
        "sk",
        "token",
        "app_secret",
        "secret_key",
        "encrypt_key",
        "security_token",
        "http_proxy_auth",
        "client_secret",
    ] {
        assert!(secrets::is_secret_field(name, &[]), "{name}");
    }
    for name in [
        "authorization",
        "monkey",
        "secrets",
        "x-secret",
        "",
        "  ",
        "name",
        "key",
    ] {
        assert!(!secrets::is_secret_field(name, &[]), "{name}");
    }
    assert!(secrets::is_secret_field(
        "custom_cred",
        &["Custom_Cred".to_string()]
    ));

    // redact_mapping
    let data = obj(json!({"api_key": "masked", "token": "tok", "name": "n"}));
    let (kept, present) = secrets::redact_mapping(&data, &[]);
    assert_eq!(Value::Object(kept), json!({"name": "n"}));
    assert_eq!(present, vec!["api_key".to_string(), "token".to_string()]);

    // merge_blank_secrets
    let merged = secrets::merge_blank_secrets(
        &obj(json!({"api_key": "ab****", "name": "new"})),
        &obj(json!({"api_key": "stored", "token": "old-token", "password": null})),
        &[],
    );
    assert_eq!(
        Value::Object(merged),
        json!({"api_key": "stored", "name": "new", "token": "old-token"})
    );
    let merged = secrets::merge_blank_secrets(
        &obj(json!({"api_key": ""})),
        &obj(json!({"api_key": "stored"})),
        &[],
    );
    assert!(merged.is_empty());
    let merged = secrets::merge_blank_secrets(
        &obj(json!({"api_key": Value::Null})),
        &obj(json!({"api_key": "stored"})),
        &[],
    );
    assert!(merged.is_empty());
    let merged = secrets::merge_blank_secrets(
        &obj(json!({"api_key": "typed"})),
        &obj(json!({"api_key": "stored"})),
        &[],
    );
    assert_eq!(merged["api_key"], json!("typed"));

    // redact_config_json (Python json.dumps spacing + key order preserved)
    let raw = r#"{"api_key":"secret","name":"x","nested":{"password":"p","a":1},"中文":"值"}"#;
    let (redacted, present) = secrets::redact_config_json(Some(raw), &[]);
    assert_eq!(
        redacted.as_deref(),
        Some(r#"{"name": "x", "nested": {"password": "p", "a": 1}, "中文": "值"}"#)
    );
    assert_eq!(present, vec!["api_key".to_string()]);
    for raw in ["", "  ", "not json", "[1,2]"] {
        let (out, present) = secrets::redact_config_json(Some(raw), &[]);
        assert_eq!(out.as_deref(), Some(raw));
        assert!(present.is_empty());
    }
    assert_eq!(secrets::redact_config_json(None, &[]), (None, Vec::new()));

    // merge_config_json
    assert_eq!(secrets::merge_config_json(None, None, &[]), None);
    let merged = secrets::merge_config_json(
        Some(r#"{"api_key":"new","name":"n"}"#),
        Some(r#"{"api_key":"old","token":"keep","name":"orig"}"#),
        &[],
    );
    assert_eq!(
        merged.as_deref(),
        Some(r#"{"api_key": "new", "name": "n", "token": "keep"}"#)
    );
    let cleared = secrets::merge_config_json(
        Some(r#"{"api_key":null,"token":""}"#),
        Some(r#"{"api_key":"old","token":"old2","password":"p"}"#),
        &[],
    );
    assert_eq!(cleared.as_deref(), Some(r#"{"password": "p"}"#));
    assert_eq!(
        secrets::merge_config_json(Some("{bad"), Some("{}"), &[]),
        Some("{bad".into())
    );

    // coalesce_secret
    assert_eq!(
        secrets::coalesce_secret(Some("typed"), Some("stored")),
        Some("typed".into())
    );
    assert_eq!(
        secrets::coalesce_secret(Some("  typed "), Some("stored")),
        Some("typed".into())
    );
    assert_eq!(
        secrets::coalesce_secret(Some(""), Some("stored")),
        Some("stored".into())
    );
    assert_eq!(
        secrets::coalesce_secret(Some("****"), Some("stored")),
        Some("stored".into())
    );
    assert_eq!(secrets::coalesce_secret(None, None), None);
    assert_eq!(
        secrets::coalesce_secret(Some(""), None),
        Some(String::new())
    );
    assert_eq!(
        secrets::coalesce_secret(None, Some("stored")),
        Some("stored".into())
    );
}

// ───────────────────────────── env_file ─────────────────────────────

#[test]
fn env_parse_and_format_vectors() {
    let parsed =
        envfile::parse_env_text("export A=1\n# comment\n\nB = value with spaces \n1BAD=x\nNOEQ\n");
    assert_eq!(
        parsed,
        vec![
            ("A".to_string(), "1".to_string()),
            ("B".to_string(), "value with spaces".to_string())
        ]
    );

    let parsed = envfile::parse_env_text(
        "A=\"hello world\"\nB='single quoted'\nC=\"escaped \\\"quote\\\" and \\\\ slash\"\n",
    );
    assert_eq!(
        parsed,
        vec![
            ("A".into(), "hello world".into()),
            ("B".into(), "single quoted".into()),
            ("C".into(), "escaped \"quote\" and \\ slash".into()),
        ]
    );

    let parsed = envfile::parse_env_text("A=\"line1\nline2\"\nB=after\n");
    assert_eq!(
        parsed,
        vec![
            ("A".into(), "line1\nline2".into()),
            ("B".into(), "after".into())
        ]
    );

    // unsupported malformed shapes behave like Python
    assert_eq!(
        envfile::parse_env_text("A=\"unterminated\nB=next\nC=tail\n"),
        vec![
            ("A".into(), "\"unterminated".into()),
            ("B".into(), "next".into()),
            ("C".into(), "tail".into())
        ]
    );
    assert_eq!(
        envfile::parse_env_text("DUP=1\nDUP=2\n").last().unwrap().1,
        "2"
    );
    assert!(envfile::parse_env_text("A=#notcomment\n")[0].1 == "#notcomment");

    let formatted = envfile::format_env_file(&[
        ("B".into(), "with#hash".into()),
        ("A".into(), "hello world".into()),
        ("C".into(), "quote\"inside".into()),
        ("D".into(), "back\\slash".into()),
        ("E".into(), "".into()),
        ("G".into(), "plain".into()),
        ("1BAD".into(), "x".into()),
    ]);
    assert_eq!(
        formatted,
        "A=\"hello world\"\nB=\"with#hash\"\nC=\"quote\\\"inside\"\nD=\"back\\\\slash\"\nE=\nG=plain\n"
    );
    assert_eq!(envfile::format_env_file(&[]), "");

    // round-trip
    let values: Vec<(String, String)> = vec![
        ("Z".into(), "中文".into()),
        ("A".into(), "line\nbreak".into()),
        ("M".into(), " lead".into()),
    ];
    let round = envfile::parse_env_text(&envfile::format_env_file(&values));
    assert_eq!(
        round,
        vec![
            ("A".into(), "line\nbreak".into()),
            ("M".into(), " lead".into()),
            ("Z".into(), "中文".into())
        ]
    );

    assert!(envfile::shell_owned_env_key("OCTOP_PORT", false));
    assert!(!envfile::shell_owned_env_key(
        "OCTOP_REQUIRE_SETUP_PASSWORD",
        false
    ));
    assert!(envfile::shell_owned_env_key(
        "OCTOP_REQUIRE_SETUP_PASSWORD",
        true
    ));
    assert!(envfile::is_protected_env_key("OCTOP_ANY"));
    assert!(envfile::is_protected_env_key("HOME"));
    assert!(!envfile::is_protected_env_key("FOO"));

    // overlay
    let spec = obj(json!({"transport": "stdio", "command": "npx", "env": {"B": "spec", "C": 1}}));
    let out = envfile::overlay_stdio_spec_env(
        &spec,
        &[
            ("A".into(), "1".into()),
            ("OCTOP_HOME".into(), "/x".into()),
            ("HOME".into(), "/h".into()),
            ("B".into(), "global".into()),
        ],
    );
    assert_eq!(
        Value::Object(out.clone()),
        json!({"transport": "stdio", "command": "npx", "env": {"A": "1", "B": "spec", "C": "1"}})
    );
    let sse = obj(json!({"transport": "SSE", "env": {"A": "1"}}));
    assert_eq!(
        envfile::overlay_stdio_spec_env(&sse, &[("A".into(), "2".into())]),
        sse
    );
}

// ───────────────────────────── utf8 ─────────────────────────────

#[test]
fn utf8_coercion_vectors() {
    assert!(utf8::looks_like_text_path("dir\\NOTES.MD"));
    assert!(utf8::looks_like_text_path("LICENSE"));
    assert!(utf8::looks_like_text_path("README"));
    assert!(!utf8::looks_like_text_path("file."));
    assert!(!utf8::looks_like_text_path(".md"));
    assert!(!utf8::looks_like_text_path("archive.bin"));
    assert!(utf8::is_skill_manifest_path("a\\b\\SKILL.md"));
    assert!(utf8::is_skill_manifest_path("SKILL.md"));
    assert!(!utf8::is_skill_manifest_path("SKILL.md.bak"));

    // known corruption repaired for text files
    assert_eq!(
        utf8::coerce_utf8_text_bytes(b"\xe2j$ ok", "a.txt").unwrap(),
        "≤ ok".as_bytes()
    );
    // SKILL.md corruption repaired, other invalid bytes rejected
    assert_eq!(
        utf8::require_utf8_skill_manifest(b"\xe2j$", None).unwrap(),
        "≤".as_bytes()
    );
    let err = utf8::require_utf8_skill_manifest(b"\xff\xfe", Some("a/SKILL.md")).unwrap_err();
    assert_eq!(err.0, "Skill manifest is not valid UTF-8: a/SKILL.md");
    assert!(utf8::coerce_utf8_text_bytes(b"\xff\xfe", "a/SKILL.md").is_err());
    // binary paths pass through untouched
    assert_eq!(
        utf8::coerce_utf8_text_bytes(b"\xff\xfe", "a.bin").unwrap(),
        b"\xff\xfe"
    );
    // other text files get U+FFFD replacement
    assert_eq!(
        utf8::coerce_utf8_text_bytes(b"a\xffb", "a.txt").unwrap(),
        "a\u{fffd}b".as_bytes()
    );
    // valid UTF-8 is returned unchanged (even empty path)
    assert_eq!(
        utf8::coerce_utf8_text_bytes("中文".as_bytes(), "").unwrap(),
        "中文".as_bytes()
    );

    // repair_skill_manifest_file on disk
    let dir = std::env::temp_dir().join(format!("octop-utf8-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = dir.join("SKILL.md");
    std::fs::write(&manifest, b"bad \xe2j$ bytes").unwrap();
    let text = utf8::repair_skill_manifest_file(&manifest).unwrap();
    assert_eq!(text, "bad ≤ bytes");
    assert_eq!(std::fs::read(&manifest).unwrap(), "bad ≤ bytes".as_bytes());
    assert_eq!(utf8::repair_skill_manifest_file(&manifest), None);
    assert_eq!(
        utf8::repair_skill_manifest_file(&dir.join("missing.md")),
        None
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ───────────────────────────── frontmatter ─────────────────────────────

#[test]
fn frontmatter_vectors() {
    let (meta, body) = frontmatter::parse_frontmatter(
        "---\ntitle: Hello\ntags:\n  - a\n  - b\ncount: 3\nok: true\n---\n# Body\n",
    );
    assert_eq!(
        Value::Object(meta),
        json!({"title": "Hello", "tags": ["a", "b"], "count": 3, "ok": true})
    );
    assert_eq!(body, "# Body\n");

    let (meta, body) = frontmatter::parse_frontmatter("\u{feff}---\ntitle: bom\n---\nbom body");
    assert_eq!(Value::Object(meta), json!({"title": "bom"}));
    assert_eq!(body, "bom body");

    let (meta, body) =
        frontmatter::parse_frontmatter("<!-- comment -->\n\n---\ntitle: after\n---\n\nbody");
    assert_eq!(Value::Object(meta), json!({"title": "after"}));
    assert_eq!(body, "body");

    // malformed / non-mapping frontmatter => whole text is body
    for text in [
        "no frontmatter\n---\nnot: fm",
        "---\nunterminated: true\n",
        "---\n- a\n- b\n---\nbody",
        "---\njust a string\n---\nbody",
        "---\n: : invalid: [\n---\nbody",
    ] {
        let (meta, body) = frontmatter::parse_frontmatter(text);
        assert!(meta.is_empty(), "{text:?}");
        assert_eq!(body, text, "{text:?}");
    }

    // the closing fence only needs to start with "\n---"; trailing text stays in the body
    let (meta, body) = frontmatter::parse_frontmatter("---\ntitle: x\n--- trailing\nbody");
    assert_eq!(Value::Object(meta), json!({"title": "x"}));
    assert_eq!(body, " trailing\nbody");

    // empty frontmatter => empty meta, body kept
    let (meta, body) = frontmatter::parse_frontmatter("---\n\n---\nbody");
    assert!(meta.is_empty());
    assert_eq!(body, "body");

    assert!(frontmatter::is_agent_file("---\na: 1\n---\n"));
    assert!(frontmatter::is_agent_file(
        "\u{feff}<!-- c -->\n---\na: 1\n---\n"
    ));
    assert!(!frontmatter::is_agent_file("plain text"));
    assert!(!frontmatter::is_agent_file("---\nunterminated"));
}

// ───────────────────────────── locale / url / ulid / i18n / errors ─────────────────────────────

#[test]
fn locale_vectors() {
    assert_eq!(locale::normalize_locale(None), Locale::Zh);
    assert_eq!(locale::normalize_locale(Some("")), Locale::Zh);
    assert_eq!(locale::normalize_locale(Some("ZH-cn")), Locale::Zh);
    assert_eq!(locale::normalize_locale(Some("zh_TW")), Locale::Zh);
    assert_eq!(locale::normalize_locale(Some("en-US")), Locale::En);
    assert_eq!(locale::normalize_locale(Some("fr")), Locale::En);

    assert_eq!(
        locale::resolve_locale(None, None, "feishu", None),
        Locale::Zh
    );
    assert_eq!(
        locale::resolve_locale(None, None, "telegram", None),
        Locale::En
    );
    assert_eq!(
        locale::resolve_locale(None, None, "unknown", None),
        Locale::Zh
    );
    assert_eq!(
        locale::resolve_locale(Some("en"), Some("zh"), "feishu", None),
        Locale::En
    );
    assert_eq!(
        locale::resolve_locale(Some(""), Some("EN"), "", None),
        Locale::En
    );
    let meta = obj(json!({"locale": "", "language": "zh-CN"}));
    assert_eq!(
        locale::resolve_locale(None, None, "telegram", Some(&meta)),
        Locale::Zh
    );
    let meta = obj(json!({"foo": "zh"}));
    assert_eq!(
        locale::resolve_locale(None, None, "unknown", Some(&meta)),
        Locale::Zh
    );

    assert_eq!(locale::resolve_request_locale(None), Locale::Zh);
    assert_eq!(
        locale::resolve_request_locale(Some("zh-CN,zh;q=0.9,en;q=0.8")),
        Locale::Zh
    );
    assert_eq!(
        locale::resolve_request_locale(Some("en-US,en;q=0.9")),
        Locale::En
    );
    assert_eq!(locale::resolve_request_locale(Some("*")), Locale::En);

    let got = locale::resolve_user_locale(
        |id| if id == 3 { Some("en".into()) } else { None },
        3,
        "feishu",
        None,
    );
    assert_eq!(got, Locale::En);
    let got = locale::resolve_user_locale(|_| Some("en".into()), 0, "feishu", None);
    assert_eq!(got, Locale::Zh);
}

#[test]
fn url_and_ulid_vectors() {
    assert_eq!(url::normalize_nav_url(""), "");
    assert_eq!(url::normalize_nav_url("  baidu.com  "), "https://baidu.com");
    assert_eq!(
        url::normalize_nav_url("https://a.example/x?y=1"),
        "https://a.example/x?y=1"
    );
    assert_eq!(
        url::normalize_nav_url("HTTP://A.EXAMPLE"),
        "HTTP://A.EXAMPLE"
    );
    assert_eq!(
        url::normalize_nav_url("//cdn.example/a.js"),
        "https://cdn.example/a.js"
    );
    assert_eq!(url::normalize_nav_url("ftp://a.example"), "");
    assert_eq!(
        url::normalize_nav_url("javascript:alert(1)"),
        "https://javascript:alert(1)"
    );

    let alphabet = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut prev = ulid::new_ulid();
    assert_eq!(prev.len(), 26);
    assert!(prev.chars().all(|c| alphabet.contains(c)));
    for _ in 0..50 {
        let next = ulid::new_ulid();
        assert_eq!(next.len(), 26);
        assert!(next > prev, "ULID not monotonic: {prev} -> {next}");
        prev = next;
    }
    let short = ulid::new_short_id(6);
    assert_eq!(short.len(), 6);
    assert!(short.chars().all(|c| alphabet.contains(c)));
    let cron = ulid::new_cron_id();
    assert_eq!(cron.len(), 7);
    assert!(cron.starts_with('c'));
    assert!(cron[1..].chars().all(|c| alphabet.contains(c)));
    assert_eq!(ulid::new_short_id(0), "");
}

#[test]
fn i18n_and_errors_vectors() {
    assert_eq!(
        i18n::lookup("errors.AUTH_FAILED", "en").as_deref(),
        Some("Authentication failed.")
    );
    assert!(i18n::lookup("errors.AUTH_FAILED", "zh").is_some());
    assert_eq!(i18n::lookup("missing.key", "zh"), None);
    // locale fallback rules: "fr" normalises to "en"; zh falls back to en
    assert_eq!(
        i18n::lookup("errors.AUTH_FAILED", "fr"),
        i18n::lookup("errors.AUTH_FAILED", "en")
    );
    assert_eq!(
        i18n::all_keys_for_locale("en").len(),
        i18n::all_keys_for_locale("zh").len()
    );
    assert!(i18n::all_keys_for_locale("en").contains("errors.AUTH_FAILED"));
    // format_template handles braces and escapes
    let out = i18n::format_template("a {x} {{y}} {x}", &[("x".into(), "1".into())]).unwrap();
    assert_eq!(out, "a 1 {y} 1");
    assert!(i18n::format_template("{missing}", &[]).is_err());
    assert_eq!(
        i18n::tr("errors.AUTH_FAILED", "en", &[]).unwrap(),
        "Authentication failed."
    );
    assert!(i18n::tr("nope", "en", &[]).is_err());

    // error table
    assert_eq!(errors::default_status("AUTH_FAILED"), Some(401));
    assert_eq!(errors::default_status("PASSWORD_TOO_WEAK"), Some(400));
    assert_eq!(
        errors::default_status("LOCAL_DOWNLOAD_UNAVAILABLE"),
        Some(403)
    );
    assert_eq!(errors::default_status("NOPE"), None);
    assert_eq!(errors::all_codes().len(), 186);
    assert!(errors::is_valid_code("TOKEN_EXPIRED"));

    let err = OctopError::new("AUTH_FAILED", "Authentication failed.");
    assert_eq!(err.status, 401);
    assert_eq!(
        err.localized_message("zh"),
        i18n::lookup("errors.AUTH_FAILED", "zh").unwrap()
    );
    let localized = OctopError::localized("PASSWORD_TOO_WEAK", "en", &[]);
    assert_eq!(
        localized.message,
        "Password is too weak: at least 8 characters with letters and digits."
    );
    let err = OctopError::new("LOGIN_LOCKED", "fallback");
    // no kwargs at all: loader.tr returns the raw template without formatting
    assert_eq!(
        err.localized_message("en"),
        "Too many failed sign-in attempts. Try again in {minutes} minutes."
    );
    // kwargs present but placeholder missing -> KeyError -> caller message fallback
    let missing = OctopError::new("LOGIN_LOCKED", "fallback").with_details(obj(json!({"foo": 1})));
    assert_eq!(missing.localized_message("en"), "fallback");
    let err = OctopError::new("PASSWORD_TOO_WEAK", "fallback");
    assert_eq!(
        err.localized_message("en"),
        "Password is too weak: at least 8 characters with letters and digits."
    );
    let with_details =
        OctopError::new("LOGIN_LOCKED", "fallback").with_details(obj(json!({"minutes": 5})));
    assert_eq!(
        with_details.localized_message("en"),
        "Too many failed sign-in attempts. Try again in 5 minutes."
    );
    let with_details = err.with_details(obj(json!({"detail": "too short"})));
    let env = with_details.to_envelope(Some("en"));
    assert_eq!(
        env,
        json!({"error": {"code": "PASSWORD_TOO_WEAK", "message": "Password is too weak: at least 8 characters with letters and digits.", "details": {"detail": "too short"}}})
    );
    let corrupt = errors::corrupt_config_error("C:/x/config.json", "line 1, column 2");
    assert_eq!(corrupt.code, "CONFIG_FILE_CORRUPT");
    assert_eq!(corrupt.status, 400);
    assert_eq!(corrupt.details["path"], json!("C:/x/config.json"));
}

// ───────────────────────────── config ─────────────────────────────

#[test]
fn config_defaults_and_validation() {
    let _guard = ENV_LOCK.lock().unwrap();
    let dir = std::env::temp_dir().join(format!("octop-config-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // make sure no OCTOP_* leaks in from the developer shell
    for k in [
        "OCTOP_BIND_HOST",
        "OCTOP_PORT",
        "OCTOP_LOG_LEVEL",
        "OCTOP_THEME",
        "OCTOP_DATABASE_URL",
        "OCTOP_DATABASE_DRIVER",
        "OCTOP_DATABASE_HOST",
        "OCTOP_DATABASE_NAME",
        "OCTOP_DATABASE_USER",
        "OCTOP_DATABASE_PASSWORD",
        "OCTOP_DATABASE_PORT",
        "OCTOP_DATABASE_SQLITE_PATH",
        "OCTOP_PUBLIC_BASE_URL",
        "OCTOP_MAX_UPLOAD_MB",
        "OCTOP_CORS_ORIGINS",
        "OCTOP_ENABLE_DASHBOARD",
        "OCTOP_ENABLE_API_DOCS",
        "OCTOP_REQUIRE_SETUP_PASSWORD",
        "OCTOP_ACCESS_TOKEN_TTL",
        "OCTOP_LOGIN_MAX_ATTEMPTS",
        "OCTOP_LOGIN_LOCKOUT_SECONDS",
        "OCTOP_DEFAULT_TIMEZONE",
        "OCTOP_CRON_TIMEZONE",
        "OCTOP_BROWSER_IDLE_TIMEOUT_MINUTES",
        "OCTOP_ENABLE_MOBILE",
        "OCTOP_BACKUP_AUTO_ENABLED",
        "OCTOP_BACKUP_SCHEDULE",
        "OCTOP_BACKUP_RETENTION_COUNT",
        "OCTOP_BACKUP_REMOTE_ENABLED",
        "OCTOP_BACKUP_REMOTE_BACKEND_ID",
    ] {
        std::env::remove_var(k);
    }

    let path = dir.join("nested").join("config.json");
    let cfg = config::load_config(&path).unwrap();
    assert_eq!(cfg, OctopConfig::default());
    assert_eq!(cfg.max_upload_bytes(), 100 * 1024 * 1024);
    assert!(!cfg.database_in_file);
    let written = std::fs::read_to_string(&path).unwrap();
    let written_lf = written.replace("\r\n", "\n");
    let reparsed: Value = serde_json::from_str(&written).unwrap();
    assert_eq!(reparsed["port"], json!(8088));
    assert!(reparsed["database"].get("password").is_none());
    assert!(reparsed["database"].get("url").is_none());
    assert_eq!(reparsed["capabilities"]["mobile"]["backend"], json!("none"));
    assert!(written.lines().count() > 30);
    // Python json.dumps(indent=2) style
    assert!(written_lf.contains("\n  \"bind_host\": \"127.0.0.1\",\n"));
    // platform newline semantics match CPython text-mode write_text
    if cfg!(windows) {
        assert!(written.contains("\r\n"));
    }
    // loading the generated file again is stable and records database_in_file
    let cfg2 = config::load_config(&path).unwrap();
    assert!(cfg2.database_in_file);
    assert_eq!(
        OctopConfig {
            database_in_file: false,
            ..cfg2
        },
        cfg
    );

    // corrupt config
    let bad = dir.join("bad.json");
    std::fs::write(&bad, "{\n  \"port\": 1,\n  \"x\": }").unwrap();
    let err = config::load_config(&bad).unwrap_err();
    assert!(
        err.contains("is not valid JSON (line 3, column 8)"),
        "{err}"
    );
    assert!(err.contains("no settings were changed"));
    let arr = dir.join("arr.json");
    std::fs::write(&arr, "[1, 2]").unwrap();
    let err = config::load_config(&arr).unwrap_err();
    assert!(
        err.contains("must contain a JSON object, got list"),
        "{err}"
    );

    // validate_persisted_config
    for (doc, expected) in [
        (json!({"port": 70000}), "port must be 0-65535"),
        (json!({"port": true}), "port must be an integer"),
        (json!({"theme": "bad theme"}), "theme must be 1-64 characters of letters, digits, '.', '_', or '-'"),
        (json!({"theme": 5}), "theme must be a string"),
        (json!({"default_timezone": "Mars/Phobos"}), "default_timezone must be an IANA timezone name"),
        (json!({"cors_origins": ["a", 1]}), "cors_origins must be a list of strings"),
        (json!({"public_base_url": "https://x/path"}), "public_base_url must be an origin without a path"),
        (json!({"public_base_url": "ftp://x"}), "public_base_url must be an absolute http(s) origin"),
        (json!({"database": {"driver": "postgresql", "host": "h", "database": "d", "user": "u", "port": 0}}), "database.port must be 1-65535"),
        (json!({"database": {"driver": "postgresql", "host": "h", "database": "d", "user": "u", "port": "x"}}), "port must be an integer"),
        (json!({"database": {"driver": "mysql"}}), "database.driver must be one of postgresql, sqlite, got 'mysql'"),
        (json!({"database": []}), "config.database must be an object, got list"),
        (json!({"tls": {"http_port": 0}}), "tls.http_port must be 1-65535"),
        (json!({"tls": {"domains": "x"}}), "config.tls.domains must be a list"),
        (json!({"backup": {"retention_count": 0}}), "config.backup.retention_count must be >= 1"),
        (json!({"backup": {"remote_enabled": true}}), "config.backup.remote_enabled requires remote_backend_id to be set"),
        (json!({"capabilities": {"mobile": {"backend": "ios"}}}), "capabilities.mobile.backend must be one of emulator, none, physical, redroid, got 'ios'"),
        (json!({"max_upload_mb": 2000}), "max_upload_mb must be 1-1024"),
        (json!({"log_level": "trace"}), "log_level must be one of debug, info, warning, error"),
    ] {
        let got = config::validate_persisted_config(&obj(doc.clone())).unwrap_err();
        assert_eq!(got, expected, "doc={doc}");
    }
    for doc in [
        json!({}),
        json!({"port": 0}),
        json!({"port": "65535"}),
        json!({"theme": null}),
        json!({"theme": "My.Theme-1"}),
        json!({"default_timezone": "UTC"}),
        json!({"public_base_url": "https://octop.example/"}),
        json!({"public_base_url": null}),
        json!({"database": null}),
        json!({"tls": null}),
        json!({"backup": null}),
        json!({"capabilities": null}),
        json!({"max_upload_mb": 1024}),
    ] {
        assert!(
            config::validate_persisted_config(&obj(doc.clone())).is_ok(),
            "doc={doc}"
        );
    }

    // env overrides
    std::env::set_var("OCTOP_PORT", "18080");
    std::env::set_var("OCTOP_BIND_HOST", "0.0.0.0");
    std::env::set_var("OCTOP_CORS_ORIGINS", " https://a , ,https://b ");
    std::env::set_var("OCTOP_THEME", "forest");
    std::env::set_var("OCTOP_MAX_UPLOAD_MB", "5000");
    std::env::set_var("OCTOP_PUBLIC_BASE_URL", "https://octop.example/");
    std::env::set_var(
        "OCTOP_DATABASE_URL",
        "postgres://alice:p%40ss@DB.Example:6543/octopdb?sslmode=require",
    );
    std::env::set_var("OCTOP_DATABASE_PASSWORD", "override");
    let cfg = config::load_config(&dir.join("env.json")).unwrap();
    assert_eq!(cfg.port, 18080);
    assert_eq!(cfg.bind_host, "0.0.0.0");
    assert_eq!(cfg.cors_origins, vec!["https://a", "https://b"]);
    assert_eq!(cfg.theme, "forest");
    assert_eq!(cfg.max_upload_mb, 1024);
    assert_eq!(cfg.public_base_url, "https://octop.example");
    assert_eq!(cfg.database.driver, "postgresql");
    assert_eq!(cfg.database.host, "db.example");
    assert_eq!(cfg.database.port, 6543);
    assert_eq!(cfg.database.database, "octopdb");
    assert_eq!(cfg.database.user, "alice");
    assert_eq!(cfg.database.password.as_deref(), Some("override"));
    assert_eq!(
        cfg.database.postgresql_conninfo().unwrap(),
        "postgres://alice:p%40ss@DB.Example:6543/octopdb?sslmode=require"
    );
    assert!(config::database_env_configured());

    for k in [
        "OCTOP_PORT",
        "OCTOP_BIND_HOST",
        "OCTOP_CORS_ORIGINS",
        "OCTOP_THEME",
        "OCTOP_MAX_UPLOAD_MB",
        "OCTOP_PUBLIC_BASE_URL",
        "OCTOP_DATABASE_URL",
        "OCTOP_DATABASE_PASSWORD",
    ] {
        std::env::remove_var(k);
    }

    // helpers
    assert_eq!(config::parse_max_upload_mb(Some(&json!(true)), 100), 100);
    assert_eq!(config::parse_max_upload_mb(Some(&json!(" 64 ")), 100), 64);
    assert_eq!(config::parse_max_upload_mb(Some(&json!(0)), 100), 100);
    assert_eq!(config::parse_max_upload_mb(Some(&json!(5000)), 100), 1024);
    assert!(config::coerce_bool(" YES ", false));
    assert!(!config::coerce_bool("off", true));
    assert!(config::coerce_bool("maybe", true));
    assert_eq!(config::coerce_int("x", 7), 7);
    assert_eq!(config::normalize_theme_id(None).unwrap(), "default");
    assert!(config::normalize_theme_id(Some("bad theme")).is_err());
    assert_eq!(config::url_quote("u ser@x"), "u%20ser%40x");
    assert_eq!(config::url_unquote("u%20ser%40x"), "u ser@x");
    assert_eq!(config::url_unquote("a+b"), "a+b");

    let db = config::DatabaseConfig {
        driver: "postgresql".into(),
        host: "h".into(),
        port: 5433,
        database: "d b".into(),
        user: "u@x".into(),
        password: Some("p:s/1".into()),
        ..Default::default()
    };
    assert_eq!(
        db.postgresql_conninfo().unwrap(),
        "postgresql://u%40x:p%3As%2F1@h:5433/d b"
    );
    assert_eq!(
        config::DatabaseConfig::default().resolve_sqlite_path(std::path::Path::new("/opt/octop")),
        std::path::PathBuf::from("/opt/octop/octop.db")
    );
    assert!(config::DatabaseConfig::default()
        .postgresql_conninfo()
        .is_err());

    let _ = std::fs::remove_dir_all(&dir);
}
