//! Office document text extraction and generation (docx / xlsx / pptx).
//!
//! Personal edition ships these as built-in tools (`office_read` /
//! `office_write`) so the model inside the client can actually work with
//! everyday files without an external Office install or Python runtime.
//!
//! * Reading uses `quick-xml` over the OOXML zip package and pulls plain text
//!   out (docx `w:t`, xlsx shared strings + inline strings + numbers per row,
//!   pptx `a:t` per slide).
//! * Writing hand-builds a minimal, spec-valid OOXML package (content types,
//!   relationships, document/workbook/presentation parts + styles/theme) and
//!   zips it with `zip`. The same layouts are validated against python-docx /
//!   openpyxl / python-pptx in the test pipeline.

use serde_json::{json, Value};
use std::io::{Cursor, Read, Write};

const MAX_READ_BYTES: usize = 50 * 1024 * 1024;
const MAX_READ_CHARS: usize = 20000;
const MAX_SLIDES_OR_SHEETS: usize = 200;
const MAX_CELLS: usize = 200_000;
/// A decompressed zip entry is untrusted: a few KB of compressed input can
/// expand to gigabytes. Bound how many bytes we actually pull per entry.
const MAX_UNCOMPRESSED_ENTRY_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum number of structured items (paragraphs / slide texts / cells per
/// row) kept in the JSON result. `text` is separately capped by
/// `MAX_READ_CHARS`; without these caps an attacker-controlled document can
/// inflate the response far beyond that limit.
const MAX_PARAGRAPHS: usize = 20_000;
const MAX_TEXTS: usize = 20_000;
/// Excel's largest valid column is XFD = 16384. Anything beyond that is
/// malformed; capping prevents `vec![String; max_col + 1]` from allocating an
/// unbounded buffer for a bogus cell reference such as `ZZZZZZZ1`.
const MAX_COLUMN_INDEX: usize = 16_384;

fn err(code: &str, message: impl Into<String>) -> Value {
    json!({"ok": false, "error": code, "message": message.into()})
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push_str("…(已截断)");
    out
}

// ───────────────────────────── xml helpers ─────────────────────────────

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Collect text of every element named `want` (local name, no namespace
/// prefix) from an XML string, in document order. `Image`/`Draw` text boxes
/// etc. are included because names alone are matched.
fn collect_text(xml: &str, want: &str) -> Vec<String> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut buf = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                if depth > 0 {
                    depth += 1;
                } else if local_name(e.name().as_ref()) == want {
                    depth = 1;
                    buf.clear();
                }
            }
            Ok(Event::End(e)) => {
                if depth > 0 {
                    depth -= 1;
                    if depth == 0 && local_name(e.name().as_ref()) == want {
                        out.push(std::mem::take(&mut buf));
                    }
                }
            }
            Ok(Event::Text(t)) => {
                if depth > 0 {
                    if let Ok(s) = t.unescape() {
                        buf.push_str(&s);
                    }
                }
            }
            Ok(Event::CData(c)) => {
                if depth > 0 {
                    buf.push_str(&String::from_utf8_lossy(c.as_ref()));
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }
    out
}

fn local_name(raw: &[u8]) -> &str {
    let s = std::str::from_utf8(raw).unwrap_or("");
    match s.rsplit_once(':') {
        Some((_, local)) => local,
        None => s,
    }
}

/// Parse attributes of one start tag into (local-name → value) pairs.
fn attr_map(e: &quick_xml::events::BytesStart<'_>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for a in e.attributes().with_checks(false).flatten() {
        let key = local_name(a.key.as_ref()).to_string();
        let val = a
            .unescape_value()
            .map(|c| c.to_string())
            .unwrap_or_else(|_| String::from_utf8_lossy(&a.value).to_string());
        out.push((key, val));
    }
    out
}

fn attr<'a>(attrs: &'a [(String, String)], key: &str) -> &'a str {
    attrs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .unwrap_or("")
}

// ───────────────────────────── zip helpers ─────────────────────────────

fn zip_read(bytes: &[u8], name: &str) -> Option<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).ok()?;
    let file = archive.by_name(name).ok()?;
    let mut out = Vec::new();
    // Bound decompression: `read_to_end` on a hostile entry is a zip bomb.
    // Read one byte past the cap so callers can still detect truncation via
    // the XML parser without ever materializing an unbounded buffer.
    let _ = file
        .take(MAX_UNCOMPRESSED_ENTRY_BYTES)
        .read_to_end(&mut out)
        .ok()?;
    Some(out)
}

fn zip_read_str(bytes: &[u8], name: &str) -> Option<String> {
    zip_read(bytes, name).map(|b| String::from_utf8_lossy(&b).to_string())
}

fn zip_names(bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(mut archive) = zip::ZipArchive::new(Cursor::new(bytes)) {
        for i in 0..archive.len() {
            if let Ok(f) = archive.by_index(i) {
                out.push(f.name().to_string());
            }
        }
    }
    out
}

fn zip_write(files: &[(String, String)]) -> Result<Vec<u8>, String> {
    let cursor = Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in files {
        writer
            .start_file(name.as_str(), options)
            .map_err(|e| format!("写入 {name} 失败：{e}"))?;
        writer
            .write_all(data.as_bytes())
            .map_err(|e| format!("写入 {name} 失败：{e}"))?;
    }
    let cursor = writer.finish().map_err(|e| format!("打包失败：{e}"))?;
    Ok(cursor.into_inner())
}

