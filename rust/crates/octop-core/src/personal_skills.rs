//! Personal-edition skills: local `SKILL.md` library + ZIP/URL import/export.
//!
//! Layout is intentionally identical to an Octop agent workspace's `skills/`
//! folder: `<OCTOP_HOME>/skills/<slug>/SKILL.md` plus any supporting files
//! (`scripts/`, `references/`, ...). A skill ZIP exported by this module can be
//! imported by the original Octop dashboard and vice versa.
//!
//! Unlike the multi-user server there is no agent/package/mount layer: every
//! skill lives directly under the local skills root, and the enabled set is
//! kept in `<OCTOP_HOME>/skills-state.json` (`{"disabled": ["slug", ...]}`).

use base64::Engine;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_ZIP_BYTES: usize = 64 * 1024 * 1024;
const MAX_TOTAL_UNCOMPRESSED: u64 = 128 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_FILES: usize = 2000;
const MAX_SKILL_CONTENT: usize = 1024 * 1024;
const PROMPT_SKILL_CHARS: usize = 12000;
const PROMPT_TOTAL_CHARS: usize = 32000;

/// Error with a stable machine code and an HTTP status hint.
#[derive(Debug, Clone)]
pub struct SkillError {
    pub code: &'static str,
    pub message: String,
    pub status: u16,
}

