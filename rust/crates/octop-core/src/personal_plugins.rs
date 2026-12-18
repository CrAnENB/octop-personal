//! Local plugin marketplace — personal edition.
//!
//! Ported from upstream `api/routers/plugins.py`, `infra/agents/plugins/*` and
//! `docs/private-market.md`. Upstream is a multi-user service with a private
//! market; the personal edition keeps the local install/enable/disable model,
//! ZIP validation rules and per-expert plugin toggles, but stores everything in
//! `<OCTOP_HOME>/plugins.json` + `<OCTOP_HOME>/plugins/<slug>/` and exposes a
//! built-in curated catalogue with an optional third-party source override.

use crate::personal::personal_root;
use serde_json::{json, Value};
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

static PLUGIN_LOCK: Mutex<()> = Mutex::new(());

const PLUGIN_ZIP_MAX_BYTES: usize = 32 * 1024 * 1024;
const PLUGIN_ZIP_MAX_UNCOMPRESSED: u64 = 64 * 1024 * 1024;
const PLUGIN_ZIP_MAX_ENTRIES: usize = 2000;
const MAX_PLUGINS: usize = 500;
const DEFAULT_PLUGIN_ORIGIN: &str = "https://octop.cloud";

#[derive(Debug, Clone)]
pub struct PluginError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}
impl PluginError {
    fn new(code: &'static str, status: u16, msg: impl Into<String>) -> Self {
        Self { code, status, message: msg.into() }
    }
}
pub type PluginResult<T> = Result<T, PluginError>;

fn file() -> PathBuf { personal_root().join("plugins.json") }
fn plugins_dir() -> PathBuf { personal_root().join("plugins") }

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn load_all() -> Value {
    fs::read_to_string(file())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| json!({"plugins": [], "settings": {}}))
}

fn save_all(root: &Value) -> PluginResult<()> {
    let path = file();
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).map_err(|e| PluginError::new("PLUGIN_IO", 500, e.to_string()))?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(root).unwrap_or_default())
        .map_err(|e| PluginError::new("PLUGIN_IO", 500, e.to_string()))?;
    fs::rename(&tmp, &path).map_err(|e| PluginError::new("PLUGIN_IO", 500, e.to_string()))
}

fn plugins(root: &Value) -> Vec<Value> {
    root.get("plugins").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn settings(root: &Value) -> Value {
    root.get("settings").cloned().unwrap_or_else(|| json!({}))
}

fn valid_slug(raw: &str) -> Option<String> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() || s.len() > 80 { return None; }
    let ok = s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !ok || s.starts_with('.') || s.contains("..") { return None; }
    Some(s)
}

/// Built-in curated catalogue. Kept offline so the market always has content;
/// a third-party source can be configured to replace/extend it.
pub fn builtin_catalog() -> Vec<Value> {
    vec![
        json!({"slug":"context-lens","name":"上下文透镜","description":"压缩长对话上下文、保留关键事实，降低 token 占用。","version":"1.2.0","icon":"🔍","category":"效率","source":"builtin"}),
        json!({"slug":"json-repair","name":"JSON 修复器","description":"自动修复模型输出中常见的 JSON 语法错误并校验结构。","version":"1.0.3","icon":"🧩","category":"开发","source":"builtin"}),
        json!({"slug":"meeting-notes","name":"会议纪要","description":"把对话整理为结构化纪要：议题、结论、待办与负责人。","version":"2.0.1","icon":"📝","category":"办公","source":"builtin"}),
        json!({"slug":"sql-guard","name":"SQL 护栏","description":"在生成 SQL 前检查破坏性语句，给出安全提示与改写建议。","version":"0.9.2","icon":"🛡️","category":"开发","source":"builtin"}),
        json!({"slug":"tone-adapter","name":"语气适配器","description":"按目标读者调整文本语气：正式、简洁、亲和或多语言。","version":"1.1.0","icon":"🎚️","category":"写作","source":"builtin"}),
        json!({"slug":"citation-check","name":"引用核验","description":"提取回答中的引用来源，标记无法验证的断言。","version":"1.0.0","icon":"📚","category":"研究","source":"builtin"}),
        json!({"slug":"voice-input","name":"语音输入","description":"本地离线语音转文字（faster-whisper），点麦克风说话即可填入输入框，不依赖在线识别。安装后在输入框启用；首次需在本机安装 faster-whisper。","version":"1.0.0","icon":"🎤","category":"效率","source":"builtin"}),
    ]
}

