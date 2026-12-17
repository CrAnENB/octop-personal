//! One-time copy of the legacy personal home (`~/.octop`) into the new
//! `~/.ferriocto` location.
//!
//! Copy-only: the legacy tree is never modified or deleted. The migration is
//! idempotent (an existing new root means "done"), best-effort (callers log
//! and ignore errors), and skipped entirely when the user pinned a custom
//! home via `FERRIOCTO_HOME` / `OCTOP_HOME`.

use std::fs;
use std::path::{Path, PathBuf};

// shortcut: ≤5000 files, ≤64MB/file, ≤512MB total, ≤8 depth; raise only when a real user home demonstrably exceeds these (with explicit user consent).
const MAX_FILES: usize = 5000;
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
const MAX_DEPTH: usize = 8;

/// Result of a migration attempt, suitable for logs and assertions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationOutcome {
    /// Legacy tree was copied; `file_count` regular files were written.
    Migrated { file_count: usize },
    /// Nothing was copied. `reason` is safe to log verbatim.
    Skipped { reason: String },
    /// No legacy home to migrate (missing or empty directory).
    NoLegacy,
}

fn env_nonempty(key: &str) -> bool {
    std::env::var(key)
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
}

fn legacy_home() -> PathBuf {
    crate::personal::user_home().join(".octop")
}

fn new_home() -> PathBuf {
    crate::personal::user_home().join(".ferriocto")
}

/// Preserve directory permission bits on Unix; Windows ACLs are left at the
/// default (file attributes still travel with [`fs::copy`]).
#[cfg(unix)]
fn copy_dir_permissions(src: &Path, dst: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = fs::metadata(src) {
        let _ = fs::set_permissions(dst, meta.permissions());
    }
}

#[cfg(not(unix))]
fn copy_dir_permissions(_src: &Path, _dst: &Path) {}

/// Read-only pass: validate the safety caps and build the copy plan.
/// Directories are collected parent-first so creation cannot fail on a
/// missing parent. Symlinks are skipped so the copy cannot escape the tree.
fn collect(
    src_dir: &Path,
    dst_dir: &Path,
    dirs: &mut Vec<(PathBuf, PathBuf)>,
    files: &mut Vec<(PathBuf, PathBuf)>,
    total: &mut u64,
    depth: usize,
) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err(format!(
            "legacy home exceeds max depth {MAX_DEPTH} at {}",
            src_dir.display()
        ));
    }
    dirs.push((src_dir.to_path_buf(), dst_dir.to_path_buf()));
    let entries =
        fs::read_dir(src_dir).map_err(|e| format!("cannot read {}: {e}", src_dir.display()))?;
    for entry in entries {
        let entry =
            entry.map_err(|e| format!("cannot read entry under {}: {e}", src_dir.display()))?;
        let src = entry.path();
        let dst = dst_dir.join(entry.file_name());
        let meta = entry
            .metadata()
            .map_err(|e| format!("cannot stat {}: {e}", src.display()))?;
        if meta.is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect(&src, &dst, dirs, files, total, depth + 1)?;
        } else if meta.is_file() {
            if meta.len() > MAX_FILE_BYTES {
                return Err(format!(
                    "file {} exceeds {MAX_FILE_BYTES} bytes",
                    src.display()
                ));
            }
            if files.len() >= MAX_FILES {
                return Err(format!("legacy home exceeds {MAX_FILES} files"));
            }
            *total = total.saturating_add(meta.len());
            if *total > MAX_TOTAL_BYTES {
                return Err(format!("legacy home exceeds {MAX_TOTAL_BYTES} total bytes"));
            }
            files.push((src, dst));
        }
    }
    Ok(())
}