impl SkillError {
    fn new(code: &'static str, status: u16, message: impl Into<String>) -> Self {
        Self {
            code,
            status,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for SkillError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

pub type SkillResult<T> = Result<T, SkillError>;

/// One file inside a skill ZIP: `(relative path, bytes)`.
type SkillPackageFile = (String, Vec<u8>);
/// One parsed skill from a ZIP: `(slug, files)`.
type ParsedSkill = (String, Vec<SkillPackageFile>);

// ───────────────────────────── paths / state ─────────────────────────────

pub fn skills_root() -> PathBuf {
    crate::personal::personal_root().join("skills")
}

fn state_file() -> PathBuf {
    crate::personal::personal_root().join("skills-state.json")
}

fn parse_disabled(raw: &str) -> BTreeSet<String> {
    let parsed: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
    parsed
        .get("disabled")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn load_disabled() -> BTreeSet<String> {
    match std::fs::read_to_string(state_file()) {
        Ok(raw) => parse_disabled(&raw),
        Err(_) => BTreeSet::new(),
    }
}

fn save_disabled(disabled: &BTreeSet<String>) -> SkillResult<()> {
    let path = state_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| SkillError::new("SKILL_STATE_FAILED", 500, e.to_string()))?;
    }
    let body = json!({"disabled": disabled.iter().cloned().collect::<Vec<_>>()});
    std::fs::write(&path, body.to_string())
        .map_err(|e| SkillError::new("SKILL_STATE_FAILED", 500, e.to_string()))
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn mtime_secs(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ───────────────────────────── validation ─────────────────────────────

fn validate_slug(raw: &str) -> SkillResult<String> {
    let s = raw.trim();
    if s.is_empty()
        || s.starts_with('.')
        || s.contains('/')
        || s.contains('\\')
        || s.contains('\0')
        || s.chars().any(|c| c.is_control())
        || s.chars().count() > 100
    {
        return Err(SkillError::new(
            "SKILL_SLUG_INVALID",
            400,
            format!("invalid skill name: {raw:?}"),
        ));
    }
    Ok(s.to_string())
}

/// Normalize and validate a POSIX-style relative path inside a skill folder.
/// A trailing `/` marks an empty directory entry.
fn validate_rel_path(raw: &str) -> SkillResult<String> {
    if raw.is_empty() || raw.contains('\0') || raw.contains('\\') {
        return Err(SkillError::new(
            "SKILL_FORBIDDEN_PATH",
            400,
            format!("invalid skill file path: {raw:?}"),
        ));
    }
    let is_dir = raw.ends_with('/');
    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty() || raw.len() > 512 {
        return Err(SkillError::new(
            "SKILL_FORBIDDEN_PATH",
            400,
            format!("invalid skill file path: {raw:?}"),
        ));
    }
    for (idx, part) in trimmed.split('/').enumerate() {
        if part.is_empty() || part == "." || part == ".." {
            return Err(SkillError::new(
                "SKILL_FORBIDDEN_PATH",
                400,
                format!("unsafe skill file path: {raw:?}"),
            ));
        }
        if idx == 0 && part.contains(':') {
            return Err(SkillError::new(
                "SKILL_FORBIDDEN_PATH",
                400,
                format!("unsafe skill file path: {raw:?}"),
            ));
        }
        if part.chars().any(|c| c.is_control()) {
            return Err(SkillError::new(
                "SKILL_FORBIDDEN_PATH",
                400,
                format!("unsafe skill file path: {raw:?}"),
            ));
        }
    }
    let mut out = trimmed.to_string();
    if is_dir {
        out.push('/');
    }
    Ok(out)
}

fn slug_from_name(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        if ch.is_alphanumeric() || ch == '-' || ch == '_' || ch == '.' || (ch as u32) > 0x7f && !ch.is_whitespace() {
            out.push(ch);
        } else if (ch.is_whitespace() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
            && !out.ends_with('-') {
                out.push('-');
            }
    }
    let out = out.trim_matches(|c| c == '.' || c == '-').to_string();
    if out.is_empty() || out.starts_with('.') || out.chars().count() > 100 {
        "imported-skill".to_string()
    } else {
        out
    }
}

fn fallback_slug_from_filename(filename: &str) -> String {
    let base = filename.rsplit(['/', '\\']).next().unwrap_or(filename);
    let stem = if base.to_ascii_lowercase().ends_with(".zip") {
        &base[..base.len() - 4]
    } else {
        base
    };
    slug_from_name(stem)
}

// ───────────────────────────── summaries ─────────────────────────────

fn read_skill_content(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join("SKILL.md")).ok()
}

fn parse_meta(content: &str) -> Map<String, Value> {
    crate::frontmatter::parse_frontmatter(content).0
}

fn summary_value(
    slug: &str,
    meta: &Map<String, Value>,
    enabled: bool,
    file_count: usize,
    size: u64,
    updated_at: u64,
) -> Value {
    let name = meta
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(slug);
    let description = meta.get("description").and_then(Value::as_str).unwrap_or("");
    let version = meta.get("version").and_then(Value::as_str).unwrap_or("");
    json!({
        "slug": slug,
        "name": name,
        "description": description,
        "version": version,
        "enabled": enabled,
        "kind": "workspace",
        "file_count": file_count,
        "size": size,
        "updated_at": updated_at,
    })
}

struct FileStats {
    files: Vec<String>,
    dirs: Vec<String>,
    total_size: u64,
}

fn collect_file_tree(root: &Path) -> FileStats {
    fn walk(dir: &Path, prefix: &str, stats: &mut FileStats, depth: usize) {
        if depth > 16 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().to_string();
            if name == ".DS_Store" || name == "Thumbs.db" {
                continue;
            }
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                let sub = entry.path();
                let before = stats.files.len();
                walk(&sub, &rel, stats, depth + 1);
                if stats.files.len() == before {
                    stats.dirs.push(format!("{rel}/"));
                }
            } else if ft.is_file() {
                if let Ok(meta) = entry.metadata() {
                    stats.total_size += meta.len();
                }
                stats.files.push(rel);
            }
        }
    }
    let mut stats = FileStats {
        files: Vec::new(),
        dirs: Vec::new(),
        total_size: 0,
    };
    walk(root, "", &mut stats, 0);
    stats
}

/// List all local skills (newest updated first, then slug).
pub fn list_skills() -> SkillResult<Vec<Value>> {
    let root = skills_root();
    let disabled = load_disabled();
    let mut out: Vec<Value> = Vec::new();
    let Ok(rd) = std::fs::read_dir(&root) else {
        return Ok(out);
    };
    for entry in rd.filter_map(Result::ok) {
        let Ok(ft) = entry.file_type() else { continue };
        if !ft.is_dir() {
            continue;
        }
        let slug = entry.file_name().to_string_lossy().to_string();
        if slug.starts_with('.') {
            continue;
        }
        let dir = entry.path();
        let Some(content) = read_skill_content(&dir) else {
            continue;
        };
        let meta = parse_meta(&content);
        if meta.get("removed").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let stats = collect_file_tree(&dir);
        let updated = entry
            .metadata()
            .map(|m| mtime_secs(&m))
            .unwrap_or(0);
        out.push(summary_value(
            &slug,
            &meta,
            !disabled.contains(&slug),
            stats.files.len(),
            stats.total_size,
            updated,
        ));
    }
    out.sort_by(|a, b| {
        let ta = a.get("updated_at").and_then(Value::as_u64).unwrap_or(0);
        let tb = b.get("updated_at").and_then(Value::as_u64).unwrap_or(0);
        tb.cmp(&ta).then_with(|| {
            let sa = a.get("slug").and_then(Value::as_str).unwrap_or("");
            let sb = b.get("slug").and_then(Value::as_str).unwrap_or("");
            sa.cmp(sb)
        })
    });
    Ok(out)
}

/// Full detail for one skill: summary + raw `SKILL.md` content + file list.
pub fn get_skill(slug_raw: &str) -> SkillResult<Value> {
    let slug = validate_slug(slug_raw)?;
    let dir = skills_root().join(&slug);
    let Some(content) = read_skill_content(&dir) else {
        return Err(SkillError::new(
            "SKILL_NOT_FOUND",
            404,
            format!("skill {slug} not found"),
        ));
    };
    let meta = parse_meta(&content);
    let stats = collect_file_tree(&dir);
    let updated = std::fs::metadata(&dir)
        .map(|m| mtime_secs(&m))
        .unwrap_or(0);
    let mut out = summary_value(
        &slug,
        &meta,
        !load_disabled().contains(&slug),
        stats.files.len(),
        stats.total_size,
        updated,
    );
    if let Some(obj) = out.as_object_mut() {
        obj.insert("content".into(), Value::String(content));
        obj.insert("files".into(), json!(stats.files));
        obj.insert("dirs".into(), json!(stats.dirs));
        obj.insert(
            "path".into(),
            Value::String(dir.to_string_lossy().to_string()),
        );
    }
    Ok(out)
}

// ───────────────────────────── writes ─────────────────────────────

fn write_skill_files(
    slug: &str,
    files: &[(String, Vec<u8>)],
    overwrite: bool,
) -> SkillResult<()> {
    let root = skills_root();
    std::fs::create_dir_all(&root)
        .map_err(|e| SkillError::new("SKILL_WRITE_FAILED", 500, e.to_string()))?;
    let target = root.join(slug);
    if target.exists() && !overwrite {
        return Err(SkillError::new(
            "SKILL_ALREADY_EXISTS",
            409,
            format!("skill already exists: {slug}"),
        ));
    }
    let token = now_ms();
    let tmp = root.join(format!(".tmp-{slug}-{token}"));
    if tmp.exists() {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    std::fs::create_dir_all(&tmp)
        .map_err(|e| SkillError::new("SKILL_WRITE_FAILED", 500, e.to_string()))?;
    let cleanup = |tmp: &Path| {
        let _ = std::fs::remove_dir_all(tmp);
    };
    for (raw_path, data) in files {
        let rel = match validate_rel_path(raw_path) {
            Ok(rel) => rel,
            Err(err) => {
                cleanup(&tmp);
                return Err(err);
            }
        };
        if rel.ends_with('/') {
            let dir = tmp.join(rel.trim_end_matches('/'));
            if let Err(err) = std::fs::create_dir_all(&dir) {
                cleanup(&tmp);
                return Err(SkillError::new("SKILL_WRITE_FAILED", 500, err.to_string()));
            }
            continue;
        }
        let dest = tmp.join(&rel);
        if let Some(parent) = dest.parent() {
            if let Err(err) = std::fs::create_dir_all(parent) {
                cleanup(&tmp);
                return Err(SkillError::new("SKILL_WRITE_FAILED", 500, err.to_string()));
            }
        }
        if let Err(err) = std::fs::write(&dest, data) {
            cleanup(&tmp);
            return Err(SkillError::new("SKILL_WRITE_FAILED", 500, err.to_string()));
        }
    }
    if !tmp.join("SKILL.md").is_file() {
        cleanup(&tmp);
        return Err(SkillError::new(
            "SKILL_INVALID",
            400,
            "skill must contain SKILL.md",
        ));
    }
    if target.exists() {
        let backup = root.join(format!(".old-{slug}-{token}"));
        if let Err(err) = std::fs::rename(&target, &backup) {
            cleanup(&tmp);
            return Err(SkillError::new("SKILL_WRITE_FAILED", 500, err.to_string()));
        }
        if let Err(err) = std::fs::rename(&tmp, &target) {
            let _ = std::fs::rename(&backup, &target);
            cleanup(&tmp);
            return Err(SkillError::new("SKILL_WRITE_FAILED", 500, err.to_string()));
        }
        let _ = std::fs::remove_dir_all(&backup);
    } else if let Err(err) = std::fs::rename(&tmp, &target) {
        cleanup(&tmp);
        return Err(SkillError::new("SKILL_WRITE_FAILED", 500, err.to_string()));
    }
    Ok(())
}

/// Compose a minimal `SKILL.md` when the caller only supplied a Markdown body.
fn ensure_frontmatter(content: &str, fallback_slug: &str) -> String {
    let (meta, _body) = crate::frontmatter::parse_frontmatter(content);
    let has_frontmatter = content.trim_start_matches('\u{feff}').starts_with("---");
    if has_frontmatter && !meta.is_empty() {
        return content.to_string();
    }
    if has_frontmatter {
        // Has a frontmatter block but no usable keys: keep as-is.
        return content.to_string();
    }
    format!(
        "---\nname: {}\ndescription: \"\"\n---\n\n{}\n",
        slug_from_name(fallback_slug),
        content.trim()
    )
}

/// Create a skill from raw `SKILL.md` content (and optional extra files).
pub fn create_skill(
    slug_raw: Option<&str>,
    content: &str,
    extra_files: Option<&Value>,
    overwrite: bool,
) -> SkillResult<Value> {
    if content.trim().is_empty() && extra_files.is_none() {
        return Err(SkillError::new(
            "SKILL_CONTENT_REQUIRED",
            400,
            "content is required",
        ));
    }
    if content.len() > MAX_SKILL_CONTENT {
        return Err(SkillError::new(
            "SKILL_TOO_LARGE",
            413,
            "SKILL.md is too large",
        ));
    }
    let meta = parse_meta(content);
    let slug = match slug_raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => validate_slug(raw)?,
        None => {
            let name = meta
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("");
            validate_slug(&slug_from_name(if name.is_empty() { "skill" } else { name }))?
        }
    };
    let content = ensure_frontmatter(content, &slug);
    let mut files: Vec<SkillPackageFile> = vec![("SKILL.md".into(), content.into_bytes())];
    if let Some(Value::Array(items)) = extra_files {
        for item in items {
            let path = item.get("path").and_then(Value::as_str).unwrap_or("");
            if path.eq_ignore_ascii_case("SKILL.md") {
                continue;
            }
            let encoded = item
                .get("content_base64")
                .and_then(Value::as_str)
                .unwrap_or("");
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|_| {
                    SkillError::new(
                        "SKILL_INVALID",
                        400,
                        format!("invalid base64 content for {path:?}"),
                    )
                })?;
            if bytes.len() as u64 > MAX_FILE_BYTES {
                return Err(SkillError::new("SKILL_TOO_LARGE", 413, "file is too large"));
            }
            files.push((validate_rel_path(path)?, bytes));
        }
    }
    write_skill_files(&slug, &files, overwrite)?;
    get_skill(&slug)
}

