//! Process-wide state shared by every personal-edition handler.

use octop_core::auth::tokens::now_secs;
use octop_core::config::OctopConfig;
use octop_core::db::{self, Database};
use std::path::PathBuf;

pub struct AppState {
    pub db: Database,
    pub config: OctopConfig,
    /// Personal home root (`OCTOP_HOME` / `~/.octop`), holding `config.json`,
    /// `octop.db` and `personal.json`.
    pub root: PathBuf,
    /// Bundled personal dashboard directory.
    pub dashboard_dir: Option<PathBuf>,
    /// Unix seconds when the process started.
    pub started_at: i64,
    /// Whether the local database is bound.
    pub db_bound: bool,
}

fn default_root() -> PathBuf {
    if let Ok(raw) = std::env::var("OCTOP_HOME") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let home = std::env::var("HOME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("USERPROFILE")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".octop")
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
        })
    }

    /// Point the SPA handler at an explicit dashboard directory.
    pub fn with_dashboard_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.dashboard_dir = Some(dir.into());
        self
    }
}
