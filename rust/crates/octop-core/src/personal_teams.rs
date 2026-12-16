//! Expert teams (coordinator + members) — personal edition.
//!
//! Ported from upstream `infra/agents/teams/{service,team_manager,welcome}` and
//! `api/routers/teams.py`. Multi-user visibility / group sharing is dropped;
//! a team is a local roster of expert ids with a host (coordinator) prompt.

use crate::personal::personal_root;
use crate::personal_experts as experts;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

const TEAM_MIN_MEMBERS: usize = 2;
static TEAM_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone)]
pub struct TeamError {
    pub code: &'static str,
    pub status: u16,
    pub message: String,
}
impl TeamError {
    fn new(code: &'static str, status: u16, message: impl Into<String>) -> Self {
        Self { code, status, message: message.into() }
    }
}
pub type TeamResult<T> = Result<T, TeamError>;

pub fn teams_file() -> PathBuf {
    personal_root().join("teams.json")
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn new_id() -> String {
    format!("team-{}", &crate::ulid::new_ulid())
}

fn load_state() -> (Vec<Value>, Vec<Value>) {
    let path = teams_file();
    let v = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or(Value::Null);
    let teams = v.get("teams").and_then(Value::as_array).cloned().unwrap_or_default();
    let jobs = v.get("jobs").and_then(Value::as_array).cloned().unwrap_or_default();
    (teams, jobs)
}

fn load_teams() -> Vec<Value> {
    load_state().0
}

fn load_jobs() -> Vec<Value> {
    load_state().1
}

fn save_state(teams: &[Value], jobs: &[Value]) -> TeamResult<()> {
    let path = teams_file();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| TeamError::new("TEAM_IO", 500, e.to_string()))?;
    }
    let tmp = path.with_extension("json.tmp");
    let body = json!({ "teams": teams, "jobs": jobs, "updated_at": now_ms() });
    fs::write(&tmp, serde_json::to_string_pretty(&body).unwrap_or_default())
        .map_err(|e| TeamError::new("TEAM_IO", 500, e.to_string()))?;
    fs::rename(&tmp, &path).map_err(|e| TeamError::new("TEAM_IO", 500, e.to_string()))
}

fn save_teams(teams: &[Value]) -> TeamResult<()> {
    let jobs = load_jobs();
    save_state(teams, &jobs)
}

fn save_jobs(jobs: &[Value]) -> TeamResult<()> {
    let teams = load_teams();
    save_state(&teams, jobs)
}

fn expert_ids() -> Vec<String> {
    experts::list()
        .get("experts")
        .and_then(Value::as_array)
        .map(|all| all.iter().filter_map(|e| e.get("id").and_then(Value::as_str).map(str::to_string)).collect())
        .unwrap_or_default()
}

fn member_summaries(ids: &[String]) -> Vec<Value> {
    let all = experts::list();
    let arr = all.get("experts").and_then(Value::as_array).cloned().unwrap_or_default();
    ids.iter().map(|id| {
        arr.iter()
            .find(|e| e.get("id").and_then(Value::as_str) == Some(id.as_str()))
            .map(|e| json!({
                "id": id,
                "name": e.get("name").cloned().unwrap_or(Value::Null),
                "description": e.get("description").cloned().unwrap_or(Value::Null),
                "icon": e.get("icon").cloned().unwrap_or(Value::Null),
            }))
            .unwrap_or_else(|| json!({ "id": id, "name": id, "missing": true }))
    }).collect()
}

fn validate_members(ids: &[String]) -> TeamResult<Vec<String>> {
    if ids.len() < TEAM_MIN_MEMBERS {
        return Err(TeamError::new("TEAM_TOO_FEW_MEMBERS", 400, format!("团队至少需要 {TEAM_MIN_MEMBERS} 名成员")));
    }
    let known = expert_ids();
    let mut clean = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for id in ids {
        if !known.contains(id) {
            return Err(TeamError::new("TEAM_MEMBER_NOT_FOUND", 400, format!("成员专家不存在：{id}")));
        }
        if seen.insert(id.clone()) {
            clean.push(id.clone());
        }
    }
    if clean.len() < TEAM_MIN_MEMBERS {
        return Err(TeamError::new("TEAM_TOO_FEW_MEMBERS", 400, format!("团队至少需要 {TEAM_MIN_MEMBERS} 名不同成员")));
    }
    Ok(clean)
}

