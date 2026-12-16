//! WorkBuddy → Octop personal edition migration.
//!
//! Migrates the local WorkBuddy skill library (`~/.workbuddy/skills/*`, plus
//! `skills-disabled/*`) into the personal edition's `<OCTOP_HOME>/skills/*`,
//! and carries over the official personalization config
//! (`app/app-config.json` → `personalization`, `app-config.json` locale,
//! `settings.json` → skillOverrides / enabledPlugins / variantModels).
//!
//! The source tree is only ever read. Every destination path is validated and
//! materialised inside a temporary directory before being renamed into place,
//! matching the safety model of `personal_skills::write_skill_files`.

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_SKILLS: usize = 300;
const MAX_FILES_PER_SKILL: usize = 200;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 32 * 1024 * 1024;
const MAX_DEPTH: usize = 6;
const PERSONALIZATION_FILE: &str = "personalization.json";

pub struct MigrationError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}

impl MigrationError {
    fn new(code: &'static str, status: u16, message: impl Into<String>) -> Self {
        Self { code, status, message: message.into() }
    }
}

pub type MigrationResult<T> = Result<T, MigrationError>;

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn personalization_file() -> PathBuf {
    crate::personal::personal_root().join(PERSONALIZATION_FILE)
}

fn read_json(path: &Path) -> Option<Value> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&raw).ok()
}

// ─────────────────────────── source discovery ───────────────────────────

fn name_from_skill_md(content: &str) -> Option<String> {
    let mut lines = content.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    for line in lines {
        if line.trim() == "---" {
            break;
        }
        if let Some(rest) = line.strip_prefix("name:") {
            let name = rest.trim().trim_matches(|c| c == '"' || c == '\'').trim();
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    None
}

fn valid_slug(raw: &str) -> bool {
    !raw.is_empty()
        && !raw.starts_with('.')
        && raw.chars().count() <= 100
        && !raw.contains('/')
        && !raw.contains('\\')
        && !raw.contains('\0')
        && !raw.chars().any(|c| c.is_control())
}

/// A relative POSIX path inside one skill directory, validated for the
/// personal-edition skill store (same rules as `personal_skills`).
fn valid_rel_path(raw: &str) -> bool {
    if raw.is_empty() || raw.starts_with('/') || raw.contains('\\') || raw.contains('\0') {
        return false;
    }
    raw.split('/').all(|seg| {
        !seg.is_empty()
            && seg != "."
            && seg != ".."
            && !seg.starts_with('.')
            && !seg.chars().any(|c| c.is_control())
    })
}

struct Candidate {
    slug: String,
    name: String,
    enabled: bool,
    origin: String, // "skills" | "skills-disabled"
    dir: PathBuf,
    files: Vec<(String, PathBuf, u64)>,
    size: u64,
    exists: bool,
}

fn walk_files(dir: &Path, base: &str, depth: usize, out: &mut Vec<(String, PathBuf, u64)>) -> bool {
    if depth > MAX_DEPTH || out.len() >= MAX_FILES_PER_SKILL {
        return false;
    }
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return true,
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "__MACOSX" || name == ".DS_Store" {
            continue;
        }
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let rel = if base.is_empty() { name.clone() } else { format!("{base}/{name}") };
        if !valid_rel_path(&rel) {
            continue;
        }
        if meta.is_dir() {
            if !walk_files(&entry.path(), &rel, depth + 1, out) {
                return false;
            }
        } else if meta.is_file() {
            if meta.len() > MAX_FILE_BYTES || out.len() >= MAX_FILES_PER_SKILL {
                return false;
            }
            out.push((rel, entry.path(), meta.len()));
        }
    }
    true
}

fn scan_dir(root: &Path, origin: &str, skills_root: &Path, out: &mut Vec<Candidate>) {
    let entries = match fs::read_dir(root) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_SKILLS {
            break;
        }
        let slug = entry.file_name().to_string_lossy().to_string();
        if !valid_slug(&slug) || entry.file_type().map(|t| t.is_symlink()).unwrap_or(false) {
            continue;
        }
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let skill_md = dir.join("SKILL.md");
        let content = match fs::read_to_string(&skill_md) {
            Ok(c) => c,
            Err(_) => continue,
        };
        let mut files = Vec::new();
        let complete = walk_files(&dir, "", 0, &mut files);
        if !complete || !files.iter().any(|(rel, _, _)| rel == "SKILL.md") {
            continue;
        }
        let size: u64 = files.iter().map(|(_, _, n)| *n).sum();
        out.push(Candidate {
            name: name_from_skill_md(&content).unwrap_or_else(|| slug.clone()),
            exists: skills_root.join(&slug).is_dir(),
            slug,
            enabled: origin == "skills",
            origin: origin.to_string(),
            dir,
            files,
            size,
        });
    }
}

