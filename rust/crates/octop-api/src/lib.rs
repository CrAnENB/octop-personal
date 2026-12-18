//! `octop-api` — personal (single-machine) desktop sidecar.
//!
//! No administrator login, no JWT authentication and no permission checks:
//! the Electron shell binds the sidecar to a random loopback port and loads
//! the bundled personal dashboard from it.

#![allow(clippy::result_large_err)]

pub mod channels;
pub mod channels_runtime;
pub mod error;
pub mod routes_control;
pub mod routes_personal;
pub mod routes_preferences;
pub mod routes_static;
pub mod state;

use axum::middleware;
use axum::routing::{delete, get, post, put};
use axum::Router;
use std::net::SocketAddr;
use std::sync::Arc;

pub use state::AppState;

/// Validate the sidecar bind address.
///
/// The personal sidecar has no authentication of its own: binding to a
/// non-loopback interface would expose its unauthenticated API (including
/// account export) to the local network. Loopback is always allowed; a
/// non-loopback bind requires the explicit ``--allow-lan`` opt-in.
pub fn validate_bind_addr(addr: SocketAddr, allow_lan: bool) -> Result<(), String> {
    if addr.ip().is_loopback() {
        return Ok(());
    }
    if allow_lan {
        return Ok(());
    }
    Err(format!(
        "refusing to bind non-loopback address {addr} without --allow-lan; \
         the sidecar API is unauthenticated and must stay on loopback"
    ))
}

