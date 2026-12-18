//! Repeatable micro-benchmark for the personal-edition chat hot paths.
//!
//! Run with `cargo run --release --offline -p octop-core --example bench_hot`.
//! It builds a synthetic home (45 knowledge docs / 555 chunks, 30 skills,
//! 200 memories, 5 accounts), prints the per-message costs and checks that
//! `skills_prompt()` is byte-identical to the pre-optimisation implementation.
//! Output hashes can be compared across code changes to catch regressions.
use serde_json::{json, Value};
use std::time::Instant;

fn hash_str(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

const PROMPT_SKILL_CHARS: usize = 12000;
const PROMPT_TOTAL_CHARS: usize = 32000;

fn old_truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push_str("\n…（内容过长，已截断）");
    out
}

/// Pre-optimisation skills_prompt logic, kept here only to prove the new
/// implementation returns byte-identical output on the same dataset.
fn old_skills_prompt(root: &std::path::Path) -> Option<String> {
    let list = octop_core::personal_skills::list_skills().ok()?;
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
        let content = std::fs::read_to_string(root.join("skills").join(slug).join("SKILL.md")).unwrap();
        let (meta, body) = octop_core::frontmatter::parse_frontmatter(&content);
        let name = meta.get("name").and_then(Value::as_str).unwrap_or(slug);
        let description = meta.get("description").and_then(Value::as_str).unwrap_or("");
        let instructions = if body.trim().is_empty() { content.as_str() } else { body.as_str() };
        let take = PROMPT_SKILL_CHARS.min(budget);
        let excerpt = old_truncate(instructions.trim(), take);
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

fn main() {
    let root = std::env::temp_dir().join(format!("octop-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::env::set_var("OCTOP_HOME", &root);

    // ── accounts ──
    let accounts: Vec<Value> = (0..5)
        .map(|i| {
            json!({
                "id": format!("acct-{i}"),
                "uid": format!("u-{i}"),
                "nickname": format!("用户{i}"),
                "access_token": format!("tok-{i}-{}", "x".repeat(600)),
                "domain": "codebuddy.cn",
                "expiresAt": "2027-01-01T00:00:00Z",
            })
        })
        .collect();
    let accounts_path = root.join("accounts.json");
    std::fs::write(&accounts_path, json!({"accounts": accounts}).to_string()).unwrap();
    std::env::set_var("OCTOP_WB_ACCOUNTS_FILE", &accounts_path);
    std::fs::write(root.join("personal.json"), json!({"account_id": "acct-2"}).to_string()).unwrap();

    // ── knowledge: 3 bases x 15 docs x ~12KB ──
    let mut bases = Vec::new();
    let docs_root = root.join("knowledge");
    for b in 0..3 {
        let bid = format!("kbase{b}");
        let mut docs = Vec::new();
        for d in 0..15 {
            let did = format!("doc{b}_{d}");
            let mut text = String::new();
            for p in 0..60 {
                text.push_str(&format!(
                    "第 {p} 段：Rust 借用检查器与所有权规则说明，配置部署流程以及数据库迁移注意事项。\nDeployment pipeline stage {p} for service module {d} with retry and timeout settings.\n"
                ));
            }
            if d == 7 {
                text.push_str("唯一关键词：蓝鲸协议 zebra-unique-token 仅出现在本段。\n");
            }
            let dir = docs_root.join(&bid);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{did}.txt")), &text).unwrap();
            docs.push(json!({"id": did, "name": format!("文档{d}"), "chars": text.chars().count(), "chunks": 10, "added_at": 1}));
        }
        bases.push(json!({
            "id": bid, "name": format!("知识库{b}"), "description": "", "enabled": true,
            "created_at": 1, "updated_at": 1, "docs": docs,
        }));
    }
    std::fs::write(
        root.join("knowledge.json"),
        json!({"enabled": true, "bases": bases}).to_string(),
    )
    .unwrap();

    // ── skills: 30 skills with 12 supporting files each ──
    let skills_root = root.join("skills");
    for s in 0..30 {
        let dir = skills_root.join(format!("skill-{s:02}"));
        std::fs::create_dir_all(dir.join("references")).unwrap();
        std::fs::create_dir_all(dir.join("scripts/nested")).unwrap();
        let md = format!(
            "---\nname: \"技能 {s}\"\ndescription: \"用于测试的技能 {s}\"\nversion: \"1.0.{s}\"\n---\n\n# 技能 {s}\n\n当用户请求与技能 {s} 相关时，按以下步骤执行：\n{}",
            "步骤说明：先确认输入，再给出可执行方案，最后校验结果。\n".repeat(80)
        );
        std::fs::write(dir.join("SKILL.md"), md).unwrap();
        for f in 0..10 {
            std::fs::write(dir.join(format!("references/ref-{f}.md")), format!("ref {f} content")).unwrap();
            std::fs::write(dir.join(format!("scripts/nested/s-{f}.py")), "print('hi')\n").unwrap();
        }
    }
    std::fs::write(root.join("skills-state.json"), json!({"disabled": ["skill-05"]}).to_string()).unwrap();

    // ── memory: 200 items ──
    let items: Vec<Value> = (0..200)
        .map(|i| {
            json!({
                "id": format!("mem_{i}"),
                "text": format!("记忆条目 {i}：用户偏好使用 Rust 与 TypeScript 开发，项目部署在 Windows 本机，常用工具包括检查器与配置脚本。"),
                "tags": ["偏好", "工作"],
                "created_at": i, "updated_at": i,
            })
        })
        .collect();
    std::fs::write(root.join("memory.json"), json!({"enabled": true, "items": items}).to_string()).unwrap();

    let body = json!({"model": "official/x", "messages": [
        {"role": "system", "content": "你是助手"},
        {"role": "user", "content": "请说明 Rust 借用检查器的规则和部署配置"},
    ]});

    // ── correctness: new vs old skills prompt on this dataset ──
    let old_skill = old_skills_prompt(&root);
    let new_skill = octop_core::personal_skills::skills_prompt();
    println!(
        "skills old==new: {} (old_chars={}, new_chars={})",
        old_skill == new_skill,
        old_skill.as_ref().map(|s| s.chars().count()).unwrap_or(0),
        new_skill.as_ref().map(|s| s.chars().count()).unwrap_or(0),
    );

    // warm-up
    let _ = octop_core::personal_knowledge::search("Rust 借用检查器 部署配置", None, 5);
    let _ = octop_core::personal_skills::skills_prompt();
    let _ = octop_core::personal_memory::prompt_for_body(&body);
    let _ = octop_core::personal::active_account();

    let iters = 10u32;

    let t = Instant::now();
    let mut out = Value::Null;
    for _ in 0..iters {
        out = octop_core::personal_knowledge::search("Rust 借用检查器 部署配置 蓝鲸协议", None, 5);
    }
    let elapsed = t.elapsed();
    println!(
        "knowledge::search avg {:.2} ms | hits={} total_chunks={} | hash={:016x}",
        elapsed.as_secs_f64() * 1000.0 / iters as f64,
        out["hits"].as_array().map(|a| a.len()).unwrap_or(0),
        out["total_chunks"],
        hash_str(&out.to_string()),
    );

    let t = Instant::now();
    let mut prompt = String::new();
    for _ in 0..iters {
        prompt = octop_core::personal_skills::skills_prompt().unwrap_or_default();
    }
    let elapsed = t.elapsed();
    println!(
        "skills_prompt avg {:.2} ms | len={} | hash={:016x}",
        elapsed.as_secs_f64() * 1000.0 / iters as f64,
        prompt.len(),
        hash_str(&prompt),
    );

    let t = Instant::now();
    let mut mprompt = String::new();
    for _ in 0..iters {
        mprompt = octop_core::personal_memory::prompt_for_body(&body).unwrap_or_default();
    }
    let elapsed = t.elapsed();
    println!(
        "memory::prompt_for_body avg {:.2} ms | len={} | hash={:016x}",
        elapsed.as_secs_f64() * 1000.0 / iters as f64,
        mprompt.len(),
        hash_str(&mprompt),
    );

    let t = Instant::now();
    let mut active = 0usize;
    for _ in 0..(iters * 20) {
        if octop_core::personal::active_account().unwrap().is_some() {
            active += 1;
        }
    }
    let elapsed = t.elapsed();
    println!(
        "personal::active_account avg {:.3} ms | ok={}",
        elapsed.as_secs_f64() * 1000.0 / (iters * 20) as f64,
        active,
    );

    // Full chat augmentation chain: old three serial appends vs one-pass.
    // Both must produce byte-identical bodies; compare hashes and timing.
    let t = Instant::now();
    let mut old_b = body.clone();
    for _ in 0..iters {
        let mut b = body.clone();
        octop_core::personal_skills::augment_chat_body(&mut b);
        octop_core::personal_memory::augment_chat_body(&mut b);
        octop_core::personal_knowledge::augment_chat_body(&mut b);
        old_b = b;
    }
    let old_ms = t.elapsed().as_secs_f64() * 1000.0 / iters as f64;
    let old_system_len = old_b["messages"][0]["content"].as_str().unwrap_or("").len();
    let t = Instant::now();
    let mut new_b = body.clone();
    for _ in 0..iters {
        let mut b = body.clone();
        octop_core::personal_prompt_augment::augment_chat_prompts(&mut b);
        new_b = b;
    }
    let new_ms = t.elapsed().as_secs_f64() * 1000.0 / iters as f64;
    println!(
        "augmentation old {:.2} ms -> one-pass {:.2} ms | system_len={} old==new={} hash={:016x}",
        old_ms,
        new_ms,
        old_system_len,
        old_b == new_b,
        hash_str(&new_b.to_string()),
    );

    // Model-call tax: run_agent_loop clones the fully augmented body once per
    // tool round, and each call serialises it for the upstream request.
    let mut full_body = body.clone();
    octop_core::personal_prompt_augment::augment_chat_prompts(&mut full_body);
    let body_bytes = full_body.to_string().len();

    let t = Instant::now();
    let mut sink = 0usize;
    for _ in 0..iters {
        let round = full_body.clone();
        if let Some(map) = round.as_object() {
            sink += map.get("messages").map(|m| m.to_string().len()).unwrap_or(0);
        }
    }
    let elapsed = t.elapsed();
    println!(
        "agent-loop body.clone() avg {:.3} ms | body_bytes={} sink={}",
        elapsed.as_secs_f64() * 1000.0 / iters as f64,
        body_bytes,
        sink,
    );

    let t = Instant::now();
    let mut serialized = 0usize;
    for _ in 0..iters {
        serialized = serde_json::to_vec(&full_body).map(|v| v.len()).unwrap_or(0);
    }
    let elapsed = t.elapsed();
    println!(
        "body serialize avg {:.3} ms | bytes={}",
        elapsed.as_secs_f64() * 1000.0 / iters as f64,
        serialized,
    );

    let _ = std::fs::remove_dir_all(&root);
}
