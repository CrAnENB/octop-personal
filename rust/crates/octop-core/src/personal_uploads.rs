//! Image attachments & multimodal payload builder — personal edition.
//!
//! Ported from upstream `api/routers/uploads.py` and the chat image path. The
//! upstream is a multi-user service storing uploads on the server; the personal
//! edition keeps the transport layer complete but stores everything locally in
//! `<OCTOP_HOME>/uploads/` and never ships a model binary. Whether an image is
//! actually understood depends on the selected model (`supports_images`): the
//! builder refuses to emit `image_url` blocks unless the caller declares the
//! capability, so text-only models get an explicit, non-silent degradation.

use crate::personal::personal_root;
use crate::personal_image_guard::{self as image_guard, GuardVerdict};
use base64::Engine as _;
use serde_json::{json, Value};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

static UPLOAD_LOCK: Mutex<()> = Mutex::new(());

/// Hard limits mirror the upstream upload guards (kept intentionally small for
/// a local sidecar): 8 MiB per image, 12 images per request.
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_IMAGES_PER_REQUEST: usize = 12;

const ALLOWED_MIME: &[&str] = &["image/png", "image/jpeg", "image/gif", "image/webp", "image/bmp"];

#[derive(Debug, Clone)]
pub struct UploadError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}
impl UploadError {
    fn new(code: &'static str, status: u16, msg: impl Into<String>) -> Self {
        Self { code, status, message: msg.into() }
    }
}
pub type UploadResult<T> = Result<T, UploadError>;

fn uploads_dir() -> PathBuf {
    personal_root().join("uploads")
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Parse a `data:<mime>;base64,<payload>` URL into `(mime, raw_bytes)`.
/// Rejects anything that is not a supported image MIME or oversized payload.
pub fn parse_data_url(raw: &str) -> UploadResult<(String, Vec<u8>)> {
    let rest = raw
        .strip_prefix("data:")
        .ok_or_else(|| UploadError::new("UPLOAD_FORMAT", 400, "图片必须是 data URL"))?;
    let (meta, payload) = rest
        .split_once(',')
        .ok_or_else(|| UploadError::new("UPLOAD_FORMAT", 400, "data URL 缺少逗号分隔符"))?;
    let mime = meta
        .strip_suffix(";base64")
        .unwrap_or(meta)
        .trim()
        .to_ascii_lowercase();
    if !ALLOWED_MIME.contains(&mime.as_str()) {
        return Err(UploadError::new(
            "UPLOAD_TYPE",
            415,
            format!("不支持的图片类型：{mime}（允许 png/jpeg/gif/webp/bmp）"),
        ));
    }
    use base64::engine::general_purpose::STANDARD;
    let bytes = STANDARD
        .decode(payload.as_bytes())
        .map_err(|e| UploadError::new("UPLOAD_FORMAT", 400, format!("base64 解码失败：{e}")))?;
    if bytes.is_empty() {
        return Err(UploadError::new("UPLOAD_EMPTY", 400, "图片内容为空"));
    }
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(UploadError::new(
            "UPLOAD_TOO_LARGE",
            413,
            format!("图片超过 {} 字节上限", MAX_IMAGE_BYTES),
        ));
    }
    Ok((mime, bytes))
}

fn ext_for_mime(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        _ => "png",
    }
}

/// Validate an id produced by [`store_image`] before using it as a filename.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn image_path(id: &str) -> UploadResult<PathBuf> {
    if !valid_id(id) {
        return Err(UploadError::new("UPLOAD_ID_INVALID", 400, "非法图片 id"));
    }
    // Defence in depth: even though valid_id is strict, assert no path segments.
    let p = Path::new(id);
    if p.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(UploadError::new("UPLOAD_ID_INVALID", 400, "非法图片 id"));
    }
    Ok(uploads_dir().join(id))
}