/// Replace only `SKILL.md` of an existing skill, keeping supporting files.
pub fn update_skill(slug_raw: &str, content: &str) -> SkillResult<Value> {
    let slug = validate_slug(slug_raw)?;
    if content.trim().is_empty() {
        return Err(SkillError::new(
            "SKILL_CONTENT_REQUIRED",
            400,
            "content is required",
        ));
    }
    if content.len() > MAX_SKILL_CONTENT {
        return Err(SkillError::new(
            "SKILL_TOO_LARGE",
            413,
            "SKILL.md is too large",
        ));
    }
    let dir = skills_root().join(&slug);
    if !dir.join("SKILL.md").is_file() {
        return Err(SkillError::new(
            "SKILL_NOT_FOUND",
            404,
            format!("skill {slug} not found"),
        ));
    }
    let content = ensure_frontmatter(content, &slug);
    let tmp = dir.join(format!(".SKILL.md.tmp-{}", now_ms()));
    std::fs::write(&tmp, content.as_bytes())
        .map_err(|e| SkillError::new("SKILL_WRITE_FAILED", 500, e.to_string()))?;
    // On Windows rename over an existing file may fail: remove first.
    let dest = dir.join("SKILL.md");
    if let Err(err) = std::fs::rename(&tmp, &dest) {
        let _ = std::fs::remove_file(&dest);
        if let Err(err2) = std::fs::rename(&tmp, &dest) {
            let _ = std::fs::remove_file(&tmp);
            return Err(SkillError::new(
                "SKILL_WRITE_FAILED",
                500,
                format!("{err}; {err2}"),
            ));
        }
    }
    get_skill(&slug)
}

pub fn delete_skill(slug_raw: &str) -> SkillResult<()> {
    let slug = validate_slug(slug_raw)?;
    let dir = skills_root().join(&slug);
    if !dir.is_dir() {
        return Err(SkillError::new(
            "SKILL_NOT_FOUND",
            404,
            format!("skill {slug} not found"),
        ));
    }
    std::fs::remove_dir_all(&dir)
        .map_err(|e| SkillError::new("SKILL_DELETE_FAILED", 500, e.to_string()))?;
    let mut disabled = load_disabled();
    if disabled.remove(&slug) {
        let _ = save_disabled(&disabled);
    }
    Ok(())
}

pub fn set_enabled(slug_raw: &str, enabled: bool) -> SkillResult<Value> {
    let slug = validate_slug(slug_raw)?;
    let dir = skills_root().join(&slug);
    if !dir.join("SKILL.md").is_file() {
        return Err(SkillError::new(
            "SKILL_NOT_FOUND",
            404,
            format!("skill {slug} not found"),
        ));
    }
    let mut disabled = load_disabled();
    if enabled {
        disabled.remove(&slug);
    } else {
        disabled.insert(slug.clone());
    }
    save_disabled(&disabled)?;
    get_skill(&slug)
}

/// Enable or disable every installed skill in one request (uses the light
/// SKILL.md-only index rather than walking the whole skill file tree).
pub fn set_all_enabled(enabled: bool) -> SkillResult<Value> {
    let index = installed_index();
    let mut changed = 0usize;
    let mut failed: Vec<Value> = Vec::new();
    for (slug, _) in &index {
        match set_enabled(slug, enabled) {
            Ok(_) => changed += 1,
            Err(e) => failed.push(json!({"slug": slug, "error": e.message})),
        }
    }
    Ok(json!({
        "ok": true,
        "enabled": enabled,
        "changed": changed,
        "total": index.len(),
        "failed": failed,
    }))
}

// ───────────────────────────── ZIP import ─────────────────────────────

#[derive(Debug, Clone)]
struct ZipEntry {
    rel: String,
    is_dir: bool,
    data: Vec<u8>,
}

fn normalize_zip_name(raw: &str) -> String {
    let mut s = raw.replace('\\', "/");
    loop {
        if let Some(rest) = s.strip_prefix("./") {
            s = rest.to_string();
        } else if let Some(rest) = s.strip_prefix('/') {
            s = rest.to_string();
        } else {
            break;
        }
    }
    s
}

fn is_skipped_zip_path(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    lower.contains("__macosx/") || lower.contains(".ds_store") || lower == ".ds_store"
}

/// Read at most `cap + 1` decompressed bytes from a ZIP entry. The cap is
/// applied to the byte stream with `take`, so a forged small
/// `uncompressed_size` header cannot bypass it. One byte past `cap` is read
/// so callers can detect truncation with an exact comparison.
fn read_bounded<R: Read>(entry: R, cap: u64) -> std::io::Result<Vec<u8>> {
    let mut data = Vec::new();
    entry.take(cap.saturating_add(1)).read_to_end(&mut data)?;
    Ok(data)
}