/// WorkBuddy's `settings.json` → `skillOverrides` may disable a skill that
/// still lives in the enabled `skills/` directory. Mirror that state so the
/// migrated library behaves exactly like the original one.
fn effective_enabled(c: &Candidate, overrides: &Value) -> bool {
    if !c.enabled {
        return false;
    }
    let Some(o) = overrides.get(&c.slug) else { return true };
    if o.get("enabled").and_then(Value::as_bool) == Some(false) { return false; }
    if o.get("disabled").and_then(Value::as_bool) == Some(true) { return false; }
    if o.get("disable_model_invocation").and_then(Value::as_bool) == Some(true) { return false; }
    true
}

fn candidates() -> Vec<Candidate> {
    let wb = crate::workbuddy::workbuddy_root();
    let skills_root = crate::personal_skills::skills_root();
    let mut out = Vec::new();
    scan_dir(&wb.join("skills"), "skills", &skills_root, &mut out);
    scan_dir(&wb.join("skills-disabled"), "skills-disabled", &skills_root, &mut out);
    // A slug present in both stores: the enabled one wins, matching WorkBuddy.
    let mut seen = std::collections::HashSet::new();
    let mut dedup = Vec::new();
    for c in out {
        if seen.insert(c.slug.clone()) {
            dedup.push(c);
        }
    }
    let overrides = read_json(&wb.join("settings.json"))
        .and_then(|v| v.get("skillOverrides").cloned())
        .unwrap_or_else(|| json!({}));
    for c in &mut dedup {
        c.enabled = effective_enabled(c, &overrides);
    }
    dedup
}

// ───────────────────── official personalization config ─────────────────────

