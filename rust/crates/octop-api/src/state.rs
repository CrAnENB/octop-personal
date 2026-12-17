//! Process-wide state shared by every personal-edition handler.

use octop_core::auth::tokens::now_secs;
use octop_core::config::OctopConfig;
use octop_core::db::{self, Database};
use std::path::PathBuf;

pub struct AppState {
    pub db: Database,
    pub config: OctopConfig,
    /// Personal home root (`FERRIOCTO_HOME` / legacy `OCTOP_HOME` /
    /// `~/.ferriocto`), holding `config.json`, `octop.db` and `personal.json`.
    pub root: PathBuf,
    /// Bundled personal dashboard directory.
    pub dashboard_dir: Option<PathBuf>,
    /// Unix seconds when the process started.
    pub started_at: i64,
    /// Whether the local database is bound.
    pub db_bound: bool,
    /// True when the sidecar is bound to a non-loopback address (only possible
    /// via the explicit --allow-lan opt-in). Credential-bearing endpoints
    /// (account export/import, provider writes) are refused in this mode.
    pub lan_exposed: bool,
}

fn default_root() -> PathBuf {
    // `FERRIOCTO_HOME` wins; `OCTOP_HOME` stays as a legacy alias.
    for key in ["FERRIOCTO_HOME", "OCTOP_HOME"] {
        if let Ok(raw) = std::env::var(key) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
    }
    octop_core::personal::user_home().join(".ferriocto")
}

impl AppState {
    pub fn new(db: Database, config: OctopConfig) -> Result<Self, String> {
        Self::with_root(db, config, default_root())
    }

    /// Like [`AppState::new`] with an explicit personal home root.
    pub fn with_root(db: Database, config: OctopConfig, root: PathBuf) -> Result<Self, String> {
        db::run_migrations(&db)?;
        Ok(AppState {
            db,
            config,
            root,
            dashboard_dir: None,
            started_at: now_secs(),
            db_bound: true,
            lan_exposed: false,
        })
    }

    /// Mark the sidecar as network-exposed (non-loopback bind).
    pub fn with_lan_exposed(mut self, exposed: bool) -> Self {
        self.lan_exposed = exposed;
        self
    }

    /// Point the SPA handler at an explicit dashboard directory.
    pub fn with_dashboard_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.dashboard_dir = Some(dir.into());
        self
    }
}
