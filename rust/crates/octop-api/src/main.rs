//! `octop-api` binary:
//! `octop-api [--config FILE] [--db FILE] [--host H] [--port P] [--dashboard-dir DIR]`

use octop_api::{channels_runtime, router, AppState};
use octop_core::config;
use octop_core::db::Database;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn default_root() -> PathBuf {
    // `FERRIOCTO_HOME` wins; `OCTOP_HOME` stays as a legacy alias.
    for key in ["FERRIOCTO_HOME", "OCTOP_HOME"] {
        if let Some(raw) = env_nonempty(key) {
            return PathBuf::from(raw);
        }
    }
    octop_core::personal::user_home().join(".ferriocto")
}

struct Args {
    config: Option<PathBuf>,
    db: Option<PathBuf>,
    host: Option<String>,
    port: Option<u16>,
    dashboard_dir: Option<PathBuf>,
    allow_lan: bool,
}

fn parse_args() -> Result<Args, String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut args = Args {
        config: None,
        db: None,
        host: None,
        port: None,
        dashboard_dir: None,
        allow_lan: false,
    };
    let mut i = 0;
    while i < raw.len() {
        let flag = raw[i].clone();
        let mut value = |name: &str| -> Result<String, String> {
            i += 1;
            raw.get(i)
                .cloned()
                .ok_or_else(|| format!("{name} requires a value"))
        };
        match flag.as_str() {
            "--config" => args.config = Some(PathBuf::from(value("--config")?)),
            "--db" => args.db = Some(PathBuf::from(value("--db")?)),
            "--host" => args.host = Some(value("--host")?),
            "--port" => {
                let v = value("--port")?;
                args.port = Some(v.parse().map_err(|_| format!("invalid --port: {v}"))?);
            }
            "--dashboard-dir" => {
                args.dashboard_dir = Some(PathBuf::from(value("--dashboard-dir")?));
            }
            "--allow-lan" => args.allow_lan = true,
            "-h" | "--help" => {
                println!(
                    "octop-api [--config FILE] [--db FILE] [--host H] [--port P] [--dashboard-dir DIR] [--allow-lan]"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 1;
    }
    Ok(args)
}

/// Dashboard build directory: flag > `OCTOP_DASHBOARD_DIR` > `<exe_dir>/dashboard`.
fn resolve_dashboard_dir(flag: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = flag {
        return Some(dir.to_path_buf());
    }
    if let Some(raw) = env_nonempty("OCTOP_DASHBOARD_DIR") {
        return Some(PathBuf::from(raw));
    }
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let candidate = exe_dir.join("dashboard");
    if candidate.is_dir() {
        Some(candidate)
    } else {
        None
    }
}

fn resolve_db_path(
    cfg: &config::OctopConfig,
    root: &Path,
    override_path: Option<&Path>,
) -> Result<PathBuf, String> {
    if let Some(path) = override_path {
        return Ok(path.to_path_buf());
    }
    if cfg.database.is_postgresql() {
        return Err("PostgreSQL is not supported by octop-api yet".into());
    }
    if cfg.database_in_file || config::database_env_configured() {
        return Ok(cfg.database.resolve_sqlite_path(root));
    }
    Ok(root.join("octop.db"))
}

#[tokio::main]
async fn main() {
    if let Err(message) = run().await {
        eprintln!("octop-api: {message}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), String> {
    let args = parse_args()?;
    // Best-effort: an old `~/.octop` is copied into `~/.ferriocto` before any
    // root/config/database resolution. Failure must never block startup.
    if let Err(e) = octop_core::personal_home_migration::migrate_legacy_home() {
        eprintln!("octop-api: legacy home migration skipped: {e}");
    }
    let root = default_root();
    let config_path = args
        .config
        .clone()
        .unwrap_or_else(|| root.join("config.json"));
    let cfg = config::load_config(&config_path)?;
    let db_path = resolve_db_path(&cfg, &root, args.db.as_deref())?;
    let db = Database::open_sqlite(&db_path)?;
    let (env_host, env_port) = config::env_bind_overrides();
    let host = args
        .host
        .or(env_host)
        .unwrap_or_else(|| cfg.bind_host.clone());
    let port = args.port.map(i64::from).or(env_port).unwrap_or(cfg.port);
    let addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .map_err(|e| format!("invalid bind address {host}:{port}: {e}"))?;
    octop_api::validate_bind_addr(addr, args.allow_lan)?;

    let mut state = AppState::with_root(db, cfg.clone(), root.clone())?
        .with_lan_exposed(!addr.ip().is_loopback());
    if let Some(dir) = resolve_dashboard_dir(args.dashboard_dir.as_deref()) {
        state = state.with_dashboard_dir(dir);
    }
    let state = Arc::new(state);
    octop_api::routes_personal::spawn_task_scheduler(state.clone());
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("cannot bind {addr}: {e}"))?;
    let local = listener.local_addr().map_err(|e| e.to_string())?;
    println!(
        "octop-api listening on http://{local} (db: {})",
        db_path.display()
    );

    // IM channel gateway: build the shared context from the actual bound port,
    // register adapters, then auto-start channels enabled in integrations.json.
    let manager = Arc::new(channels_runtime::ChannelManager::new(Arc::new(
        channels_runtime::RuntimeContext::new(local.port()),
    )));
    channels_runtime::register_builtin(&manager).await;
    let channels_cfg = octop_core::personal_integrations::get("channels");
    if let Some(settings) = channels_cfg.get("settings") {
        for kind in channels_runtime::enabled_channel_kinds(settings) {
            if let Err(e) = manager.start(&kind).await {
                eprintln!("octop-api: channel {kind} auto-start skipped: {e}");
            }
        }
    }

    axum::serve(
        listener,
        router(state)
            .layer(axum::Extension(manager))
            .into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .map_err(|e| e.to_string())
}