fn official_personalization() -> Value {
    let wb = crate::workbuddy::workbuddy_root();
    let cfg = read_json(&wb.join("app/app-config.json")).unwrap_or(Value::Null);
    let settings = read_json(&wb.join("settings.json")).unwrap_or(Value::Null);
    let personal = cfg.get("personalization");
    let custom_prompt = personal
        .and_then(|p| p.get("customPrompt"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let tone = personal
        .and_then(|p| p.get("toneStyle"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let locale = cfg
        .get("locale")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    json!({
        "found": cfg.is_object() || settings.is_object(),
        "source": "workbuddy.app-config",
        "locale": locale,
        "tone_style": tone,
        "custom_prompt": custom_prompt,
        "custom_prompt_chars": custom_prompt.chars().count(),
        "skill_overrides": settings.get("skillOverrides").cloned().unwrap_or_else(|| json!({})),
        "enabled_plugins": settings.get("enabledPlugins").cloned().unwrap_or_else(|| json!({})),
        "variant_models": settings.get("variantModels").cloned().unwrap_or_else(|| json!({})),
    })
}

/// The personalization snapshot stored on the Octop side (empty when never
/// migrated). Kept in its own file so backup/restore covers it.
pub fn personalization() -> Value {
    match read_json(&personalization_file()) {
        Some(v) if v.is_object() => v,
        _ => json!({"source": "none", "found": false}),
    }
}

fn candidate_value(c: &Candidate) -> Value {
    json!({
        "slug": c.slug,
        "name": c.name,
        "enabled": c.enabled,
        "origin": c.origin,
        "files": c.files.len(),
        "size": c.size,
        "exists": c.exists,
        "source": c.dir.to_string_lossy(),
    })
}

/// Read-only preview of what a migration would do.
pub fn preview() -> Value {
    let wb = crate::workbuddy::workbuddy_root();
    let list = candidates();
    let items: Vec<Value> = list.iter().map(candidate_value).collect();
    let p = official_personalization();
    json!({
        "ok": true,
        "home": wb.to_string_lossy(),
        "found": wb.is_dir(),
        "target": crate::personal_skills::skills_root().to_string_lossy(),
        "skills": items,
        "personalization": p,
        "personalization_applied": personalization().get("source").and_then(Value::as_str) == Some("workbuddy"),
    })
}

// ───────────────────────────── migration ─────────────────────────────

fn install_one(c: &Candidate, overwrite: bool) -> MigrationResult<&'static str> {
    let root = crate::personal_skills::skills_root();
    fs::create_dir_all(&root)
        .map_err(|e| MigrationError::new("MIGRATION_WRITE_FAILED", 500, e.to_string()))?;
    let target = root.join(&c.slug);
    if target.exists() && !overwrite {
        return Ok("skipped");
    }
    let token = now_ms();
    let tmp = root.join(format!(".migrate-{}-{token}", c.slug));
    if tmp.exists() {
        let _ = fs::remove_dir_all(&tmp);
    }
    fs::create_dir_all(&tmp)
        .map_err(|e| MigrationError::new("MIGRATION_WRITE_FAILED", 500, e.to_string()))?;
    let cleanup = |tmp: &Path| {
        let _ = fs::remove_dir_all(tmp);
    };
    for (rel, src, _) in &c.files {
        let dest = tmp.join(rel);
        if let Some(parent) = dest.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                cleanup(&tmp);
                return Err(MigrationError::new("MIGRATION_WRITE_FAILED", 500, e.to_string()));
            }
        }
        let bytes = match fs::read(src) {
            Ok(b) => b,
            Err(e) => {
                cleanup(&tmp);
                return Err(MigrationError::new("MIGRATION_READ_FAILED", 500, e.to_string()));
            }
        };
        if bytes.len() as u64 > MAX_FILE_BYTES || fs::write(&dest, &bytes).is_err() {
            cleanup(&tmp);
            return Err(MigrationError::new("MIGRATION_WRITE_FAILED", 500, "file write failed"));
        }
    }
    if !tmp.join("SKILL.md").is_file() {
        cleanup(&tmp);
        return Err(MigrationError::new("MIGRATION_INVALID", 400, "skill must contain SKILL.md"));
    }
    let mut backup: Option<PathBuf> = None;
    if target.exists() {
        let old = root.join(format!(".old-{}-{token}", c.slug));
        if fs::rename(&target, &old).is_err() {
            cleanup(&tmp);
            return Err(MigrationError::new("MIGRATION_WRITE_FAILED", 500, "backup failed"));
        }
        backup = Some(old);
    }
    if let Err(e) = fs::rename(&tmp, &target) {
        cleanup(&tmp);
        if let Some(old) = &backup {
            let _ = fs::rename(old, &target);
        }
        return Err(MigrationError::new("MIGRATION_WRITE_FAILED", 500, e.to_string()));
    }
    if let Some(old) = &backup {
        let _ = fs::remove_dir_all(old);
    }
    Ok(if backup.is_some() { "overwritten" } else { "migrated" })
}

/// Execute a migration. `body` accepts:
/// `{"skills": true, "personalization": true, "overwrite": false,
///   "slugs": ["a", "b"], "apply_prompt": false}`
pub fn migrate(body: &Value) -> MigrationResult<Value> {
    let wb = crate::workbuddy::workbuddy_root();
    if !wb.is_dir() {
        return Err(MigrationError::new(
            "MIGRATION_SOURCE_NOT_FOUND",
            404,
            format!("WorkBuddy 家目录不存在: {}", wb.display()),
        ));
    }
    let root = crate::personal_skills::skills_root();
    if wb.canonicalize().ok() == root.canonicalize().ok() && wb.canonicalize().is_ok() {
        return Err(MigrationError::new(
            "MIGRATION_SAME_ROOT",
            400,
            "来源与目标目录相同，无需迁移",
        ));
    }
    let want_skills = body.get("skills").and_then(Value::as_bool).unwrap_or(true);
    let want_personalization = body
        .get("personalization")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let overwrite = body.get("overwrite").and_then(Value::as_bool).unwrap_or(false);
    let selected: Option<std::collections::HashSet<String>> = body
        .get("slugs")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_string).collect());

    let mut items = Vec::new();
    let mut migrated = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;
    let mut total: u64 = 0;
    if want_skills {
        for c in candidates() {
            if selected.as_ref().is_some_and(|set| !set.contains(&c.slug)) {
                continue;
            }
            total = total.saturating_add(c.size);
            if total > MAX_TOTAL_BYTES {
                items.push(json!({"slug": c.slug, "status": "failed", "reason": "总大小超过上限"}));
                failed += 1;
                continue;
            }
            let status = match install_one(&c, overwrite) {
                Ok(s) => s,
                Err(e) => {
                    items.push(json!({"slug": c.slug, "status": "failed", "reason": e.message}));
                    failed += 1;
                    continue;
                }
            };
            if status == "skipped" {
                skipped += 1;
            } else {
                migrated += 1;
                // Keep the enabled/disabled state identical to WorkBuddy.
                let _ = crate::personal_skills::set_enabled(&c.slug, c.enabled);
            }
            items.push(json!({"slug": c.slug, "name": c.name, "status": status, "enabled": c.enabled}));
        }
    }

    let mut personalization_result = json!({"status": "skipped"});
    if want_personalization {
        let p = official_personalization();
        if p.get("found").and_then(Value::as_bool) == Some(true) {
            let snapshot = json!({
                "source": "workbuddy",
                "migrated_at": now_ms() as u64,
                "home": wb.to_string_lossy(),
                "locale": p.get("locale").cloned().unwrap_or(Value::Null),
                "tone_style": p.get("tone_style").cloned().unwrap_or(Value::Null),
                "custom_prompt": p.get("custom_prompt").cloned().unwrap_or(Value::Null),
                "skill_overrides": p.get("skill_overrides").cloned().unwrap_or(Value::Null),
                "enabled_plugins": p.get("enabled_plugins").cloned().unwrap_or(Value::Null),
                "variant_models": p.get("variant_models").cloned().unwrap_or(Value::Null),
            });
            let path = personalization_file();
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            match fs::write(&path, snapshot.to_string()) {
                Ok(_) => personalization_result = json!({"status": "migrated", "config": personalization()}),
                Err(e) => personalization_result = json!({"status": "failed", "reason": e.to_string()}),
            }
        } else {
            personalization_result = json!({"status": "not_found"});
        }
    }

    Ok(json!({
        "ok": true,
        "home": wb.to_string_lossy(),
        "skills": {
            "migrated": migrated,
            "skipped": skipped,
            "failed": failed,
            "overwrite": overwrite,
            "items": items,
        },
        "personalization": personalization_result,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rel_path_validation_is_strict() {
        assert!(valid_rel_path("SKILL.md"));
        assert!(valid_rel_path("refs/guide.md"));
        assert!(!valid_rel_path("../evil"));
        assert!(!valid_rel_path("/abs"));
        assert!(!valid_rel_path("a\\b"));
        assert!(!valid_rel_path(".hidden"));
        assert!(!valid_rel_path("a/./b"));
    }

    #[test]
    fn frontmatter_name_is_parsed() {
        let raw = "---\nname: My Skill\ndescription: hi\n---\n# body";
        assert_eq!(name_from_skill_md(raw).as_deref(), Some("My Skill"));
        assert_eq!(name_from_skill_md("# no frontmatter"), None);
    }

    #[test]
    fn preview_is_safe_when_source_missing() {
        let v = preview();
        assert!(v.get("skills").and_then(Value::as_array).is_some());
        assert!(v.get("personalization").is_some_and(Value::is_object));
        assert!(v.get("home").and_then(Value::as_str).is_some());
    }
}
