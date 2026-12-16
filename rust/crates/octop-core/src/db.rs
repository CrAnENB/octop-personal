//! SQLite database handle and schema migrations.
//!
//! Mirrors `octop.infra.db.pool.SqlitePool` (single shared connection guarded
//! by a mutex, `BEGIN IMMEDIATE` transactions, WAL + foreign keys) and the
//! fresh-install path of `octop.infra.db.migrate.run_migrations` (apply the
//! numbered `NNN_*.sql` files shipped upstream, then seed built-in roles).

use crate::crypto::secrets_store::{now_ts, StoreError};
use crate::crypto::SecretStore;
use crate::db_migrations_gen::MIGRATIONS;
use crate::pyjson;
use crate::users::permissions;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

pub const SQLITE_BUSY_TIMEOUT_MS: u64 = 30_000;

/// Shared SQLite connection, mirroring `SqlitePool`.
pub struct Database {
    conn: Mutex<Connection>,
}

impl Database {
    /// Open (creating parent directories) the SQLite file at `path`.
    pub fn open_sqlite(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
        }
        let conn = Connection::open(path).map_err(|e| e.to_string())?;
        configure(&conn).map_err(|e| e.to_string())?;
        Ok(Database {
            conn: Mutex::new(conn),
        })
    }

    /// Open an in-memory database (tests/tooling).
    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
        conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
            .map_err(|e| e.to_string())?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(|e| e.to_string())?;
        Ok(Database {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Run `f` against the shared connection.
    pub fn with_conn<T>(
        &self,
        f: impl FnOnce(&Connection) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<T> {
        let guard = self.lock();
        f(&guard)
    }

    /// Run `f` inside `BEGIN IMMEDIATE` … `COMMIT`, rolling back on error.
    pub fn with_tx<T>(
        &self,
        f: impl FnOnce(&rusqlite::Transaction<'_>) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<T> {
        let mut guard = self.lock();
        let tx = guard.transaction()?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    }

    /// Like [`Database::with_tx`] but with a caller-defined error type that
    /// converts from `rusqlite::Error` (rolls back when `f` returns `Err`).
    pub fn with_tx_result<T, E>(
        &self,
        f: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T, E>,
    ) -> Result<T, E>
    where
        E: From<rusqlite::Error>,
    {
        let mut guard = self.lock();
        let tx = guard.transaction().map_err(E::from)?;
        let out = f(&tx)?;
        tx.commit().map_err(E::from)?;
        Ok(out)
    }

    /// Execute one or more statements without parameters.
    pub fn execute_batch(&self, sql: &str) -> rusqlite::Result<()> {
        self.lock().execute_batch(sql)
    }

    /// `SELECT version FROM _schema_version`, or 0 when absent.
    pub fn schema_version(&self) -> i64 {
        self.with_conn(|conn| {
            let found: Option<i64> = conn
                .query_row("SELECT version FROM _schema_version", [], |r| r.get(0))
                .optional()?;
            Ok(found.unwrap_or(0))
        })
        .unwrap_or(0)
    }
}

fn configure(conn: &Connection) -> rusqlite::Result<()> {
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    // `PRAGMA journal_mode` returns the resulting mode as a row.
    let _mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
    // Same trade-off as SqlitePool: only Windows drops to NORMAL.
    if cfg!(windows) {
        conn.pragma_update(None, "synchronous", "NORMAL")?;
    }
    Ok(())
}

/// Apply every pending SQLite migration in version order.
///
/// Only the fresh-install path is ported: the embedded `NNN_*.sql` scripts are
/// executed verbatim, exactly like the upstream `_apply_sqlite_migration`
/// fall-through branch. Idempotent legacy-schema repair helpers used for
/// restoring pre-squash databases are not ported.
pub fn run_migrations(db: &Database) -> Result<i64, String> {
    let mut current = db.schema_version();
    for (version, name, sql) in MIGRATIONS {
        if *version <= current {
            continue;
        }
        db.execute_batch(sql)
            .map_err(|e| format!("migration {name} failed: {e}"))?;
        current = *version;
    }
    Ok(current)
}

/// Ensure the built-in `admin` and `user` role templates exist.
///
/// Mirrors `octop.infra.db.migrate._seed_user_roles`.
pub fn seed_user_roles(db: &Database) -> Result<(), String> {
    let ts = now_ts();
    let has_table = db
        .with_conn(|conn| {
            let found: Option<String> = conn
                .query_row(
                    "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'user_role'",
                    [],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(found.is_some())
        })
        .map_err(|e| e.to_string())?;
    if !has_table {
        return Ok(());
    }
    let exists = |role_id: &str| -> Result<bool, String> {
        db.with_conn(|conn| {
            let found: Option<i64> = conn
                .query_row(
                    "SELECT id FROM user_role WHERE user_role_id = ?1",
                    params![role_id],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(found.is_some())
        })
        .map_err(|e| e.to_string())
    };
    if !exists("admin")? {
        db.with_tx(|tx| {
            tx.execute(
                "INSERT INTO user_role(user_role_id, user_role_name, permissions, policies, \
                 created_at, updated_at) VALUES ('admin', ?1, '[]', '[]', ?2, ?2)",
                params!["管理员", ts],
            )?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    }
    if !exists("user")? {
        let baseline: Vec<String> = permissions::baseline_permissions();
        let payload = pyjson::dumps(&serde_json::json!(baseline));
        db.with_tx(|tx| {
            tx.execute(
                "INSERT INTO user_role(user_role_id, user_role_name, permissions, policies, \
                 created_at, updated_at) VALUES ('user', ?1, ?2, '[]', ?3, ?3)",
                params!["用户", payload, ts],
            )?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// `run_migrations` + `seed_user_roles`.
pub fn initialize(db: &Database) -> Result<i64, String> {
    let version = run_migrations(db)?;
    seed_user_roles(db)?;
    Ok(version)
}

pub fn store_err(e: impl std::fmt::Display) -> StoreError {
    StoreError(e.to_string())
}

impl SecretStore for Database {
    fn get(&self, k: &str) -> Result<Option<Vec<u8>>, StoreError> {
        self.with_conn(|conn| {
            let row: Option<Vec<u8>> = conn
                .query_row("SELECT v FROM secrets WHERE k = ?1", params![k], |r| {
                    r.get(0)
                })
                .optional()?;
            Ok(row)
        })
        .map_err(store_err)
    }

    fn get_or_create_with(
        &self,
        k: &str,
        factory: &dyn Fn() -> Vec<u8>,
    ) -> Result<Vec<u8>, StoreError> {
        if let Some(existing) = self.get(k)? {
            return Ok(existing);
        }
        let value = factory();
        let mut guard = self.lock();
        let tx = guard.transaction().map_err(store_err)?;
        {
            let existing: Option<Vec<u8>> = tx
                .query_row("SELECT v FROM secrets WHERE k = ?1", params![k], |r| {
                    r.get(0)
                })
                .optional()
                .map_err(store_err)?;
            if let Some(existing) = existing {
                return Ok(existing);
            }
            tx.execute(
                "INSERT INTO secrets(k, v, created_at) VALUES (?1, ?2, ?3)",
                params![k, value, now_ts()],
            )
            .map_err(store_err)?;
        }
        tx.commit().map_err(store_err)?;
        Ok(value)
    }

    fn put(&self, k: &str, value: &[u8]) -> Result<(), StoreError> {
        let now = now_ts();
        self.with_tx(|tx| {
            tx.execute(
                "INSERT INTO secrets(k, v, created_at) VALUES (?1, ?2, ?3) \
                 ON CONFLICT(k) DO UPDATE SET v = excluded.v, rotated_at = ?4",
                params![k, value, now, now],
            )?;
            Ok(())
        })
        .map_err(store_err)
    }

    fn put_if_absent(&self, k: &str, value: &[u8]) -> Result<bool, StoreError> {
        match self.get(k)? {
            Some(_) => Ok(false),
            None => {
                let mut guard = self.lock();
                let tx = guard.transaction().map_err(store_err)?;
                let existing: Option<Vec<u8>> = tx
                    .query_row("SELECT v FROM secrets WHERE k = ?1", params![k], |r| {
                        r.get(0)
                    })
                    .optional()
                    .map_err(store_err)?;
                if existing.is_some() {
                    return Ok(false);
                }
                tx.execute(
                    "INSERT INTO secrets(k, v, created_at) VALUES (?1, ?2, ?3)",
                    params![k, value, now_ts()],
                )
                .map_err(store_err)?;
                tx.commit().map_err(store_err)?;
                Ok(true)
            }
        }
    }

    fn delete(&self, k: &str) -> Result<bool, StoreError> {
        self.with_tx(|tx| {
            let n = tx.execute("DELETE FROM secrets WHERE k = ?1", params![k])?;
            Ok(n > 0)
        })
        .map_err(store_err)
    }

    fn rotate(&self, k: &str, new_value: &[u8]) -> Result<(), StoreError> {
        let now = now_ts();
        self.with_tx(|tx| {
            tx.execute(
                "INSERT INTO secrets(k, v, created_at, rotated_at) VALUES (?1, ?2, ?3, ?3) \
                 ON CONFLICT(k) DO UPDATE SET v = excluded.v, rotated_at = excluded.rotated_at",
                params![k, new_value, now],
            )?;
            Ok(())
        })
        .map_err(store_err)
    }
}