pub fn catalog() -> Value {
    let root = load_all();
    let s = settings(&root);
    let origin = s.get("origin").and_then(Value::as_str).unwrap_or(DEFAULT_PLUGIN_ORIGIN).trim();
    let source_configured = !origin.is_empty()
        && origin != DEFAULT_PLUGIN_ORIGIN
        && !origin.contains("placeholder");
    json!({
        "ok": true,
        "builtin": builtin_catalog(),
        "origin": origin,
        "source_configured": source_configured,
        "note": if source_configured {
            "第三方源已配置；安装时按条目 slug 走本地安装或远程包校验。"
        } else {
            "使用内置精选目录。可在设置中切换到第三方插件源。"
        },
    })
}

pub fn get_settings() -> Value {
    let root = load_all();
    json!({
        "ok": true,
        "settings": settings(&root),
        "defaults": {"origin": DEFAULT_PLUGIN_ORIGIN},
    })
}

pub fn save_settings(body: &Value) -> PluginResult<Value> {
    let _g = PLUGIN_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut root = load_all();
    let mut s = settings(&root);
    if body.get("reset").and_then(Value::as_bool) == Some(true) {
        s = json!({});
    }
    if let Some(origin) = body.get("origin").and_then(Value::as_str) {
        let o = origin.trim();
        if o.len() > 300 || (!o.is_empty() && !(o.starts_with("http://") || o.starts_with("https://"))) {
            return Err(PluginError::new("PLUGIN_ORIGIN_INVALID", 400, "插件源必须是 http/https 地址"));
        }
        s["origin"] = json!(o);
    }
    root["settings"] = s.clone();
    save_all(&root)?;
    Ok(json!({"ok": true, "settings": s}))
}

pub fn list() -> Value {
    let root = load_all();
    let installed = plugins(&root);
    let enabled = installed.iter().filter(|p| p.get("enabled").and_then(Value::as_bool) == Some(true)).count();
    json!({"ok": true, "plugins": installed, "enabled_count": enabled, "total": installed.len()})
}

pub fn get(slug_raw: &str) -> Value {
    let Some(slug) = valid_slug(slug_raw) else {
        return json!({"ok": false, "error": "PLUGIN_NOT_FOUND", "message": "插件不存在"});
    };
    let root = load_all();
    match plugins(&root).into_iter().find(|p| p.get("slug").and_then(Value::as_str) == Some(slug.as_str())) {
        Some(p) => json!({"ok": true, "plugin": p}),
        None => json!({"ok": false, "error": "PLUGIN_NOT_FOUND", "message": format!("插件不存在：{slug}")}),
    }
}

/// Find catalogue metadata by slug (builtin first).
pub fn catalog_entry(slug_raw: &str) -> Value {
    let Some(slug) = valid_slug(slug_raw) else {
        return json!({"ok": false, "error": "PLUGIN_SLUG_INVALID", "message": "插件 slug 非法"});
    };
    match builtin_catalog().into_iter().find(|p| p["slug"] == json!(slug)) {
        Some(p) => json!({"ok": true, "entry": p}),
        None => json!({"ok": false, "error": "PLUGIN_NOT_IN_CATALOG", "message": format!("目录中没有插件：{slug}")}),
    }
}