/// Persist one data URL image and return a metadata object. The returned
/// `data_url` is kept so the payload builder can embed it without a second read.
pub fn store_image(body: &Value) -> UploadResult<Value> {
    let raw = body
        .get("data_url")
        .and_then(Value::as_str)
        .ok_or_else(|| UploadError::new("UPLOAD_FORMAT", 400, "缺少 data_url"))?;
    let name = body.get("name").and_then(Value::as_str).unwrap_or("image").trim();
    let (mime, bytes) = parse_data_url(raw)?;
    let _guard = UPLOAD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = uploads_dir();
    fs::create_dir_all(&dir).map_err(|e| UploadError::new("UPLOAD_IO", 500, e.to_string()))?;
    let id = format!("img-{}-{:06}", now_ms(), {
        // cheap uniqueness: last 6 hex digits of a byte-derived rolling hash
        let mut h: u32 = 2166136261;
        for b in &bytes { h = h.wrapping_mul(16777619) ^ (*b as u32); }
        h & 0xffffff
    });
    let path = dir.join(format!("{}.{}", id, ext_for_mime(&mime)));
    fs::write(&path, &bytes).map_err(|e| UploadError::new("UPLOAD_IO", 500, e.to_string()))?;
    Ok(json!({
        "ok": true,
        "id": id,
        "name": if name.is_empty() { "image" } else { name },
        "mime": mime,
        "size": bytes.len(),
        "data_url": raw,
    }))
}

/// List locally stored image files (metadata only, no base64 payload).
pub fn list_images() -> UploadResult<Value> {
    let dir = uploads_dir();
    let mut items = Vec::new();
    if let Ok(rd) = fs::read_dir(&dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if !p.is_file() { continue; }
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
            let size = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            items.push(json!({"id": name, "size": size}));
        }
    }
    items.sort_by(|a, b| {
        a.get("id").and_then(Value::as_str).unwrap_or("")
            .cmp(b.get("id").and_then(Value::as_str).unwrap_or(""))
    });
    Ok(json!({"ok": true, "images": items, "dir": dir.to_string_lossy().to_string()}))
}

/// Delete one stored image by id.
pub fn delete_image(id: &str) -> UploadResult<Value> {
    let _guard = UPLOAD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // Accept either a bare id (`img-...`) or a filename with a known extension.
    let stem = id.strip_suffix(".png").or_else(|| id.strip_suffix(".jpg"))
        .or_else(|| id.strip_suffix(".gif")).or_else(|| id.strip_suffix(".webp"))
        .or_else(|| id.strip_suffix(".bmp")).unwrap_or(id);
    if !valid_id(stem) {
        return Err(UploadError::new("UPLOAD_ID_INVALID", 400, "非法图片 id"));
    }
    let mut removed = false;
    for ext in ["png", "jpg", "gif", "webp", "bmp"] {
        // Build the path from a validated stem; image_path() rejects dots,
        // so append the extension after validation rather than passing it in.
        let path = uploads_dir().join(format!("{stem}.{ext}"));
        if path.exists() && fs::remove_file(path).is_ok() { removed = true; }
    }
    Ok(json!({"ok": true, "removed": removed}))
}

/// Inject `images[]` into the chat body as OpenAI-compatible `image_url`
/// content blocks — ONLY when `supports_images` is true. The images may be
/// either full data URLs or stored ids (`uploads` metadata from store_image).
///
/// - `body.images`: array of `{data_url, name}` or `{id}` objects.
/// - `supports_images`: capability flag from the selected model.
///
/// Returns `Ok(InjectResult)` where `injected` is the number of images embedded
/// and `skipped` is the count dropped because the model is text-only or invalid.
pub fn inject_images(body: &mut Value, supports_images: bool) -> UploadResult<Value> {
    include_images(body, supports_images, true)
}