fn read_zip_entries(bytes: &[u8]) -> SkillResult<Vec<ZipEntry>> {
    if bytes.is_empty() {
        return Err(SkillError::new("SKILL_ZIP_EMPTY", 400, "zip archive is empty"));
    }
    if bytes.len() > MAX_ZIP_BYTES {
        return Err(SkillError::new(
            "SKILL_ZIP_TOO_LARGE",
            413,
            "zip archive exceeds the 64 MB limit",
        ));
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| SkillError::new("SKILL_INVALID_ZIP", 400, format!("invalid zip: {e}")))?;
    if archive.len() > MAX_FILES {
        return Err(SkillError::new(
            "SKILL_ZIP_TOO_LARGE",
            413,
            format!("zip archive has too many entries ({})", archive.len()),
        ));
    }
    let mut total: u64 = 0;
    let mut out: Vec<ZipEntry> = Vec::new();
    for idx in 0..archive.len() {
        let file = archive
            .by_index(idx)
            .map_err(|e| SkillError::new("SKILL_INVALID_ZIP", 400, format!("invalid zip: {e}")))?;
        let raw_name = file.name().to_string();
        if file.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            continue; // never follow symlinks from an archive
        }
        let is_dir = file.is_dir() || raw_name.ends_with('/');
        let rel = normalize_zip_name(&raw_name);
        if rel.is_empty() || is_skipped_zip_path(&rel) {
            continue;
        }
        let size = file.size();
        // Declared size is a cheap fast-fail only; it is attacker-controlled
        // and must never be the sole bound. The stream cap below is
        // authoritative.
        if size > MAX_FILE_BYTES || total.saturating_add(size) > MAX_TOTAL_UNCOMPRESSED {
            return Err(SkillError::new(
                "SKILL_ZIP_TOO_LARGE",
                413,
                "zip contents exceed the size limit",
            ));
        }
        let mut data = Vec::new();
        if !is_dir {
            data = read_bounded(file, MAX_FILE_BYTES)
                .map_err(|e| SkillError::new("SKILL_INVALID_ZIP", 400, e.to_string()))?;
            if data.len() as u64 > MAX_FILE_BYTES {
                return Err(SkillError::new(
                    "SKILL_ZIP_TOO_LARGE",
                    413,
                    "file in zip exceeds the size limit",
                ));
            }
        }
        // Aggregate over *actual* decompressed bytes, not the declared header
        // value, so a forged small size cannot smuggle past the total cap.
        total = total.saturating_add(data.len() as u64);
        if total > MAX_TOTAL_UNCOMPRESSED {
            return Err(SkillError::new(
                "SKILL_ZIP_TOO_LARGE",
                413,
                "zip contents exceed the size limit",
            ));
        }
        out.push(ZipEntry { rel, is_dir, data });
    }
    if out.is_empty() {
        return Err(SkillError::new(
            "SKILL_ZIP_EMPTY",
            400,
            "zip archive contains no files",
        ));
    }
    Ok(out)
}

#[derive(Default)]
struct SkillFiles {
    files: BTreeMap<String, Vec<u8>>,
    dirs: BTreeSet<String>,
}

fn strip_outer_wrapper(entries: Vec<ZipEntry>) -> Vec<ZipEntry> {
    let tops: BTreeSet<String> = entries
        .iter()
        .filter_map(|e| e.rel.split('/').next())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if tops.len() != 1 {
        return entries;
    }
    let wrapper = tops.into_iter().next().unwrap_or_default();
    let wrapper_is_skill = entries.iter().any(|e| e.rel == format!("{wrapper}/SKILL.md"));
    if wrapper_is_skill {
        return entries;
    }
    let prefix = format!("{wrapper}/");
    // Only strip when every entry lives under the wrapper folder. A single
    // root-level file (e.g. a ZIP containing just `SKILL.md`) has a one-item
    // top set but is not a wrapper.
    if !entries
        .iter()
        .all(|e| e.rel.starts_with(&prefix) || (e.is_dir && e.rel == wrapper))
    {
        return entries;
    }
    let mut stripped = Vec::new();
    for e in entries {
        if let Some(rest) = e.rel.strip_prefix(&prefix) {
            if rest.is_empty() {
                continue;
            }
            stripped.push(ZipEntry {
                rel: rest.to_string(),
                is_dir: e.is_dir,
                data: e.data,
            });
        }
    }
    if stripped.is_empty() {
        return Vec::new();
    }
    stripped
}

/// Parse zip entries into one or more skills. Mirrors the original dashboard
/// `parseSkillZip` rules: multi-skill folders, wrapper folder stripping,
/// root-level SKILL.md, empty directories, `__MACOSX`/`.DS_Store` skipping.
fn parse_entries(entries: Vec<ZipEntry>, filename: &str) -> SkillResult<Vec<ParsedSkill>> {
    if entries.is_empty() {
        return Err(SkillError::new(
            "SKILL_ZIP_EMPTY",
            400,
            "zip archive contains no usable entries",
        ));
    }
    let stripped = strip_outer_wrapper(entries);
    if stripped.is_empty() {
        return Err(SkillError::new(
            "SKILL_ZIP_EMPTY",
            400,
            "zip archive contains no usable entries",
        ));
    }
    let entries = stripped;
    let mut groups: BTreeMap<String, SkillFiles> = BTreeMap::new();
    const ROOT: &str = "__root__";
    for entry in entries {
        if entry.is_dir {
            let rel = entry.rel.trim_end_matches('/');
            if rel.is_empty() {
                continue;
            }
            match rel.split_once('/') {
                Some((top, rest)) => {
                    if !rest.is_empty() {
                        groups
                            .entry(top.to_string())
                            .or_default()
                            .dirs
                            .insert(rest.trim_end_matches('/').to_string());
                    } else {
                        groups
                            .entry(ROOT.to_string())
                            .or_default()
                            .dirs
                            .insert(top.to_string());
                    }
                }
                None => {
                    groups
                        .entry(ROOT.to_string())
                        .or_default()
                        .dirs
                        .insert(rel.to_string());
                }
            }
            continue;
        }
        match entry.rel.split_once('/') {
            Some((top, rest)) => {
                if rest.is_empty() {
                    continue;
                }
                groups
                    .entry(top.to_string())
                    .or_default()
                    .files
                    .insert(rest.to_string(), entry.data);
            }
            None => {
                groups
                    .entry(ROOT.to_string())
                    .or_default()
                    .files
                    .insert(entry.rel, entry.data);
            }
        }
    }
    let root_has_skill = groups
        .get(ROOT)
        .is_some_and(|g| g.files.contains_key("SKILL.md"));
    if !root_has_skill
        && !groups
            .iter()
            .any(|(k, g)| k != ROOT && g.files.contains_key("SKILL.md"))
    {
        return Err(SkillError::new(
            "SKILL_ZIP_NO_SKILLS",
            400,
            "zip does not contain any SKILL.md",
        ));
    }
    if root_has_skill {
        let others: Vec<String> = groups
            .keys()
            .filter(|k| *k != ROOT)
            .filter(|k| {
                !groups
                    .get(*k)
                    .is_some_and(|g| g.files.contains_key("SKILL.md"))
            })
            .cloned()
            .collect();
        for key in others {
            if let Some(sub) = groups.remove(&key) {
                let root = groups.entry(ROOT.to_string()).or_default();
                for (path, data) in sub.files {
                    root.files.insert(format!("{key}/{path}"), data);
                }
                for dir in sub.dirs {
                    root.dirs.insert(format!("{key}/{dir}"));
                }
            }
        }
    }
    let mut skills: Vec<ParsedSkill> = Vec::new();
    for (group, bucket) in groups {
        if !bucket.files.contains_key("SKILL.md") {
            continue;
        }
        let slug_candidate = if group == ROOT {
            fallback_slug_from_filename(filename)
        } else {
            group.clone()
        };
        let slug = match validate_slug(&slug_candidate) {
            Ok(slug) => slug,
            Err(_) => continue,
        };
        let mut files: Vec<SkillPackageFile> = Vec::new();
        for (path, data) in bucket.files {
            let normalized = validate_rel_path(&path)?;
            if normalized == "SKILL.md" {
                std::str::from_utf8(&data).map_err(|_| {
                    SkillError::new("SKILL_INVALID", 400, "SKILL.md must be UTF-8 text")
                })?;
            }
            files.push((normalized, data));
        }
        for dir in bucket.dirs {
            let normalized = validate_rel_path(&format!("{dir}/"))?;
            files.push((normalized, Vec::new()));
        }
        if files.len() > MAX_FILES {
            return Err(SkillError::new(
                "SKILL_ZIP_TOO_LARGE",
                413,
                format!("skill {slug} has too many files"),
            ));
        }
        skills.push((slug, files));
    }
    if skills.is_empty() {
        return Err(SkillError::new(
            "SKILL_ZIP_NO_SKILLS",
            400,
            "zip does not contain any valid skill",
        ));
    }
    Ok(skills)
}

