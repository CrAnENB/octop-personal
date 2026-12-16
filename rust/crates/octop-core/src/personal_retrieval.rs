//! Pluggable retrieval enhancement for local knowledge bases — personal edition.
//!
//! The existing `personal_knowledge::search()` uses a dependency-free BM25-style
//! keyword score and is ALWAYS available. This module adds an optional layer on
//! top, without changing that default:
//!
//! * [`status`] reports hybrid-retrieval readiness (keyword ranking is always
//!   on; vector recall / rerank depend on a user-configured embedding endpoint).
//! * [`fuse_rrf`] is a pure Reciprocal Rank Fusion of a keyword hit list and an
//!   optional vector hit list, with stable de-duplication — unit-testable with
//!   no runtime, no network and no filesystem.
//! * [`embedding_envelope`] builds a `/v1/embeddings` request envelope from the
//!   `onnx` domain configuration (secrets are placeholders, never executed).
//! * [`parse_support`] probes the local PATH for offline document text extractors
//!   (pdftotext / antiword / libreoffice) and returns an honest degraded message
//!   when none is present. It never opens or executes a user document.
//!
//! Nothing here is wired into `augment_chat_body` by default: with no embedding
//! endpoint configured the chat path keeps using BM25 unchanged, so retrieval
//! relevance cannot regress.

use crate::personal_integrations as integrations;
use serde_json::{json, Value};

/// Standard RRF constant (as used in typical retrieval literature).
const RRF_K: f64 = 60.0;

