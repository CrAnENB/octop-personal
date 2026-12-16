//! Skill packages — personal edition.
//!
//! Ported from upstream `api/routers/skill_packages.py` and
//! `infra/skills/{skill_packages,skill_package_store}.py`. Upstream packages
//! group skills with a shareable avatar and visibility, mounted per agent.
//! The personal edition keeps the grouping + `kind` classification
//! (`workspace | plugin`) + per-expert mount, but visibility is a local
//! boolean and packages are stored in `<OCTOP_HOME>/skill_packages.json`.

use crate::personal::personal_root;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

static PKG_LOCK: Mutex<()> = Mutex::new(());
const MAX_PACKAGES: usize = 200;
const MAX_SLUG_LEN: usize = 80;

#[derive(Debug, Clone)]
pub struct PkgError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}
impl PkgError {
    fn new(code: &'static str, status: u16, msg: impl Into<String>) -> Self {
        Self { code, status, message: msg.into() }
    }
}
pub type PkgResult<T> = Result<T, PkgError>;

fn file() -> PathBuf { personal_root().join("skill_packages.json") }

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
        .unwrap_or_else(|| json!({"packages": [], "mounts": {}}))
}

fn save_all(root: &Value) -> PkgResult<()> {
    let path = file();
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).map_err(|e| PkgError::new("PKG_IO", 500, e.to_string()))?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(root).unwrap_or_default())
        .map_err(|e| PkgError::new("PKG_IO", 500, e.to_string()))?;
    fs::rename(&tmp, &path).map_err(|e| PkgError::new("PKG_IO", 500, e.to_string()))
}

fn packages(root: &Value) -> Vec<Value> {
    root.get("packages").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn text(body: &Value, key: &str) -> String {
    body.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string()
}

fn new_id() -> String { format!("pkg-{}", &crate::ulid::new_ulid()) }

fn valid_slug(raw: &str) -> Option<String> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() || s.len() > MAX_SLUG_LEN { return None; }
    if !s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') { return None; }
    if s.starts_with('.') || s.contains("..") { return None; }
    Some(s)
}

fn found_skills() -> Vec<String> {
    crate::personal_skills::list_skills()
        .unwrap_or_default()
        .iter()
        .filter_map(|s| s.get("slug").and_then(Value::as_str).map(str::to_string))
        .collect()
}

/// Normalize a package body into a stored record. `kind` is restricted to
/// `workspace | plugin`; visibility is a local boolean `shared`.
fn clean_pkg(body: &Value, existing: Option<&Value>) -> PkgResult<Value> {
    let name = text(body, "name");
    if name.is_empty() {
        return Err(PkgError::new("PKG_NAME_REQUIRED", 400, "技能包名称不能为空"));
    }
    let slug = valid_slug(&text(body, "slug"))
        .or_else(|| existing.and_then(|e| e.get("slug").and_then(Value::as_str)).and_then(valid_slug))
        .unwrap_or_else(|| new_id());
    let kind = text(body, "kind");
    let kind = if kind.is_empty() { "workspace".to_string() } else { kind };
    if kind != "workspace" && kind != "plugin" {
        return Err(PkgError::new("PKG_KIND_INVALID", 400, "kind 只能是 workspace 或 plugin"));
    }
    let skill_slugs: Vec<String> = body.get("skill_slugs").and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).filter_map(valid_slug).collect())
        .unwrap_or_default();
    let known = found_skills();
    for s in &skill_slugs {
        if !known.contains(s) {
            return Err(PkgError::new("PKG_SKILL_NOT_FOUND", 400, format!("技能不存在：{s}")));
        }
    }
    let shared = body.get("shared").and_then(Value::as_bool)
        .or_else(|| existing.and_then(|e| e.get("shared").and_then(Value::as_bool)))
        .unwrap_or(false);
    let avatar = text(body, "avatar").chars().take(8).collect::<String>();
    Ok(json!({
        "slug": slug,
        "name": name.chars().take(60).collect::<String>(),
        "description": text(body, "description").chars().take(500).collect::<String>(),
        "kind": kind,
        "skill_slugs": skill_slugs,
        "avatar": avatar,
        "shared": shared,
        "updated_at": now_ms(),
    }))
}

pub fn list() -> Value {
    let root = load_all();
    let pkgs = packages(&root);
    json!({
        "ok": true,
        "packages": pkgs,
        "total": pkgs.len(),
        "available_skills": found_skills(),
    })
}