/// Import one or more skills from a ZIP archive.
pub fn import_zip(bytes: &[u8], filename: &str, overwrite: bool) -> SkillResult<Value> {
    let entries = read_zip_entries(bytes)?;
    let parsed = parse_entries(entries, filename)?;
    let existing: Vec<&String> = parsed
        .iter()
        .filter(|(slug, _)| skills_root().join(slug).exists())
        .map(|(slug, _)| slug)
        .collect();
    if !overwrite && !existing.is_empty() {
        let names: Vec<&str> = existing.iter().map(|s| s.as_str()).collect();
        return Err(SkillError::new(
            "SKILL_ALREADY_EXISTS",
            409,
            format!("skill already exists: {}", names.join(", ")),
        ));
    }
    let mut imported = Vec::new();
    for (slug, files) in &parsed {
        write_skill_files(slug, files, overwrite)?;
        imported.push(get_skill(slug)?);
    }
    Ok(json!({"imported": imported, "count": imported.len()}))
}

// ───────────────────────────── URL import ─────────────────────────────

fn http_get_bytes(url: &str) -> SkillResult<Vec<u8>> {
    // SSRF guard: block loopback/private/literal-IP hosts and non-GitHub http
    // before any socket is opened. Check the final URL again on redirects by
    // disabling ureq's automatic redirect following (redirects(0)).
    if !crate::personal_integrations::is_safe_external_url(url) {
        return Err(SkillError::new(
            "SKILL_IMPORT_UNSAFE_URL",
            400,
            format!("URL is not allowed: {url}"),
        ));
    }
    let agent = ureq::AgentBuilder::new().redirects(0).build();
    let resp = agent.get(url)
        .set("User-Agent", "Octop-Personal/1.4")
        .timeout(Duration::from_secs(40))
        .call()
        .map_err(|e| {
            SkillError::new(
                "SKILL_IMPORT_FAILED",
                502,
                format!("download failed: {e}"),
            )
        })?;
    let mut buf = Vec::new();
    resp.into_reader()
        .take((MAX_ZIP_BYTES as u64) + 1)
        .read_to_end(&mut buf)
        .map_err(|e| SkillError::new("SKILL_IMPORT_FAILED", 502, e.to_string()))?;
    if buf.len() > MAX_ZIP_BYTES {
        return Err(SkillError::new(
            "SKILL_ZIP_TOO_LARGE",
            413,
            "downloaded archive exceeds the 64 MB limit",
        ));
    }
    Ok(buf)
}

fn unsupported_url() -> SkillError {
    SkillError::new(
        "SKILL_IMPORT_UNSUPPORTED_URL",
        400,
        "unsupported skill URL: use a .zip / SKILL.md link or a GitHub repo/tree/blob URL",
    )
}