/// Install from built-in catalogue metadata (no network), used for offline
/// first-run and smoke tests.
pub fn install(slug_raw: &str) -> PluginResult<Value> {
    let _g = PLUGIN_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let slug = valid_slug(slug_raw)
        .ok_or_else(|| PluginError::new("PLUGIN_SLUG_INVALID", 400, "插件 slug 非法"))?;
    let entry = builtin_catalog().into_iter()
        .find(|p| p["slug"] == json!(slug))
        .ok_or_else(|| PluginError::new("PLUGIN_NOT_IN_CATALOG", 404, format!("目录中没有插件：{slug}")))?;
    let mut root = load_all();
    let mut list = plugins(&root);
    if list.len() >= MAX_PLUGINS {
        return Err(PluginError::new("PLUGIN_LIMIT", 400, format!("最多安装 {MAX_PLUGINS} 个插件")));
    }
    if let Some(existing) = list.iter_mut().find(|p| p.get("slug").and_then(Value::as_str) == Some(slug.as_str())) {
        existing["version"] = entry["version"].clone();
        existing["updated_at"] = json!(now_ms());
        let out = existing.clone();
        root["plugins"] = json!(list);
        save_all(&root)?;
        return Ok(json!({"ok": true, "plugin": out, "created": false}));
    }
    let plugin = json!({
        "slug": slug,
        "name": entry["name"].clone(),
        "description": entry["description"].clone(),
        "version": entry["version"].clone(),
        "icon": entry["icon"].clone(),
        "category": entry["category"].clone(),
        "enabled": true,
        "source": "builtin",
        "files": [],
        "installed_at": now_ms(),
        "updated_at": now_ms(),
    });
    list.push(plugin.clone());
    root["plugins"] = json!(list);
    save_all(&root)?;
    Ok(json!({"ok": true, "plugin": plugin, "created": true}))
}

fn safe_zip_rel(raw: &str) -> Option<String> {
    let mut s = raw.replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") { s = rest.to_string(); }
    if s.is_empty() || s.starts_with('/') || s.contains(':') { return None; }
    let parts: Vec<&str> = s.split('/').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() || parts.iter().any(|p| *p == "." || *p == "..") { return None; }
    // Strictly reject any non-Normal component (absolute / parent / prefix).
    if Path::new(&s).components().any(|c| !matches!(c, Component::Normal(_))) { return None; }
    Some(parts.join("/"))
}

/// Copy at most `cap + 1` decompressed bytes from `entry` into `out`,
/// returning the number of bytes actually written. The bound is applied to
/// the byte stream with `take`, so a forged small `uncompressed_size` header
/// cannot bypass it.
fn copy_bounded<R: Read, W: std::io::Write>(
    entry: &mut R,
    out: &mut W,
    cap: u64,
) -> std::io::Result<u64> {
    std::io::copy(&mut entry.take(cap.saturating_add(1)), out)
}