pub fn kinds() -> Value {
    json!({
        "ok": true,
        "kinds": [
            {"value": "workspace", "label": "工作区技能包"},
            {"value": "plugin", "label": "插件技能包"},
        ],
    })
}

pub fn get(slug_raw: &str) -> Value {
    let Some(slug) = valid_slug(slug_raw) else {
        return json!({"ok": false, "error": "PKG_NOT_FOUND", "message": "技能包不存在"});
    };
    match packages(&load_all()).into_iter().find(|p| p["slug"] == json!(slug)) {
        Some(p) => json!({"ok": true, "package": p}),
        None => json!({"ok": false, "error": "PKG_NOT_FOUND", "message": format!("技能包不存在：{slug}")}),
    }
}

pub fn create(body: &Value) -> PkgResult<Value> {
    let _g = PKG_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut root = load_all();
    let mut pkgs = packages(&root);
    if pkgs.len() >= MAX_PACKAGES {
        return Err(PkgError::new("PKG_LIMIT", 400, format!("最多创建 {MAX_PACKAGES} 个技能包")));
    }
    let pkg = clean_pkg(body, None)?;
    if pkgs.iter().any(|p| p["slug"] == pkg["slug"]) {
        return Err(PkgError::new("PKG_SLUG_EXISTS", 409, "技能包标识已存在"));
    }
    pkgs.push(pkg.clone());
    root["packages"] = json!(pkgs);
    save_all(&root)?;
    Ok(json!({"ok": true, "package": pkg}))
}

pub fn update(slug_raw: &str, body: &Value) -> PkgResult<Value> {
    let _g = PKG_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let slug = valid_slug(slug_raw).ok_or_else(|| PkgError::new("PKG_NOT_FOUND", 404, "技能包不存在"))?;
    let mut root = load_all();
    let mut pkgs = packages(&root);
    let idx = pkgs.iter().position(|p| p["slug"] == json!(slug))
        .ok_or_else(|| PkgError::new("PKG_NOT_FOUND", 404, "技能包不存在"))?;
    // slug is immutable; clean_pkg keeps the existing one.
    let pkg = clean_pkg(body, Some(&pkgs[idx]))?;
    pkgs[idx] = pkg.clone();
    root["packages"] = json!(pkgs);
    save_all(&root)?;
    Ok(json!({"ok": true, "package": pkg}))
}

pub fn remove(slug_raw: &str) -> PkgResult<Value> {
    let _g = PKG_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let slug = valid_slug(slug_raw).ok_or_else(|| PkgError::new("PKG_NOT_FOUND", 404, "技能包不存在"))?;
    let mut root = load_all();
    let mut pkgs = packages(&root);
    let before = pkgs.len();
    pkgs.retain(|p| p["slug"] != json!(slug));
    if pkgs.len() == before {
        return Err(PkgError::new("PKG_NOT_FOUND", 404, "技能包不存在"));
    }
    root["packages"] = json!(pkgs);
    // Also drop mounts of this package across all experts.
    if let Some(mounts) = root.get_mut("mounts").and_then(Value::as_object_mut) {
        for (_, ids) in mounts.iter_mut() {
            if let Some(arr) = ids.as_array_mut() {
                arr.retain(|v| v.as_str() != Some(slug.as_str()));
            }
        }
    }
    save_all(&root)?;
    Ok(json!({"ok": true}))
}

pub fn set_visibility(slug_raw: &str, shared: bool) -> PkgResult<Value> {
    let _g = PKG_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let slug = valid_slug(slug_raw).ok_or_else(|| PkgError::new("PKG_NOT_FOUND", 404, "技能包不存在"))?;
    let mut root = load_all();
    let mut pkgs = packages(&root);
    let p = pkgs.iter_mut().find(|p| p["slug"] == json!(slug))
        .ok_or_else(|| PkgError::new("PKG_NOT_FOUND", 404, "技能包不存在"))?;
    p["shared"] = json!(shared);
    p["updated_at"] = json!(now_ms());
    let out = p.clone();
    root["packages"] = json!(pkgs);
    save_all(&root)?;
    Ok(json!({"ok": true, "package": out}))
}

// ─────────────────────── per-expert mount ───────────────────────

