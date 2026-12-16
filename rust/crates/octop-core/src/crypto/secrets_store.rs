//! Port of `octop.infra.db.repos.secrets.SecretRepo` (the `secrets` table).
//!
//! Schema (SQLite, migration `001_initial.sql`):
//! `secrets(k TEXT PRIMARY KEY, v BLOB NOT NULL, created_at INTEGER NOT NULL,
//! rotated_at INTEGER)`.

use rusqlite::{params, Connection, OptionalExtension};
use std::cell::RefCell;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreError(pub String);

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError(e.to_string())
    }
}

pub fn now_ts() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// `os.urandom(n)` equivalent used for fresh JWT / Fernet keys.
pub fn random_bytes(n: usize) -> Result<Vec<u8>, StoreError> {
    let mut buf = vec![0u8; n];
    getrandom::getrandom(&mut buf).map_err(|e| StoreError(e.to_string()))?;
    Ok(buf)
}

/// Key/value secret store abstraction used by [`super::fernet`] helpers.
pub trait SecretStore {
    fn get(&self, k: &str) -> Result<Option<Vec<u8>>, StoreError>;
    /// Return existing bytes or insert `factory()` (re-checking inside the write
    /// transaction to avoid a race, like the Python implementation).
    fn get_or_create_with(
        &self,
        k: &str,
        factory: &dyn Fn() -> Vec<u8>,
    ) -> Result<Vec<u8>, StoreError>;
    fn put(&self, k: &str, value: &[u8]) -> Result<(), StoreError>;
    fn put_if_absent(&self, k: &str, value: &[u8]) -> Result<bool, StoreError>;
    fn delete(&self, k: &str) -> Result<bool, StoreError>;
    fn rotate(&self, k: &str, new_value: &[u8]) -> Result<(), StoreError>;
}

/// Upsert helper mirroring `put_secret(conn, k, value)`.
fn put_secret(conn: &Connection, k: &str, value: &[u8]) -> Result<(), StoreError> {
    let now = now_ts();
    conn.execute(
        "INSERT INTO secrets(k, v, created_at) VALUES (?1, ?2, ?3) \
         ON CONFLICT(k) DO UPDATE SET v = excluded.v, rotated_at = ?4",
        params![k, value, now, now],
    )?;
    Ok(())
}

pub struct SqliteSecretRepo {
    conn: RefCell<Connection>,
}

impl SqliteSecretRepo {
    /// Open (or create) the database file at `path`.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let conn = Connection::open(path)?;
        Ok(SqliteSecretRepo {
            conn: RefCell::new(conn),
        })
    }

    /// Wrap an existing connection.
    pub fn from_connection(conn: Connection) -> Self {
        SqliteSecretRepo {
            conn: RefCell::new(conn),
        }
    }

    /// Create the minimal `secrets` table when it does not exist (test/tooling
    /// convenience; the upstream schema is owned by migrations).
    pub fn ensure_schema(&self) -> Result<(), StoreError> {
        self.conn.borrow().execute_batch(
            "CREATE TABLE IF NOT EXISTS secrets (\n  k          TEXT PRIMARY KEY,\n  v          BLOB NOT NULL,\n  created_at INTEGER NOT NULL,\n  rotated_at INTEGER\n)",
        )?;
        Ok(())
    }
}

impl SecretStore for SqliteSecretRepo {
    fn get(&self, k: &str) -> Result<Option<Vec<u8>>, StoreError> {
        let conn = self.conn.borrow();
        let row: Option<Vec<u8>> = conn
            .query_row("SELECT v FROM secrets WHERE k = ?1", params![k], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(row)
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
        let mut conn = self.conn.borrow_mut();
        let tx = conn.transaction()?;
        {
            let row: Option<Vec<u8>> = tx
                .query_row("SELECT v FROM secrets WHERE k = ?1", params![k], |r| {
                    r.get(0)
                })
                .optional()?;
            if let Some(existing) = row {
                return Ok(existing);
            }
            tx.execute(
                "INSERT INTO secrets(k, v, created_at) VALUES (?1, ?2, ?3)",
                params![k, value, now_ts()],
            )?;
        }
        tx.commit()?;
        Ok(value)
    }

    fn put(&self, k: &str, value: &[u8]) -> Result<(), StoreError> {
        let mut conn = self.conn.borrow_mut();
        let tx = conn.transaction()?;
        put_secret(&tx, k, value)?;
        tx.commit()?;
        Ok(())
    }

    fn put_if_absent(&self, k: &str, value: &[u8]) -> Result<bool, StoreError> {
        let mut conn = self.conn.borrow_mut();
        let tx = conn.transaction()?;
        let changed = tx.execute(
            "INSERT INTO secrets(k, v, created_at) VALUES (?1, ?2, ?3) \
             ON CONFLICT(k) DO NOTHING",
            params![k, value, now_ts()],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    fn delete(&self, k: &str) -> Result<bool, StoreError> {
        let mut conn = self.conn.borrow_mut();
        let tx = conn.transaction()?;
        let row: Option<i64> = tx
            .query_row("SELECT 1 FROM secrets WHERE k = ?1", params![k], |r| {
                r.get(0)
            })
            .optional()?;
        if row.is_none() {
            return Ok(false);
        }
        tx.execute("DELETE FROM secrets WHERE k = ?1", params![k])?;
        tx.commit()?;
        Ok(true)
    }

    fn rotate(&self, k: &str, new_value: &[u8]) -> Result<(), StoreError> {
        let mut conn = self.conn.borrow_mut();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE secrets SET v = ?1, rotated_at = ?2 WHERE k = ?3",
            params![new_value, now_ts(), k],
        )?;
        tx.commit()?;
        Ok(())
    }
}
