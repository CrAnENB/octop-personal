//! User lifecycle and password login (mirrors the local-account subset of
//! `octop.infra.users.manager.UserManager`).
//!
//! Not ported here: SSO/OIDC/LDAP resolution, role-template sync helpers,
//! resource-policy writers, virtual-key/agent store purges on delete, and the
//! in-memory user cache (Rust reads rows on demand; rows are the source of truth).

use crate::auth::tokens::{self, SignOptions, TokenError};
use crate::config::OctopConfig;
use crate::crypto::now_ts;
use crate::db::Database;
use crate::errors::OctopError;
use crate::errors_codes as codes;
use crate::locale;
use crate::users::email;
use crate::users::identity::{User, ROLE_ADMIN};
use crate::users::password;
use crate::users::permissions::{self, py_repr_str};
use crate::users::repo::{self, NewUser, UserRepo, UserRow};
use std::fmt::Display;

fn db_err(e: impl Display) -> OctopError {
    OctopError::new(codes::INTERNAL_ERROR, e.to_string())
}

/// `is_single_path_segment` from `octop.infra.utils.paths`.
pub fn is_single_path_segment(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." {
        return false;
    }
    !name.contains('/') && !name.contains('\\') && !name.contains('\0')
}

fn login_locked_error(retry_after: i64) -> OctopError {
    let minutes = ((retry_after + 59) / 60).max(1);
    let mut details = serde_json::Map::new();
    details.insert("retry_after_seconds".into(), serde_json::json!(retry_after));
    details.insert("minutes".into(), serde_json::json!(minutes));
    OctopError::new(codes::LOGIN_LOCKED, "account temporarily locked").with_details(details)
}

/// Build a `User` from a row the way `UserManager._cached_or_row_user` does.
pub fn user_from_row(row: &UserRow) -> User {
    User {
        id: row.id,
        username: row.username.clone(),
        role: row.role.clone(),
        display_name: row.display_name.clone(),
        locale: locale::normalize_locale(Some(&row.locale))
            .as_str()
            .to_string(),
        permissions: row.permissions.clone(),
    }
}

/// Inputs for [`UserManager::create`] (subset of the Python keyword arguments).
#[derive(Debug, Clone)]
pub struct CreateUser {
    pub username: String,
    pub password: Option<String>,
    pub role: String,
    pub display_name: Option<String>,
    pub locale: Option<String>,
    pub permissions: Vec<String>,
    pub email: Option<String>,
    pub role_name: Option<String>,
}

pub struct UserManager<'a> {
    db: &'a Database,
    max_attempts: i64,
    lockout_seconds: i64,
}

impl<'a> UserManager<'a> {
    pub fn new(db: &'a Database, config: &OctopConfig) -> Self {
        UserManager {
            db,
            max_attempts: config.login_max_attempts.max(1),
            lockout_seconds: config.login_lockout_seconds.max(60),
        }
    }