// ───────────────────────────── read: docx ─────────────────────────────

fn read_docx(bytes: &[u8]) -> Result<Value, Value> {
    let Some(xml) = zip_read_str(bytes, "word/document.xml") else {
        return Err(err("OFFICE_INVALID", "docx 缺少 word/document.xml，文件可能已损坏"));
    };
    // One entry per paragraph: collect w:t inside each w:p.
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(&xml);
    reader.config_mut().trim_text(false);
    let mut paragraphs: Vec<String> = Vec::new();
    let mut in_p = 0usize;
    let mut in_t = 0usize;
    let mut cur = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref()).to_string();
                match name.as_str() {
                    "p" => {
                        if in_p == 0 {
                            cur.clear();
                        }
                        in_p += 1;
                    }
                    "t" => in_t += 1,
                    _ => {}
                }
            }
            Ok(Event::End(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref()).to_string();
                match name.as_str() {
                    "p" => {
                        if in_p > 0 {
                            in_p -= 1;
                            if in_p == 0 {
                                if paragraphs.len() < MAX_PARAGRAPHS {
                                    paragraphs.push(std::mem::take(&mut cur));
                                } else {
                                    cur.clear();
                                }
                            }
                        }
                    }
                    "t" => in_t = in_t.saturating_sub(1),
                    _ => {}
                }
            }
            Ok(Event::Text(t)) => {
                if in_p > 0 && in_t > 0 {
                    if let Ok(s) = t.unescape() {
                        cur.push_str(&s);
                    }
                }
            }
            Ok(Event::CData(c)) => {
                if in_p > 0 && in_t > 0 {
                    cur.push_str(&String::from_utf8_lossy(c.as_ref()));
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }
    let paragraphs: Vec<String> = paragraphs.into_iter().filter(|p| !p.trim().is_empty()).collect();
    let text = paragraphs.join("\n");
    Ok(json!({
        "format": "docx",
        "paragraphs": paragraphs,
        "text": truncate_chars(&text, MAX_READ_CHARS),
        "truncated": text.chars().count() > MAX_READ_CHARS,
    }))
}

// ───────────────────────────── read: xlsx ─────────────────────────────

fn col_name(mut i: usize) -> String {
    i += 1;
    let mut s = String::new();
    while i > 0 {
        let r = (i - 1) % 26;
        s.insert(0, (b'A' + r as u8) as char);
        i = (i - 1) / 26;
    }
    s
}

