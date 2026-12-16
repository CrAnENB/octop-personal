//! Dashboard SPA hosting: static files, precompressed sidecar negotiation and
//! history fallback. Mirrors `octop.api.app` (`build_app` dashboard section).

use crate::state::AppState;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

const NO_CACHE_DASHBOARD_NAMES: [&str; 3] = ["sw.js", "manifest.json", "index.html"];
const COMPRESSIBLE_SUFFIXES: [&str; 7] = [".js", ".mjs", ".css", ".html", ".svg", ".json", ".map"];
const ASSET_CACHE_MAX_ENTRIES: usize = 64;
const ASSET_CACHE_MAX_BYTES: u64 = 16 * 1024 * 1024;

struct CachedAsset {
    len: u64,
    mtime_nanos: u128,
    bytes: Bytes,
}

fn asset_cache() -> &'static Mutex<HashMap<PathBuf, CachedAsset>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedAsset>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Read a dashboard file through a small in-memory cache validated by file
/// size + mtime. Repeated reloads of the same asset (e.g. `app.js`) reuse the
/// cached bytes instead of hitting the disk again; any change on disk
/// invalidates the entry on the next request.
fn read_dashboard_asset(path: &Path) -> std::io::Result<Bytes> {
    let meta = std::fs::metadata(path)?;
    let len = meta.len();
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    {
        let cache = asset_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = cache.get(path) {
            if hit.len == len && hit.mtime_nanos == mtime_nanos {
                return Ok(hit.bytes.clone());
            }
        }
    }
    let bytes = Bytes::from(std::fs::read(path)?);
    if len <= ASSET_CACHE_MAX_BYTES {
        let mut cache = asset_cache().lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= ASSET_CACHE_MAX_ENTRIES {
            cache.clear();
        }
        cache.insert(
            path.to_path_buf(),
            CachedAsset {
                len,
                mtime_nanos,
                bytes: bytes.clone(),
            },
        );
    }
    Ok(bytes)
}

/// `accepted_content_encodings`: `br` / `gzip` accepted, best first.
pub fn accepted_content_encodings(header_value: &str) -> Vec<&'static str> {
    let mut ranked: Vec<(f64, i32, i32, &'static str)> = Vec::new();
    for (index, part) in header_value.split(',').enumerate() {
        let piece = part.trim().to_lowercase();
        if piece.is_empty() {
            continue;
        }
        let (name, params) = piece.split_once(';').unwrap_or((piece.as_str(), ""));
        let name = name.trim();
        let encoding = match name {
            "br" => "br",
            "gzip" => "gzip",
            _ => continue,
        };
        let mut quality = 1.0f64;
        for param in params.split(';') {
            if let Some((key, value)) = param.trim().split_once('=') {
                if key.trim() == "q" {
                    quality = value.trim().parse::<f64>().unwrap_or(0.0);
                }
            }
        }
        if quality <= 0.0 {
            continue;
        }
        let brotli_bias = if encoding == "br" { 1 } else { 0 };
        ranked.push((quality, brotli_bias, -(index as i32), encoding));
    }
    ranked.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.cmp(&a.2))
    });
    let mut chosen: Vec<&'static str> = Vec::new();
    for (_, _, _, name) in ranked {
        if !chosen.contains(&name) {
            chosen.push(name);
        }
    }
    chosen
}

fn sidecar_suffix(encoding: &str) -> Option<&'static str> {
    match encoding {
        "br" => Some(".br"),
        "gzip" => Some(".gz"),
        _ => None,
    }
}

fn suffix_lower(path: &Path) -> String {
    path.extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()))
        .unwrap_or_default()
}

fn is_compressible(path: &Path) -> bool {
    COMPRESSIBLE_SUFFIXES.contains(&suffix_lower(path).as_str())
}

/// True for a build-time `.br` / `.gz` sibling, which is not its own URL.
pub fn is_precompressed_sidecar(full_path: &str) -> bool {
    let outer = full_path
        .rsplit('/')
        .next()
        .unwrap_or(full_path)
        .to_ascii_lowercase();
    let Some(stem) = outer
        .strip_suffix(".br")
        .or_else(|| outer.strip_suffix(".gz"))
    else {
        return false;
    };
    COMPRESSIBLE_SUFFIXES.iter().any(|s| stem.ends_with(s))
}

fn negotiated_dashboard_file(path: &Path, accept_encoding: &str) -> (PathBuf, Option<&'static str>) {
    if !is_compressible(path) {
        return (path.to_path_buf(), None);
    }
    for encoding in accepted_content_encodings(accept_encoding) {
        let Some(suffix) = sidecar_suffix(encoding) else {
            continue;
        };
        let variant = PathBuf::from(format!("{}{suffix}", path.display()));
        if variant.is_file() {
            return (variant, Some(encoding));
        }
    }
    (path.to_path_buf(), None)
}

fn has_precompressed_sibling(path: &Path) -> bool {
    [".br", ".gz"]
        .iter()
        .any(|suffix| PathBuf::from(format!("{}{suffix}", path.display())).is_file())
}