    pub fn repo(&self) -> UserRepo<'a> {
        UserRepo::new(self.db)
    }

    pub fn db(&self) -> &'a Database {
        self.db
    }

    // ----- CRUD -----

    pub fn create(&self, new: CreateUser) -> Result<User, OctopError> {
        if new.username.is_empty() {
            return Err(OctopError::new(
                codes::USERNAME_TAKEN,
                "username must not be empty",
            ));
        }
        if !is_single_path_segment(&new.username) {
            return Err(OctopError::with_status(
                codes::SLASH_BAD_ARGS,
                "username must be a single directory name",
                400,
            ));
        }
        let loc = locale::normalize_locale(new.locale.as_deref())
            .as_str()
            .to_string();
        let password = new.password.unwrap_or_default();
        if password.is_empty() {
            return Err(OctopError::new(
                codes::PASSWORD_TOO_WEAK,
                "password is required",
            ));
        }
        password::validate_password_policy(&password, None)?;
        let password_hash = password::hash_password(&password)
            .map_err(|e| OctopError::new(codes::PASSWORD_TOO_WEAK, e))?;
        let keys = permissions::validate_permission_keys(&new.permissions)
            .map_err(|e| OctopError::with_status(codes::FORBIDDEN, e, 400))?;
        let normalized_email = email::parse_optional_email(new.email.as_deref(), true)?;
        let repo = self.repo();
        if repo
            .get_by_username(&new.username)
            .map_err(db_err)?
            .is_some()
        {
            return Err(OctopError::new(
                codes::USERNAME_TAKEN,
                format!("username {} already exists", py_repr_str(&new.username)),
            ));
        }
        if let Some(em) = &normalized_email {
            if repo.get_by_email(em).map_err(db_err)?.is_some() {
                return Err(OctopError::new(
                    codes::EMAIL_TAKEN,
                    format!("email {} already exists", py_repr_str(em)),
                ));
            }
        }
        let row = NewUser {
            username: &new.username,
            password_hash: Some(&password_hash),
            role: &new.role,
            display_name: new.display_name.as_deref(),
            locale: &loc,
            email: normalized_email.as_deref(),
            sso_provider_id: None,
            sso_subject: None,
            permissions: &keys,
            role_name: new.role_name.as_deref(),
        };
        let uid = match repo.create(&row) {
            Ok(id) => id,
            Err(e) => {
                let text = e.to_string().to_lowercase();
                if text.contains("unique") && normalized_email.is_some() {
                    return Err(OctopError::new(
                        codes::EMAIL_TAKEN,
                        format!(
                            "email {} already exists",
                            py_repr_str(normalized_email.as_deref().unwrap_or(""))
                        ),
                    ));
                }
                return Err(db_err(e));
            }
        };
        Ok(User {
            id: uid,
            username: new.username,
            role: new.role,
            display_name: new.display_name,
            locale: loc,
            permissions: keys,
        })
    }

    /// Raw row for admin reads (includes disabled flag and password hash).
    pub fn get_row(&self, user_id: i64) -> Result<Option<UserRow>, OctopError> {
        self.repo().get(user_id).map_err(db_err)
    }

    pub fn get_row_by_username(&self, username: &str) -> Result<Option<UserRow>, OctopError> {
        self.repo().get_by_username(username).map_err(db_err)
    }

    pub fn list_all(&self, include_disabled: bool) -> Result<Vec<UserRow>, OctopError> {
        self.repo().list(include_disabled).map_err(db_err)
    }

    pub fn get_by_id(&self, user_id: i64) -> Result<Option<User>, OctopError> {
        Ok(self
            .repo()
            .get(user_id)
            .map_err(db_err)?
            .filter(|row| row.disabled == 0)
            .map(|row| user_from_row(&row)))
    }

    pub fn count(&self) -> Result<i64, OctopError> {
        self.repo().count().map_err(db_err)
    }

    // ----- auth -----

    fn row_by_identifier(&self, identifier: &str) -> Result<Option<UserRow>, OctopError> {
        let text = identifier.trim();
        if text.is_empty() {
            return Ok(None);
        }
        let repo = self.repo();
        if let Some(row) = repo.get_by_username(text).map_err(db_err)? {
            return Ok(Some(row));
        }
        if let Some(em) = email::normalize_email(Some(text)) {
            return repo.get_by_email(&em).map_err(db_err);
        }
        Ok(None)
    }

    /// Raise `LOGIN_LOCKED` when the identifier belongs to a locked account.
    pub fn raise_if_login_locked(&self, username: &str) -> Result<(), OctopError> {
        let identifier = username.trim();
        if identifier.is_empty() {
            return Ok(());
        }
        let Some(row) = self.row_by_identifier(identifier)? else {
            return Ok(());
        };
        let now = now_ts();
        let locked_until = row.login_locked_until;
        if locked_until > now {
            return Err(login_locked_error(locked_until - now));
        }
        Ok(())
    }

    /// Verify username (or email) + password with brute-force lockout.
    ///
    /// Returns `Ok(None)` for unknown/disabled/passwordless accounts and wrong
    /// passwords that did not trigger a lockout.
    pub fn authenticate(&self, username: &str, password: &str) -> Result<Option<User>, OctopError> {
        let Some(row) = self.row_by_identifier(username)? else {
            return Ok(None);
        };
        let now = now_ts();
        if row.disabled != 0 {
            return Ok(None);
        }
        let Some(hash) = row.password_hash.as_deref() else {
            return Ok(None);
        };
        if hash.is_empty() {
            return Ok(None);
        }
        let locked_until = row.login_locked_until;
        if locked_until > now {
            return Err(login_locked_error(locked_until - now));
        }
        if !password::verify_password(password, hash) {
            let retry_after = self
                .repo()
                .record_failed_login(row.id, self.max_attempts, self.lockout_seconds, now)
                .map_err(db_err)?;
            let _ = repo::write_audit(
                self.db,
                Some(&row.username),
                "auth.failed",
                Some(&row.username),
            );
            if retry_after > 0 {
                return Err(login_locked_error(retry_after));
            }
            return Ok(None);
        }
        self.repo().clear_login_lockout(row.id).map_err(db_err)?;
        let user = user_from_row(&row);
        self.repo().touch_last_login(row.id).map_err(db_err)?;
        let _ = repo::write_audit(self.db, Some(&row.username), "auth.login", None);
        Ok(Some(user))
    }

    /// Sign an access token for `user` with the current MFA/password versions.
    pub fn mint_access_token(
        &self,
        user: &User,
        secret: &[u8],
        ttl_seconds: i64,
    ) -> Result<String, OctopError> {
        let row = self.repo().get(user.id).map_err(db_err)?;
        let (mfa_version, password_version) = match row {
            Some(r) => (r.mfa_version, r.password_version),
            None => (0, 0),
        };
        let opts = SignOptions {
            sub: user.id,
            uname: &user.username,
            role: &user.role,
            purpose: tokens::PURPOSE_ACCESS,
            ttl_seconds,
            mfa_version,
            password_version,
            amr: None,
            jti: None,
            agent_id: None,
        };
        tokens::sign_token(secret, &opts).map_err(|e: TokenError| match e {
            TokenError::Value(m) => OctopError::new(codes::INTERNAL_ERROR, m),
            other => OctopError::new(codes::INTERNAL_ERROR, other.to_string()),
        })
    }

    pub fn change_password(&self, username: &str, old: &str, new: &str) -> Result<(), OctopError> {
        let Some(row) = self.repo().get_by_username(username).map_err(db_err)? else {
            return Err(OctopError::new(
                codes::AUTH_FAILED,
                "current password incorrect",
            ));
        };
        let Some(hash) = row.password_hash.as_deref() else {
            return Err(OctopError::new(
                codes::PASSWORD_NOT_SET,
                "this account has no local password to change",
            ));
        };
        if !password::verify_password(old, hash) {
            return Err(OctopError::new(
                codes::AUTH_FAILED,
                "current password incorrect",
            ));
        }
        password::validate_password_policy(new, Some(old))?;
        let new_hash = password::hash_password(new)
            .map_err(|e| OctopError::new(codes::PASSWORD_TOO_WEAK, e))?;
        self.repo()
            .set_password_hash(row.id, &new_hash)
            .map_err(db_err)?;
        self.repo().clear_login_lockout(row.id).map_err(db_err)?;
        let _ = repo::write_audit(
            self.db,
            Some(username),
            "user.password_changed",
            Some(username),
        );
        Ok(())
    }

    /// Admin-driven reset (no old-password check).
    pub fn reset_password(&self, username: &str, new: &str) -> Result<(), OctopError> {
        let Some(row) = self.repo().get_by_username(username).map_err(db_err)? else {
            return Err(OctopError::new(codes::NOT_FOUND, "user not found"));
        };
        password::validate_password_policy(new, None)?;
        let new_hash = password::hash_password(new)
            .map_err(|e| OctopError::new(codes::PASSWORD_TOO_WEAK, e))?;
        self.repo()
            .set_password_hash(row.id, &new_hash)
            .map_err(db_err)?;
        Ok(())
    }

    // ----- profile / admin mutations -----

    pub fn set_permissions(&self, username: &str, perms: &[String]) -> Result<User, OctopError> {
        let Some(row) = self.repo().get_by_username(username).map_err(db_err)? else {
            return Err(OctopError::new(codes::NOT_FOUND, "user not found"));
        };
        self.repo().set_permissions(row.id, perms).map_err(db_err)?;
        let mut user = user_from_row(&row);
        user.permissions = perms.to_vec();
        Ok(user)
    }

    pub fn set_role(&self, username: &str, role: &str) -> Result<User, OctopError> {
        let Some(row) = self.repo().get_by_username(username).map_err(db_err)? else {
            return Err(OctopError::new(codes::NOT_FOUND, "user not found"));
        };
        self.repo().set_role(row.id, role).map_err(db_err)?;
        let mut user = user_from_row(&row);
        user.role = role.to_string();
        Ok(user)
    }

    pub fn set_role_name(&self, user_id: i64, role_name: Option<&str>) -> Result<(), OctopError> {
        self.repo()
            .set_role_name(user_id, role_name)
            .map_err(db_err)
    }

    pub fn set_display_name(
        &self,
        username: &str,
        display_name: Option<&str>,
    ) -> Result<(), OctopError> {
        let Some(row) = self.repo().get_by_username(username).map_err(db_err)? else {
            return Err(OctopError::new(codes::NOT_FOUND, "user not found"));
        };
        self.repo()
            .set_display_name(row.id, display_name)
            .map_err(db_err)
    }

    pub fn set_email(&self, username: &str, email_raw: Option<&str>) -> Result<(), OctopError> {
        let Some(row) = self.repo().get_by_username(username).map_err(db_err)? else {
            return Err(OctopError::new(codes::NOT_FOUND, "user not found"));
        };
        let normalized = email::parse_optional_email(email_raw, true)?;
        if let Some(em) = &normalized {
            if let Some(owner) = self.repo().get_by_email(em).map_err(db_err)? {
                if owner.id != row.id {
                    return Err(OctopError::new(
                        codes::EMAIL_TAKEN,
                        format!("email {} already exists", py_repr_str(em)),
                    ));
                }
            }
        }
        match self.repo().set_email(row.id, normalized.as_deref()) {
            Ok(()) => {}
            Err(e) => {
                let text = e.to_string().to_lowercase();
                if text.contains("unique") && normalized.is_some() {
                    return Err(OctopError::new(
                        codes::EMAIL_TAKEN,
                        format!(
                            "email {} already exists",
                            py_repr_str(normalized.as_deref().unwrap_or(""))
                        ),
                    ));
                }
                return Err(db_err(e));
            }
        }
        let _ = repo::write_audit(self.db, Some("_admin"), "user.set_email", Some(username));
        Ok(())
    }

    pub fn set_locale(&self, username: &str, locale_raw: &str) -> Result<(), OctopError> {
        let Some(row) = self.repo().get_by_username(username).map_err(db_err)? else {
            return Err(OctopError::new(codes::NOT_FOUND, "user not found"));
        };
        let loc = locale::normalize_locale(Some(locale_raw)).as_str();
        self.repo().set_locale(row.id, loc).map_err(db_err)
    }

    pub fn disable(&self, username: &str) -> Result<(), OctopError> {
        let Some(row) = self.repo().get_by_username(username).map_err(db_err)? else {
            return Err(OctopError::new(codes::NOT_FOUND, "user not found"));
        };
        self.repo().set_disabled(row.id, true).map_err(db_err)?;
        let _ = repo::write_audit(self.db, Some("_admin"), "user.disable", Some(username));
        Ok(())
    }

    pub fn enable(&self, username: &str) -> Result<(), OctopError> {
        let Some(row) = self.repo().get_by_username(username).map_err(db_err)? else {
            return Err(OctopError::new(codes::NOT_FOUND, "user not found"));
        };
        self.repo().set_disabled(row.id, false).map_err(db_err)?;
        let _ = repo::write_audit(self.db, Some("_admin"), "user.enable", Some(username));
        Ok(())
    }

    pub fn unlock_login(&self, username: &str) -> Result<(), OctopError> {
        let Some(row) = self.repo().get_by_username(username).map_err(db_err)? else {
            return Err(OctopError::new(codes::NOT_FOUND, "user not found"));
        };
        self.repo().clear_login_lockout(row.id).map_err(db_err)?;
        let _ = repo::write_audit(self.db, Some("_admin"), "user.unlock_login", Some(username));
        Ok(())
    }

    /// Delete the user row and write the audit event.
    ///
    /// Upstream also removes owned agent workspaces, checkpoints and uploaded
    /// files; those stores are outside this slice.
    pub fn remove(&self, username: &str) -> Result<(), OctopError> {
        let Some(row) = self.repo().get_by_username(username).map_err(db_err)? else {
            return Err(OctopError::new(codes::NOT_FOUND, "user not found"));
        };
        self.repo().delete(row.id).map_err(db_err)?;
        let _ = repo::write_audit(self.db, Some("_admin"), "user.delete", Some(username));
        Ok(())
    }

    /// Has a verified TOTP secret or at least one passkey.
    pub fn has_verified_mfa(&self, user_id: i64) -> Result<bool, OctopError> {
        self.db
            .with_conn(|conn| {
                let totp: Option<i64> = conn
                    .query_row(
                        "SELECT 1 FROM user_totp WHERE user_id = ?1 AND verified_at IS NOT NULL LIMIT 1",
                        rusqlite::params![user_id],
                        |r| r.get(0),
                    )
                    .ok();
                if totp.is_some() {
                    return Ok(true);
                }
                let passkeys: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM user_webauthn_credentials WHERE user_id = ?1",
                    rusqlite::params![user_id],
                    |r| r.get(0),
                )?;
                Ok(passkeys > 0)
            })
            .map_err(db_err)
    }
}

/// Username reserved for `ROLE_ADMIN` checks in the API layer.
pub fn is_admin_role(role: &str) -> bool {
    role == ROLE_ADMIN
}