fn public_team(t: &Value) -> Value {
    let members = t.get("member_ids").and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>())
        .unwrap_or_default();
    let mut out = t.clone();
    out["members"] = json!(member_summaries(&members));
    out["kind"] = json!("team");
    out
}

/// Host (coordinator) system prompt: directs the team, lists member names.
fn host_prompt(name: &str, members: &[String]) -> String {
    let summaries = member_summaries(members);
    let roster = summaries.iter().map(|m| {
        format!("- {}：{}", m.get("name").and_then(Value::as_str).unwrap_or("成员"),
                m.get("description").and_then(Value::as_str).unwrap_or(""))
    }).collect::<Vec<_>>().join("\n");
    format!(
        "你是专家团队「{name}」的协调者。成员各有专长，请根据题意分发任务、汇总成员结论后给出统一回答。\n可用成员：\n{roster}\n回答时先简要说明分工，再给出综合结论；保持简洁、事实准确。"
    )
}

fn text(body: &Value, key: &str) -> String {
    body.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string()
}

pub fn list() -> Value {
    let teams = load_teams();
    let public: Vec<Value> = teams.iter().map(public_team).collect();
    json!({ "ok": true, "teams": public, "templates": template_files() })
}

/// Work-space template preview (AGENTS/SOUL/MEMORY/manifest), ported from
/// upstream `teams/template/*`.
pub fn template_files() -> Vec<Value> {
    vec![
        json!({"path": "AGENTS.md", "content": "# 团队工作区\n\n协调者负责分发与汇总，成员在各自工作区完成任务。\n"}),
        json!({"path": "SOUL.md", "content": "# 协调者人格\n\n冷静、善于分工、尊重成员专长，始终以用户目标为先。\n"}),
        json!({"path": "MEMORY.md", "content": "# 团队记忆\n\n记录分工约定、已决事项与待办。\n"}),
        json!({"path": "manifest.json", "content": json!({"kind": "team", "members": []}).to_string()}),
    ]
}

pub fn template() -> Value {
    json!({ "ok": true, "files": template_files() })
}

pub fn get(id: &str) -> Value {
    let teams = load_teams();
    match teams.iter().find(|t| t.get("id").and_then(Value::as_str) == Some(id)) {
        Some(t) => {
            let jobs: Vec<Value> = load_jobs().into_iter()
                .filter(|j| j.get("team_id").and_then(Value::as_str) == Some(id))
                .collect();
            let mut pub_team = public_team(t);
            pub_team["jobs"] = json!(jobs);
            json!({ "ok": true, "team": pub_team })
        }
        None => json!({ "ok": false, "error": "TEAM_NOT_FOUND", "message": format!("团队不存在：{id}") }),
    }
}

pub fn create(body: &Value) -> TeamResult<Value> {
    let _g = TEAM_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let name = text(body, "name");
    if name.is_empty() {
        return Err(TeamError::new("TEAM_NAME_REQUIRED", 400, "团队名称不能为空"));
    }
    let member_ids: Vec<String> = body.get("member_ids").and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    let members = validate_members(&member_ids)?;
    let mut teams = load_teams();
    let now = now_ms();
    let mut team = json!({
        "id": new_id(),
        "name": name.chars().take(40).collect::<String>(),
        "description": text(body, "description").chars().take(500).collect::<String>(),
        "default_model": text(body, "default_model"),
        "color": text(body, "color"),
        "icon": text(body, "icon"),
        "welcome_message": text(body, "welcome_message"),
        "member_ids": members,
        "created_at": now,
        "updated_at": now,
        "state": "idle",
    });
    let host = host_prompt(team["name"].as_str().unwrap_or("团队"), &member_ids);
    team["host_system_prompt"] = json!(host);
    teams.push(team.clone());
    save_teams(&teams)?;
    Ok(json!({ "ok": true, "team": public_team(&team) }))
}