/// Cache-Control for a dashboard SPA path (relative, `/`-separated).
pub fn dashboard_cache_control(full_path: &str) -> Option<&'static str> {
    let name = if full_path.is_empty() {
        "index.html".to_string()
    } else {
        full_path
            .rsplit('/')
            .next()
            .unwrap_or(full_path)
            .to_ascii_lowercase()
    };
    if full_path.is_empty() || NO_CACHE_DASHBOARD_NAMES.contains(&name.as_str()) {
        return Some("no-cache");
    }
    if full_path.starts_with("assets/") {
        return Some("public, max-age=31536000, immutable");
    }
    if full_path.starts_with("monaco/") {
        return Some("no-cache");
    }
    if full_path.starts_with("experts/avatars/") || full_path.starts_with("fonts/") {
        return Some("public, max-age=86400");
    }
    None
}

/// MIME type of the original asset, not its compressed sibling.
fn asset_media_type(path: &Path) -> Option<&'static str> {
    let suffix = suffix_lower(path);
    match suffix.as_str() {
        ".js" | ".mjs" => Some("text/javascript"),
        ".css" => Some("text/css"),
        ".html" | ".htm" => Some("text/html"),
        ".json" | ".map" => Some("application/json"),
        ".svg" => Some("image/svg+xml"),
        ".png" => Some("image/png"),
        ".jpg" | ".jpeg" => Some("image/jpeg"),
        ".gif" => Some("image/gif"),
        ".webp" => Some("image/webp"),
        ".ico" => Some("image/x-icon"),
        ".woff" => Some("font/woff"),
        ".woff2" => Some("font/woff2"),
        ".ttf" => Some("font/ttf"),
        ".otf" => Some("font/otf"),
        ".wasm" => Some("application/wasm"),
        ".txt" => Some("text/plain"),
        ".webmanifest" => Some("application/manifest+json"),
        _ => None,
    }
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, axum::Json(json!({"detail": "Not Found"}))).into_response()
}

fn dashboard_response(
    path: &Path,
    full_path: &str,
    accept_encoding: &str,
) -> std::io::Result<Response> {
    let (send_path, encoding) = negotiated_dashboard_file(path, accept_encoding);
    let bytes = read_dashboard_asset(&send_path)?;
    let mut builder = Response::builder().status(StatusCode::OK);
    if let Some(media) = asset_media_type(path) {
        builder = builder.header(header::CONTENT_TYPE, media);
    }
    if let Some(enc) = encoding {
        builder = builder
            .header(header::CONTENT_ENCODING, enc)
            // Range would slice the compressed body.
            .header(header::ACCEPT_RANGES, "none");
    }
    if encoding.is_some() || has_precompressed_sibling(path) {
        builder = builder.header(header::VARY, "Accept-Encoding");
    }
    if let Some(cache) = dashboard_cache_control(full_path) {
        builder = builder.header(header::CACHE_CONTROL, cache);
    }
    Ok(builder.body(Body::from(bytes)).unwrap_or_else(|_| {
        (StatusCode::INTERNAL_SERVER_ERROR, "response error").into_response()
    }))
}

fn dashboard_fallback(index_file: &Path, full_path: &str, accept_encoding: &str) -> Response {
    if full_path.starts_with("assets/")
        || full_path.starts_with("monaco/")
        || is_precompressed_sidecar(full_path)
    {
        return not_found();
    }
    match dashboard_response(index_file, "", accept_encoding) {
        Ok(resp) => resp,
        Err(_) => not_found(),
    }
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn resolve_dashboard_dir(state: &AppState) -> Option<PathBuf> {
    if let Some(dir) = &state.dashboard_dir {
        return Some(dir.clone());
    }
    if let Ok(raw) = std::env::var("OCTOP_DASHBOARD_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let candidate = state.root.join("dashboard");
    if candidate.is_dir() {
        return Some(candidate);
    }
    None
}

/// Catch-all SPA handler. `GET /{*path}` ordered before the fallback; mounted as
/// the router fallback so `/api/*` 404s keep the JSON envelope.
pub async fn spa_fallback(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw_path = req.uri().path().trim_start_matches('/').to_string();
    let full_path = percent_decode(&raw_path);
    if full_path.starts_with("api/") || full_path.starts_with("ws/") {
        return not_found();
    }
    if !state.config.enable_dashboard {
        return not_found();
    }
    let Some(dashboard_dir) = resolve_dashboard_dir(&state) else {
        return not_found();
    };
    let index_file = dashboard_dir.join("index.html");
    if !index_file.is_file() {
        return not_found();
    }
    let accept_encoding = req
        .headers()
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    if is_precompressed_sidecar(&full_path) {
        return not_found();
    }
    if !full_path.is_empty() {
        if full_path.starts_with('/') || full_path.split('/').any(|seg| seg == "..") {
            return dashboard_fallback(&index_file, &full_path, &accept_encoding);
        }
        let Ok(dir_canon) = std::fs::canonicalize(&dashboard_dir) else {
            return not_found();
        };
        let candidate = dir_canon.join(&full_path);
        if let Ok(canon) = std::fs::canonicalize(&candidate) {
            if canon.starts_with(&dir_canon) && canon.is_file() {
                if let Ok(resp) = dashboard_response(&canon, &full_path, &accept_encoding) {
                    return resp;
                }
            }
        }
    }
    dashboard_fallback(&index_file, &full_path, &accept_encoding)
}