/// Validate + extract a plugin ZIP into `<OCTOP_HOME>/plugins/<slug>/`.
/// Reuses the market's limits: 32 MiB compressed, 64 MiB uncompressed,
/// 2000 entries, no symlinks, no path traversal.
pub fn install_zip(slug_raw: &str, bytes: &[u8]) -> PluginResult<Value> {
    let _g = PLUGIN_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let slug = valid_slug(slug_raw)
        .ok_or_else(|| PluginError::new("PLUGIN_SLUG_INVALID", 400, "插件 slug 非法"))?;
    if bytes.is_empty() {
        return Err(PluginError::new("PLUGIN_PACKAGE_INVALID", 400, "插件压缩包为空"));
    }
    if bytes.len() > PLUGIN_ZIP_MAX_BYTES {
        return Err(PluginError::new("PLUGIN_PACKAGE_TOO_LARGE", 413, "插件压缩包超过 32 MB 上限"));
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| PluginError::new("PLUGIN_PACKAGE_INVALID", 400, format!("不是有效的 ZIP：{e}")))?;
    if archive.len() > PLUGIN_ZIP_MAX_ENTRIES {
        return Err(PluginError::new("PLUGIN_PACKAGE_TOO_LARGE", 413, format!("条目数超过 {PLUGIN_ZIP_MAX_ENTRIES}")));
    }
    let target = plugins_dir().join(&slug);
    let tmp_target = plugins_dir().join(format!("{slug}.tmp-{}", crate::ulid::new_short_id(6)));
    let _ = fs::remove_dir_all(&tmp_target);
    fs::create_dir_all(&tmp_target)
        .map_err(|e| PluginError::new("PLUGIN_IO", 500, e.to_string()))?;
    let mut total: u64 = 0;
    let mut files: Vec<String> = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)
            .map_err(|e| PluginError::new("PLUGIN_PACKAGE_INVALID", 400, format!("读取条目失败：{e}")))?;
        if entry.encrypted() {
            let _ = fs::remove_dir_all(&tmp_target);
            return Err(PluginError::new("PLUGIN_PACKAGE_INVALID", 400, "不支持加密压缩包"));
        }
        if entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            continue; // never extract symlinks
        }
        let raw = entry.name().to_string();
        let lower = raw.replace('\\', "/").to_ascii_lowercase();
        if lower.starts_with("__macosx/") || lower.contains("/__macosx/") || lower.ends_with(".ds_store") {
            continue;
        }
        if entry.is_dir() { continue; }
        let Some(rel) = safe_zip_rel(&raw) else {
            let _ = fs::remove_dir_all(&tmp_target);
            return Err(PluginError::new("PLUGIN_PACKAGE_INVALID", 400, format!("不安全路径：{raw}")));
        };
        let size = entry.size();
        // Declared size is a cheap fast-fail only; it is attacker-controlled
        // and must never be the sole bound. Actual written bytes are capped
        // and accounted for below.
        if size > PLUGIN_ZIP_MAX_UNCOMPRESSED
            || total.saturating_add(size) > PLUGIN_ZIP_MAX_UNCOMPRESSED
        {
            let _ = fs::remove_dir_all(&tmp_target);
            return Err(PluginError::new("PLUGIN_PACKAGE_TOO_LARGE", 413, "解压后超过 64 MB 上限"));
        }
        let dest = tmp_target.join(&rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                let _ = fs::remove_dir_all(&tmp_target);
                PluginError::new("PLUGIN_IO", 500, e.to_string())
            })?;
        }
        let mut out = fs::File::create(&dest).map_err(|e| {
            let _ = fs::remove_dir_all(&tmp_target);
            PluginError::new("PLUGIN_IO", 500, e.to_string())
        })?;
        let n = copy_bounded(&mut entry, &mut out, PLUGIN_ZIP_MAX_UNCOMPRESSED).map_err(|e| {
            let _ = fs::remove_dir_all(&tmp_target);
            PluginError::new("PLUGIN_IO", 500, e.to_string())
        })?;
        drop(out);
        // Bound the aggregate by *actual* written bytes, not the header value.
        total = total.saturating_add(n);
        if n > PLUGIN_ZIP_MAX_UNCOMPRESSED || total > PLUGIN_ZIP_MAX_UNCOMPRESSED {
            let _ = fs::remove_dir_all(&tmp_target);
            return Err(PluginError::new("PLUGIN_PACKAGE_TOO_LARGE", 413, "解压后超过 64 MB 上限"));
        }
        files.push(rel);
    }
    // Commit: replace old install atomically-ish on the same volume.
    if target.exists() {
        fs::remove_dir_all(&target).map_err(|e| PluginError::new("PLUGIN_IO", 500, e.to_string()))?;
    }
    fs::rename(&tmp_target, &target).map_err(|e| PluginError::new("PLUGIN_IO", 500, e.to_string()))?;
    let (name, description, version) = read_manifest(&target, &slug);
    let mut root = load_all();
    let mut list = plugins(&root);
    let plugin = json!({
        "slug": slug,
        "name": name,
        "description": description,
        "version": version,
        "icon": "🧩",
        "category": "custom",
        "enabled": true,
        "source": "zip",
        "files": files,
        "installed_at": now_ms(),
        "updated_at": now_ms(),
    });
    if let Some(existing) = list.iter_mut().find(|p| p.get("slug").and_then(Value::as_str) == Some(slug.as_str())) {
        *existing = plugin.clone();
    } else {
        if list.len() >= MAX_PLUGINS {
            return Err(PluginError::new("PLUGIN_LIMIT", 400, format!("最多安装 {MAX_PLUGINS} 个插件")));
        }
        list.push(plugin.clone());
    }
    root["plugins"] = json!(list);
    save_all(&root)?;
    Ok(json!({"ok": true, "plugin": plugin, "created": true}))
}

/// Decode a base64-encoded ZIP then delegate to `install_zip`. Keeping the
/// decode in core avoids a duplicate base64 dependency in the API crate.
pub fn install_zip_b64(slug: &str, encoded: &str) -> PluginResult<Value> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .map_err(|e| PluginError::new("PLUGIN_PACKAGE_INVALID", 400, format!("base64 解码失败：{e}")))?;
    install_zip(slug, &bytes)
}

