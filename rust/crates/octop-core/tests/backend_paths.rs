//! Parity vectors for the agent backend-spec path guards ported from
//! `octop.infra.utils.host_dirs` / `octop.infra.users.resource_policy` /
//! `octop.infra.agents.workspace.dir`. Expected values were produced by running
//! the Python implementation on Windows (see conversation log).

use octop_core::users::policies;
use serde_json::{json, Value};
use std::path::Path;

fn home() -> String {
    let raw = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .expect("HOME/USERPROFILE");
    policies::host_path_text(&raw)
}

fn fwd(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn home_sub(rel: &str) -> String {
    format!("{}/{}", home(), rel)
}

/// A path that resolves outside home on every platform.
fn outside_home() -> String {
    format!("{}/../octop-outside-test", home())
}

fn allowed_root() -> String {
    home()
}

#[test]
fn filesystem_root_detection_matches_upstream() {
    for v in [None, Some(""), Some("  "), Some("/"), Some("\\")] {
        assert!(policies::is_host_filesystem_root(v), "{v:?} should be host root");
    }
    assert!(!policies::is_host_filesystem_root(Some("C:/x")));
    assert!(!policies::is_host_filesystem_root(Some("foo")));
    if cfg!(windows) {
        assert!(policies::is_host_filesystem_root(Some("C:/")));
        assert!(policies::is_host_filesystem_root(Some("C:")));
        assert!(policies::is_host_filesystem_root(Some("C:\\")));
        assert!(!policies::is_host_filesystem_root(Some("C:/x")));
    }
}

#[test]
fn iter_local_backend_root_dirs_matches_upstream() {
    let cases: Vec<(Value, Vec<&str>)> = vec![
        (json!({"type": "local_shell"}), vec!["/"]),
        (json!({"type": "local_shell", "root_dir": ""}), vec!["/"]),
        (json!({"type": "local_shell", "root_dir": "/"}), vec!["/"]),
        (json!({"type": "local_shell", "root_dir": "C:/"}), vec!["C:/"]),
        (
            json!({"type": "filesystem", "root_dir": "C:/Users/testuser"}),
            vec!["C:/Users/testuser"],
        ),
        (json!({"type": "s3"}), vec![]),
        (json!("notadict"), vec![]),
        (
            json!({"type": "composite", "default": {"type": "local_shell"},
                   "routes": {"a": {"type": "local_shell", "root_dir": "C:/Windows"}, "b": {"type": "s3"}}}),
            vec!["/", "C:/Windows"],
        ),
        (json!({"type": "named", "name": "x"}), vec![]),
    ];
    for (spec, want) in cases {
        assert_eq!(policies::iter_local_backend_root_dirs(&spec), want, "spec={spec}");
    }
}

#[test]
fn assert_safe_host_path_vectors() {
    // invalid / blank
    assert_eq!(
        policies::assert_safe_host_path("", false, None).unwrap_err(),
        "invalid path"
    );

    // relative paths resolve against CWD (realpath semantics), never error
    let rel = policies::assert_safe_host_path("some/relative/dir", false, None).unwrap();
    assert!(rel.is_absolute());

    // traversal is normalized
    let norm = home_sub("a/../b");
    let got = policies::assert_safe_host_path(&norm, false, None).unwrap();
    assert_eq!(fwd(&got), home_sub("b"));

    // home jail
    assert!(policies::assert_safe_host_path(&home(), true, None).is_ok());
    assert!(policies::assert_safe_host_path(&home_sub("a"), true, None).is_ok());
    assert_eq!(
        policies::assert_safe_host_path(&outside_home(), true, None).unwrap_err(),
        "path outside home"
    );

    // root jail
    assert!(policies::assert_safe_host_path(&home_sub("a"), false, Some(&allowed_root())).is_ok());
    assert_eq!(
        policies::assert_safe_host_path(&outside_home(), false, Some(&allowed_root()))
            .unwrap_err(),
        "path outside allowed workspace root"
    );
    // sibling prefix must not pass containment
    let sibling = format!("{}2/a", home());
    assert_eq!(
        policies::assert_safe_host_path(&sibling, false, Some(&allowed_root())).unwrap_err(),
        "path outside allowed workspace root"
    );
    // traversal out of the jail
    let escape = home_sub("a/../../octop-outside-test");
    assert!(policies::assert_safe_host_path(&escape, false, Some(&allowed_root())).is_err());
}

#[cfg(unix)]
#[test]
fn posix_denylist_applies_to_safe_host_path() {
    for p in ["/etc", "/etc/passwd", "/proc/1", "/sys", "/dev", "/root"] {
        assert_eq!(
            policies::assert_safe_host_path(p, false, None).unwrap_err(),
            "path not allowed",
            "p={p}"
        );
    }
    assert!(policies::assert_safe_host_path("/tmp", false, None).is_ok());
}

#[test]
fn assert_backend_within_user_root_vectors() {
    let root = allowed_root();
    // None / {} are no-ops
    assert!(policies::assert_backend_within_user_root(None, Some(&root), false).is_ok());
    assert!(policies::assert_backend_within_user_root(Some(&json!({})), Some(&root), false).is_ok());

    // sentinel root_dir skipped unless reject_host_root
    let sentinel = json!({"type": "local_shell"});
    assert!(policies::assert_backend_within_user_root(Some(&sentinel), Some(&root), false).is_ok());
    assert_eq!(
        policies::assert_backend_within_user_root(Some(&sentinel), Some(&root), true).unwrap_err(),
        "path outside allowed workspace root"
    );

    // explicit root inside / outside
    let inside = json!({"type": "local_shell", "root_dir": home_sub("sub")});
    assert!(policies::assert_backend_within_user_root(Some(&inside), Some(&root), true).is_ok());
    let outside = json!({"type": "local_shell", "root_dir": outside_home()});
    assert_eq!(
        policies::assert_backend_within_user_root(Some(&outside), Some(&root), false).unwrap_err(),
        "path outside allowed workspace root"
    );

    // composite routes are checked too
    let composite = json!({
        "type": "composite",
        "default": {"type": "local_shell"},
        "routes": {"a": {"type": "local_shell", "root_dir": outside_home()}}
    });
    assert!(policies::assert_backend_within_user_root(Some(&composite), Some(&root), false).is_err());

    // no policy root → generic guard (host root allowed)
    assert!(policies::assert_backend_within_user_root(Some(&sentinel), None, false).is_ok());
    assert!(policies::assert_backend_within_user_root(Some(&inside), Some(""), false).is_ok());
}

#[test]
fn raise_if_backend_outside_user_root_maps_error_codes() {
    let bad = json!({"type": "local_shell", "root_dir": outside_home()});
    let err = policies::raise_if_backend_outside_user_root(Some(&allowed_root()), Some(&bad), false)
        .unwrap_err();
    assert_eq!(err.code, "WORKSPACE_ROOT_RESTRICTED");
    assert_eq!(err.message, "path outside allowed workspace root");

    // no policy root → WORKSPACE_OP_UNSUPPORTED; on unix "/etc" trips the denylist
    #[cfg(unix)]
    {
        let etc = json!({"type": "local_shell", "root_dir": "/etc"});
        let err = policies::raise_if_backend_outside_user_root(None, Some(&etc), false).unwrap_err();
        assert_eq!(err.code, "WORKSPACE_OP_UNSUPPORTED");
    }
}

#[test]
fn clamp_backend_to_workspace_root_vectors() {
    let root = allowed_root();

    // no policy root → unchanged
    assert_eq!(policies::clamp_backend_to_workspace_root(None, None).unwrap(), Value::Null);
    assert_eq!(
        policies::clamp_backend_to_workspace_root(Some(&json!({"type": "s3"})), Some("")).unwrap(),
        json!({"type": "s3"})
    );

    // missing backend → default local backend under the root
    let default = policies::clamp_backend_to_workspace_root(None, Some(&root)).unwrap();
    assert_eq!(
        default,
        json!({"type": "local_shell", "root_dir": root, "virtual_mode": true})
    );
    assert_eq!(
        policies::clamp_backend_to_workspace_root(Some(&json!({})), Some(&root)).unwrap(),
        json!({"type": "local_shell", "root_dir": root, "virtual_mode": true})
    );

    // sentinel roots are snapped onto the allowed root
    for backend in [
        json!({"type": "local_shell"}),
        json!({"type": "local_shell", "root_dir": "/"}),
    ] {
        let got = policies::clamp_backend_to_workspace_root(Some(&backend), Some(&root)).unwrap();
        assert_eq!(got, json!({"type": "local_shell", "root_dir": root}), "backend={backend}");
    }
    if cfg!(windows) {
        let drive = json!({"type": "local_shell", "root_dir": "C:/"});
        let got = policies::clamp_backend_to_workspace_root(Some(&drive), Some(&root)).unwrap();
        assert_eq!(got, json!({"type": "local_shell", "root_dir": root}));
    }

    // inside root kept (including extra fields)
    let inside = json!({"type": "local_shell", "root_dir": home_sub("sub"), "extra": 1});
    assert_eq!(
        policies::clamp_backend_to_workspace_root(Some(&inside), Some(&root)).unwrap(),
        inside
    );

    // outside root rejected
    let outside = json!({"type": "local_shell", "root_dir": outside_home()});
    assert_eq!(
        policies::clamp_backend_to_workspace_root(Some(&outside), Some(&root)).unwrap_err(),
        "path outside allowed workspace root"
    );

    // non-string root_dir → invalid path
    let bad_root = json!({"type": "local_shell", "root_dir": 123});
    assert_eq!(
        policies::clamp_backend_to_workspace_root(Some(&bad_root), Some(&root)).unwrap_err(),
        "invalid path"
    );

    // non-local backend untouched
    let s3 = json!({"type": "s3", "bucket": "b"});
    assert_eq!(
        policies::clamp_backend_to_workspace_root(Some(&s3), Some(&root)).unwrap(),
        s3
    );

    // composite: default snapped, local route clamped, non-local route untouched
    let composite = json!({
        "type": "composite",
        "default": {"type": "local_shell", "root_dir": "/"},
        "routes": {"a": {"type": "filesystem", "root_dir": home_sub("sub")}, "b": {"type": "s3"}}
    });
    let got = policies::clamp_backend_to_workspace_root(Some(&composite), Some(&root)).unwrap();
    assert_eq!(
        got,
        json!({
            "type": "composite",
            "default": {"type": "local_shell", "root_dir": root},
            "routes": {"a": {"type": "filesystem", "root_dir": home_sub("sub")}, "b": {"type": "s3"}}
        })
    );

    // composite with an outside route rejected
    let composite_bad = json!({
        "type": "composite",
        "default": {"type": "local_shell", "root_dir": "/"},
        "routes": {"a": {"type": "filesystem", "root_dir": outside_home()}}
    });
    assert!(policies::clamp_backend_to_workspace_root(Some(&composite_bad), Some(&root)).is_err());
}

#[test]
fn resolve_workspace_host_path_vectors() {
    // no backend / host-root backend → plain resolve
    assert_eq!(
        fwd(&policies::resolve_workspace_host_path(&home_sub("w1"), None).unwrap()),
        home_sub("w1")
    );
    assert_eq!(
        policies::resolve_workspace_host_path("   ", None).unwrap_err(),
        "workspace_dir is empty"
    );
    let host_root_backend = json!({"backend": {"type": "local_shell", "root_dir": "/"}});
    assert!(
        fwd(&policies::resolve_workspace_host_path("/.octop/workspaces/w1", Some(&host_root_backend)).unwrap())
            .ends_with("/.octop/workspaces/w1")
    );

    // scoped backend: agent-facing /.octop/... maps under root_dir
    let scoped = json!({"backend": {"type": "local_shell", "root_dir": home_sub("jail")}});
    assert_eq!(
        fwd(&policies::resolve_workspace_host_path("/.octop/workspaces/w1", Some(&scoped)).unwrap()),
        home_sub("jail/.octop/workspaces/w1")
    );
    assert_eq!(
        fwd(&policies::resolve_workspace_host_path("/", Some(&scoped)).unwrap()),
        home_sub("jail")
    );
    // absolute path inside the jail keeps its on-disk location
    assert_eq!(
        fwd(&policies::resolve_workspace_host_path(&home_sub("jail/sub"), Some(&scoped)).unwrap()),
        home_sub("jail/sub")
    );
    // absolute path outside the jail is returned resolved as-is (host FS op path)
    let outside_abs = outside_home();
    assert_eq!(
        fwd(&policies::resolve_workspace_host_path(&outside_abs, Some(&scoped)).unwrap()),
        policies::host_path_text(&outside_home())
    );
    // relative path joins under the jail root
    assert_eq!(
        fwd(&policies::resolve_workspace_host_path("rel/dir", Some(&scoped)).unwrap()),
        home_sub("jail/rel/dir")
    );
    // composite default local backend counts as scoped
    let composite = json!({"backend": {"type": "composite",
        "default": {"type": "local_shell", "root_dir": home_sub("jail")}}});
    assert_eq!(
        fwd(&policies::resolve_workspace_host_path("/.octop/workspaces/w1", Some(&composite)).unwrap()),
        home_sub("jail/.octop/workspaces/w1")
    );
}

#[test]
fn persisted_workspace_within_root_vectors() {
    let root = allowed_root();
    assert!(policies::persisted_workspace_within_root(
        &json!({"workspace_dir": home_sub("w1")}),
        Some(&root)
    ));
    assert!(!policies::persisted_workspace_within_root(
        &json!({"workspace_dir": outside_home()}),
        Some(&root)
    ));
    assert!(policies::persisted_workspace_within_root(
        &json!({"workspace_dir": "/.octop/workspaces/w1",
                "backend": {"type": "local_shell", "root_dir": home_sub("jail")}}),
        Some(&root)
    ));
    assert!(!policies::persisted_workspace_within_root(&json!({}), Some(&root)));
    assert!(!policies::persisted_workspace_within_root(
        &json!({"workspace_dir": 123}),
        Some(&root)
    ));
    assert!(!policies::persisted_workspace_within_root(
        &json!({"workspace_dir": home_sub("w1")}),
        None
    ));
}

#[test]
fn raise_if_workspace_dir_outside_user_root_vectors() {
    let root = allowed_root();
    // no policy → no-op
    assert!(policies::raise_if_workspace_dir_outside_user_root(
        None,
        &json!({"workspace_dir": outside_home()})
    )
    .is_ok());
    // blank / missing workspace_dir → no-op
    for cfg in [json!({}), json!({"workspace_dir": ""})] {
        assert!(policies::raise_if_workspace_dir_outside_user_root(Some(&root), &cfg).is_ok());
    }
    // inside → ok
    assert!(policies::raise_if_workspace_dir_outside_user_root(
        Some(&root),
        &json!({"workspace_dir": home_sub("w1")})
    )
    .is_ok());
    // outside → WORKSPACE_ROOT_RESTRICTED
    let err = policies::raise_if_workspace_dir_outside_user_root(
        Some(&root),
        &json!({"workspace_dir": outside_home()}),
    )
    .unwrap_err();
    assert_eq!(err.code, "WORKSPACE_ROOT_RESTRICTED");
    assert_eq!(err.message, "path outside allowed workspace root");
}

#[test]
fn apply_workspace_root_to_config_vectors() {
    let root = allowed_root();

    // no policy → untouched
    let mut cfg = json!({"workspace_dir": home_sub("w1")});
    policies::apply_workspace_root_to_config(None, &mut cfg, true).unwrap();
    assert_eq!(cfg, json!({"workspace_dir": home_sub("w1")}));

    // missing backend, fill_missing=false → left alone
    let mut cfg = json!({"workspace_dir": home_sub("w1")});
    policies::apply_workspace_root_to_config(Some(&root), &mut cfg, false).unwrap();
    assert!(cfg.get("backend").is_none());

    // missing backend, fill_missing=true → default local backend under root
    let mut cfg = json!({"workspace_dir": home_sub("w1")});
    policies::apply_workspace_root_to_config(Some(&root), &mut cfg, true).unwrap();
    assert_eq!(
        cfg["backend"],
        json!({"type": "local_shell", "root_dir": root, "virtual_mode": true})
    );

    // sentinel local root snapped
    let mut cfg = json!({"backend": {"type": "local_shell", "root_dir": "/"}});
    policies::apply_workspace_root_to_config(Some(&root), &mut cfg, false).unwrap();
    assert_eq!(cfg["backend"]["root_dir"], json!(root));

    // outside root rejected with WORKSPACE_ROOT_RESTRICTED
    let mut cfg = json!({"backend": {"type": "local_shell", "root_dir": outside_home()}});
    let err = policies::apply_workspace_root_to_config(Some(&root), &mut cfg, true).unwrap_err();
    assert_eq!(err.code, "WORKSPACE_ROOT_RESTRICTED");

    // non-local backend untouched
    let mut cfg = json!({"backend": {"type": "s3"}});
    policies::apply_workspace_root_to_config(Some(&root), &mut cfg, true).unwrap();
    assert_eq!(cfg["backend"], json!({"type": "s3"}));
}
