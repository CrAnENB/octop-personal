//! Infra-layer vectors: migrations, password hashing/policy, email, permissions.

use octop_core::config::OctopConfig;
use octop_core::db::{self, Database};
use octop_core::errors_codes as codes;
use octop_core::users::email;
use octop_core::users::identity::User;
use octop_core::users::manager::{CreateUser, UserManager};
use octop_core::users::password;
use octop_core::users::permissions;
use octop_core::users::policies;

fn fresh_db() -> Database {
    let db = Database::open_in_memory().expect("memory db");
    db::initialize(&db).expect("initialize");
    db
}

#[test]
fn migrations_reach_version_28_and_seed_builtin_roles() {
    let db = fresh_db();
    assert_eq!(db.schema_version(), 28);
    let roles: Vec<(String, String)> = db
        .with_conn(|conn| {
            let mut stmt =
                conn.prepare("SELECT user_role_id, user_role_name FROM user_role ORDER BY id")?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .unwrap();
    assert_eq!(
        roles,
        vec![
            ("admin".to_string(), "管理员".to_string()),
            ("user".to_string(), "用户".to_string()),
        ]
    );
    // idempotent: second run is a no-op
    assert_eq!(db::initialize(&db).unwrap(), 28);
    let user_perms: String = db
        .with_conn(|conn| {
            conn.query_row(
                "SELECT permissions FROM user_role WHERE user_role_id = 'user'",
                [],
                |r| r.get(0),
            )
        })
        .unwrap();
    let parsed: Vec<String> = serde_json::from_str(&user_perms).unwrap();
    assert_eq!(parsed, permissions::baseline_permissions());
    assert_eq!(parsed.len(), 18);
}

#[test]
fn password_hashes_use_argon2id_cffi_defaults_and_roundtrip() {
    let hash = password::hash_password("Secret123").unwrap();
    assert!(
        hash.starts_with("$argon2id$v=19$m=65536,t=3,p=4$"),
        "{hash}"
    );
    assert!(password::verify_password("Secret123", &hash));
    assert!(!password::verify_password("secret123", &hash));
    assert!(!password::verify_password("Secret123", "not-a-hash"));
    assert_eq!(
        password::hash_password("").unwrap_err(),
        "password must not be empty"
    );
}

#[test]
fn password_policy_messages_match_python() {
    let err = password::validate_password_policy("short1", None).unwrap_err();
    assert_eq!(err.code, codes::PASSWORD_TOO_WEAK);
    assert_eq!(err.message, "password too short");

    let err = password::validate_password_policy("abcdefgh", None).unwrap_err();
    assert_eq!(err.message, "password must include letters and digits");

    let err = password::validate_password_policy("12345678", None).unwrap_err();
    assert_eq!(err.message, "password must include letters and digits");

    let err = password::validate_password_policy("Password123", None).unwrap_err();
    assert_eq!(err.message, "password is too common");

    let err = password::validate_password_policy("Secret123", Some("Secret123")).unwrap_err();
    assert_eq!(err.code, codes::PASSWORD_SAME_AS_OLD);
    assert_eq!(
        err.message,
        "new password must differ from current password"
    );

    assert!(password::validate_password_policy("Secret123", Some("Other123")).is_ok());
}

#[test]
fn email_normalization_and_validation() {
    assert_eq!(email::normalize_email(None), None);
    assert_eq!(email::normalize_email(Some("  ")), None);
    assert_eq!(
        email::normalize_email(Some("  Alice@Example.COM ")),
        Some("alice@example.com".into())
    );
    assert_eq!(
        email::parse_optional_email(Some("a@b.co"), true).unwrap(),
        Some("a@b.co".into())
    );
    assert_eq!(email::parse_optional_email(Some(" "), true).unwrap(), None);
    let err = email::parse_optional_email(Some("not-an-email"), true).unwrap_err();
    assert_eq!(err.code, codes::EMAIL_INVALID);
    assert_eq!(err.status, 400);
    assert_eq!(err.message, "invalid email address");
    // required_valid=false skips the format check
    assert_eq!(
        email::parse_optional_email(Some("bad"), false).unwrap(),
        Some("bad".into())
    );
}

#[test]
fn permission_catalog_and_checks() {
    assert_eq!(permissions::permissions().len(), 59);
    assert_eq!(permissions::assignable_keys().len(), 56);
    assert!(!permissions::is_known("nope"));

    let err =
        permissions::validate_permission_keys(&["experts".into(), "zzz".into(), "aaa".into()])
            .unwrap_err();
    assert_eq!(err, "unknown permission keys: ['aaa', 'zzz']");

    // legacy umbrella expands to tabs; unknown/retired parents dropped on expand
    let expanded = permissions::expand_permission_grants(&["sso".into(), "experts".into()]);
    assert_eq!(
        expanded,
        vec![
            "sso_feishu",
            "sso_wecom",
            "sso_dingtalk",
            "sso_oidc",
            "sso_ldap",
            "experts"
        ]
    );

    let admin = User {
        id: 1,
        username: "root".into(),
        role: "admin".into(),
        display_name: None,
        locale: "zh".into(),
        permissions: vec![],
    };
    assert!(permissions::user_has_permission(&admin, "backup"));
    assert_eq!(permissions::effective_permissions(&admin).len(), 56);

    let user = User {
        id: 2,
        username: "u".into(),
        role: "user".into(),
        display_name: None,
        locale: "zh".into(),
        permissions: vec!["connectors".into(), "sso".into()],
    };
    // retired umbrella still grants its tabs both ways
    assert!(permissions::user_has_permission(&user, "connector_builtin"));
    assert!(permissions::user_has_permission(&user, "sso_feishu"));
    assert!(permissions::user_has_permission(&user, "connectors"));
    assert!(permissions::user_has_permission(&user, "sso"));
    assert!(!permissions::user_has_permission(&user, "users"));
    assert!(!permissions::user_has_permission(&user, "unknown"));

    // non-admin can only assign held permissions
    let err = permissions::assert_can_assign_permissions(&user, &["users".into()]).unwrap_err();
    assert_eq!(err.code, codes::FORBIDDEN);
    assert_eq!(
        err.details.get("missing"),
        Some(&serde_json::json!(["users"]))
    );
    assert!(permissions::assert_can_assign_permissions(&user, &["experts".into()]).is_err());
}

#[test]
fn manager_lifecycle_and_audit() {
    let db = fresh_db();
    let cfg = OctopConfig::default();
    let manager = UserManager::new(&db, &cfg);
    let created = manager
        .create(CreateUser {
            username: "root".into(),
            password: Some("RootPass123".into()),
            role: "admin".into(),
            display_name: Some("Root".into()),
            locale: None,
            permissions: vec![],
            email: Some("Root@Example.com".into()),
            role_name: None,
        })
        .unwrap();
    assert_eq!(created.username, "root");
    assert_eq!(created.locale, "zh");
    let row = manager.get_row(created.id).unwrap().unwrap();
    assert_eq!(row.email.as_deref(), Some("root@example.com"));
    assert!(row.password_hash.is_some());
    assert_eq!(row.password_version, 0);

    // login by email works too
    let authed = manager
        .authenticate("root@example.com", "RootPass123")
        .unwrap();
    assert_eq!(authed.unwrap().id, created.id);
    assert!(manager.authenticate("root", "wrong").unwrap().is_none());

    // change password bumps password_version
    manager
        .change_password("root", "RootPass123", "NewRoot456")
        .unwrap();
    let row = manager.get_row(created.id).unwrap().unwrap();
    assert_eq!(row.password_version, 1);
    assert!(manager
        .authenticate("root", "RootPass123")
        .unwrap()
        .is_none());

    // duplicate email and bad username shapes
    let dup = manager
        .create(CreateUser {
            username: "other".into(),
            password: Some("OtherPass123".into()),
            role: "user".into(),
            display_name: None,
            locale: None,
            permissions: vec![],
            email: Some("root@example.com".into()),
            role_name: None,
        })
        .unwrap_err();
    assert_eq!(dup.code, codes::EMAIL_TAKEN);
    let bad = manager
        .create(CreateUser {
            username: "../evil".into(),
            password: Some("OtherPass123".into()),
            role: "user".into(),
            display_name: None,
            locale: None,
            permissions: vec![],
            email: None,
            role_name: None,
        })
        .unwrap_err();
    assert_eq!(bad.code, codes::SLASH_BAD_ARGS);
    assert_eq!(bad.status, 400);

    // unknown permission keys map to FORBIDDEN 400
    let bad_perms = manager
        .create(CreateUser {
            username: "eve".into(),
            password: Some("EvePass123".into()),
            role: "user".into(),
            display_name: None,
            locale: None,
            permissions: vec!["nope".into()],
            email: None,
            role_name: None,
        })
        .unwrap_err();
    assert_eq!(bad_perms.code, codes::FORBIDDEN);
    assert_eq!(bad_perms.status, 400);
    assert_eq!(bad_perms.message, "unknown permission keys: ['nope']");

    // audit rows: auth.login + user.password_changed
    let actions: Vec<String> = db
        .with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT action FROM audit_log ORDER BY id")?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .unwrap();
    assert_eq!(
        actions,
        vec![
            "auth.login",
            "auth.failed",
            "user.password_changed",
            "auth.failed"
        ]
    );
}

#[test]
fn workspace_root_denied_posix_paths() {
    for p in [
        "/proc", "/proc/1", "/etc", "/etc/passwd", "/dev", "/sys", "/root",
        "/private/etc", "/private/etc/ssh",
    ] {
        assert!(policies::denied_host_path(p), "should deny {p}");
    }
    for p in ["/tmp", "/home/alice", "/workspace", "/procurement/data", "", "C:/Users"] {
        assert!(!policies::denied_host_path(p), "should allow {p}");
    }
}

#[test]
fn workspace_root_normalize_uses_posix_separators() {
    let dir = std::env::temp_dir().join("octop-ws-root-test");
    let _ = std::fs::create_dir_all(&dir);
    let got = policies::normalize_workspace_root_dir(Some(&dir.to_string_lossy())).unwrap();
    assert!(got.is_some());
    let text = got.unwrap();
    assert!(!text.contains('\\'), "as_posix() expected, got {text}");
    let _ = std::fs::remove_dir(&dir);
}
