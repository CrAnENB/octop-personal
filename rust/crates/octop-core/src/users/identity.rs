//! User identity primitives (mirrors `octop.infra.users.identity`).

pub const ROLE_ADMIN: &str = "admin";
pub const ROLE_USER: &str = "user";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub id: i64,
    pub username: String,
    /// Role-template public id: `admin` | `user` | custom ULID.
    pub role: String,
    pub display_name: Option<String>,
    pub locale: String,
    pub permissions: Vec<String>,
}

impl User {
    pub fn label(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.username)
    }

    pub fn is_admin(&self) -> bool {
        self.role == ROLE_ADMIN
    }
}