pub fn update(id: &str, body: &Value) -> TeamResult<Value> {
    let _g = TEAM_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut teams = load_teams();
    let idx = teams.iter().position(|t| t.get("id").and_then(Value::as_str) == Some(id))
        .ok_or_else(|| TeamError::new("TEAM_NOT_FOUND", 404, "团队不存在"))?;
    let mut team = teams[idx].clone();
    if let Some(obj) = team.as_object_mut() {
        for key in ["name", "description", "default_model", "color", "icon", "welcome_message"] {
            if let Some(v) = body.get(key) { obj.insert(key.to_string(), v.clone()); }
        }
    }
    if let Some(ids) = body.get("member_ids").and_then(Value::as_array) {
        let member_ids: Vec<String> = ids.iter().filter_map(Value::as_str).map(str::to_string).collect();
        let members = validate_members(&member_ids)?;
        team["member_ids"] = json!(members);
        let host = host_prompt(team["name"].as_str().unwrap_or("团队"), &member_ids);
        team["host_system_prompt"] = json!(host);
    }
    team["updated_at"] = json!(now_ms());
    teams[idx] = team.clone();
    save_teams(&teams)?;
    Ok(json!({ "ok": true, "team": public_team(&team) }))
}

pub fn remove(id: &str) -> TeamResult<Value> {
    let _g = TEAM_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut teams = load_teams();
    let before = teams.len();
    if let Some(t) = teams.iter().find(|t| t.get("id").and_then(Value::as_str) == Some(id)) {
        if t.get("state").and_then(Value::as_str) == Some("running") {
            return Err(TeamError::new("TEAM_BUSY", 409, "团队有正在执行的任务，无法删除"));
        }
    }
    teams.retain(|t| t.get("id").and_then(Value::as_str) != Some(id));
    if teams.len() == before {
        return Err(TeamError::new("TEAM_NOT_FOUND", 404, "团队不存在"));
    }
    save_teams(&teams)?;
    Ok(json!({ "ok": true }))
}

/// Add a member (host dispatch helper).
pub fn add_member(id: &str, member: &str) -> TeamResult<Value> {
    let team = get(id);
    let Some(t) = team.get("team") else { return Err(TeamError::new("TEAM_NOT_FOUND", 404, "团队不存在")); };
    let mut ids: Vec<String> = t.get("member_ids").and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    if !ids.iter().any(|x| x == member) { ids.push(member.to_string()); }
    update(id, &json!({ "member_ids": ids }))
}

// ─────────────────── team jobs (local sequential executor) ───────────────────

fn new_job_id() -> String {
    format!("job-{}", &crate::ulid::new_ulid())
}

fn find_team(id: &str) -> TeamResult<Value> {
    load_teams().into_iter()
        .find(|t| t.get("id").and_then(Value::as_str) == Some(id))
        .ok_or_else(|| TeamError::new("TEAM_NOT_FOUND", 404, "团队不存在"))
}

/// Create a job in `pending` state. Members get one dispatch entry each,
/// mirroring upstream `teams/jobs.py` minus multi-user visibility.
pub fn create_job(team_id: &str, body: &Value) -> TeamResult<Value> {
    let _g = TEAM_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let team = find_team(team_id)?;
    let prompt = text(body, "prompt");
    if prompt.is_empty() {
        return Err(TeamError::new("JOB_PROMPT_REQUIRED", 400, "任务内容不能为空"));
    }
    let member_ids: Vec<String> = team.get("member_ids").and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    if member_ids.is_empty() {
        return Err(TeamError::new("TEAM_TOO_FEW_MEMBERS", 400, "团队没有可执行成员"));
    }
    let summaries = member_summaries(&member_ids);
    let dispatches: Vec<Value> = summaries.iter().enumerate().map(|(i, m)| json!({
        "member_id": m.get("id").cloned().unwrap_or(Value::Null),
        "name": m.get("name").cloned().unwrap_or(Value::Null),
        "order": i,
        "status": "pending",
        "result": Value::Null,
        "error": Value::Null,
    })).collect();
    let now = now_ms();
    let job = json!({
        "id": new_job_id(),
        "team_id": team_id,
        "prompt": prompt.chars().take(8000).collect::<String>(),
        "model": text(body, "model"),
        "status": "pending",
        "dispatches": dispatches,
        "summary": Value::Null,
        "created_at": now,
        "started_at": Value::Null,
        "finished_at": Value::Null,
    });
    let mut jobs = load_jobs();
    jobs.push(job.clone());
    // Keep at most 200 jobs per team to bound local storage.
    let mut team_jobs: Vec<Value> = jobs.into_iter()
        .filter(|j| j.get("team_id").and_then(Value::as_str) == Some(team_id))
        .collect();
    if team_jobs.len() > 200 {
        let overflow = team_jobs.len() - 200;
        team_jobs.drain(0..overflow);
    }
    let other: Vec<Value> = load_jobs().into_iter()
        .filter(|j| j.get("team_id").and_then(Value::as_str) != Some(team_id))
        .collect();
    let mut merged = other;
    merged.extend(team_jobs);
    save_jobs(&merged)?;
    Ok(json!({ "ok": true, "job": job }))
}

