//! Port of `octop.infra.utils.utf8_text` (third-party package text coercion).

use std::fmt;
use std::path::Path;

const KNOWN_UTF8_REPAIRS: [(&[u8], &[u8]); 1] = [(b"\xe2j$", "≤".as_bytes())];

const TEXT_SUFFIXES: [&str; 17] = [
    ".md", ".txt", ".json", ".yaml", ".yml", ".toml", ".csv", ".py", ".sh", ".html", ".css", ".js",
    ".ts", ".tsx", ".jsx", ".xml", ".svg",
];

const TEXT_BASENAMES: [&str; 5] = ["SKILL.md", "LICENSE", "LICENSE.md", "README", "README.md"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidSkillManifestEncodingError(pub String);

impl fmt::Display for InvalidSkillManifestEncodingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for InvalidSkillManifestEncodingError {}

/// `PurePosixPath(name).suffix` for a single path component.
fn posix_suffix(name: &str) -> &str {
    // Rust `str::rfind` returns a byte index; '.' is ASCII so the boundary is safe.
    match name.rfind('.') {
        Some(i) if i > 0 && i < name.len() - 1 => &name[i..],
        _ => "",
    }
}

fn posix_basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Return True when *path* is likely a text file worth UTF-8 coercion.
pub fn looks_like_text_path(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    let suffix = posix_suffix(posix_basename(&normalized)).to_lowercase();
    if TEXT_SUFFIXES.contains(&suffix.as_str()) {
        return true;
    }
    // Python's second check uses `PurePosixPath(path).name` on the *original*
    // string (backslashes not treated as separators).
    let raw_name = posix_basename(path);
    TEXT_BASENAMES.contains(&raw_name)
}

/// Return True when *path* names a skill manifest (`SKILL.md`).
pub fn is_skill_manifest_path(path: &str) -> bool {
    posix_basename(&path.replace('\\', "/")) == "SKILL.md"
}

/// Return repaired bytes for known corruptions, or None if unchanged/unrepairable.
pub fn repair_known_utf8_corruption(data: &[u8]) -> Option<Vec<u8>> {
    if std::str::from_utf8(data).is_ok() {
        return None;
    }
    let mut repaired: Vec<u8> = data.to_vec();
    for (bad, good) in KNOWN_UTF8_REPAIRS {
        if repaired.windows(bad.len()).any(|w| w == bad) {
            repaired = replace_all(&repaired, bad, good);
        }
    }
    if repaired == data {
        return None;
    }
    if std::str::from_utf8(&repaired).is_err() {
        return None;
    }
    Some(repaired)
}

fn replace_all(haystack: &[u8], needle: &[u8], replacement: &[u8]) -> Vec<u8> {
    if needle.is_empty() {
        return haystack.to_vec();
    }
    let mut out = Vec::with_capacity(haystack.len());
    let mut i = 0;
    while i < haystack.len() {
        if i + needle.len() <= haystack.len() && &haystack[i..i + needle.len()] == needle {
            out.extend_from_slice(replacement);
            i += needle.len();
        } else {
            out.push(haystack[i]);
            i += 1;
        }
    }
    out
}

fn python_lossy_decode(data: &[u8]) -> String {
    // `data.decode("utf-8", errors="replace")`: each maximal invalid prefix is
    // one U+FFFD. `from_utf8_lossy` follows the same maximal-subpart rule.
    String::from_utf8_lossy(data).into_owned()
}

/// Decode/repair a skill manifest, or fail if it is still not valid UTF-8.
pub fn require_utf8_skill_manifest(
    data: &[u8],
    path: Option<&str>,
) -> Result<Vec<u8>, InvalidSkillManifestEncodingError> {
    if std::str::from_utf8(data).is_ok() {
        return Ok(data.to_vec());
    }
    if let Some(known) = repair_known_utf8_corruption(data) {
        return Ok(known);
    }
    let label = match path {
        Some(p) if !p.is_empty() => p,
        _ => "SKILL.md",
    };
    Err(InvalidSkillManifestEncodingError(format!(
        "Skill manifest is not valid UTF-8: {label}"
    )))
}

/// Return *data* as valid UTF-8 bytes for non-manifest text files.
pub fn coerce_utf8_text_bytes(
    data: &[u8],
    path: &str,
) -> Result<Vec<u8>, InvalidSkillManifestEncodingError> {
    if !path.is_empty() && !looks_like_text_path(path) {
        return Ok(data.to_vec());
    }
    if !path.is_empty() && is_skill_manifest_path(path) {
        return require_utf8_skill_manifest(data, Some(path));
    }
    if std::str::from_utf8(data).is_ok() {
        return Ok(data.to_vec());
    }
    if let Some(known) = repair_known_utf8_corruption(data) {
        return Ok(known);
    }
    Ok(python_lossy_decode(data).into_bytes())
}

/// Repair an on-disk `SKILL.md` for known corruption.
///
/// Returns the decoded text when the file was repaired and rewritten, or
/// `None` when it was already valid / missing / unrepairable.
pub fn repair_skill_manifest_file(manifest: &Path) -> Option<String> {
    let raw = std::fs::read(manifest).ok()?;
    if std::str::from_utf8(&raw).is_ok() {
        return None;
    }
    let fixed = require_utf8_skill_manifest(&raw, Some(&manifest.to_string_lossy())).ok()?;
    let text = String::from_utf8(fixed.clone()).ok()?;
    std::fs::write(manifest, &fixed).ok()?;
    Some(text)
}