fn download_url_entries(url: &str) -> SkillResult<(Vec<ZipEntry>, String)> {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return Err(unsupported_url());
    }
    let without_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let (host_port, path_query) = without_scheme
        .split_once('/')
        .map(|(h, p)| (h, format!("/{p}")))
        .unwrap_or((without_scheme, String::new()));
    let host = host_port.to_ascii_lowercase();
    let path = path_query
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim_matches('/')
        .to_string();
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();

    // GitHub repo / tree / blob URLs.
    if host == "github.com" && segs.len() >= 2 {
        let owner = segs[0];
        let repo = segs[1].trim_end_matches(".git");
        let raw = |raw_path: &str| format!("https://raw.githubusercontent.com/{owner}/{repo}/{raw_path}");
        if segs.len() == 2 || (segs.len() >= 3 && segs[2] == "tree" && segs.len() == 3) {
            let branch = if segs.len() >= 5 && segs[2] == "tree" {
                segs[3]
            } else {
                "HEAD"
            };
            let codeload = format!("https://codeload.github.com/{owner}/{repo}/zip/{branch}");
            let bytes = http_get_bytes(&codeload)?;
            let entries = read_zip_entries(&bytes)?;
            let filename = format!("{repo}.zip");
            return Ok((entries, filename));
        }
        if segs.len() >= 4 && segs[2] == "tree" {
            let branch = segs[3];
            let sub = segs[4..].join("/");
            let codeload = format!("https://codeload.github.com/{owner}/{repo}/zip/{branch}");
            let bytes = http_get_bytes(&codeload)?;
            let raw_entries = read_zip_entries(&bytes)?;
            // codeload archives wrap everything in `<repo>-<branch>/`.
            let prefix = {
                let top = raw_entries
                    .first()
                    .map(|e| e.rel.split('/').next().unwrap_or("").to_string())
                    .unwrap_or_default();
                if sub.is_empty() {
                    format!("{top}/")
                } else {
                    format!("{top}/{sub}/")
                }
            };
            let mut filtered: Vec<ZipEntry> = Vec::new();
            for e in raw_entries {
                if let Some(rest) = e.rel.strip_prefix(&prefix) {
                    if rest.is_empty() {
                        continue;
                    }
                    filtered.push(ZipEntry {
                        rel: rest.to_string(),
                        is_dir: e.is_dir,
                        data: e.data,
                    });
                }
            }
            if filtered.is_empty() {
                return Err(SkillError::new(
                    "SKILL_IMPORT_FAILED",
                    404,
                    format!("path not found in repository: {sub}"),
                ));
            }
            let name = segs.last().copied().unwrap_or(repo);
            return Ok((filtered, format!("{name}.zip")));
        }
        if segs.len() >= 5 && segs[2] == "blob" {
            let rest_path = segs[3..].join("/");
            let bytes = http_get_bytes(&raw(&rest_path))?;
            let file = segs.last().copied().unwrap_or("");
            let filename = if file.eq_ignore_ascii_case("SKILL.md") {
                format!("{}.zip", segs.get(segs.len().saturating_sub(2)).copied().unwrap_or(repo))
            } else {
                format!("{file}.zip")
            };
            let entries = vec![ZipEntry {
                rel: "SKILL.md".into(),
                is_dir: false,
                data: bytes,
            }];
            return Ok((entries, filename));
        }
        return Err(unsupported_url());
    }
    if host == "raw.githubusercontent.com" && segs.len() >= 3 {
        let bytes = http_get_bytes(trimmed.split(['?', '#']).next().unwrap_or(trimmed))?;
        let file = segs.last().copied().unwrap_or("SKILL.md");
        let filename = if file.eq_ignore_ascii_case("SKILL.md") {
            format!(
                "{}.zip",
                segs.get(segs.len().saturating_sub(2)).copied().unwrap_or("skill")
            )
        } else {
            format!("{file}.zip")
        };
        let entries = vec![ZipEntry {
            rel: "SKILL.md".into(),
            is_dir: false,
            data: bytes,
        }];
        return Ok((entries, filename));
    }

    // Generic direct .zip or SKILL.md URL.
    let last = segs.last().copied().unwrap_or("");
    if lower.split(['?', '#']).next().unwrap_or("").ends_with(".zip") {
        let bytes = http_get_bytes(trimmed)?;
        let entries = read_zip_entries(&bytes)?;
        let filename = if last.is_empty() { "skill.zip".into() } else { last.to_string() };
        return Ok((entries, filename));
    }
    if last.eq_ignore_ascii_case("SKILL.md") {
        let bytes = http_get_bytes(trimmed)?;
        let parent = segs
            .get(segs.len().saturating_sub(2))
            .copied()
            .unwrap_or("skill");
        let entries = vec![ZipEntry {
            rel: "SKILL.md".into(),
            is_dir: false,
            data: bytes,
        }];
        return Ok((entries, format!("{parent}.zip")));
    }
    Err(unsupported_url())
}

pub fn import_url(url: &str, overwrite: bool) -> SkillResult<Value> {
    let (entries, filename) = download_url_entries(url)?;
    let parsed = parse_entries(entries, &filename)?;
    let existing: Vec<&String> = parsed
        .iter()
        .filter(|(slug, _)| skills_root().join(slug).exists())
        .map(|(slug, _)| slug)
        .collect();
    if !overwrite && !existing.is_empty() {
        let names: Vec<&str> = existing.iter().map(|s| s.as_str()).collect();
        return Err(SkillError::new(
            "SKILL_ALREADY_EXISTS",
            409,
            format!("skill already exists: {}", names.join(", ")),
        ));
    }
    let mut imported = Vec::new();
    for (slug, files) in &parsed {
        write_skill_files(slug, files, overwrite)?;
        imported.push(get_skill(slug)?);
    }
    Ok(json!({"imported": imported, "count": imported.len()}))
}

pub fn import_base64(
    zip_base64: &str,
    filename: &str,
    overwrite: bool,
) -> SkillResult<Value> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(zip_base64.trim())
        .map_err(|_| SkillError::new("SKILL_INVALID_ZIP", 400, "invalid zip base64"))?;
    import_zip(&bytes, filename, overwrite)
}

// ───────────────────────────── ZIP export ─────────────────────────────

fn walk_export_files(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".DS_Store" || name == "Thumbs.db" || name.starts_with(".tmp-") {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if ft.is_dir() {
            walk_export_files(&entry.path(), &rel, out);
        } else if ft.is_file() {
            out.push((rel, entry.path()));
        }
        if out.len() > MAX_FILES {
            return;
        }
    }
}

/// Build a ZIP archive for the given skill slugs. Each skill is stored under
/// its own top-level folder (`<slug>/SKILL.md`, ...), matching the import
/// layout used by both this client and the original Octop dashboard.
pub fn export_zip(slugs: &[String]) -> SkillResult<Vec<u8>> {
    let targets: Vec<String> = if slugs.is_empty() {
        list_skills()?
            .iter()
            .filter_map(|s| s.get("slug").and_then(Value::as_str))
            .map(str::to_string)
            .collect()
    } else {
        slugs.to_vec()
    };
    if targets.is_empty() {
        return Err(SkillError::new(
            "SKILL_EXPORT_EMPTY",
            400,
            "no skills to export",
        ));
    }
    let cursor = Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut written = 0usize;
    for raw in targets {
        let slug = validate_slug(&raw)?;
        let dir = skills_root().join(&slug);
        if !dir.join("SKILL.md").is_file() {
            return Err(SkillError::new(
                "SKILL_NOT_FOUND",
                404,
                format!("skill {slug} not found"),
            ));
        }
        let mut files = Vec::new();
        walk_export_files(&dir, "", &mut files);
        for (rel, path) in files {
            let bytes = std::fs::read(&path)
                .map_err(|e| SkillError::new("SKILL_EXPORT_FAILED", 500, e.to_string()))?;
            let name = format!("{slug}/{rel}");
            writer
                .start_file(name, options)
                .map_err(|e| SkillError::new("SKILL_EXPORT_FAILED", 500, e.to_string()))?;
            writer
                .write_all(&bytes)
                .map_err(|e| SkillError::new("SKILL_EXPORT_FAILED", 500, e.to_string()))?;
            written += 1;
            if written > MAX_FILES {
                return Err(SkillError::new(
                    "SKILL_TOO_LARGE",
                    413,
                    "too many files to export",
                ));
            }
        }
    }
    let cursor = writer
        .finish()
        .map_err(|e| SkillError::new("SKILL_EXPORT_FAILED", 500, e.to_string()))?;
    Ok(cursor.into_inner())
}

// ───────────────────────────── chat prompt ─────────────────────────────

fn truncate_chars(text: &str, max: usize) -> (String, usize) {
    let mut out = String::new();
    let mut taken = 0usize;
    let mut chars = text.chars();
    for ch in chars.by_ref().take(max) {
        out.push(ch);
        taken += 1;
    }
    if chars.next().is_some() {
        out.push_str("\n…（内容过长，已截断）");
        taken += "\n…（内容过长，已截断）".chars().count();
    }
    (out, taken)
}