/// Build the personal-edition router.
pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/health", get(routes_personal::health))
        .route("/api/personal/status", get(routes_personal::status))
        .route("/api/personal/accounts", get(routes_personal::accounts))
        .route(
            "/api/personal/accounts/export",
            get(routes_personal::export_accounts_file),
        )
        .route(
            "/api/personal/accounts/import",
            post(routes_personal::import_accounts_file),
        )
        .route("/api/personal/login", post(routes_personal::login))
        .route("/api/personal/logout", post(routes_personal::logout))
        .route("/api/personal/credits", get(routes_personal::credits))
        // 1.12.0: one credit account bound to each chat model.
        .route(
            "/api/personal/credits/accounts",
            get(routes_personal::credit_accounts_list).post(routes_personal::credit_accounts_create),
        )
        .route(
            "/api/personal/credits/accounts/sync",
            post(routes_personal::credit_accounts_sync),
        )
        .route(
            "/api/personal/credits/accounts/summary",
            get(routes_personal::credit_accounts_summary),
        )
        .route(
            "/api/personal/credits/accounts/verify",
            get(routes_personal::credit_accounts_verify),
        )
        .route("/api/personal/credits/usage", get(routes_personal::credit_usage))
        .route(
            "/api/personal/credits/accounts/{id}",
            get(routes_personal::credit_accounts_get)
                .put(routes_personal::credit_accounts_update)
                .delete(routes_personal::credit_accounts_delete),
        )
        .route(
            "/api/personal/credits/accounts/{id}/grant",
            post(routes_personal::credit_accounts_grant),
        )
        .route(
            "/api/personal/credits/accounts/{id}/consume",
            post(routes_personal::credit_accounts_consume),
        )
        .route(
            "/api/personal/credits/accounts/{id}/refund",
            post(routes_personal::credit_accounts_refund),
        )
        .route(
            "/api/personal/credits/accounts/{id}/adjust",
            post(routes_personal::credit_accounts_adjust),
        )
        .route(
            "/api/personal/official/models",
            get(routes_personal::official_models),
        )
        .route(
            "/api/personal/official/chat",
            post(routes_personal::official_chat),
        )
        .route(
            "/api/personal/providers",
            get(routes_personal::list_providers).post(routes_personal::create_provider),
        )
        .route(
            "/api/personal/providers/{id}",
            axum::routing::patch(routes_personal::patch_provider)
                .delete(routes_personal::delete_provider),
        )
        .route(
            "/api/personal/providers/{id}/test",
            post(routes_personal::test_provider),
        )
        .route(
            "/api/personal/providers/{id}/models",
            post(routes_personal::fetch_models),
        )
        .route(
            "/api/personal/providers/preview-models",
            post(routes_personal::preview_provider_models),
        )
        .route(
            "/api/personal/tools/catalog",
            get(routes_personal::tools_catalog),
        )
        .route("/api/personal/chat", post(routes_personal::chat))
        .route(
            "/api/personal/chat/stream",
            post(routes_personal::chat_stream),
        )
        // 4.1: image attachments (local upload + multimodal payload).
        .route("/api/personal/uploads", get(routes_personal::list_uploads).post(routes_personal::upload_image))
        .route("/api/personal/uploads/{id}", axum::routing::delete(routes_personal::delete_upload))
        .route("/api/personal/assist", post(routes_personal::assist))
        .route("/api/personal/assist/kinds", get(routes_personal::assist_kinds_list))
        .route(
            "/api/personal/workbuddy/status",
            get(routes_personal::workbuddy_status),
        )
        .route(
            "/api/personal/workbuddy/sessions",
            get(routes_personal::workbuddy_sessions),
        )
        .route(
            "/api/personal/workbuddy/import",
            post(routes_personal::workbuddy_import),
        )
        .route(
            "/api/personal/skills",
            get(routes_personal::list_skills).post(routes_personal::create_skill),
        )
        .route(
            "/api/personal/skills/import",
            post(routes_personal::import_skills),
        )
        .route(
            "/api/personal/skills/export",
            post(routes_personal::export_skills),
        )
        .route(
            "/api/personal/skills/bulk",
            post(routes_personal::bulk_skill_state),
        )
        .route(
            "/api/personal/skills/{slug}",
            get(routes_personal::get_skill)
                .put(routes_personal::update_skill)
                .delete(routes_personal::delete_skill),
        )
        .route(
            "/api/personal/skills/{slug}/enable",
            post(routes_personal::enable_skill),
        )
        .route(
            "/api/personal/skills/{slug}/disable",
            post(routes_personal::disable_skill),
        )
        .route(
            "/api/personal/skills/{slug}/export",
            get(routes_personal::export_skill),
        )
        .route(
            "/api/personal/memory",
            get(routes_personal::list_memory)
                .post(routes_personal::add_memory)
                .delete(routes_personal::clear_memory),
        )
        .route(
            "/api/personal/memory/settings",
            post(routes_personal::set_memory_settings),
        )
        .route(
            "/api/personal/memory/{id}",
            put(routes_personal::update_memory).delete(routes_personal::delete_memory),
        )
        .route(
            "/api/personal/modes",
            get(routes_personal::list_modes).post(routes_personal::create_mode),
        )
        .route(
            "/api/personal/modes/{id}",
            get(routes_personal::get_mode)
                .put(routes_personal::update_mode)
                .delete(routes_personal::delete_mode),
        )
        .route(
            "/api/personal/modes/{id}/default",
            post(routes_personal::set_default_mode),
        )
        .route(
            "/api/personal/modes/{id}/export",
            get(routes_personal::export_mode),
        )
        .route(
            "/api/personal/modes/import/preview",
            post(routes_personal::import_modes_preview),
        )
        .route(
            "/api/personal/modes/import/commit",
            post(routes_personal::import_modes_commit),
        )
        .route(
            "/api/personal/slash/commands",
            get(routes_personal::list_slash_commands).post(routes_personal::create_slash_command),
        )
        .route(
            "/api/personal/slash/commands/{slug}",
            put(routes_personal::update_slash_command)
                .delete(routes_personal::delete_slash_command),
        )
        .route(
            "/api/personal/knowledge",
            get(routes_personal::list_knowledge),
        )
        .route(
            "/api/personal/knowledge/settings",
            post(routes_personal::set_knowledge_settings),
        )
        .route(
            "/api/personal/knowledge/search",
            post(routes_personal::search_knowledge),
        )
        .route(
            "/api/personal/knowledge/bases",
            post(routes_personal::create_knowledge_base),
        )
        .route(
            "/api/personal/knowledge/bases/{id}",
            get(routes_personal::get_knowledge_base)
                .patch(routes_personal::update_knowledge_base)
                .delete(routes_personal::delete_knowledge_base),
        )
        .route(
            "/api/personal/knowledge/bases/{id}/docs",
            post(routes_personal::add_knowledge_doc),
        )
        .route(
            "/api/personal/knowledge/bases/{id}/docs/import",
            post(routes_personal::import_knowledge_docs),
        )
        .route(
            "/api/personal/knowledge/bases/{id}/docs/{doc_id}",
            delete(routes_personal::delete_knowledge_doc),
        )
        .route(
            "/api/personal/knowledge/market",
            get(routes_personal::knowledge_market_list),
        )
        .route(
            "/api/personal/knowledge/market/install",
            post(routes_personal::knowledge_market_install),
        )
        .route(
            "/api/personal/experts",
            get(routes_personal::list_experts).post(routes_personal::create_expert),
        )
        .route(
            "/api/personal/experts/import",
            post(routes_personal::import_experts),
        )
        .route(
            "/api/personal/experts/{id}",
            put(routes_personal::update_expert).delete(routes_personal::delete_expert),
        )
        .route(
            "/api/personal/experts/{id}/export",
            get(routes_personal::export_expert),
        )
        .route(
            "/api/personal/experts/{id}/bindings",
            post(routes_personal::expert_bindings),
        )
        // Subagents catalog — bundled expert definitions installable as local experts.
        .route("/api/personal/subagents/divisions", get(routes_personal::subagent_divisions))
        .route("/api/personal/subagents", get(routes_personal::subagent_list))
        .route("/api/personal/subagents/{slug}", get(routes_personal::subagent_get))
        .route("/api/personal/subagents/{slug}/install", post(routes_personal::subagent_install))
        // Expert teams (coordinator + members).
        .route("/api/personal/teams", get(routes_personal::team_list).post(routes_personal::team_create))
        .route("/api/personal/teams/template", get(routes_personal::team_template))
        .route(
            "/api/personal/teams/{id}",
            get(routes_personal::team_get)
                .put(routes_personal::team_update)
                .delete(routes_personal::team_delete),
        )
        .route("/api/personal/teams/{id}/members", post(routes_personal::team_add_member))
        // Team jobs — local sequential executor.
        .route("/api/personal/team-jobs", get(routes_personal::team_jobs_list))
        .route("/api/personal/teams/{id}/jobs", post(routes_personal::team_job_create))
        .route("/api/personal/team-jobs/{id}", get(routes_personal::team_job_get))
        .route("/api/personal/team-jobs/{id}/start", post(routes_personal::team_job_start))
        .route("/api/personal/team-jobs/{id}/members/{member}", post(routes_personal::team_job_member))
        .route("/api/personal/team-jobs/{id}/finish", post(routes_personal::team_job_finish))
        .route("/api/personal/team-jobs/{id}/cancel", post(routes_personal::team_job_cancel))
        // Plugin marketplace.
        .route("/api/personal/plugins", get(routes_personal::plugin_list))
        .route("/api/personal/plugins/catalog", get(routes_personal::plugin_catalog))
        .route("/api/personal/plugins/settings", get(routes_personal::plugin_settings_get).put(routes_personal::plugin_settings_put))
        .route("/api/personal/plugins/catalog/{slug}", get(routes_personal::plugin_catalog_entry))
        .route("/api/personal/plugins/{slug}", get(routes_personal::plugin_get).delete(routes_personal::plugin_uninstall))
        .route("/api/personal/plugins/{slug}/install", post(routes_personal::plugin_install))
        .route("/api/personal/plugins/{slug}/install-zip", post(routes_personal::plugin_install_zip))
        .route("/api/personal/plugins/{slug}/enabled", put(routes_personal::plugin_enable))
        .route("/api/personal/agents/{id}/plugins", get(routes_personal::plugin_expert_toggles))
        .route("/api/personal/agents/{id}/plugins/{slug}", put(routes_personal::plugin_expert_toggle))
        // Local offline voice transcription (voice-input plugin).
        .route("/api/personal/voice/status", get(routes_personal::voice_status))
        .route("/api/personal/voice/config", get(routes_personal::voice_config_get).put(routes_personal::voice_config_put))
        .route("/api/personal/voice/transcribe", post(routes_personal::voice_transcribe))
        // Skill packages.
        .route("/api/personal/skill-packages", get(routes_personal::skill_pkg_list).post(routes_personal::skill_pkg_create))
        .route("/api/personal/skill-packages/kinds", get(routes_personal::skill_pkg_kinds))
        .route("/api/personal/skill-packages/{slug}", get(routes_personal::skill_pkg_get).put(routes_personal::skill_pkg_update).delete(routes_personal::skill_pkg_delete))
        .route("/api/personal/skill-packages/{slug}/visibility", put(routes_personal::skill_pkg_visibility))
        .route("/api/personal/agents/{id}/skill-packages", get(routes_personal::skill_pkg_expert))
        .route("/api/personal/agents/{id}/skill-packages/{slug}", put(routes_personal::skill_pkg_mount))
        // Per-expert files and tool settings.
        .route("/api/personal/agents/{id}/memory", get(routes_personal::agent_memory_get).put(routes_personal::agent_memory_put))
        .route("/api/personal/agents/{id}/profile", get(routes_personal::agent_profile_get).put(routes_personal::agent_profile_put))
        .route("/api/personal/agents/{id}/heartbeat", get(routes_personal::agent_heartbeat_get).put(routes_personal::agent_heartbeat_put))
        .route("/api/personal/agents/{id}/memory/daily", get(routes_personal::agent_daily_list))
        .route("/api/personal/agents/{id}/memory/daily/{filename}", get(routes_personal::agent_daily_get).delete(routes_personal::agent_daily_delete))
        .route("/api/personal/agents/{id}/tools", get(routes_personal::agent_tools_get).put(routes_personal::agent_tools_put).patch(routes_personal::agent_tools_patch))
        .route(
            "/api/personal/market/settings",
            get(routes_personal::market_settings).put(routes_personal::save_market_settings),
        )
        .route(
            "/api/personal/market/installed",
            get(routes_personal::installed_market_overview),
        )
        .route(
            "/api/personal/market/experts",
            get(routes_personal::list_expert_market),
        )
        .route(
            "/api/personal/market/experts/{slug}/install",
            post(routes_personal::install_expert_market),
        )
        .route(
            "/api/personal/market/skills",
            get(routes_personal::list_skill_market),
        )
        .route(
            "/api/personal/market/skills/install",
            post(routes_personal::install_skill_market),
        )
        .route(
            "/api/personal/connectors",
            get(routes_personal::list_connectors),
        )
        .route(
            "/api/personal/connectors/export",
            get(routes_personal::export_connectors),
        )
        .route(
            "/api/personal/connectors/market",
            get(routes_personal::list_connector_market),
        )
        .route(
            "/api/personal/connectors/market/{kind}/install",
            post(routes_personal::install_connector_market),
        )
        .route(
            "/api/personal/connectors/market/{kind}",
            delete(routes_personal::uninstall_connector_market),
        )
        .route(
            "/api/personal/connectors/custom",
            post(routes_personal::create_custom_connector),
        )
        .route(
            "/api/personal/connectors/custom/{id}",
            put(routes_personal::update_custom_connector).delete(routes_personal::delete_custom_connector),
        )
        .route(
            "/api/personal/connectors/custom/{id}/test",
            post(routes_personal::test_custom_connector),
        )
        .route(
            "/api/personal/connectors/custom/{id}/rpc",
            post(routes_personal::mcp_rpc_connector),
        )
        // 2.3: in-process agent MCP gateway + OAuth local loopback.
        .route("/api/personal/mcp/agents", post(routes_personal::mcp_agents_rpc))
        .route("/api/personal/oauth/begin", post(routes_personal::oauth_begin))
        .route("/api/personal/oauth/callback", post(routes_personal::oauth_callback))
        .route(
            "/api/personal/connectors/{kind}",
            put(routes_personal::update_connector),
        )
        .route(
            "/api/personal/tasks",
            get(routes_personal::list_tasks).post(routes_personal::create_task),
        )
        .route(
            "/api/personal/tasks/{id}",
            put(routes_personal::update_task).delete(routes_personal::delete_task),
        )
        .route(
            "/api/personal/tasks/{id}/run",
            post(routes_personal::run_task),
        )
        // Cron natural-language / examples (1.14.0).
        .route("/api/personal/cron/examples", get(routes_personal::cron_examples))
        .route("/api/personal/cron/parse", post(routes_personal::cron_parse))
        .route("/api/personal/cron/from-slash", post(routes_personal::cron_from_slash))
        // Local workspace: files, Git, checkpoints (1.14.0).
        .route("/api/personal/workspace/{id}/tree", get(routes_personal::ws_tree))
        .route("/api/personal/workspace/{id}/file/{rel}", get(routes_personal::ws_read).put(routes_personal::ws_write).delete(routes_personal::ws_delete))
        .route("/api/personal/workspace/{id}/mkdir/{rel}", post(routes_personal::ws_mkdir))
        .route("/api/personal/workspace/{id}/move", post(routes_personal::ws_move))
        .route("/api/personal/workspace/{id}/git/status", get(routes_personal::ws_git_status))
        .route("/api/personal/workspace/{id}/git/log", get(routes_personal::ws_git_log))
        .route("/api/personal/workspace/{id}/git/diff", get(routes_personal::ws_git_diff))
        .route("/api/personal/workspace/{id}/git/stage", post(routes_personal::ws_git_stage))
        .route("/api/personal/workspace/{id}/git/commit", post(routes_personal::ws_git_commit))
        .route("/api/personal/workspace/{id}/git/init", post(routes_personal::ws_git_init))
        .route("/api/personal/workspace/{id}/checkpoints", get(routes_personal::ws_checkpoints).post(routes_personal::ws_checkpoint_create))
        .route("/api/personal/workspace/{id}/checkpoints/rewind", post(routes_personal::ws_checkpoint_rewind))
        // External integrations configuration (1.14.0).
        .route("/api/personal/integrations", get(routes_personal::integ_list))
        .route("/api/personal/integrations/{domain}", get(routes_personal::integ_get).put(routes_personal::integ_put))
        .route("/api/personal/integrations/presets/{kind}", get(routes_personal::integ_presets))
        .route("/api/personal/integrations/probe", post(routes_personal::integ_probe))
        .route("/api/personal/integrations/check-command", post(routes_personal::integ_check_command))
        // External capability adapters (1.15.0 / follow-up four).
        .route("/api/personal/adapters", get(routes_personal::adapter_capabilities))
        .route("/api/personal/adapters/{capability}", get(routes_personal::adapter_describe))
        .route("/api/personal/adapters/{capability}/prepare", post(routes_personal::adapter_prepare))
        .route("/api/personal/adapters/channels/test", post(routes_personal::adapter_channel_test))
        // IM channel gateway runtime (Adapter registered via Extension in main.rs).
        .route(
            "/api/personal/channels/status",
            get(channels_runtime::channel_status),
        )
        .route(
            "/api/personal/channels/{kind}/start",
            post(channels_runtime::channel_start),
        )
        .route(
            "/api/personal/channels/{kind}/stop",
            post(channels_runtime::channel_stop),
        )
        .route(
            "/api/personal/channels/{kind}/send-test",
            post(channels_runtime::channel_send_test),
        )
        // Pluggable retrieval enhancement (1.15.0 / follow-up four).
        .route("/api/personal/retrieval/status", get(routes_personal::retrieval_status))
        .route("/api/personal/retrieval/embedding-envelope", post(routes_personal::retrieval_embedding_envelope))
        .route("/api/personal/retrieval/fuse", post(routes_personal::retrieval_fuse))
        // Local ops: approvals / TLS / observability (1.15.0 / follow-up four).
        .route("/api/personal/ops/tool-check", post(routes_personal::ops_check_tool))
        .route("/api/personal/ops/approvals", get(routes_personal::ops_list_approvals).post(routes_personal::ops_request_approval))
        .route("/api/personal/ops/approvals/{id}/decide", post(routes_personal::ops_decide_approval))
        .route("/api/personal/ops/tls/status", get(routes_personal::ops_tls_status))
        .route("/api/personal/ops/observability/status", get(routes_personal::ops_observability_status))
        .route("/api/personal/ops/observability/events", get(routes_personal::ops_list_events).post(routes_personal::ops_buffer_event))
        .route(
            "/api/personal/backup/export",
            get(routes_personal::export_backup),
        )
        .route(
            "/api/personal/backup/import",
            post(routes_personal::import_backup),
        )
        .route(
            "/api/personal/ollama/detect",
            get(routes_personal::detect_ollama),
        )
        // 1.9.0: WorkBuddy skill migration, official personalization, prompt-enhance model.
        .route(
            "/api/personal/migration/workbuddy",
            get(routes_personal::migration_preview).post(routes_personal::migration_run),
        )
        .route(
            "/api/personal/migration/experts-connectors/preview",
            get(routes_personal::migration_experts_connectors_preview),
        )
        .route(
            "/api/personal/migration/experts-connectors/run",
            post(routes_personal::migration_experts_connectors_run),
        )
        .route(
            "/api/personal/personalization",
            get(routes_personal::personalization_get),
        )
        .route(
            "/api/personal/prompt-enhance",
            get(routes_personal::prompt_enhance_settings).put(routes_personal::prompt_enhance_save),
        )
        // 1.20.1: security review (upstream rules + local additional prompt).
        .route(
            "/api/personal/security-review",
            get(routes_personal::security_review_config_get)
                .put(routes_personal::security_review_config_put),
        )
        .route(
            "/api/personal/security-review/run",
            post(routes_personal::security_review_run),
        )
        // Local-only settings kept from the control-plane slice.
        .route(
            "/api/preferences",
            get(routes_preferences::get_preferences).patch(routes_preferences::patch_preferences),
        )
        .route(
            "/api/envs",
            get(routes_control::list_envs).put(routes_control::save_envs),
        )
        .route("/api/envs/{key}", delete(routes_control::delete_env))
        .route("/api/i18n/tools", get(routes_control::tool_labels))
        .route("/api/i18n/skills", get(routes_control::skill_labels))
        .route(
            "/api/settings/timezone",
            get(routes_control::timezone_settings),
        )
        .route("/api/settings/upload", get(routes_control::upload_settings))
        .route(
            "/api/settings/capabilities",
            get(routes_control::capabilities),
        )
        .fallback(routes_static::spa_fallback)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            routes_personal::local_user_middleware,
        ))
        .layer(middleware::from_fn(routes_personal::cors))
        .with_state(state)
}