fn read_manifest(dir: &Path, slug: &str) -> (String, String, String) {
    let name = slug.to_string();
    let mut description = String::new();
    let mut version = "1.0.0".to_string();
    for candidate in ["plugin.json", "manifest.json"] {
        let p = dir.join(candidate);
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                let n = v.get("name").and_then(Value::as_str).unwrap_or(&name);
                description = v.get("description").and_then(Value::as_str).unwrap_or("").to_string();
                version = v.get("version").and_then(Value::as_str).unwrap_or("1.0.0").to_string();
                return (n.to_string(), description, version);
            }
        }
    }
    (name, description, version)
}

pub fn set_enabled(slug_raw: &str, enabled: bool) -> PluginResult<Value> {
    let _g = PLUGIN_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let slug = valid_slug(slug_raw).ok_or_else(|| PluginError::new("PLUGIN_SLUG_INVALID", 400, "插件 slug 非法"))?;
    let mut root = load_all();
    let mut list = plugins(&root);
    let p = list.iter_mut()
        .find(|p| p.get("slug").and_then(Value::as_str) == Some(slug.as_str()))
        .ok_or_else(|| PluginError::new("PLUGIN_NOT_FOUND", 404, "插件不存在"))?;
    p["enabled"] = json!(enabled);
    p["updated_at"] = json!(now_ms());
    let out = p.clone();
    root["plugins"] = json!(list);
    save_all(&root)?;
    Ok(json!({"ok": true, "plugin": out}))
}

pub fn uninstall(slug_raw: &str) -> PluginResult<Value> {
    let _g = PLUGIN_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let slug = valid_slug(slug_raw).ok_or_else(|| PluginError::new("PLUGIN_SLUG_INVALID", 400, "插件 slug 非法"))?;
    let mut root = load_all();
    let mut list = plugins(&root);
    let before = list.len();
    list.retain(|p| p.get("slug").and_then(Value::as_str) != Some(slug.as_str()));
    if list.len() == before {
        return Err(PluginError::new("PLUGIN_NOT_FOUND", 404, "插件不存在"));
    }
    root["plugins"] = json!(list);
    save_all(&root)?;
    // Remove files; also clean per-expert toggles referencing this plugin.
    let _ = fs::remove_dir_all(plugins_dir().join(&slug));
    let mut toggles = plugin_toggles_all();
    if let Some(map) = toggles.as_object_mut() {
        for (_, expert) in map.iter_mut() {
            if let Some(obj) = expert.as_object_mut() { obj.remove(&slug); }
        }
    }
    let _ = save_plugin_toggles(&toggles);
    Ok(json!({"ok": true}))
}

// ─────────────────── per-expert plugin toggles ───────────────────

fn toggles_file() -> PathBuf { personal_root().join("plugin_toggles.json") }

fn plugin_toggles_all() -> Value {
    fs::read_to_string(toggles_file())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| json!({}))
}

fn save_plugin_toggles(root: &Value) -> PluginResult<()> {
    let path = toggles_file();
    if let Some(p) = path.parent() { fs::create_dir_all(p).map_err(|e| PluginError::new("PLUGIN_IO", 500, e.to_string()))?; }
    fs::write(&path, serde_json::to_string_pretty(root).unwrap_or_default())
        .map_err(|e| PluginError::new("PLUGIN_IO", 500, e.to_string()))
}

pub fn expert_toggles(expert_id: &str) -> Value {
    let all = plugin_toggles_all();
    let enabled = all.get(expert_id).cloned().unwrap_or_else(|| json!({}));
    let installed = plugins(&load_all()).into_iter()
        .filter(|p| p.get("enabled").and_then(Value::as_bool) == Some(true))
        .map(|p| {
            let slug = p.get("slug").and_then(Value::as_str).unwrap_or("").to_string();
            let on = enabled.get(&slug).and_then(Value::as_bool)
                .or_else(|| p.get("enabled").and_then(Value::as_bool))
                .unwrap_or(false);
            json!({"slug": slug, "name": p.get("name").cloned().unwrap_or(Value::Null), "enabled": on})
        })
        .collect::<Vec<_>>();
    json!({"ok": true, "expert_id": expert_id, "plugins": installed})
}

