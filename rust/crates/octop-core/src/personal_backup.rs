//! Backup and restore for personal-edition local data.
//!
//! The archive is a plain ZIP containing a small manifest
//! (`octop-backup.json`) plus the JSON stores, skills and knowledge documents
//! under `~/.octop`. Accounts/tokens and the SQLite database (third-party
//! provider credentials) are intentionally excluded.

use serde_json::{json, Value};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_TOTAL_BYTES: u64 = 128 * 1024 * 1024;
// The manifest is a small, fixed-format JSON document; cap it far below the
// aggregate budget so a bomb hidden in `octop-backup.json` cannot be expanded.
const MANIFEST_MAX_BYTES: u64 = 1024 * 1024;
const MAX_ENTRIES: usize = 5000;
const TOP_FILES: &[&str] = &[
    "memory.json",
    "slash-commands.json",
    "experts.json",
    "tasks.json",
    "knowledge.json",
    "skills-state.json",
    "market.json",
    "personalization.json",
    "prompt-enhance.json",
];
const TOP_DIRS: &[&str] = &["skills", "knowledge", "expert_market"];
const MANIFEST_NAME: &str = "octop-backup.json";

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn root() -> PathBuf {
    crate::personal::personal_root()
}

fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        // Never follow symlinks while exporting.
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                walk(&path, &rel, out);
            } else if meta.is_file() {
                out.push((rel, path));
            }
        }
    }
}

/// Build a ZIP backup of the local personal data.
pub fn export_zip() -> Result<Vec<u8>, String> {
    let base = root();
    let cursor = Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let manifest = json!({
        "format": "octop-personal-backup",
        "version": 1,
        "app": "Octop 个人版",
        "exported_at": now_ms() as u64,
        "includes": ["memory", "slash-commands", "experts", "tasks", "knowledge", "skills"],
    });
    writer
        .start_file(MANIFEST_NAME, options)
        .map_err(|e| format!("写入备份失败：{e}"))?;
    writer
        .write_all(manifest.to_string().as_bytes())
        .map_err(|e| format!("写入备份失败：{e}"))?;

    let mut written = 0usize;
    let mut total: u64 = 0;
    for name in TOP_FILES {
        let path = base.join(name);
        if !path.is_file() {
            continue;
        }
        let bytes = std::fs::read(&path).map_err(|e| format!("读取 {name} 失败：{e}"))?;
        write_entry(&mut writer, name, &bytes, options)?;
        written += 1;
        total += bytes.len() as u64;
        if total > MAX_TOTAL_BYTES {
            return Err("备份内容超过 128 MB 上限".into());
        }
    }
    for dir in TOP_DIRS {
        let mut files = Vec::new();
        walk(&base.join(dir), dir, &mut files);
        for (rel, path) in files {
            let bytes = std::fs::read(&path).map_err(|e| format!("读取 {rel} 失败：{e}"))?;
            total += bytes.len() as u64;
            written += 1;
            if total > MAX_TOTAL_BYTES || written > MAX_ENTRIES {
                return Err("备份内容超过大小或文件数量上限".into());
            }
            write_entry(&mut writer, &rel, &bytes, options)?;
        }
    }
    let cursor = writer.finish().map_err(|e| format!("写入备份失败：{e}"))?;
    let mut bytes = cursor.into_inner();
    // `written` is only used for the manifest summary; keep the variable live.
    if bytes.is_empty() {
        return Err("备份内容为空".into());
    }
    bytes.shrink_to_fit();
    Ok(bytes)
}

fn write_entry(
    writer: &mut zip::ZipWriter<Cursor<Vec<u8>>>,
    name: &str,
    bytes: &[u8],
    options: zip::write::SimpleFileOptions,
) -> Result<(), String> {
    writer
        .start_file(name, options)
        .map_err(|e| format!("写入备份失败：{e}"))?;
    writer
        .write_all(bytes)
        .map_err(|e| format!("写入备份失败：{e}"))
}

/// A relative archive path is safe when it has no traversal, drive prefix or
/// absolute root, and only touches known files / `skills/` / `knowledge/`.
fn safe_target(raw: &str) -> Option<Option<String>> {
    let normalized = raw.replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./").trim_end_matches('/');
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.contains(':') {
        return None;
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.iter().any(|p| p.is_empty() || *p == "." || *p == ".." || p.starts_with("__MACOSX")) {
        return None;
    }
    if parts.len() == 1 {
        if parts[0] == MANIFEST_NAME {
            return Some(None);
        }
        if TOP_FILES.contains(&parts[0]) {
            return Some(Some(parts[0].to_string()));
        }
        return None;
    }
    if TOP_DIRS.contains(&parts[0]) {
        return Some(Some(trimmed.to_string()));
    }
    None
}

/// Decode a base64-encoded backup archive and restore it.
pub fn import_base64(raw: &str) -> Result<Value, String> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(raw.trim())
        .map_err(|_| "备份文件 base64 无法解析".to_string())?;
    import_zip(&bytes)
}

