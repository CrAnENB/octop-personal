//! Email normalization and light validation (mirrors `octop.infra.users.email`).

use crate::errors::OctopError;
use crate::errors_codes as codes;
use regex::Regex;
use std::sync::LazyLock;

static EMAIL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[^@\s]+@[^@\s]+\.[^@\s]+$").expect("email regex"));

/// Strip and lowercase; empty / whitespace-only becomes `None`.
pub fn normalize_email(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    let cleaned = raw.trim().to_lowercase();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Raise `OctopError(EMAIL_INVALID, status 400)` when `email` is not plausible.
pub fn validate_email_format(email: &str) -> Result<(), OctopError> {
    if !EMAIL_RE.is_match(email) {
        return Err(OctopError::with_status(
            codes::EMAIL_INVALID,
            "invalid email address",
            400,
        ));
    }
    Ok(())
}

/// Normalize optional email input; optionally validate non-empty values.
pub fn parse_optional_email(
    raw: Option<&str>,
    required_valid: bool,
) -> Result<Option<String>, OctopError> {
    let Some(email) = normalize_email(raw) else {
        return Ok(None);
    };
    if required_valid {
        validate_email_format(&email)?;
    }
    Ok(Some(email))
}