/// Report hybrid-retrieval configuration status.
///
/// Keyword (BM25) ranking is always available. Vector recall is available only
/// when a valid embedding service URL is configured in the `onnx` domain.
pub fn status() -> Value {
    let cfg = integrations::get("onnx");
    let settings = cfg.get("settings").cloned().unwrap_or_else(|| json!({}));
    let service = settings
        .get("service_url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let valid = service.starts_with("http://") || service.starts_with("https://");
    json!({
        "ok": true,
        "keyword": {
            "available": true,
            "engine": "bm25",
            "note": "本地 BM25 关键词检索始终可用，无外部依赖。"
        },
        "vector": {
            "configured": valid,
            "service_url_set": !service.is_empty(),
            "model": settings.get("model").and_then(Value::as_str).unwrap_or(""),
            "note": if valid {
                "已配置嵌入端点，可通过融合 API 使用向量召回与重排。"
            } else {
                "未配置嵌入端点；检索自动使用 BM25，不回退相关性。"
            }
        },
        "document_parsing": parse_support(),
    })
}

/// Build an OpenAI-compatible `/v1/embeddings` request envelope from config.
/// No request is executed and no secret is embedded in the output.
pub fn embedding_envelope(input: &Value) -> Value {
    let cfg = integrations::get("onnx");
    let settings = cfg.get("settings").cloned().unwrap_or_else(|| json!({}));
    let service = settings
        .get("service_url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let valid = service.starts_with("http://") || service.starts_with("https://");
    if !valid {
        return json!({
            "ok": true,
            "configured": false,
            "reason": "SERVICE_URL_INVALID",
            "message": "未配置有效的嵌入服务地址；知识库使用 BM25 检索。",
            "hint": "请在「设置 → 集成 → ONNX」填入 /v1/embeddings 兼容端点。",
        });
    }
    json!({
        "ok": true,
        "configured": true,
        "method": "POST",
        "url": format!("{}/v1/embeddings", service.trim_end_matches('/')),
        "headers": {"Content-Type": "application/json"},
        "body": {
            "model": settings.get("model").and_then(Value::as_str).unwrap_or(""),
            "input": input.clone(),
        },
        "message": "请求信封已构造；本模块不发起向量化调用。",
    })
}

/// Reciprocal Rank Fusion of two ranked hit lists.
///
/// Both inputs are arrays of hit objects carrying a `doc_id` (or `doc_name`
/// as fallback). The fused order is by descending RRF score; ties keep the
/// earlier occurrence. Items seen in both lists get a summed contribution,
/// which is the standard RRF behaviour and naturally rewards agreement.
///
/// This is a pure function: no I/O, so it is fully unit-testable.
pub fn fuse_rrf(keyword_hits: &[Value], vector_hits: &[Value], limit: usize) -> Value {
    fn key(hit: &Value) -> String {
        hit.get("doc_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                hit.get("text")
                    .and_then(Value::as_str)
                    .map(|s| s.chars().take(80).collect())
            })
            .unwrap_or_default()
    }

    // Preserve the first-seen hit object for each key so the payload (text,
    // base name, ...) is retained from the strongest available source.
    let mut order: Vec<String> = Vec::new();
    let mut payload: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    let mut scores: std::collections::HashMap<String, f64> = std::collections::HashMap::new();

    for (list, weight) in [(keyword_hits, 1.0_f64), (vector_hits, 1.0_f64)] {
        for (rank, hit) in list.iter().enumerate() {
            let k = key(hit);
            if k.is_empty() {
                continue;
            }
            if !scores.contains_key(&k) {
                order.push(k.clone());
                payload.insert(k.clone(), hit.clone());
            }
            let contribution = weight / (RRF_K + (rank as f64) + 1.0);
            *scores.entry(k).or_insert(0.0) += contribution;
        }
    }

    // sort_by is stable, so equal scores keep first-seen order.
    order.sort_by(|a, b| {
        let sa = scores.get(a).copied().unwrap_or(0.0);
        let sb = scores.get(b).copied().unwrap_or(0.0);
        sb.total_cmp(&sa)
    });

    let limit = limit.clamp(1, 20);
    let mut out: Vec<Value> = Vec::new();
    for k in order.into_iter().take(limit) {
        let mut hit = payload.remove(&k).unwrap_or_else(|| json!({"doc_id": k}));
        if let Some(map) = hit.as_object_mut() {
            let score = (scores.get(&k).copied().unwrap_or(0.0) * 1000.0).round() / 1000.0;
            map.insert("rrf_score".into(), json!(score));
            map.insert("fused".into(), json!(true));
        }
        out.push(hit);
    }
    json!({"ok": true, "hits": out, "engine": "rrf", "k": RRF_K})
}

/// Probe the local PATH for offline document text extractors. This checks only
/// for the presence of executables; it never opens or runs a user document.
///
/// The executable list is fixed and PATH does not change during a process's
/// lifetime, so cache the probe result (review m-5) instead of spawning up to
/// four `where`/`which` subprocesses on every call.
pub fn parse_support() -> Value {
    static PROBE: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    PROBE.get_or_init(|| {
        let tools: &[(&str, &str, &[&str])] = &[
            ("pdf", "pdftotext", &["pdftotext"]),
            ("docx", "antiword or libreoffice", &["antiword", "libreoffice", "soffice"]),
        ];
        let mut result = Vec::new();
        for (kind, label, candidates) in tools {
            let found = candidates
                .iter()
                .find(|cmd| command_exists(cmd))
                .copied();
            result.push(json!({
                "kind": kind,
                "available": found.is_some(),
                "tool": found.unwrap_or(""),
                "required": label,
                "note": if found.is_some() {
                    "检测到本机文本抽取工具，可作为文档解析适配器。"
                } else {
                    "未检测到本机文本抽取工具；请粘贴纯文本或自行转换为 .txt/.md。"
                },
            }));
        }
        json!({"ok": true, "parsers": result})
    })
    .clone()
}

fn command_exists(cmd: &str) -> bool {
    use std::process::Command;
    let probe = if cfg!(windows) { "where" } else { "which" };
    Command::new(probe)
        .arg(cmd)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(doc: &str, name: &str) -> Value {
        json!({"doc_id": doc, "doc_name": name, "text": "sample text", "score": 0.5})
    }

    #[test]
    fn keyword_is_always_available() {
        let s = status();
        assert_eq!(
            s["keyword"]["available"].as_bool(),
            Some(true)
        );
        assert_eq!(s["keyword"]["engine"].as_str(), Some("bm25"));
    }

    #[test]
    fn fuse_rrf_ranks_agreement_first() {
        let kw = vec![hit("a", "A"), hit("b", "B"), hit("c", "C")];
        let vec_hits = vec![hit("c", "C"), hit("a", "A")];
        let fused = fuse_rrf(&kw, &vec_hits, 10);
        let hits = fused["hits"].as_array().unwrap();
        // "a" and "c" appear in both lists -> higher RRF than "b".
        let first = hits[0]["doc_id"].as_str().unwrap();
        assert!(first == "a" || first == "c");
        let ids: Vec<&str> = hits.iter().map(|h| h["doc_id"].as_str().unwrap()).collect();
        assert!(!ids.contains(&"b") || ids.iter().position(|x| *x == "b").unwrap() >= 2);
    }

    #[test]
    fn fuse_rrf_dedupes_and_caps_limit() {
        let kw = vec![hit("a", "A"), hit("a", "A"), hit("b", "B")];
        let fused = fuse_rrf(&kw, &[], 2);
        let hits = fused["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0]["fused"].as_bool(), Some(true));
        assert!(hits[0]["rrf_score"].as_f64().is_some());
    }

    #[test]
    fn fuse_rrf_empty_inputs() {
        let fused = fuse_rrf(&[], &[], 5);
        assert_eq!(fused["hits"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn embedding_envelope_reports_unconfigured_without_service() {
        // No test can assume a configured onnx service; assert the shape only:
        // either configured=true with a url, or configured=false with a reason.
        let e = embedding_envelope(&json!(["hello"]));
        assert_eq!(e["ok"].as_bool(), Some(true));
        if e["configured"].as_bool() == Some(false) {
            assert!(e["reason"].as_str().is_some());
        } else {
            assert!(e["url"].as_str().unwrap().ends_with("/v1/embeddings"));
            assert!(!e.to_string().contains("Bearer"));
        }
    }

    #[test]
    fn parse_support_reports_both_kinds() {
        let p = parse_support();
        let parsers = p["parsers"].as_array().unwrap();
        assert_eq!(parsers.len(), 2);
        assert_eq!(parsers[0]["kind"].as_str(), Some("pdf"));
        assert_eq!(parsers[1]["kind"].as_str(), Some("docx"));
        for parser in parsers {
            assert!(parser["note"].as_str().is_some());
        }
    }
}