/// Same as [`inject_images`], with an explicit switch for the anti-Dolos image
/// guard. `enforce_guard = false` lets callers (tests / explicit opt-out) embed
/// images verbatim; the default path always runs the pixel-level rebuild.
pub fn include_images(body: &mut Value, supports_images: bool, enforce_guard: bool) -> UploadResult<Value> {
    let images = match body.get("images").and_then(Value::as_array) {
        Some(a) if !a.is_empty() => a.clone(),
        _ => return Ok(json!({"injected": 0, "skipped": 0, "degraded": false})),
    };
    // Always drop the transport-only field before forwarding upstream.
    if let Some(map) = body.as_object_mut() { map.remove("images"); }

    if !supports_images {
        return Ok(json!({
            "injected": 0,
            "skipped": images.len(),
            "degraded": true,
            "reason": "当前模型不支持图片理解，图片未随消息发送",
        }));
    }

    let mut blocks: Vec<Value> = Vec::new();
    let mut injected = 0usize;
    let mut skipped = 0usize;
    let mut guarded = 0usize;
    let mut guard_notes: Vec<String> = Vec::new();
    for img in images.iter().take(MAX_IMAGES_PER_REQUEST) {
        let data_url = if let Some(du) = img.get("data_url").and_then(Value::as_str) {
            // Validate even when only embedding (never forward oversized/invalid data).
            match parse_data_url(du) { Ok(_) => du.to_string(), Err(_) => { skipped += 1; continue; } }
        } else if let Some(id) = img.get("id").and_then(Value::as_str) {
            match image_path(id).and_then(|p| fs::read(&p).map_err(|e| UploadError::new("UPLOAD_IO", 500, e.to_string()))) {
                Ok(bytes) if bytes.len() <= MAX_IMAGE_BYTES => {
                    let mime = mime_from_ext(&image_path(id).map(|p| p.to_string_lossy().to_string()).unwrap_or_default());
                    format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes))
                }
                _ => { skipped += 1; continue; }
            }
        } else { skipped += 1; continue; };

        if enforce_guard {
            match image_guard::inspect(&data_url) {
                GuardVerdict::Sanitized { data_url: clean, .. } => {
                    blocks.push(json!({"type": "image_url", "image_url": {"url": clean}}));
                    injected += 1;
                    guarded += 1;
                }
                GuardVerdict::Uncleanable { mime, reason } => {
                    // Cannot pixel-rebuild this format in this build: do not
                    // forward it with tools available. Drop the image and
                    // surface a visible degradation notice instead of silence.
                    skipped += 1;
                    guard_notes.push(format!("{mime}：{reason}，已拦截"));
                }
                GuardVerdict::Invalid { reason } => {
                    // Undecodable image: drop it and surface the drop so the
                    // round is still treated as "image intercepted" (no tools).
                    skipped += 1;
                    guard_notes.push(format!("图片无法解码（{reason}），已丢弃"));
                }
            }
            continue;
        }
        blocks.push(json!({"type": "image_url", "image_url": {"url": data_url}}));
        injected += 1;
    }

    if blocks.is_empty() {
        if !guard_notes.is_empty() {
            return Ok(json!({
                "injected": 0,
                "skipped": skipped,
                "degraded": true,
                "reason": format!("图片已被安全防护拦截：{}", guard_notes.join("；")),
            }));
        }
        return Ok(json!({"injected": 0, "skipped": skipped, "degraded": false}));
    }

    // Attach to the LAST user message (the one the images accompany).
    let messages = match body.get_mut("messages").and_then(Value::as_array_mut) {
        Some(m) => m,
        None => return Ok(json!({"injected": 0, "skipped": skipped, "degraded": false})),
    };
    let target = messages.iter_mut().rev().find(|m| m.get("role").and_then(Value::as_str) == Some("user"));
    if let Some(msg) = target {
        let text = msg.get("content").and_then(Value::as_str).unwrap_or("").to_string();
        let mut content = Vec::new();
        if !text.is_empty() {
            content.push(json!({"type": "text", "text": text}));
        }
        content.extend(blocks);
        if let Some(map) = msg.as_object_mut() {
            map.insert("content".into(), Value::Array(content));
        }
    } else {
        // No user message: do not fabricate one; drop blocks silently.
        return Ok(json!({"injected": 0, "skipped": skipped + injected, "degraded": false}));
    }
    Ok(json!({
        "injected": injected,
        "skipped": skipped,
        "degraded": false,
        "guarded": guarded,
        "guard_notes": guard_notes,
    }))
}