fn read_shared_strings(bytes: &[u8]) -> Vec<String> {
    let Some(xml) = zip_read_str(bytes, "xl/sharedStrings.xml") else {
        return Vec::new();
    };
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(&xml);
    reader.config_mut().trim_text(false);
    let mut out = Vec::new();
    let mut in_si = false;
    let mut in_t = false;
    let mut cur = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => match local_name(e.name().as_ref()) {
                "si" => {
                    in_si = true;
                    cur.clear();
                }
                "t" if in_si => in_t = true,
                _ => {}
            },
            Ok(Event::End(e)) => match local_name(e.name().as_ref()) {
                "si" => {
                    in_si = false;
                    out.push(std::mem::take(&mut cur));
                }
                "t" => in_t = false,
                _ => {}
            },
            Ok(Event::Text(t)) => {
                if in_si && in_t {
                    if let Ok(s) = t.unescape() {
                        cur.push_str(&s);
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }
    out
}

struct SheetRef {
    name: String,
    target: String,
}

fn workbook_sheets(bytes: &[u8]) -> Vec<SheetRef> {
    let Some(xml) = zip_read_str(bytes, "xl/workbook.xml") else {
        return Vec::new();
    };
    let rels = zip_read_str(bytes, "xl/_rels/workbook.xml.rels").unwrap_or_default();
    // Map rId → target from the rels part.
    let mut targets: Vec<(String, String)> = Vec::new();
    {
        use quick_xml::events::Event;
        let mut reader = quick_xml::Reader::from_str(&rels);
        loop {
            match reader.read_event() {
                Ok(Event::Empty(e)) | Ok(Event::Start(e)) => {
                    let attrs = attr_map(&e);
                    let id = attr(&attrs, "Id").to_string();
                    let target = attr(&attrs, "Target").to_string();
                    if !id.is_empty() && !target.is_empty() {
                        targets.push((id, target));
                    }
                }
                Ok(Event::Eof) => break,
                Err(_) => break,
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(&xml);
    loop {
        match reader.read_event() {
            Ok(Event::Empty(e)) | Ok(Event::Start(e)) => {
                if local_name(e.name().as_ref()) == "sheet" {
                    let attrs = attr_map(&e);
                    let name = attr(&attrs, "name").to_string();
                    let rid = attr(&attrs, "id").to_string();
                    let target = targets
                        .iter()
                        .find(|(id, _)| *id == rid)
                        .map(|(_, t)| t.clone())
                        .unwrap_or_default();
                    let normalized = target.trim_start_matches('/').to_string();
                    let path = if normalized.starts_with("xl/") {
                        normalized
                    } else {
                        format!("xl/{normalized}")
                    };
                    out.push(SheetRef { name, target: path });
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }
    out
}

fn read_sheet_cells(xml: &str, shared: &[String]) -> (Vec<Vec<String>>, bool) {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut cur_row: Vec<(usize, String)> = Vec::new();
    let mut cell_type = String::new();
    let mut cell_col: Option<usize> = None;
    let mut in_v = false;
    let mut in_is = false;
    let mut in_t = false;
    let mut val = String::new();
    let mut truncated = false;
    let mut cell_budget: usize = MAX_CELLS;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref()).to_string();
                match name.as_str() {
                    "row" => {
                        cur_row.clear();
                    }
                    "c" => {
                        let attrs = attr_map(&e);
                        cell_type = attr(&attrs, "t").to_string();
                        let r = attr(&attrs, "r");
                        cell_col = if r.is_empty() { None } else { Some(column_index(r)) };
                        val.clear();
                    }
                    "v" => in_v = true,
                    "is" => in_is = true,
                    "t" if in_is => in_t = true,
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                if local_name(e.name().as_ref()) == "c" {
                    // Empty self-closing cell (no value) — keep the column so
                    // row alignment stays intact.
                    let attrs = attr_map(&e);
                    let col = column_index(attr(&attrs, "r"));
                    cur_row.push((col, String::new()));
                }
            }
            Ok(Event::End(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref()).to_string();
                match name.as_str() {
                    "row" => {
                        if cur_row.is_empty() {
                            rows.push(Vec::new());
                        } else {
                            let max_col = cur_row.iter().map(|(c, _)| *c).max().unwrap_or(0);
                            let width = max_col.saturating_add(1);
                            // Budget on total cells, not just row count: a single
                            // row with 16384 columns must not be multiplied by
                            // 200000 rows into an unbounded allocation.
                            if width > cell_budget {
                                truncated = true;
                                cur_row.clear();
                                continue;
                            }
                            cell_budget -= width;
                            let mut row = vec![String::new(); width];
                            for (c, v) in cur_row.drain(..) {
                                if c < row.len() {
                                    row[c] = v;
                                }
                            }
                            rows.push(row);
                        }
                    }
                    "c" => {
                        let text = if cell_type == "s" {
                            val.trim()
                                .parse::<usize>()
                                .ok()
                                .and_then(|i| shared.get(i).cloned())
                                .unwrap_or_default()
                        } else {
                            val.clone()
                        };
                        let col = cell_col.unwrap_or(cur_row.len());
                        cur_row.push((col, text));
                    }
                    "v" => in_v = false,
                    "is" => in_is = false,
                    "t" => in_t = false,
                    _ => {}
                }
            }
            Ok(Event::Text(t)) => {
                if in_v || (in_is && in_t) {
                    if let Ok(s) = t.unescape() {
                        val.push_str(&s);
                    }
                }
            }
            Ok(Event::CData(c)) => {
                if in_v || (in_is && in_t) {
                    val.push_str(&String::from_utf8_lossy(c.as_ref()));
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }
    (rows, truncated)
}

fn column_index(cell_ref: &str) -> usize {
    let mut idx = 0usize;
    for ch in cell_ref.chars() {
        if ch.is_ascii_alphabetic() {
            // Saturating math + cap: a bogus reference like `ZZZZZZZ1` must not
            // produce a column index large enough to blow up `vec!` below.
            idx = idx
                .saturating_mul(26)
                .saturating_add((ch.to_ascii_uppercase() as u8 - b'A' + 1) as usize);
            if idx > MAX_COLUMN_INDEX {
                return MAX_COLUMN_INDEX;
            }
        } else {
            break;
        }
    }
    idx.saturating_sub(1)
}

fn read_xlsx(bytes: &[u8], sheet_filter: &str) -> Result<Value, Value> {
    if zip_read_str(bytes, "xl/workbook.xml").is_none() {
        return Err(err("OFFICE_INVALID", "xlsx 缺少 xl/workbook.xml，文件可能已损坏"));
    }
    let shared = read_shared_strings(bytes);
    let sheets = workbook_sheets(bytes);
    let mut out_sheets = Vec::new();
    let mut all_text = String::new();
    // Global across-sheet budget so 200 sheets cannot each contribute a full
    // MAX_CELLS worth of rows to the returned JSON.
    let mut sheet_row_budget: usize = MAX_CELLS;
    for s in sheets.into_iter().take(MAX_SLIDES_OR_SHEETS) {
        if !sheet_filter.is_empty() && s.name != sheet_filter {
            continue;
        }
        let Some(xml) = zip_read_str(bytes, &s.target) else {
            continue;
        };
        let (mut rows, mut truncated) = read_sheet_cells(&xml, &shared);
        if rows.len() > sheet_row_budget {
            rows.truncate(sheet_row_budget);
            truncated = true;
        }
        sheet_row_budget = sheet_row_budget.saturating_sub(rows.len());
        let mut text = String::new();
        for row in &rows {
            text.push_str(&row.join("\t"));
            text.push('\n');
        }
        all_text.push_str(&format!("[{}]\n{}", s.name, text));
        out_sheets.push(json!({
            "name": s.name,
            "rows": rows,
            "truncated": truncated,
        }));
    }
    if out_sheets.is_empty() && !sheet_filter.is_empty() {
        return Err(err("SHEET_NOT_FOUND", format!("找不到名为「{sheet_filter}」的工作表")));
    }
    Ok(json!({
        "format": "xlsx",
        "sheets": out_sheets,
        "text": truncate_chars(&all_text, MAX_READ_CHARS),
        "truncated": all_text.chars().count() > MAX_READ_CHARS,
    }))
}

// ───────────────────────────── read: pptx ─────────────────────────────

fn read_pptx(bytes: &[u8], slide_filter: Option<i64>) -> Result<Value, Value> {
    if zip_read_str(bytes, "ppt/presentation.xml").is_none() {
        return Err(err("OFFICE_INVALID", "pptx 缺少 ppt/presentation.xml，文件可能已损坏"));
    }
    // Order slides numerically by their part name (slide1, slide2, …, slide10).
    let mut slide_names: Vec<(usize, String)> = zip_names(bytes)
        .into_iter()
        .filter_map(|n| {
            let rest = n.strip_prefix("ppt/slides/slide")?;
            let num = rest.strip_suffix(".xml")?;
            let idx: usize = num.parse().ok()?;
            Some((idx, n.clone()))
        })
        .collect();
    slide_names.sort_by_key(|(i, _)| *i);
    let mut slides = Vec::new();
    let mut all_text = String::new();
    for (i, (_, name)) in slide_names.iter().enumerate() {
        let page = (i + 1) as i64;
        if let Some(want) = slide_filter {
            if page != want {
                continue;
            }
        }
        if i >= MAX_SLIDES_OR_SHEETS {
            break;
        }
        let Some(xml) = zip_read_str(bytes, name) else {
            continue;
        };
        let mut texts = collect_text(&xml, "t");
        if texts.len() > MAX_TEXTS {
            texts.truncate(MAX_TEXTS);
        }
        let text = texts.join("\n");
        all_text.push_str(&format!("--- 第 {page} 页 ---\n{text}\n"));
        slides.push(json!({
            "page": page,
            "texts": texts,
            "text": text,
        }));
    }
    if slides.is_empty() {
        if let Some(want) = slide_filter {
            return Err(err("SLIDE_NOT_FOUND", format!("找不到第 {want} 页幻灯片")));
        }
    }
    Ok(json!({
        "format": "pptx",
        "slides": slides,
        "text": truncate_chars(&all_text, MAX_READ_CHARS),
        "truncated": all_text.chars().count() > MAX_READ_CHARS,
    }))
}

// ───────────────────────────── read entry ─────────────────────────────

fn extension_of(path: &str) -> String {
    path.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Extract text from a workspace file (path already resolved to bytes by the
/// caller). `format` is inferred from the file extension.
pub fn read_document(path: &str, bytes: &[u8], sheet: &str, slide: Option<i64>) -> Value {
    if bytes.len() > MAX_READ_BYTES {
        return err("OFFICE_TOO_LARGE", "文件超过 50MB 上限");
    }
    let ext = extension_of(path);
    let result = match ext.as_str() {
        "docx" => read_docx(bytes),
        "xlsx" | "xlsm" => read_xlsx(bytes, sheet),
        "pptx" => read_pptx(bytes, slide),
        "txt" | "md" | "csv" | "tsv" | "json" | "log" | "xml" | "yaml" | "yml" | "toml" | "ini" | "rs" | "py" | "js" | "ts" | "html" | "css" => {
            let text = String::from_utf8_lossy(bytes).to_string();
            Ok(json!({
                "format": if ext.is_empty() { "text" } else { ext.as_str() },
                "text": truncate_chars(&text, MAX_READ_CHARS),
                "truncated": text.chars().count() > MAX_READ_CHARS,
            }))
        }
        "" => return err("OFFICE_FORMAT_UNKNOWN", "无法判断文件格式：路径缺少扩展名"),
        other => {
            return err(
                "OFFICE_FORMAT_UNSUPPORTED",
                format!("暂不支持读取 .{other} 文件，仅支持 docx / xlsx / pptx 与常见纯文本格式"),
            )
        }
    };
    match result {
        Ok(mut v) => {
            if let Some(map) = v.as_object_mut() {
                map.insert("ok".into(), json!(true));
                map.insert("path".into(), json!(path));
                map.insert("size".into(), json!(bytes.len()));
            }
            v
        }
        Err(e) => e,
    }
}

// ───────────────────────────── write: docx ─────────────────────────────

const CONTENT_TYPES_HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>"#;

const RELS_HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#;

fn content_types(overrides: &[(&str, &str)]) -> String {
    let mut s = String::from(CONTENT_TYPES_HEAD);
    for (part, ct) in overrides {
        s.push_str(&format!(r#"<Override PartName="{part}" ContentType="{ct}"/>"#));
    }
    s.push_str("</Types>");
    s
}

fn rels(items: &[(&str, &str, &str)]) -> String {
    let mut s = String::from(RELS_HEAD);
    for (id, typ, target) in items {
        s.push_str(&format!(r#"<Relationship Id="{id}" Type="{typ}" Target="{target}"/>"#));
    }
    s.push_str("</Relationships>");
    s
}

const REL_OFFICE_DOC: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
const REL_STYLES: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles";

fn docx_files(title: &str, paragraphs: &[String]) -> Vec<(String, String)> {
    let mut body = String::new();
    if !title.trim().is_empty() {
        body.push_str(&format!(
            r#"<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>{}</w:t></w:r></w:p>"#,
            xml_escape(title.trim())
        ));
    }
    for p in paragraphs {
        let text = p.replace("\r\n", "\n").replace('\r', "\n");
        for line in text.split('\n') {
            body.push_str(&format!(
                r#"<w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#,
                xml_escape(line)
            ));
        }
    }
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}<w:sectPr><w:pgSz w:w="11906" w:h="16838"/></w:sectPr></w:body></w:document>"#
    );
    let styles = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Calibri" w:hAnsi="Calibri" w:eastAsia="SimSun"/><w:sz w:val="22"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style><w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:spacing w:before="240" w:after="120"/><w:outlineLvl w:val="0"/></w:pPr><w:rPr><w:b/><w:sz w:val="32"/></w:rPr></w:style></w:styles>"#;
    vec![
        (
            "[Content_Types].xml".into(),
            content_types(&[
                ("/word/document.xml", "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"),
                ("/word/styles.xml", "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"),
            ]),
        ),
        ("_rels/.rels".into(), rels(&[("rId1", REL_OFFICE_DOC, "word/document.xml")])),
        ("word/document.xml".into(), document),
        (
            "word/_rels/document.xml.rels".into(),
            rels(&[("rId1", REL_STYLES, "styles.xml")]),
        ),
        ("word/styles.xml".into(), styles.into()),
    ]
}

// ───────────────────────────── write: xlsx ─────────────────────────────

fn cell_value_to_string(v: &Value) -> (bool, String) {
    match v {
        Value::Number(n) => (true, n.to_string()),
        Value::String(s) => (false, s.clone()),
        Value::Bool(b) => (false, if *b { "TRUE".into() } else { "FALSE".into() }),
        Value::Null => (false, String::new()),
        other => (false, other.to_string()),
    }
}

fn xlsx_files(sheets: &[(String, Vec<Vec<Value>>)]) -> Vec<(String, String)> {
    let mut files: Vec<(String, String)> = Vec::new();
    let mut overrides: Vec<(&str, &str)> = vec![];
    let mut sheet_entries = String::new();
    let mut wb_rels = String::new();
    let mut sheet_overrides: Vec<(String, String)> = Vec::new();
    for (idx, (name, rows)) in sheets.iter().enumerate() {
        let n = idx + 1;
        let mut data = String::new();
        for (ri, row) in rows.iter().enumerate() {
            let row_num = ri + 1;
            let mut cells = String::new();
            for (ci, val) in row.iter().enumerate() {
                if val.is_null() {
                    continue;
                }
                let refname = format!("{}{}", col_name(ci), row_num);
                let (is_num, text) = cell_value_to_string(val);
                if is_num {
                    cells.push_str(&format!(r#"<c r="{refname}"><v>{text}</v></c>"#));
                } else if !text.is_empty() {
                    cells.push_str(&format!(
                        r#"<c r="{refname}" t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#,
                        xml_escape(&text)
                    ));
                }
            }
            if !cells.is_empty() {
                data.push_str(&format!(r#"<row r="{row_num}">{cells}</row>"#));
            }
        }
        let sheet_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><dimension ref="A1"/><sheetData>{data}</sheetData></worksheet>"#
        );
        files.push((format!("xl/worksheets/sheet{n}.xml"), sheet_xml));
        sheet_overrides.push((
            format!("/xl/worksheets/sheet{n}.xml"),
            "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml".into(),
        ));
        sheet_entries.push_str(&format!(
            r#"<sheet name="{}" sheetId="{n}" r:id="rId{n}"/>"#,
            xml_escape(name)
        ));
        wb_rels.push_str(&format!(
            r#"<Relationship Id="rId{n}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{n}.xml"/>"#
        ));
    }
    let workbook = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{sheet_entries}</sheets></workbook>"#
    );
    let styles = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>"#;
    overrides.push(("/xl/workbook.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"));
    overrides.push(("/xl/styles.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"));
    let mut all_ov: Vec<(String, String)> = overrides.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    all_ov.extend(sheet_overrides);
    let ov_refs: Vec<(&str, &str)> = all_ov.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let mut out: Vec<(String, String)> = vec![
        ("[Content_Types].xml".into(), content_types(&ov_refs)),
        ("_rels/.rels".into(), rels(&[("rId1", REL_OFFICE_DOC, "xl/workbook.xml")])),
        ("xl/workbook.xml".into(), workbook),
        (
            "xl/_rels/workbook.xml.rels".into(),
            format!(
                "{}{}{}",
                RELS_HEAD,
                wb_rels,
                r#"<Relationship Id="rId100" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#
            ),
        ),
        ("xl/styles.xml".into(), styles.into()),
    ];
    out.extend(files);
    out
}

// ───────────────────────────── write: pptx ─────────────────────────────

const NS_A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const NS_P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const NS_R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

fn pptx_theme() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<a:theme xmlns:a="{NS_A}" name="Office"><a:themeElements><a:clrScheme name="Office"><a:dk1><a:sysClr val="windowText" lastClr="000000"/></a:dk1><a:lt1><a:sysClr val="window" lastClr="FFFFFF"/></a:lt1><a:dk2><a:srgbClr val="1F497D"/></a:dk2><a:lt2><a:srgbClr val="EEECE1"/></a:lt2><a:accent1><a:srgbClr val="4F81BD"/></a:accent1><a:accent2><a:srgbClr val="C0504D"/></a:accent2><a:accent3><a:srgbClr val="9BBB59"/></a:accent3><a:accent4><a:srgbClr val="8064A2"/></a:accent4><a:accent5><a:srgbClr val="4BACC6"/></a:accent5><a:accent6><a:srgbClr val="F79646"/></a:accent6><a:hlink><a:srgbClr val="0000FF"/></a:hlink><a:folHlink><a:srgbClr val="800080"/></a:folHlink></a:clrScheme><a:fontScheme name="Office"><a:majorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/></a:majorFont><a:minorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont></a:fontScheme><a:fmtScheme name="Office"><a:fillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:fillStyleLst><a:lnStyleLst><a:ln w="9525"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="25400"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="38100"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln></a:lnStyleLst><a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst><a:bgFillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"#
    )
}

fn pptx_master() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldMaster xmlns:a="{NS_A}" xmlns:r="{NS_R}" xmlns:p="{NS_P}"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld><p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/><p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId1"/></p:sldLayoutIdLst><p:txStyles><p:titleStyle><a:lvl1pPr><a:defRPr sz="4400"/></a:lvl1pPr></p:titleStyle><p:bodyStyle><a:lvl1pPr><a:defRPr sz="3200"/></a:lvl1pPr></p:bodyStyle><p:otherStyle><a:defRPr sz="1800"/></p:otherStyle></p:txStyles></p:sldMaster>"#
    )
}

fn pptx_layout() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldLayout xmlns:a="{NS_A}" xmlns:r="{NS_R}" xmlns:p="{NS_P}" type="obj" preserve="1"><p:cSld name="Title and Content"><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/><p:sp><p:nvSpPr><p:cNvPr id="2" name="Title 1"/><p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="457200" y="274638"/><a:ext cx="8229600" cy="1143000"/></a:xfrm></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p/></p:txBody></p:sp><p:sp><p:nvSpPr><p:cNvPr id="3" name="Content Placeholder 2"/><p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr><p:ph idx="1"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="457200" y="1600200"/><a:ext cx="8229600" cy="4525963"/></a:xfrm></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p/></p:txBody></p:sp></p:spTree></p:cSld></p:sldLayout>"#
    )
}

fn pptx_slide(title: &str, bullets: &[String]) -> String {
    let para = |text: &str| {
        format!(
            r#"<a:p><a:r><a:rPr lang="zh-CN"/><a:t>{}</a:t></a:r></a:p>"#,
            xml_escape(text)
        )
    };
    let ph_sp = |pid: u32, name: &str, ph: &str, body: String| {
        format!(
            r#"<p:sp><p:nvSpPr><p:cNvPr id="{pid}" name="{name}"/><p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr>{ph}</p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/>{body}</p:txBody></p:sp>"#
        )
    };
    let mut body_parts = String::new();
    if !title.trim().is_empty() {
        body_parts.push_str(&ph_sp(2, "Title 1", r#"<p:ph type="title"/>"#, para(title.trim())));
    }
    let non_empty: Vec<&String> = bullets.iter().filter(|b| !b.trim().is_empty()).collect();
    if !non_empty.is_empty() {
        let mut bp = String::new();
        for b in non_empty {
            bp.push_str(&para(b));
        }
        body_parts.push_str(&ph_sp(3, "Content Placeholder 2", r#"<p:ph type="body" idx="1"/>"#, bp));
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="{NS_A}" xmlns:r="{NS_R}" xmlns:p="{NS_P}"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{body_parts}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"#
    )
}

fn pptx_files(slides: &[(String, Vec<String>)]) -> Vec<(String, String)> {
    let n = slides.len();
    let mut slide_overrides = String::new();
    for i in 1..=n {
        slide_overrides.push_str(&format!(
            r#"<Override PartName="/ppt/slides/slide{i}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>"#
        ));
    }
    let ct = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/><Override PartName="/ppt/slideMasters/slideMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/><Override PartName="/ppt/slideLayouts/slideLayout1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/><Override PartName="/ppt/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/>{slide_overrides}</Types>"#
    );
    let mut sld_ids = String::new();
    let mut pres_rels = String::new();
    for i in 1..=n {
        sld_ids.push_str(&format!(r#"<p:sldId id="{}" r:id="rId{i}"/>"#, 255 + i));
        pres_rels.push_str(&format!(
            r#"<Relationship Id="rId{i}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide{i}.xml"/>"#
        ));
    }
    let pres = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentation xmlns:a="{NS_A}" xmlns:r="{NS_R}" xmlns:p="{NS_P}" saveSubsetFonts="1"><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rIdM"/></p:sldMasterIdLst><p:sldIdLst>{sld_ids}</p:sldIdLst><p:sldSz cx="9144000" cy="6858000"/><p:notesSz cx="6858000" cy="9144000"/></p:presentation>"#
    );
    let mut out: Vec<(String, String)> = vec![
        ("[Content_Types].xml".into(), ct),
        (
            "_rels/.rels".into(),
            rels(&[("rId1", REL_OFFICE_DOC, "ppt/presentation.xml")]),
        ),
        ("ppt/presentation.xml".into(), pres),
        (
            "ppt/_rels/presentation.xml.rels".into(),
            format!(
                "{RELS_HEAD}<Relationship Id=\"rIdM\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster\" Target=\"slideMasters/slideMaster1.xml\"/>{pres_rels}</Relationships>"
            ),
        ),
        ("ppt/slideMasters/slideMaster1.xml".into(), pptx_master()),
        (
            "ppt/slideMasters/_rels/slideMaster1.xml.rels".into(),
            rels(&[
                ("rId1", "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout", "../slideLayouts/slideLayout1.xml"),
                ("rId2", "http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme", "../theme/theme1.xml"),
            ]),
        ),
        ("ppt/slideLayouts/slideLayout1.xml".into(), pptx_layout()),
        (
            "ppt/slideLayouts/_rels/slideLayout1.xml.rels".into(),
            rels(&[("rId1", "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster", "../slideMasters/slideMaster1.xml")]),
        ),
        ("ppt/theme/theme1.xml".into(), pptx_theme()),
    ];
    for (i, (title, bullets)) in slides.iter().enumerate() {
        let page = i + 1;
        out.push((format!("ppt/slides/slide{page}.xml"), pptx_slide(title, bullets)));
        out.push((
            format!("ppt/slides/_rels/slide{page}.xml.rels"),
            rels(&[("rId1", "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout", "../slideLayouts/slideLayout1.xml")]),
        ));
    }
    out
}

// ───────────────────────────── write entry ─────────────────────────────

fn string_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|x| match x {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Build the bytes for a new document. `path` extension selects the format.
pub fn build_document(path: &str, args: &Value) -> Result<(String, Vec<u8>), Value> {
    let ext = extension_of(path);
    let title = args.get("title").and_then(Value::as_str).unwrap_or("").to_string();
    let files = match ext.as_str() {
        "docx" => {
            let paragraphs = string_list(args.get("paragraphs"));
            if title.trim().is_empty() && paragraphs.is_empty() {
                return Err(err("OFFICE_CONTENT_REQUIRED", "docx 至少需要 title 或 paragraphs"));
            }
            docx_files(&title, &paragraphs)
        }
        "xlsx" => {
            let mut sheets: Vec<(String, Vec<Vec<Value>>)> = Vec::new();
            if let Some(list) = args.get("sheets").and_then(Value::as_array) {
                for (i, s) in list.iter().enumerate() {
                    let name = s
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|n| !n.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("Sheet{}", i + 1));
                    let rows: Vec<Vec<Value>> = s
                        .get("rows")
                        .and_then(Value::as_array)
                        .map(|rs| {
                            rs.iter()
                                .map(|r| r.as_array().cloned().unwrap_or_else(|| vec![r.clone()]))
                                .collect()
                        })
                        .unwrap_or_default();
                    sheets.push((name, rows));
                    if sheets.len() >= MAX_SLIDES_OR_SHEETS {
                        break;
                    }
                }
            }
            if sheets.is_empty() {
                return Err(err("OFFICE_CONTENT_REQUIRED", "xlsx 至少需要一个 sheets 条目（name 与 rows）"));
            }
            xlsx_files(&sheets)
        }
        "pptx" => {
            let mut slides: Vec<(String, Vec<String>)> = Vec::new();
            if let Some(list) = args.get("slides").and_then(Value::as_array) {
                for s in list.iter() {
                    let st = s.get("title").and_then(Value::as_str).unwrap_or("").to_string();
                    let bullets = string_list(s.get("bullets"));
                    slides.push((st, bullets));
                    if slides.len() >= MAX_SLIDES_OR_SHEETS {
                        break;
                    }
                }
            }
            if slides.is_empty() && !title.trim().is_empty() {
                let paragraphs = string_list(args.get("paragraphs"));
                slides.push((title.clone(), paragraphs));
            }
            if slides.is_empty() {
                return Err(err("OFFICE_CONTENT_REQUIRED", "pptx 至少需要 slides（每页含 title）或 title"));
            }
            pptx_files(&slides)
        }
        "" => return Err(err("OFFICE_FORMAT_UNKNOWN", "无法判断输出格式：路径缺少扩展名")),
        other => {
            return Err(err(
                "OFFICE_FORMAT_UNSUPPORTED",
                format!("暂不支持生成 .{other} 文件，仅支持 .docx / .xlsx / .pptx"),
            ))
        }
    };
    match zip_write(&files) {
        Ok(bytes) => Ok((ext, bytes)),
        Err(e) => Err(err("OFFICE_WRITE_FAILED", e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docx_roundtrip() {
        let (ext, bytes) = build_document(
            "a.docx",
            &json!({"title": "季报", "paragraphs": ["第一段", "第二段 & 特殊 <字符>"]}),
        )
        .unwrap();
        assert_eq!(ext, "docx");
        let r = read_document("a.docx", &bytes, "", None);
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["paragraphs"][0], "季报");
        assert_eq!(r["paragraphs"][1], "第一段");
        assert_eq!(r["paragraphs"][2], "第二段 & 特殊 <字符>");
    }

    #[test]
    fn xlsx_roundtrip() {
        let (_, bytes) = build_document(
            "b.xlsx",
            &json!({"sheets": [{"name": "数据", "rows": [["名称", "数量"], ["苹果", 3], ["梨", 2.5]]}]}),
        )
        .unwrap();
        let r = read_document("b.xlsx", &bytes, "", None);
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["sheets"][0]["name"], "数据");
        assert_eq!(r["sheets"][0]["rows"][1][0], "苹果");
        assert_eq!(r["sheets"][0]["rows"][1][1], "3");
        assert_eq!(r["sheets"][0]["rows"][2][1], "2.5");
    }

    #[test]
    fn pptx_roundtrip() {
        let (_, bytes) = build_document(
            "c.pptx",
            &json!({"slides": [
                {"title": "演示标题", "bullets": ["要点一", "要点二"]},
                {"title": "第二页", "bullets": ["A", "B"]}
            ]}),
        )
        .unwrap();
        let r = read_document("c.pptx", &bytes, "", None);
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["slides"][0]["texts"], json!(["演示标题", "要点一", "要点二"]));
        assert_eq!(r["slides"][1]["page"], 2);
        assert_eq!(r["slides"][1]["texts"], json!(["第二页", "A", "B"]));
        let only = read_document("c.pptx", &bytes, "", Some(2));
        assert_eq!(only["slides"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn unsupported_extension_is_rejected() {
        let e = build_document("x.pdf", &json!({})).unwrap_err();
        assert_eq!(e["error"], "OFFICE_FORMAT_UNSUPPORTED");
        let e = read_document("x.pdf", b"%PDF", "", None);
        assert_eq!(e["error"], "OFFICE_FORMAT_UNSUPPORTED");
    }

    #[test]
    fn plain_text_read_truncates() {
        let big = "a".repeat(MAX_READ_CHARS + 10);
        let r = read_document("notes.md", big.as_bytes(), "", None);
        assert_eq!(r["ok"], true);
        assert_eq!(r["truncated"], true);
        assert!(r["text"].as_str().unwrap().ends_with("…(已截断)"));
    }

    #[test]
    fn real_shared_strings_workbook_reads() {
        // A workbook saved by Excel/LibreOffice stores strings in
        // xl/sharedStrings.xml and references them by index; verify the reader
        // resolves those as well as inline strings (built by our writer).
        let files = vec![
            (
                "[Content_Types].xml".to_string(),
                r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/></Types>"#.to_string(),
            ),
            (
                "_rels/.rels".to_string(),
                r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#.to_string(),
            ),
            (
                "xl/workbook.xml".to_string(),
                r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="S1" sheetId="1" r:id="rId1"/></sheets></workbook>"#.to_string(),
            ),
            (
                "xl/_rels/workbook.xml.rels".to_string(),
                r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#.to_string(),
            ),
            (
                "xl/sharedStrings.xml".to_string(),
                r#"<?xml version="1.0"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="2" uniqueCount="2"><si><t>姓名</t></si><si><r><t>张</t></r><r><t>三</t></r></si></sst>"#.to_string(),
            ),
            (
                "xl/worksheets/sheet1.xml".to_string(),
                r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1"><v>42</v></c></row><row r="2"><c r="A2" t="s"><v>1</v></c></row></sheetData></worksheet>"#.to_string(),
            ),
        ];
        let bytes = zip_write(&files).unwrap();
        let r = read_document("s.xlsx", &bytes, "S1", None);
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["sheets"][0]["rows"][0][0], "姓名");
        assert_eq!(r["sheets"][0]["rows"][0][1], "42");
        assert_eq!(r["sheets"][0]["rows"][1][0], "张三");
        let missing = read_document("s.xlsx", &bytes, "不存在", None);
        assert_eq!(missing["error"], "SHEET_NOT_FOUND");
    }

    #[test]
    fn malicious_column_reference_does_not_allocate_unbounded() {
        // A bogus cell reference `ZZZZZZZ1` used to drive
        // `vec![String::new(); max_col + 1]` into a multi-GB allocation. The
        // column index is now capped at Excel's XFD (16384).
        let files = vec![
            ("xl/workbook.xml".to_string(), r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="S1" sheetId="1" r:id="rId1"/></sheets></workbook>"#.to_string()),
            ("xl/_rels/workbook.xml.rels".to_string(), r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#.to_string()),
            ("xl/worksheets/sheet1.xml".to_string(), r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="ZZZZZZZ1"><v>1</v></c></row></sheetData></worksheet>"#.to_string()),
        ];
        let bytes = zip_write(&files).unwrap();
        let r = read_document("evil.xlsx", &bytes, "", None);
        assert_eq!(r["ok"], true, "{r}");
        // Row width is bounded by the XFD cap, not by the bogus reference.
        let width = r["sheets"][0]["rows"][0].as_array().unwrap().len();
        assert!(width <= MAX_COLUMN_INDEX + 1, "row width {width} exceeds cap");
    }

    #[test]
    fn decompressed_entry_is_bounded() {
        // A small compressed entry that expands well past the cap must be
        // truncated by zip_read rather than fully materialized.
        let huge = "A".repeat((MAX_UNCOMPRESSED_ENTRY_BYTES + 4096) as usize);
        let files = vec![
            ("word/document.xml".to_string(), huge),
        ];
        let bytes = zip_write(&files).unwrap();
        assert!(bytes.len() < MAX_UNCOMPRESSED_ENTRY_BYTES as usize, "fixture should be highly compressible");
        let got = zip_read(&bytes, "word/document.xml").unwrap();
        assert!(
            got.len() <= MAX_UNCOMPRESSED_ENTRY_BYTES as usize,
            "decompressed entry not bounded: {}",
            got.len()
        );
    }
}
