//! Python `Path.write_text` / `read_text` newline semantics.
//!
//! CPython opens text files in universal-newline mode with `newline=None`, so
//! on Windows every `\n` is written as `\r\n` and `\r\n` is read back as `\n`.
//! Rust's `std::fs` is binary; these helpers reproduce the CPython behaviour so
//! files written by either implementation are byte-identical on each platform.

use std::io;
use std::path::Path;

const LINE_SEP: &str = if cfg!(windows) { "\r\n" } else { "\n" };

/// Write UTF-8 text with Python's platform newline translation.
pub fn write_text(path: &Path, text: &str) -> io::Result<()> {
    let translated = if cfg!(windows) {
        text.replace('\n', LINE_SEP)
    } else {
        text.to_string()
    };
    std::fs::write(path, translated)
}

/// Read UTF-8 text translating `\r\n` / `\r` to `\n` (universal newlines).
pub fn read_text(path: &Path) -> io::Result<String> {
    let raw = std::fs::read_to_string(path)?;
    Ok(normalize_newlines(&raw))
}

pub fn normalize_newlines(text: &str) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.to_string()
    }
}