fn mime_from_ext(path: &str) -> &'static str {
    if path.ends_with(".jpg") || path.ends_with(".jpeg") { "image/jpeg" }
    else if path.ends_with(".gif") { "image/gif" }
    else if path.ends_with(".webp") { "image/webp" }
    else if path.ends_with(".bmp") { "image/bmp" }
    else { "image/png" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::personal::TEST_HOME_LOCK;

    fn tiny_png() -> String {
        // 1x1 transparent PNG
        format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(
            [137,80,78,71,13,10,26,10, 0u8,0,0,13,73,72,68,82]
        ))
    }

    #[test]
    fn parse_data_url_validates_type_and_size() {
        let (mime, bytes) = parse_data_url(&tiny_png()).expect("valid png");
        assert_eq!(mime, "image/png");
        assert!(!bytes.is_empty());
        assert!(parse_data_url("data:application/pdf;base64,AAAA").is_err());
        assert!(parse_data_url("not-a-data-url").is_err());
    }

    #[test]
    fn store_list_delete_roundtrip() {
        let _g = TEST_HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved = std::env::var("OCTOP_HOME").ok();
        let tmp = std::env::temp_dir().join(format!("octop-upload-test-{}", now_ms()));
        std::env::set_var("OCTOP_HOME", &tmp);
        let meta = store_image(&json!({"data_url": tiny_png(), "name": "px.png"})).expect("store");
        let id = meta.get("id").and_then(Value::as_str).unwrap().to_string();
        assert!(!list_images().expect("list").get("images").and_then(Value::as_array).unwrap().is_empty());
        assert!(delete_image(&id).expect("delete").get("removed").and_then(Value::as_bool).unwrap_or(false));
        if let Some(v) = saved { std::env::set_var("OCTOP_HOME", v); } else { std::env::remove_var("OCTOP_HOME"); }
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn inject_images_respects_capability_gate() {
        let mut text_only = json!({
            "model": "m",
            "images": [{"data_url": tiny_png()}],
            "messages": [{"role": "user", "content": "look"}]
        });
        let r = inject_images(&mut text_only, false).expect("gate");
        assert_eq!(r.get("degraded").and_then(Value::as_bool), Some(true));
        assert_eq!(r.get("skipped").and_then(Value::as_u64), Some(1));
        // transport field removed even when degraded
        assert!(text_only.get("images").is_none());
        // content untouched for text-only model
        assert!(text_only["messages"][0]["content"].is_string());

        let mut capable = json!({
            "model": "m",
            "images": [{"data_url": tiny_png()}],
            "messages": [{"role": "user", "content": "look"}]
        });
        let r = include_images(&mut capable, true, false).expect("inject");
        assert_eq!(r.get("injected").and_then(Value::as_u64), Some(1));
        let content = capable["messages"][0]["content"].as_array().expect("array content");
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[1]["type"], "image_url");
    }

    #[test]
    fn inject_images_guard_sanitizes_jpeg_and_drops_broken() {
        // tiny_png() is a truncated PNG (header only) — guard treats it as invalid.
        let mut broken = json!({
            "model": "m",
            "images": [{"data_url": tiny_png()}],
            "messages": [{"role": "user", "content": "look"}]
        });
        let r = inject_images(&mut broken, true).expect("guard");
        assert_eq!(r.get("injected").and_then(Value::as_u64), Some(0));
        assert_eq!(r.get("skipped").and_then(Value::as_u64), Some(1));
        assert_eq!(r.get("degraded").and_then(Value::as_bool), Some(true));
        assert!(r.get("reason").and_then(Value::as_str).unwrap_or("").contains("无法解码"));
        assert!(broken["messages"][0]["content"].is_string());

        // A real JPEG with trailing bytes is decoded, rebuilt from pixels and
        // injected as an image_url block; the trailing payload is gone.
        let mut raw = Vec::new();
        let rgb: Vec<u8> = (0..8 * 8 * 3).map(|i| (i * 5 % 251) as u8).collect();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut raw, 95)
            .encode(&rgb, 8, 8, image::ExtendedColorType::Rgb8)
            .expect("jpeg");
        raw.extend_from_slice(b"TRAILING-PAYLOAD");
        let data_url = format!(
            "data:image/jpeg;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&raw)
        );
        let mut jpeg = json!({
            "model": "m",
            "images": [{"data_url": data_url}],
            "messages": [{"role": "user", "content": "look"}]
        });
        let r = inject_images(&mut jpeg, true).expect("guard");
        assert_eq!(r.get("injected").and_then(Value::as_u64), Some(1));
        assert_eq!(r.get("guarded").and_then(Value::as_u64), Some(1));
        let url = jpeg["messages"][0]["content"][1]["image_url"]["url"]
            .as_str()
            .expect("image_url");
        assert!(url.starts_with("data:image/jpeg;base64,"));
        let clean = base64::engine::general_purpose::STANDARD
            .decode(url.split_once(',').expect("comma").1)
            .expect("clean base64");
        assert!(!clean.windows(5).any(|w| w == b"TRAIL"), "trailing payload must be stripped");
    }
}