/// Lightweight `(slug, name)` list of installed skills. Unlike
/// [`list_skills`] it never walks supporting files, so callers that only ask
/// "is this skill installed?" (e.g. the skill market) avoid per-skill tree
/// scans.
pub fn installed_index() -> Vec<(String, String)> {
    let root = skills_root();
    let mut out: Vec<(String, String)> = Vec::new();
    let Ok(rd) = std::fs::read_dir(&root) else {
        return out;
    };
    for entry in rd.filter_map(Result::ok) {
        let Ok(ft) = entry.file_type() else { continue };
        if !ft.is_dir() {
            continue;
        }
        let slug = entry.file_name().to_string_lossy().to_string();
        if slug.starts_with('.') {
            continue;
        }
        let Some(content) = read_skill_content(&entry.path()) else {
            continue;
        };
        let meta = parse_meta(&content);
        if meta.get("removed").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let name = meta
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&slug)
            .to_string();
        out.push((slug, name));
    }
    out
}

struct SkillFile {
    slug: String,
    updated: u64,
    len: u64,
    mtime_nanos: u128,
}

struct PromptCache {
    root: String,
    state_raw: String,
    files: Vec<(String, u64, u64, u128)>,
    prompt: Option<String>,
}

static PROMPT_CACHE: OnceLock<Mutex<Option<PromptCache>>> = OnceLock::new();

fn prompt_cache() -> &'static Mutex<Option<PromptCache>> {
    PROMPT_CACHE.get_or_init(|| Mutex::new(None))
}

/// Scan skill folders by metadata only (no `SKILL.md` reads and no recursive
/// file-tree walk). Entries without a `SKILL.md` are skipped.
fn scan_skill_files(root: &Path) -> Vec<SkillFile> {
    let mut out: Vec<SkillFile> = Vec::new();
    let Ok(rd) = std::fs::read_dir(root) else {
        return out;
    };
    for entry in rd.filter_map(Result::ok) {
        let Ok(ft) = entry.file_type() else { continue };
        if !ft.is_dir() {
            continue;
        }
        let slug = entry.file_name().to_string_lossy().to_string();
        if slug.starts_with('.') {
            continue;
        }
        let Ok(meta) = std::fs::metadata(entry.path().join("SKILL.md")) else {
            continue;
        };
        let updated = entry.metadata().map(|m| mtime_secs(&m)).unwrap_or(0);
        let mtime_nanos = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        out.push(SkillFile {
            slug,
            updated,
            len: meta.len(),
            mtime_nanos,
        });
    }
    out
}

/// Read each enabled skill's `SKILL.md` and compose the prompt block.
fn build_skills_prompt(disabled: &BTreeSet<String>, files: &[SkillFile]) -> Option<String> {
    struct Entry {
        slug: String,
        content: String,
        meta: Map<String, Value>,
        body: String,
    }
    let mut entries: Vec<Entry> = Vec::new();
    for file in files {
        if disabled.contains(&file.slug) {
            continue;
        }
        let dir = skills_root().join(&file.slug);
        let Some(content) = read_skill_content(&dir) else {
            continue;
        };
        let (meta, body) = crate::frontmatter::parse_frontmatter(&content);
        if meta.get("removed").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        entries.push(Entry {
            slug: file.slug.clone(),
            content,
            meta,
            body,
        });
    }
    if entries.is_empty() {
        return None;
    }
    let mut out = String::from(
        "## 已启用技能\n以下技能已在本机启用。当用户请求与某个技能匹配时，严格遵循该技能的说明与步骤执行；技能可能附带脚本或参考资料，位于本机技能目录下。\n\n<available_skills>\n",
    );
    let mut budget = PROMPT_TOTAL_CHARS;
    for entry in entries {
        if budget == 0 {
            break;
        }
        let slug = entry.slug.as_str();
        let name = entry
            .meta
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(slug);
        let description = entry
            .meta
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("");
        let instructions = if entry.body.trim().is_empty() {
            entry.content.as_str()
        } else {
            entry.body.as_str()
        };
        let take = PROMPT_SKILL_CHARS.min(budget);
        let (excerpt, used) = truncate_chars(instructions.trim(), take);
        budget = budget.saturating_sub(used);
        out.push_str(&format!(
            "<skill slug=\"{}\" name=\"{}\">\n<description>{}</description>\n<instructions>\n{}\n</instructions>\n</skill>\n",
            slug,
            name.replace('"', "'"),
            description,
            excerpt
        ));
    }
    out.push_str("</available_skills>");
    Some(out)
}

/// Build the system-prompt block for all enabled local skills.
/// Returns `None` when no skills are enabled.
///
/// The result is cached and invalidated by `skills-state.json` or any skill
/// folder / `SKILL.md` size+mtime change, because chat requests call this on
/// every message.
pub fn skills_prompt() -> Option<String> {
    let root = skills_root();
    let root_key = root.to_string_lossy().to_string();
    let state_raw = std::fs::read_to_string(state_file()).unwrap_or_default();
    let disabled = parse_disabled(&state_raw);
    let mut files = scan_skill_files(&root);
    files.sort_by(|a, b| {
        b.updated
            .cmp(&a.updated)
            .then_with(|| a.slug.cmp(&b.slug))
    });
    let fingerprint: Vec<(String, u64, u64, u128)> = files
        .iter()
        .map(|f| (f.slug.clone(), f.updated, f.len, f.mtime_nanos))
        .collect();
    {
        let guard = prompt_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = guard.as_ref() {
            if cached.root == root_key
                && cached.state_raw == state_raw
                && cached.files == fingerprint
            {
                return cached.prompt.clone();
            }
        }
    }
    let prompt = build_skills_prompt(&disabled, &files);
    let mut guard = prompt_cache().lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(PromptCache {
        root: root_key,
        state_raw,
        files: fingerprint,
        prompt: prompt.clone(),
    });
    prompt
}