/// Read at most `cap + 1` decompressed bytes from a ZIP entry. The bound is
/// applied to the byte stream via `take`, never to the attacker-controlled
/// `uncompressed_size` in the ZIP header, so a forged small header value
/// cannot bypass it. Reading one byte past `cap` lets callers detect an
/// overflow with an exact comparison.
fn read_bounded<R: Read>(entry: R, cap: u64) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    entry.take(cap.saturating_add(1)).read_to_end(&mut buf)?;
    Ok(buf)
}

/// Restore a backup archive into `~/.octop`. Existing files with the same
/// relative path are overwritten; files not present in the archive are kept.
pub fn import_zip(bytes: &[u8]) -> Result<Value, String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| format!("不是有效的 ZIP 备份文件：{e}"))?;
    if archive.len() > MAX_ENTRIES {
        return Err("备份文件条目过多".into());
    }
    let mut manifest_ok = false;
    let mut restored: Vec<String> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut total: u64 = 0;
    let base = root();
    for idx in 0..archive.len() {
        let mut file = archive
            .by_index(idx)
            .map_err(|e| format!("读取备份失败：{e}"))?;
        if file.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            continue;
        }
        let raw_name = file.name().to_string();
        if file.is_dir() || raw_name.ends_with('/') {
            continue;
        }
        let Some(target) = safe_target(&raw_name) else {
            skipped.push(raw_name);
            continue;
        };
        let Some(target) = target else {
            // Manifest: the entry name is fixed, but its content size and CRC
            // are attacker-controlled and zip does not enforce the declared
            // `uncompressed_size`. Bound the *actual* decompressed stream with
            // the same `take` helper used for every other entry.
            let raw = read_bounded(&mut file, MANIFEST_MAX_BYTES)
                .map_err(|e| format!("读取清单失败：{e}"))?;
            if raw.len() as u64 > MANIFEST_MAX_BYTES {
                return Err("备份清单超过 1 MB 上限".into());
            }
            total += raw.len() as u64;
            if total > MAX_TOTAL_BYTES {
                return Err("备份解压后超过 128 MB 上限".into());
            }
            if let Ok(parsed) = serde_json::from_slice::<Value>(&raw) {
                if parsed.get("format").and_then(Value::as_str) == Some("octop-personal-backup") {
                    manifest_ok = true;
                }
            }
            continue;
        };
        // Bound by the remaining aggregate budget, applied to the actual
        // decompressed stream (not the declared header size). The extra byte
        // makes an oversized entry observable to the check below.
        let buf = read_bounded(file, MAX_TOTAL_BYTES.saturating_sub(total))
            .map_err(|e| format!("读取 {raw_name} 失败：{e}"))?;
        total += buf.len() as u64;
        if total > MAX_TOTAL_BYTES {
            return Err("备份解压后超过 128 MB 上限".into());
        }
        let path = base.join(&target);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
        }
        std::fs::write(&path, &buf).map_err(|e| format!("写入 {target} 失败：{e}"))?;
        restored.push(target);
    }
    if !manifest_ok {
        return Err("备份文件缺少有效的 octop-backup.json 清单".into());
    }
    if restored.is_empty() {
        return Err("备份中没有可恢复的数据".into());
    }
    Ok(json!({
        "ok": true,
        "restored": restored.len(),
        "files": restored,
        "skipped": skipped,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_target_accepts_known_layout() {
        assert_eq!(safe_target("memory.json"), Some(Some("memory.json".into())));
        assert_eq!(safe_target("octop-backup.json"), Some(None));
        assert_eq!(
            safe_target("skills/demo/SKILL.md"),
            Some(Some("skills/demo/SKILL.md".into()))
        );
        assert_eq!(
            safe_target("knowledge/k1/d1.txt"),
            Some(Some("knowledge/k1/d1.txt".into()))
        );
    }

    #[test]
    fn safe_target_rejects_traversal_and_unknown_files() {
        assert_eq!(safe_target("../evil.json"), None);
        assert_eq!(safe_target("skills/../../evil.txt"), None);
        assert_eq!(safe_target("/etc/passwd"), None);
        assert_eq!(safe_target("C:/Windows/win.ini"), None);
        assert_eq!(safe_target("accounts.json"), None);
        assert_eq!(safe_target("state.json"), None);
        assert_eq!(safe_target("skills/"), None);
    }

    #[test]
    fn decompressed_entry_is_bounded() {
        // The ZIP header's declared size can lie while the deflate stream
        // expands far beyond the limit. `read_bounded` caps the *actual*
        // decompressed stream with `take`, so the forged header is irrelevant.
        let cap: u64 = 1024;
        let payload = "A".repeat((cap + 4096) as usize);
        let mut zipped = Vec::new();
        {
            let mut w = zip::ZipWriter::new(Cursor::new(&mut zipped));
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            w.start_file("skills/big.txt", opts).unwrap();
            w.write_all(payload.as_bytes()).unwrap();
            w.finish().unwrap();
        }
        assert!(zipped.len() < payload.len(), "fixture must be highly compressible");
        let mut archive = zip::ZipArchive::new(Cursor::new(&zipped)).unwrap();
        let file = archive.by_index(0).unwrap();
        let out = read_bounded(file, cap).unwrap();
        assert!(
            out.len() as u64 <= cap + 1,
            "decompressed entry not bounded: {}",
            out.len()
        );
    }

    /// Build a backup ZIP whose `octop-backup.json` header claims `declared`
    /// decompressed bytes while the deflate stream actually expands to a
    /// valid JSON manifest of ~1 MiB. The CRC left in the archive is the real
    /// CRC of the full content, so an unbounded reader sees a clean read.
    fn manifest_bomb_zip(declared: u32) -> Vec<u8> {
        let manifest = json!({
            "format": "octop-personal-backup",
            "version": 1,
            "pad": "A".repeat(MANIFEST_MAX_BYTES as usize + 4096),
        })
        .to_string();
        let mut zipped = Vec::new();
        {
            let mut w = zip::ZipWriter::new(Cursor::new(&mut zipped));
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            w.start_file(MANIFEST_NAME, opts).unwrap();
            w.write_all(manifest.as_bytes()).unwrap();
            // A normal data entry: on the vulnerable code the import would
            // complete successfully after reading the bomb manifest.
            w.start_file("memory.json", opts).unwrap();
            w.write_all(br#"{"note":"ok"}"#).unwrap();
            w.finish().unwrap();
        }
        assert!(zipped.len() < manifest.len(), "fixture must be highly compressible");

        // Forge the first entry's uncompressed size in both the local file
        // header (offset 22) and the central directory header (+24). zip
        // readers take sizes from the central directory but patching both
        // keeps the fixture internally consistent.
        assert_eq!(&zipped[0..4], &b"PK\x03\x04"[..]);
        zipped[22..26].copy_from_slice(&declared.to_le_bytes());
        let cd = zipped
            .windows(4)
            .position(|w| w == &b"PK\x01\x02"[..])
            .expect("central directory header");
        zipped[cd + 24..cd + 28].copy_from_slice(&declared.to_le_bytes());
        zipped
    }

    #[test]
    fn manifest_bomb_with_forged_declared_size_is_rejected() {
        // The header lies about the manifest size (1 KiB) but the deflate
        // stream expands past MANIFEST_MAX_BYTES. Pre-fix, `read_to_string`
        // consumes the whole bomb (zip never enforces the declared size and
        // CRC is verified only after a full read) and the import succeeds;
        // this test would panic on `unwrap_err`. With the fix, the `take`-based
        // read hits the manifest cap and the import returns an error.
        let zipped = manifest_bomb_zip(1024);

        // Isolate the app home: on the vulnerable implementation this import
        // would otherwise restore `memory.json` into the real user home.
        let _g = crate::personal::TEST_HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let previous = std::env::var("FERRIOCTO_HOME").ok();
        let home = std::env::temp_dir().join(format!(
            "octop-backup-bomb-{}",
            crate::ulid::new_short_id(8)
        ));
        let _ = std::fs::create_dir_all(&home);
        std::env::set_var("FERRIOCTO_HOME", &home);
        let result = import_zip(&zipped);
        match previous {
            Some(v) => std::env::set_var("FERRIOCTO_HOME", v),
            None => std::env::remove_var("FERRIOCTO_HOME"),
        }
        let _ = std::fs::remove_dir_all(&home);

        let err = result.unwrap_err();
        assert!(
            err.contains("清单"),
            "manifest bomb must be rejected by the manifest cap: {err}"
        );
    }
}