pub fn expert_packages(expert_id: &str) -> Value {
    let root = load_all();
    let mounted: Vec<String> = root.get("mounts").and_then(|m| m.get(expert_id)).and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    let all = packages(&root);
    let mut out: Vec<Value> = all.into_iter().map(|p| {
        let slug = p["slug"].as_str().unwrap_or("").to_string();
        json!({
            "slug": slug,
            "name": p["name"].clone(),
            "kind": p["kind"].clone(),
            "mounted": mounted.contains(&slug),
        })
    }).collect();
    out.sort_by(|a, b| {
        let am = a["mounted"].as_bool().unwrap_or(false);
        let bm = b["mounted"].as_bool().unwrap_or(false);
        bm.cmp(&am)
    });
    json!({"ok": true, "expert_id": expert_id, "packages": out})
}

pub fn mount(expert_id: &str, slug_raw: &str, mounted: bool) -> PkgResult<Value> {
    let _g = PKG_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let slug = valid_slug(slug_raw).ok_or_else(|| PkgError::new("PKG_NOT_FOUND", 404, "技能包不存在"))?;
    let mut root = load_all();
    if !packages(&root).iter().any(|p| p["slug"] == json!(slug)) {
        return Err(PkgError::new("PKG_NOT_FOUND", 404, "技能包不存在"));
    }
    let mut mounts = root.get("mounts").cloned().unwrap_or_else(|| json!({}));
    let mut ids: Vec<String> = mounts.get(expert_id).and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    if mounted && !ids.contains(&slug) { ids.push(slug.clone()); }
    if !mounted { ids.retain(|x| x != &slug); }
    mounts[expert_id] = json!(ids);
    root["mounts"] = mounts;
    save_all(&root)?;
    Ok(json!({"ok": true, "expert_id": expert_id, "slug": slug, "mounted": mounted}))
}

/// Effective skill slugs for an expert: union of all mounted packages'
/// skill_slugs (deduplicated, order preserved). Fed into the skills prompt.
pub fn effective_skills(expert_id: &str) -> Vec<String> {
    let root = load_all();
    let mounted: Vec<String> = root.get("mounts").and_then(|m| m.get(expert_id)).and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    for p in packages(&root) {
        if let Some(slug) = p["slug"].as_str() {
            if !mounted.iter().any(|m| m == slug) { continue; }
        }
        if let Some(arr) = p.get("skill_slugs").and_then(Value::as_array) {
            for s in arr.iter().filter_map(Value::as_str) {
                if !out.iter().any(|x| x == s) { out.push(s.to_string()); }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::personal::TEST_HOME_LOCK;

    fn with_tmp_home<T>(f: impl FnOnce() -> T) -> T {
        let _g = TEST_HOME_LOCK.lock().unwrap();
        let previous = std::env::var("OCTOP_HOME").ok();
        let root = std::env::temp_dir().join(format!("octop-pkg-test-{}", crate::ulid::new_short_id(8)));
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
    fn kinds_are_workspace_and_plugin() {
        let k = kinds();
        assert_eq!(k["kinds"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn rejects_invalid_kind_and_missing_skill() {
        with_tmp_home(|| {
            let e = create(&json!({"name":"x","kind":"bad"})).unwrap_err();
            assert_eq!(e.code, "PKG_KIND_INVALID");
            let e = create(&json!({"name":"x","skill_slugs":["ghost-skill"]})).unwrap_err();
            assert_eq!(e.code, "PKG_SKILL_NOT_FOUND");
        });
    }

    #[test]
    fn package_crud_and_mount() {
        with_tmp_home(|| {
            // Create a real local skill to reference.
            let root = crate::personal_skills::skills_root().join("my-skill");
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(root.join("SKILL.md"), "---\nname: my-skill\n---\n\nBody").unwrap();

            let created = create(&json!({
                "slug": "starter", "name": "入门包", "kind": "plugin",
                "avatar": "🚀", "shared": true,
                "description": "示例", "skill_slugs": ["my-skill"],
            })).unwrap();
            assert_eq!(created["package"]["kind"], json!("plugin"));
            assert_eq!(created["package"]["shared"], json!(true));
            assert_eq!(list()["total"], json!(1));

            set_visibility("starter", false).unwrap();
            assert_eq!(get("starter")["package"]["shared"], json!(false));

            assert_eq!(expert_packages("e1")["packages"].as_array().unwrap().len(), 1);
            mount("e1", "starter", true).unwrap();
            assert!(expert_packages("e1")["packages"][0]["mounted"].as_bool().unwrap());
            assert_eq!(effective_skills("e1"), vec!["my-skill".to_string()]);

            update("starter", &json!({"name": "改名包"})).unwrap();
            assert_eq!(get("starter")["package"]["name"], json!("改名包"));

            remove("starter").unwrap();
            assert!(effective_skills("e1").is_empty());
            assert_eq!(list()["total"], json!(0));
        });
    }
}