/// Inject the enabled-skills block into an outgoing chat payload.
/// Existing leading system messages are appended to; otherwise a new system
/// message is inserted at the front. No-op when no skills are enabled.
pub fn augment_chat_body(body: &mut Value) {
    let Some(prompt) = skills_prompt() else {
        return;
    };
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    if let Some(first) = messages.first_mut() {
        if first.get("role").and_then(Value::as_str) == Some("system") {
            if let Some(content) = first.get_mut("content") {
                if let Some(text) = content.as_str() {
                    let merged = format!("{text}\n\n{prompt}");
                    *content = Value::String(merged);
                    return;
                }
            }
        }
    }
    messages.insert(0, json!({"role": "system", "content": prompt}));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_validation() {
        assert!(validate_slug("my-skill").is_ok());
        assert!(validate_slug("../evil").is_err());
        assert!(validate_slug(".hidden").is_err());
        assert!(validate_slug("").is_err());
    }

    #[test]
    fn path_validation() {
        assert_eq!(validate_rel_path("scripts/run.py").unwrap(), "scripts/run.py");
        assert_eq!(validate_rel_path("dir/").unwrap(), "dir/");
        assert!(validate_rel_path("../x").is_err());
        assert!(validate_rel_path("/abs").is_err());
        assert!(validate_rel_path("a//b").is_err());
        assert!(validate_rel_path("C:/x").is_err());
    }

    #[test]
    fn filename_fallback() {
        assert_eq!(fallback_slug_from_filename("My Skill.zip"), "My-Skill");
        assert_eq!(fallback_slug_from_filename("a/b/foo.zip"), "foo");
        assert_eq!(fallback_slug_from_filename("...zip"), "imported-skill");
    }

    /// Original `skills_prompt` (list_skills + recursive tree walk), used as a
    /// regression oracle for the cached implementation.
    fn original_prompt() -> Option<String> {
        let list = list_skills().ok()?;
        let enabled: Vec<Value> = list
            .into_iter()
            .filter(|s| s.get("enabled").and_then(Value::as_bool) == Some(true))
            .collect();
        if enabled.is_empty() {
            return None;
        }
        let mut out = String::from(
            "## 已启用技能\n以下技能已在本机启用。当用户请求与某个技能匹配时，严格遵循该技能的说明与步骤执行；技能可能附带脚本或参考资料，位于本机技能目录下。\n\n<available_skills>\n",
        );
        let mut budget = PROMPT_TOTAL_CHARS;
        for skill in enabled {
            if budget == 0 {
                break;
            }
            let slug = skill.get("slug").and_then(Value::as_str).unwrap_or("");
            let Some(content) = read_skill_content(&skills_root().join(slug)) else {
                continue;
            };
            let (meta, body) = crate::frontmatter::parse_frontmatter(&content);
            let name = meta.get("name").and_then(Value::as_str).unwrap_or(slug);
            let description = meta.get("description").and_then(Value::as_str).unwrap_or("");
            let instructions = if body.trim().is_empty() { content.as_str() } else { body.as_str() };
            let take = PROMPT_SKILL_CHARS.min(budget);
            let trimmed = instructions.trim();
            let mut excerpt: String = trimmed.chars().take(take).collect();
            if trimmed.chars().count() > take {
                excerpt.push_str("\n…（内容过长，已截断）");
            }
            budget = budget.saturating_sub(excerpt.chars().count());
            out.push_str(&format!(
                "<skill slug=\"{}\" name=\"{}\">\n<description>{}</description>\n<instructions>\n{}\n</instructions>\n</skill>\n",
                slug,
                name.replace('"', "'"),
                description,
                excerpt
            ));
        }
        out.push_str("</available_skills>");
        Some(out)
    }

    #[test]
    fn prompt_cache_matches_original_and_invalidates() {
        let _guard = crate::personal::TEST_HOME_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let previous = std::env::var("OCTOP_HOME").ok();
        let root = std::env::temp_dir().join(format!(
            "octop-skills-perf-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::env::set_var("OCTOP_HOME", &root);
        for slug in ["s-a", "s-b"] {
            let dir = skills_root().join(slug);
            std::fs::create_dir_all(&dir).unwrap();
            // s-b is deliberately longer than PROMPT_SKILL_CHARS to exercise
            // the truncation/budget path as well.
            let body = if slug == "s-b" {
                "步骤说明：先确认输入，再给出可执行方案，最后校验结果。\n".repeat(1000)
            } else {
                "短技能说明。\n".to_string()
            };
            std::fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: \"{slug}\"\ndescription: \"描述 {slug}\"\n---\n\n{body}"),
            )
            .unwrap();
        }
        std::fs::write(state_file(), json!({"disabled": []}).to_string()).unwrap();

        let first = skills_prompt();
        assert_eq!(first, original_prompt());
        let first = first.unwrap();
        assert!(first.contains("slug=\"s-a\"") && first.contains("slug=\"s-b\""));
        assert!(first.contains("内容过长，已截断"));

        // Editing SKILL.md must invalidate the cached prompt.
        std::fs::write(
            skills_root().join("s-a/SKILL.md"),
            "---\nname: \"s-a\"\ndescription: \"更新后的描述\"\n---\n\n全新的技能正文，长度也发生了变化。\n",
        )
        .unwrap();
        let second = skills_prompt();
        assert_ne!(Some(first.as_str()), second.as_deref());
        assert_eq!(second, original_prompt());
        assert!(second.as_deref().unwrap().contains("更新后的描述"));

        // Changing skills-state.json must invalidate the cached prompt too.
        std::fs::write(state_file(), json!({"disabled": ["s-a"]}).to_string()).unwrap();
        let third = skills_prompt();
        assert_eq!(third, original_prompt());
        let third = third.unwrap();
        assert!(!third.contains("slug=\"s-a\""));
        assert!(third.contains("slug=\"s-b\""));

        match previous {
            Some(v) => std::env::set_var("OCTOP_HOME", v),
            None => std::env::remove_var("OCTOP_HOME"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn url_import_rejects_ssrf_targets() {
        // H3: no network call should be made for loopback/private targets.
        for bad in [
            "http://127.0.0.1:8080/skill.zip",
            "https://127.0.0.1/SKILL.md",
            "http://localhost/skill.zip",
            "http://169.254.169.254/latest/SKILL.md",
            "https://10.0.0.1/skill.zip",
            "https://192.168.1.1/skill.zip",
            "https://[::1]/skill.zip",
        ] {
            let err = http_get_bytes(bad).unwrap_err();
            assert_eq!(err.code, "SKILL_IMPORT_UNSAFE_URL", "must reject {bad}");
        }
    }

    #[test]
    fn zip_entry_bounded_by_stream_not_declared_size() {
        // A forged ZIP header can understate `uncompressed_size`; the cap must
        // bound the actual decompressed stream. This exercises the `take`
        // helper with a tiny cap and a highly compressible payload.
        let cap: u64 = 1024;
        let payload = "A".repeat((cap + 8192) as usize);
        let mut zipped = Vec::new();
        {
            let mut w = zip::ZipWriter::new(Cursor::new(&mut zipped));
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            w.start_file("SKILL.md", opts).unwrap();
            w.write_all(payload.as_bytes()).unwrap();
            w.finish().unwrap();
        }
        assert!(zipped.len() < payload.len(), "fixture must be highly compressible");
        let mut archive = zip::ZipArchive::new(Cursor::new(&zipped)).unwrap();
        let file = archive.by_index(0).unwrap();
        let data = read_bounded(file, cap).unwrap();
        assert!(
            data.len() as u64 <= cap + 1,
            "decompressed entry not bounded: {}",
            data.len()
        );
    }
}
