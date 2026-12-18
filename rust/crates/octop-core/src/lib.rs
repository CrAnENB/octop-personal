//! Rust port of Octop's control-plane core primitives.
//!
//! Every module mirrors a Python module under `src/octop/`:
//!
//! | Rust                  | Python                            |
//! |-----------------------|-----------------------------------|
//! | [`config`]            | `octop.config`                    |
//! | [`auth::tokens`]      | `octop.infra.auth.tokens`         |
//! | [`crypto::fernet`]    | `octop.infra.crypto.fernet`       |
//! | [`secrets`]           | `octop.infra.utils.secret_fields` |
//! | [`envfile`]           | `octop.infra.utils.env_file`      |
//! | [`utf8`]              | `octop.infra.utils.utf8_text`     |
//! | [`frontmatter`]       | `octop.infra.utils.frontmatter`   |
//! | [`locale`]            | `octop.infra.utils.locale`        |
//! | [`url`]               | `octop.infra.utils.url`           |
//! | [`ulid`]              | `octop.infra.utils.ulid`          |
//! | [`i18n`]              | `octop.i18n.loader`               |
//! | [`errors`]            | `octop.infra.errors`              |
//! | [`db`]                | `octop.infra.db.pool` + `migrate` |
//! | [`users`]             | `octop.infra.users.*`             |
//! | [`providers`]         | `octop.infra.agents.providers.*`  |
//! | [`personal`]          | personal edition (no Python peer) |

#![allow(clippy::result_large_err)]

pub mod auth;
pub mod channels_gateway;
pub mod config;
pub mod crypto;
pub mod db;
#[path = "db_migrations_gen.rs"]
pub mod db_migrations_gen;
pub mod envfile;
pub mod errors;
pub mod errors_codes;
pub mod frontmatter;
pub mod i18n;
pub mod locale;
pub mod pyio;
pub mod personal;
pub mod personal_backup;
pub mod personal_adapters;
pub mod personal_agent_mcp;
pub mod personal_connectors;
pub mod personal_credit_accounts;
pub mod personal_experts;
pub mod personal_agent_files;
pub mod personal_plugins;
pub mod personal_skill_packages;
pub mod personal_assist;
pub mod personal_knowledge;
pub mod personal_knowledge_market;
pub mod personal_market;
pub mod personal_migration;
pub mod personal_workbuddy_transfer;
pub mod personal_home_migration;
pub mod personal_ops;
pub mod personal_memory;
pub mod personal_prompt_augment;
pub mod personal_prompt_enhance;
pub mod personal_retrieval;
pub mod personal_security_review;
pub mod personal_skills;
pub mod personal_slash;
pub mod personal_subagents;
pub mod personal_teams;
pub mod personal_image_guard;
pub mod personal_uploads;
pub mod personal_voice;
pub mod personal_workspace;
pub mod personal_integrations;
pub mod personal_tasks;
pub mod personal_office;
pub mod personal_tool_catalog;
pub mod personal_tool_exec;
pub mod personal_modes;
pub mod providers;
pub mod pyjson;
pub mod secrets;
pub mod ulid;
pub mod url;
pub mod users;
pub mod utf8;
pub mod workbuddy;

/// Package version reported by `octop version` / `octop --version`.
///
/// Mirrors `pyproject.toml` `[project].version` (not Cargo's semver-normalised
/// `CARGO_PKG_VERSION`, which cannot represent the `1.0.3b12` PEP 440 form).
pub const OCTOP_VERSION: &str = "1.0.3b12";