pub fn toggle_expert(expert_id: &str, slug_raw: &str, enabled: bool) -> PluginResult<Value> {
    let _g = PLUGIN_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let slug = valid_slug(slug_raw).ok_or_else(|| PluginError::new("PLUGIN_SLUG_INVALID", 400, "插件 slug 非法"))?;
    let installed = plugins(&load_all());
    if !installed.iter().any(|p| p.get("slug").and_then(Value::as_str) == Some(slug.as_str())) {
        return Err(PluginError::new("PLUGIN_NOT_FOUND", 404, "插件未安装"));
    }
    let mut all = plugin_toggles_all();
    let mut expert = all.get(expert_id).and_then(Value::as_object).cloned().unwrap_or_default();
    expert.insert(slug.clone(), json!(enabled));
    all[expert_id] = json!(expert);
    save_plugin_toggles(&all)?;
    Ok(json!({"ok": true, "expert_id": expert_id, "slug": slug, "enabled": enabled}))
}

/// Effective plugin slugs for an expert: enabled globally and not disabled for
/// that expert. Used when composing a chat request.
pub fn effective_for_expert(expert_id: &str) -> Vec<String> {
    let all = plugin_toggles_all();
    plugins(&load_all()).into_iter()
        .filter(|p| p.get("enabled").and_then(Value::as_bool) == Some(true))
        .filter(|p| {
            let slug = p.get("slug").and_then(Value::as_str).unwrap_or("");
            all.get(expert_id).and_then(|e| e.get(slug)).and_then(Value::as_bool).unwrap_or(true)
        })
        .filter_map(|p| p.get("slug").and_then(Value::as_str).map(str::to_string))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::personal::TEST_HOME_LOCK;
    use std::io::Write;

    fn with_tmp_home<T>(f: impl FnOnce() -> T) -> T {
        let _g = TEST_HOME_LOCK.lock().unwrap();
        let previous = std::env::var("OCTOP_HOME").ok();
        let root = std::env::temp_dir().join(format!("octop-plugin-test-{}", crate::ulid::new_short_id(8)));
        let _ = std::fs::create_dir_all(&root);
        std::env::set_var("OCTOP_HOME", &root);
        let out = f();
        match previous {
            Some(v) => std::env::set_var("OCTOP_HOME", v),
            None => std::env::remove_var("OCTOP_HOME"),
        }
        let _ = std::fs::remove_dir_all(&root);
        out
    }

    #[test]
    fn builtin_catalog_nonempty() {
        let c = builtin_catalog();
        assert!(c.len() >= 5);
        assert!(c.iter().all(|p| p["slug"].as_str().is_some_and(|s| valid_slug(s).is_some())));
    }

    #[test]
    fn install_enable_toggle_uninstall() {
        with_tmp_home(|| {
            let r = install("context-lens").unwrap();
            assert_eq!(r["plugin"]["enabled"], json!(true));
            assert_eq!(r["created"], json!(true));
            assert_eq!(list()["total"], json!(1));

            set_enabled("context-lens", false).unwrap();
            assert_eq!(get("context-lens")["plugin"]["enabled"], json!(false));
            set_enabled("context-lens", true).unwrap();

            toggle_expert("expert-1", "context-lens", false).unwrap();
            let eff = effective_for_expert("expert-1");
            assert!(!eff.iter().any(|s| s == "context-lens"));
            toggle_expert("expert-1", "context-lens", true).unwrap();
            assert!(effective_for_expert("expert-1").iter().any(|s| s == "context-lens"));

            let exp = expert_toggles("expert-1");
            assert_eq!(exp["plugins"].as_array().unwrap().len(), 1);

            uninstall("context-lens").unwrap();
            assert_eq!(list()["total"], json!(0));
            assert!(effective_for_expert("expert-1").is_empty());
        });
    }

    #[test]
    fn zip_install_validates_and_extracts() {
        with_tmp_home(|| {
            // Build a small valid ZIP in memory.
            let mut buf = Vec::new();
            {
                let mut w = zip::ZipWriter::new(Cursor::new(&mut buf));
                let opts = zip::write::SimpleFileOptions::default();
                w.start_file("plugin.json", opts).unwrap();
                w.write_all(br#"{"name":"Test Plugin","version":"2.1.0","description":"desc"}"#).unwrap();
                w.start_file("index.js", opts).unwrap();
                w.write_all(b"console.log('hi')").unwrap();
                w.finish().unwrap();
            }
            let r = install_zip("my-plugin", &buf).unwrap();
            assert_eq!(r["plugin"]["name"], json!("Test Plugin"));
            assert_eq!(r["plugin"]["version"], json!("2.1.0"));
            assert_eq!(r["plugin"]["files"].as_array().unwrap().len(), 2);
            assert!(plugins_dir().join("my-plugin").join("index.js").exists());
        });
    }

    #[test]
    fn zip_rejects_traversal() {
        with_tmp_home(|| {
            let mut buf = Vec::new();
            {
                let mut w = zip::ZipWriter::new(Cursor::new(&mut buf));
                let opts = zip::write::SimpleFileOptions::default();
                w.start_file("../evil.txt", opts).unwrap();
                w.write_all(b"bad").unwrap();
                w.finish().unwrap();
            }
            let e = install_zip("bad-plugin", &buf).unwrap_err();
            assert_eq!(e.code, "PLUGIN_PACKAGE_INVALID");
        });
    }

    #[test]
    fn zip_entry_copy_bounded_by_stream() {
        // The declared header size can be forged to a tiny value; `copy_bounded`
        // caps the *actual* decompressed stream with `take`, so the lie in the
        // header cannot let an oversized entry through.
        let cap: u64 = 1024;
        let payload = "A".repeat((cap + 8192) as usize);
        let mut zipped = Vec::new();
        {
            let mut w = zip::ZipWriter::new(Cursor::new(&mut zipped));
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            w.start_file("big.bin", opts).unwrap();
            w.write_all(payload.as_bytes()).unwrap();
            w.finish().unwrap();
        }
        assert!(zipped.len() < payload.len(), "fixture must be highly compressible");
        let mut archive = zip::ZipArchive::new(Cursor::new(&zipped)).unwrap();
        let mut entry = archive.by_index(0).unwrap();
        let mut out = Vec::new();
        let n = copy_bounded(&mut entry, &mut out, cap).unwrap();
        assert!(n <= cap + 1, "bounded copy exceeded cap: {n}");
        assert!(out.len() as u64 <= cap + 1, "bounded copy wrote too much: {}", out.len());
    }

    #[test]
    fn zip_bomb_rejected_and_tmp_cleaned() {
        with_tmp_home(|| {
            // Highly compressible entry that expands past the uncompressed cap.
            let payload = "A".repeat((PLUGIN_ZIP_MAX_UNCOMPRESSED + 4096) as usize);
            let mut buf = Vec::new();
            {
                let mut w = zip::ZipWriter::new(Cursor::new(&mut buf));
                let opts = zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated);
                w.start_file("big.bin", opts).unwrap();
                w.write_all(payload.as_bytes()).unwrap();
                w.finish().unwrap();
            }
            assert!(buf.len() < PLUGIN_ZIP_MAX_BYTES as usize, "fixture must be highly compressible");
            let e = install_zip("bomb-plugin", &buf).unwrap_err();
            assert_eq!(e.code, "PLUGIN_PACKAGE_TOO_LARGE");
            // No leftover temporary extraction directory may remain.
            let leftovers: Vec<_> = std::fs::read_dir(plugins_dir())
                .unwrap()
                .flatten()
                .filter(|en| en.file_name().to_string_lossy().contains("bomb-plugin"))
                .collect();
            assert!(leftovers.is_empty(), "temporary extraction dir was not cleaned up");
        });
    }

    #[test]
    fn origin_settings_validate() {
        with_tmp_home(|| {
            assert!(save_settings(&json!({"origin":"ftp://bad"})).is_err());
            let r = save_settings(&json!({"origin":"https://example.com/plugins"})).unwrap();
            assert_eq!(r["settings"]["origin"], json!("https://example.com/plugins"));
            assert_eq!(catalog()["source_configured"], json!(true));
            save_settings(&json!({"reset":true})).unwrap();
            assert_eq!(catalog()["source_configured"], json!(false));
        });
    }
}