fn mutate_job(job_id: &str, f: impl FnOnce(&mut Value) -> TeamResult<()>) -> TeamResult<Value> {
    let _g = TEAM_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut jobs = load_jobs();
    let idx = jobs.iter().position(|j| j.get("id").and_then(Value::as_str) == Some(job_id))
        .ok_or_else(|| TeamError::new("JOB_NOT_FOUND", 404, "任务不存在"))?;
    let mut job = jobs[idx].clone();
    f(&mut job)?;
    job["updated_at"] = json!(now_ms());
    jobs[idx] = job.clone();
    save_jobs(&jobs)?;
    Ok(job)
}

/// Start a pending job: pending → running.
pub fn start_job(job_id: &str) -> TeamResult<Value> {
    mutate_job(job_id, |job| {
        let status = job.get("status").and_then(Value::as_str).unwrap_or("");
        if status != "pending" {
            return Err(TeamError::new("JOB_STATE_CONFLICT", 409, format!("任务当前状态为 {status}，无法启动")));
        }
        job["status"] = json!("running");
        job["started_at"] = json!(now_ms());
        Ok(())
    })
}

/// Record one member's result in a running job, then advance that dispatch.
pub fn complete_member(job_id: &str, member_id: &str, body: &Value) -> TeamResult<Value> {
    let result = text(body, "result");
    let error = text(body, "error");
    let ok = body.get("ok").and_then(Value::as_bool).unwrap_or(error.is_empty());
    mutate_job(job_id, |job| {
        if job.get("status").and_then(Value::as_str) != Some("running") {
            return Err(TeamError::new("JOB_STATE_CONFLICT", 409, "任务未在运行状态"));
        }
        let dispatches = job.get_mut("dispatches").and_then(Value::as_array_mut)
            .ok_or_else(|| TeamError::new("JOB_STATE_INVALID", 500, "任务分派列表损坏"))?;
        let d = dispatches.iter_mut()
            .find(|d| d.get("member_id").and_then(Value::as_str) == Some(member_id))
            .ok_or_else(|| TeamError::new("JOB_MEMBER_NOT_FOUND", 404, format!("成员不在任务中：{member_id}")))?;
        d["status"] = json!(if ok { "succeeded" } else { "failed" });
        d["result"] = if result.is_empty() { Value::Null } else { json!(result) };
        d["error"] = if error.is_empty() { Value::Null } else { json!(error) };
        Ok(())
    })
}

/// Finish a running job: all dispatches settled → succeeded/failed.
pub fn finish_job(job_id: &str, body: &Value) -> TeamResult<Value> {
    let summary = text(body, "summary");
    mutate_job(job_id, |job| {
        if job.get("status").and_then(Value::as_str) != Some("running") {
            return Err(TeamError::new("JOB_STATE_CONFLICT", 409, "任务未在运行状态"));
        }
        let pending = job.get("dispatches").and_then(Value::as_array)
            .map(|a| a.iter().filter(|d| d.get("status").and_then(Value::as_str) == Some("pending")).count())
            .unwrap_or(0);
        if pending > 0 {
            return Err(TeamError::new("JOB_DISPATCH_PENDING", 409, format!("仍有 {pending} 个成员未执行完成")));
        }
        let failed = job.get("dispatches").and_then(Value::as_array)
            .map(|a| a.iter().any(|d| d.get("status").and_then(Value::as_str) == Some("failed")))
            .unwrap_or(false);
        job["status"] = json!(if failed { "failed" } else { "succeeded" });
        job["summary"] = if summary.is_empty() { Value::Null } else { json!(summary) };
        job["finished_at"] = json!(now_ms());
        Ok(())
    })
}

pub fn cancel_job(job_id: &str) -> TeamResult<Value> {
    mutate_job(job_id, |job| {
        let status = job.get("status").and_then(Value::as_str).unwrap_or("");
        if status != "pending" && status != "running" {
            return Err(TeamError::new("JOB_STATE_CONFLICT", 409, format!("任务当前状态为 {status}，无法取消")));
        }
        job["status"] = json!("cancelled");
        job["finished_at"] = json!(now_ms());
        Ok(())
    })
}

