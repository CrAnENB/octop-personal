//! `users` table access (mirrors `octop.infra.db.repos.users`).

use crate::crypto::now_ts;
use crate::db::Database;
use rusqlite::{params, OptionalExtension, Row};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRow {
    pub id: i64,
    pub username: String,
    pub password_hash: Option<String>,
    pub role: String,
    pub display_name: Option<String>,
    pub disabled: i64,
    pub created_at: i64,
    pub locale: String,
    pub email: Option<String>,
    pub sso_provider_id: Option<i64>,
    pub sso_subject: Option<String>,
    pub preferences_json: String,
    pub login_failed_count: i64,
    pub login_locked_until: i64,
    pub mfa_version: i64,
    pub mfa_failed_count: i64,
    pub mfa_locked_until: i64,
    pub password_version: i64,
    pub permissions: Vec<String>,
    pub role_name: Option<String>,
    pub avatar_icon: Option<String>,
    pub last_login_at: Option<i64>,
}

fn parse_permissions(raw: Option<&str>) -> Vec<String> {
    let Some(text) = raw else {
        return Vec::new();
    };
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(serde_json::Value::Array(items)) => items
            .into_iter()
            .map(|v| match v {
                serde_json::Value::String(s) => s,
                other => other.to_string(),
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn opt_int(row: &Row<'_>, name: &str) -> rusqlite::Result<i64> {
    let v: Option<i64> = row.get(name)?;
    Ok(v.unwrap_or(0))
}

impl UserRow {
    pub fn from_row(r: &Row<'_>) -> rusqlite::Result<UserRow> {
        let role_name: Option<String> = r.get("role_name")?;
        let avatar_icon: Option<String> = r.get("avatar_icon")?;
        let permissions: Option<String> = r.get("permissions")?;
        let last_login_at: Option<i64> = r.get("last_login_at")?;
        Ok(UserRow {
            id: r.get("id")?,
            username: r.get("username")?,
            password_hash: r.get("password_hash")?,
            role: r.get("role")?,
            display_name: r.get("display_name")?,
            disabled: r.get("disabled")?,
            created_at: r.get("created_at")?,
            locale: r.get("locale")?,
            email: r.get("email")?,
            sso_provider_id: r.get("sso_provider_id")?,
            sso_subject: r.get("sso_subject")?,
            preferences_json: r
                .get::<_, Option<String>>("preferences_json")?
                .unwrap_or_else(|| "{}".into()),
            login_failed_count: opt_int(r, "login_failed_count")?,
            login_locked_until: opt_int(r, "login_locked_until")?,
            mfa_version: opt_int(r, "mfa_version")?,
            mfa_failed_count: opt_int(r, "mfa_failed_count")?,
            mfa_locked_until: opt_int(r, "mfa_locked_until")?,
            password_version: opt_int(r, "password_version")?,
            permissions: parse_permissions(permissions.as_deref()),
            role_name: role_name
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            avatar_icon: avatar_icon
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            last_login_at: last_login_at.filter(|v| *v != 0),
        })
    }
}

/// Parameters for [`UserRepo::create`].
#[derive(Debug, Clone)]
pub struct NewUser<'a> {
    pub username: &'a str,
    pub password_hash: Option<&'a str>,
    pub role: &'a str,
    pub display_name: Option<&'a str>,
    pub locale: &'a str,
    pub email: Option<&'a str>,
    pub sso_provider_id: Option<i64>,
    pub sso_subject: Option<&'a str>,
    pub permissions: &'a [String],
    pub role_name: Option<&'a str>,
}

#[derive(Clone, Copy)]
pub struct UserRepo<'a> {
    db: &'a Database,
}

impl<'a> UserRepo<'a> {
    pub fn new(db: &'a Database) -> Self {
        UserRepo { db }
    }

    pub fn create(&self, new: &NewUser<'_>) -> rusqlite::Result<i64> {
        let perms_json = crate::pyjson::dumps(&serde_json::json!(new.permissions));
        let ts = now_ts();
        self.db.with_tx(|tx| {
            tx.execute(
                "INSERT INTO users(username, password_hash, role, display_name, locale, \
                 email, sso_provider_id, sso_subject, disabled, created_at, permissions, \
                 role_name) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9, ?10, ?11)",
                params![
                    new.username,
                    new.password_hash,
                    new.role,
                    new.display_name,
                    new.locale,
                    new.email,
                    new.sso_provider_id,
                    new.sso_subject,
                    ts,
                    perms_json,
                    new.role_name,
                ],
            )?;
            Ok(tx.last_insert_rowid())
        })
    }

    pub fn get(&self, user_id: i64) -> rusqlite::Result<Option<UserRow>> {
        self.db.with_conn(|conn| {
            conn.query_row("SELECT * FROM users WHERE id = ?1", params![user_id], |r| {
                UserRow::from_row(r)
            })
            .optional()
        })
    }

    pub fn get_by_username(&self, username: &str) -> rusqlite::Result<Option<UserRow>> {
        self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT * FROM users WHERE username = ?1",
                params![username],
                UserRow::from_row,
            )
            .optional()
        })
    }

    pub fn get_by_email(&self, email: &str) -> rusqlite::Result<Option<UserRow>> {
        self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT * FROM users WHERE email = ?1",
                params![email],
                UserRow::from_row,
            )
            .optional()
        })
    }

    pub fn list(&self, include_disabled: bool) -> rusqlite::Result<Vec<UserRow>> {
        let sql = if include_disabled {
            "SELECT * FROM users ORDER BY username"
        } else {
            "SELECT * FROM users WHERE disabled = 0 ORDER BY username"
        };
        self.db.with_conn(|conn| {
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt
                .query_map([], UserRow::from_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
    }

    pub fn count(&self) -> rusqlite::Result<i64> {
        self.db
            .with_conn(|conn| conn.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0)))
    }

    pub fn count_by_role(&self, role: &str) -> rusqlite::Result<i64> {
        self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM users WHERE role = ?1",
                params![role],
                |r| r.get(0),
            )
        })
    }

    fn exec(&self, sql: &str, args: impl rusqlite::Params) -> rusqlite::Result<()> {
        self.db.with_tx(|tx| {
            tx.execute(sql, args)?;
            Ok(())
        })
    }

    pub fn set_disabled(&self, user_id: i64, disabled: bool) -> rusqlite::Result<()> {
        self.exec(
            "UPDATE users SET disabled = ?1 WHERE id = ?2",
            params![if disabled { 1 } else { 0 }, user_id],
        )
    }

    pub fn set_role(&self, user_id: i64, role: &str) -> rusqlite::Result<()> {
        self.exec(
            "UPDATE users SET role = ?1 WHERE id = ?2",
            params![role, user_id],
        )
    }

    /// Store a new hash and bump `password_version` (invalidates old tokens).
    pub fn set_password_hash(&self, user_id: i64, password_hash: &str) -> rusqlite::Result<()> {
        self.exec(
            "UPDATE users SET password_hash = ?1, password_version = password_version + 1 \
             WHERE id = ?2",
            params![password_hash, user_id],
        )
    }

    pub fn set_display_name(
        &self,
        user_id: i64,
        display_name: Option<&str>,
    ) -> rusqlite::Result<()> {
        self.exec(
            "UPDATE users SET display_name = ?1 WHERE id = ?2",
            params![display_name, user_id],
        )
    }

    pub fn set_email(&self, user_id: i64, email: Option<&str>) -> rusqlite::Result<()> {
        self.exec(
            "UPDATE users SET email = ?1 WHERE id = ?2",
            params![email, user_id],
        )
    }

    pub fn set_locale(&self, user_id: i64, locale: &str) -> rusqlite::Result<()> {
        self.exec(
            "UPDATE users SET locale = ?1 WHERE id = ?2",
            params![locale, user_id],
        )
    }

    pub fn set_preferences_json(
        &self,
        user_id: i64,
        preferences_json: &str,
    ) -> rusqlite::Result<()> {
        self.exec(
            "UPDATE users SET preferences_json = ?1 WHERE id = ?2",
            params![preferences_json, user_id],
        )
    }

    pub fn set_role_name(&self, user_id: i64, role_name: Option<&str>) -> rusqlite::Result<()> {
        self.exec(
            "UPDATE users SET role_name = ?1 WHERE id = ?2",
            params![role_name, user_id],
        )
    }

    pub fn set_avatar_icon(&self, user_id: i64, avatar_icon: Option<&str>) -> rusqlite::Result<()> {
        self.exec(
            "UPDATE users SET avatar_icon = ?1 WHERE id = ?2",
            params![avatar_icon, user_id],
        )
    }

    pub fn set_permissions(&self, user_id: i64, permissions: &[String]) -> rusqlite::Result<()> {
        let payload = crate::pyjson::dumps(&serde_json::json!(permissions));
        self.exec(
            "UPDATE users SET permissions = ?1 WHERE id = ?2",
            params![payload, user_id],
        )
    }

    pub fn delete(&self, user_id: i64) -> rusqlite::Result<()> {
        self.exec("DELETE FROM users WHERE id = ?1", params![user_id])
    }

    pub fn clear_login_lockout(&self, user_id: i64) -> rusqlite::Result<()> {
        self.exec(
            "UPDATE users SET login_failed_count = 0, login_locked_until = 0 WHERE id = ?1",
            params![user_id],
        )
    }

    pub fn touch_last_login(&self, user_id: i64) -> rusqlite::Result<()> {
        self.exec(
            "UPDATE users SET last_login_at = ?1 WHERE id = ?2",
            params![now_ts(), user_id],
        )
    }

    /// Increment failure count; lock at threshold. Returns retry-after seconds.
    pub fn record_failed_login(
        &self,
        user_id: i64,
        max_attempts: i64,
        lockout_seconds: i64,
        now: i64,
    ) -> rusqlite::Result<i64> {
        self.db.with_tx(|tx| {
            let row: Option<(i64, i64)> = tx
                .query_row(
                    "SELECT login_failed_count, login_locked_until FROM users WHERE id = ?1",
                    params![user_id],
                    |r| {
                        Ok((
                            r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                            r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                        ))
                    },
                )
                .optional()?;
            let Some((failed_count, locked_until)) = row else {
                return Ok(0);
            };
            if locked_until > now {
                return Ok(locked_until - now);
            }
            let mut failed = failed_count + 1;
            let mut new_locked_until = 0i64;
            let mut retry_after = 0i64;
            if failed >= max_attempts {
                new_locked_until = now + lockout_seconds;
                retry_after = lockout_seconds;
                failed = 0;
            }
            tx.execute(
                "UPDATE users SET login_failed_count = ?1, login_locked_until = ?2 WHERE id = ?3",
                params![failed, new_locked_until, user_id],
            )?;
            Ok(retry_after)
        })
    }

    /// `record_mfa_failure`: bump mfa_failed_count; lock at threshold.
    pub fn record_mfa_failure(
        &self,
        user_id: i64,
        max_attempts: i64,
        lockout_seconds: i64,
    ) -> Result<i64, rusqlite::Error> {
        let now = now_ts();
        self.db.with_tx(|tx| {
            let row: Option<(i64, i64)> = tx
                .query_row(
                    "SELECT mfa_failed_count, mfa_locked_until FROM users WHERE id = ?1",
                    params![user_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((failed_count, locked_until)) = row else {
                return Ok(0);
            };
            if locked_until > now {
                return Ok(locked_until - now);
            }
            let mut failed = failed_count + 1;
            let mut new_locked_until = 0i64;
            let mut retry_after = 0i64;
            if failed >= max_attempts {
                new_locked_until = now + lockout_seconds;
                retry_after = lockout_seconds;
                failed = 0;
            }
            tx.execute(
                "UPDATE users SET mfa_failed_count = ?1, mfa_locked_until = ?2 WHERE id = ?3",
                params![failed, new_locked_until, user_id],
            )?;
            Ok(retry_after)
        })
    }

    /// Seconds until the MFA lockout clears (0 when not locked).
    pub fn mfa_retry_after(&self, user_id: i64) -> Result<i64, rusqlite::Error> {
        let now = now_ts();
        self.db.with_conn(|conn| {
            let locked_until: Option<i64> = conn
                .query_row(
                    "SELECT mfa_locked_until FROM users WHERE id = ?1",
                    params![user_id],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(locked_until.unwrap_or(0).saturating_sub(now).max(0))
        })
    }

    pub fn clear_mfa_throttle(&self, user_id: i64) -> Result<(), rusqlite::Error> {
        self.db.with_tx(|tx| {
            tx.execute(
                "UPDATE users SET mfa_failed_count = 0, mfa_locked_until = 0 WHERE id = ?1",
                params![user_id],
            )
        })?;
        Ok(())
    }

    /// Increment `mfa_version` and clear throttle; returns the new version.
    pub fn bump_mfa_version(&self, user_id: i64) -> Result<i64, rusqlite::Error> {
        self.db.with_tx(|tx| {
            tx.execute(
                "UPDATE users SET mfa_version = mfa_version + 1, mfa_failed_count = 0, \
                 mfa_locked_until = 0 WHERE id = ?1",
                params![user_id],
            )?;
            tx.query_row(
                "SELECT mfa_version FROM users WHERE id = ?1",
                params![user_id],
                |r| r.get(0),
            )
        })
    }
}

/// `audit_log` writer (mirrors `octop.infra.db.repos.audit.AuditRepo.write`).
pub fn write_audit(
    db: &Database,
    actor: Option<&str>,
    action: &str,
    target: Option<&str>,
) -> rusqlite::Result<()> {
    let ts = now_ts();
    db.with_tx(|tx| {
        tx.execute(
            "INSERT INTO audit_log(ts, actor, action, target, payload) VALUES (?1, ?2, ?3, ?4, NULL)",
            params![ts, actor, action, target],
        )?;
        Ok(())
    })
}

#[derive(Debug, Clone)]
pub struct AuditRow {
    pub id: i64,
    pub ts: i64,
    pub actor: Option<String>,
    pub action: String,
    pub target: Option<String>,
    pub payload: Option<String>,
}

/// Query `audit_log` with optional filters (mirrors `AuditRepo.query`).
pub fn query_audit(
    db: &Database,
    since: Option<i64>,
    actor: Option<&str>,
    action: Option<&str>,
    limit: i64,
) -> Result<Vec<AuditRow>, rusqlite::Error> {
    db.with_conn(|conn| {
        let mut sql =
            String::from("SELECT id, ts, actor, action, target, payload FROM audit_log WHERE 1=1");
        let mut params_vec: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(s) = since {
            sql.push_str(" AND ts >= ?");
            params_vec.push(Box::new(s));
        }
        if let Some(a) = actor {
            sql.push_str(" AND actor = ?");
            params_vec.push(Box::new(a.to_string()));
        }
        if let Some(a) = action {
            sql.push_str(" AND action = ?");
            params_vec.push(Box::new(a.to_string()));
        }
        sql.push_str(" ORDER BY ts DESC LIMIT ?");
        params_vec.push(Box::new(limit));
        let refs: Vec<&dyn rusqlite::ToSql> = params_vec.iter().map(|p| p.as_ref()).collect();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(refs.as_slice(), |r| {
                Ok(AuditRow {
                    id: r.get(0)?,
                    ts: r.get(1)?,
                    actor: r.get(2)?,
                    action: r.get(3)?,
                    target: r.get(4)?,
                    payload: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
}

/// `audit_log` writer with a payload column.
pub fn write_audit_with_payload(
    db: &Database,
    actor: Option<&str>,
    action: &str,
    target: Option<&str>,
    payload: Option<&str>,
) -> rusqlite::Result<()> {
    let ts = now_ts();
    db.with_tx(|tx| {
        tx.execute(
            "INSERT INTO audit_log(ts, actor, action, target, payload) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![ts, actor, action, target, payload],
        )?;
        Ok(())
    })
}

/// `user_role` lookup used to resolve role templates.
pub use crate::users::roles::UserRoleRow;

pub fn get_role_template(db: &Database, role_id: &str) -> rusqlite::Result<Option<UserRoleRow>> {
    crate::users::roles::get(db, role_id)
}