/// Copy `~/.octop` into `~/.ferriocto` without ever touching the source.
/// Errors are returned (never panicked); the caller should log and continue.
pub fn migrate_legacy_home() -> Result<MigrationOutcome, String> {
    // A pinned home means tests / custom installs — never relocate those.
    if env_nonempty("FERRIOCTO_HOME") || env_nonempty("OCTOP_HOME") {
        return Ok(MigrationOutcome::Skipped {
            reason: "custom home pinned via FERRIOCTO_HOME/OCTOP_HOME".into(),
        });
    }

    let legacy = legacy_home();
    let new = new_home();
    if new.exists() {
        return Ok(MigrationOutcome::Skipped {
            reason: format!("new home already exists: {}", new.display()),
        });
    }
    if !legacy.exists() {
        return Ok(MigrationOutcome::NoLegacy);
    }
    if !legacy.is_dir() {
        return Err(format!(
            "legacy home exists but is not a directory: {}",
            legacy.display()
        ));
    }
    if fs::read_dir(&legacy)
        .map_err(|e| format!("cannot read {}: {e}", legacy.display()))?
        .next()
        .is_none()
    {
        return Ok(MigrationOutcome::NoLegacy);
    }

    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let mut total = 0u64;
    collect(&legacy, &new, &mut dirs, &mut files, &mut total, 0)?;

    for (src, dst) in &dirs {
        fs::create_dir_all(dst).map_err(|e| format!("cannot create {}: {e}", dst.display()))?;
        copy_dir_permissions(src, dst);
    }
    let mut file_count = 0usize;
    for (src, dst) in &files {
        fs::copy(src, dst)
            .map_err(|e| format!("cannot copy {} -> {}: {e}", src.display(), dst.display()))?;
        file_count += 1;
    }
    Ok(MigrationOutcome::Migrated { file_count })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Point `user_home()` at a fresh temp directory and restore every env
    /// var on drop. Serialised via the shared `TEST_HOME_LOCK`.
    struct EnvGuard {
        saved: Vec<(&'static str, Option<OsString>)>,
        temp: PathBuf,
    }

    impl EnvGuard {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            const KEYS: [&str; 4] = ["FERRIOCTO_HOME", "OCTOP_HOME", "HOME", "USERPROFILE"];
            let saved = KEYS.iter().map(|k| (*k, std::env::var_os(k))).collect();
            let n = SEQ.fetch_add(1, Ordering::SeqCst);
            let temp = std::env::temp_dir().join(format!(
                "ferriocto-home-migration-{}-{}-{tag}",
                std::process::id(),
                n
            ));
            let _ = fs::remove_dir_all(&temp);
            fs::create_dir_all(&temp).expect("create temp home");
            for key in KEYS {
                std::env::remove_var(key);
            }
            std::env::set_var("HOME", &temp);
            std::env::set_var("USERPROFILE", &temp);
            Self { saved, temp }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (key, value) in &self.saved {
                match value {
                    Some(v) => std::env::set_var(key, v),
                    None => std::env::remove_var(key),
                }
            }
            let _ = fs::remove_dir_all(&self.temp);
        }
    }

    #[test]
    fn migrates_legacy_files_and_keeps_source() {
        let _lock = crate::personal::TEST_HOME_LOCK.lock().unwrap();
        let guard = EnvGuard::new("copy");
        let legacy = guard.temp.join(".octop");
        let new = guard.temp.join(".ferriocto");
        fs::create_dir_all(legacy.join("workspaces/w1")).unwrap();
        fs::write(legacy.join("config.json"), "{\"a\":1}").unwrap();
        fs::write(legacy.join("workspaces/w1/note.txt"), "hello").unwrap();

        let outcome = migrate_legacy_home().unwrap();
        assert_eq!(outcome, MigrationOutcome::Migrated { file_count: 2 });
        assert_eq!(
            fs::read_to_string(new.join("config.json")).unwrap(),
            "{\"a\":1}"
        );
        assert_eq!(
            fs::read_to_string(new.join("workspaces/w1/note.txt")).unwrap(),
            "hello"
        );
        // Source tree is untouched.
        assert!(legacy.join("config.json").is_file());
        assert!(legacy.join("workspaces/w1/note.txt").is_file());
    }

    #[test]
    fn skips_when_new_home_already_exists() {
        let _lock = crate::personal::TEST_HOME_LOCK.lock().unwrap();
        let guard = EnvGuard::new("new-exists");
        let legacy = guard.temp.join(".octop");
        let new = guard.temp.join(".ferriocto");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("old.txt"), "old").unwrap();
        fs::create_dir_all(&new).unwrap();

        assert!(matches!(
            migrate_legacy_home().unwrap(),
            MigrationOutcome::Skipped { .. }
        ));
        assert!(legacy.join("old.txt").is_file());
        assert!(!new.join("old.txt").exists());
    }

    #[test]
    fn no_legacy_when_source_is_missing() {
        let _lock = crate::personal::TEST_HOME_LOCK.lock().unwrap();
        let guard = EnvGuard::new("no-legacy");
        assert_eq!(migrate_legacy_home().unwrap(), MigrationOutcome::NoLegacy);
        assert!(!guard.temp.join(".ferriocto").exists());
    }

    #[test]
    fn skips_when_a_custom_home_env_var_is_set() {
        let _lock = crate::personal::TEST_HOME_LOCK.lock().unwrap();
        for key in ["FERRIOCTO_HOME", "OCTOP_HOME"] {
            let guard = EnvGuard::new("pinned");
            let legacy = guard.temp.join(".octop");
            fs::create_dir_all(&legacy).unwrap();
            fs::write(legacy.join("old.txt"), "old").unwrap();
            std::env::set_var(key, guard.temp.join("custom-home"));

            assert!(matches!(
                migrate_legacy_home().unwrap(),
                MigrationOutcome::Skipped { .. }
            ));
            assert!(legacy.join("old.txt").is_file());
            assert!(!guard.temp.join(".ferriocto").exists());
        }
    }
}