pub fn list_jobs(team_id: Option<&str>) -> Value {
    let all = load_jobs();
    let jobs: Vec<Value> = match team_id {
        Some(id) => all.into_iter().filter(|j| j.get("team_id").and_then(Value::as_str) == Some(id)).collect(),
        None => all,
    };
    json!({"ok": true, "jobs": jobs})
}

pub fn get_job(job_id: &str) -> Value {
    match load_jobs().into_iter().find(|j| j.get("id").and_then(Value::as_str) == Some(job_id)) {
        Some(j) => json!({"ok": true, "job": j}),
        None => json!({"ok": false, "error": "JOB_NOT_FOUND", "message": format!("任务不存在：{job_id}")}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::personal::TEST_HOME_LOCK;

    fn with_tmp_home<T>(f: impl FnOnce() -> T) -> T {
        let _g = TEST_HOME_LOCK.lock().unwrap();
        let previous = std::env::var("OCTOP_HOME").ok();
        let root = std::env::temp_dir().join(format!("octop-team-test-{}", crate::ulid::new_short_id(8)));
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
    fn min_members_enforced() {
        let err = create(&json!({"name":"t","member_ids":["only-one"]})).unwrap_err();
        assert_eq!(err.code, "TEAM_TOO_FEW_MEMBERS");
    }

    #[test]
    fn host_prompt_contains_member_names() {
        let prompt = host_prompt("测试团队", &["member-a".to_string(), "member-b".to_string()]);
        assert!(prompt.contains("测试团队"));
        assert!(prompt.contains("member-a"));
    }

    #[test]
    fn template_has_four_files() {
        assert_eq!(template_files().len(), 4);
    }

    #[test]
    fn job_state_machine_roundtrip() {
        with_tmp_home(|| {
            // Build two real local experts so validate_members passes.
            let a = experts::create(&json!({"name":"成员A","system_prompt":"A"})).unwrap();
            let b = experts::create(&json!({"name":"成员B","system_prompt":"B"})).unwrap();
            let ida = a["expert"]["id"].as_str().unwrap().to_string();
            let idb = b["expert"]["id"].as_str().unwrap().to_string();
            let team = create(&json!({"name":"执行团队","member_ids":[ida.clone(), idb.clone()]})).unwrap();
            let tid = team["team"]["id"].as_str().unwrap().to_string();

            let job = create_job(&tid, &json!({"prompt":"做一件事","model":"m"})).unwrap();
            let jid = job["job"]["id"].as_str().unwrap().to_string();
            assert_eq!(job["job"]["status"], json!("pending"));
            assert_eq!(job["job"]["dispatches"].as_array().unwrap().len(), 2);

            let started = start_job(&jid).unwrap();
            assert_eq!(started["status"], json!("running"));

            complete_member(&jid, &ida, &json!({"ok": true, "result":"A 完成"})).unwrap();
            let err = finish_job(&jid, &json!({"summary":"x"})).unwrap_err();
            assert_eq!(err.code, "JOB_DISPATCH_PENDING");
            complete_member(&jid, &idb, &json!({"ok": true, "result":"B 完成"})).unwrap();
            let done = finish_job(&jid, &json!({"summary":"全部完成"})).unwrap();
            assert_eq!(done["status"], json!("succeeded"));
            assert_eq!(done["summary"], json!("全部完成"));

            // Cancel path on a fresh job.
            let job2 = create_job(&tid, &json!({"prompt":"取消我"})).unwrap();
            let jid2 = job2["job"]["id"].as_str().unwrap().to_string();
            assert_eq!(cancel_job(&jid2).unwrap()["status"], json!("cancelled"));

            // Failed path.
            let job3 = create_job(&tid, &json!({"prompt":"失败测试"})).unwrap();
            let jid3 = job3["job"]["id"].as_str().unwrap().to_string();
            start_job(&jid3).unwrap();
            complete_member(&jid3, &ida, &json!({"ok": false, "error":"出错了"})).unwrap();
            complete_member(&jid3, &idb, &json!({"ok": true, "result":"ok"})).unwrap();
            assert_eq!(finish_job(&jid3, &json!({})) .unwrap()["status"], json!("failed"));

            // get(team) carries jobs history; list_jobs filters by team.
            let g = get(&tid);
            assert_eq!(g["team"]["jobs"].as_array().unwrap().len(), 3);
            assert_eq!(list_jobs(Some(&tid))["jobs"].as_array().unwrap().len(), 3);
        });
    }
}
