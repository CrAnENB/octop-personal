//! User management business layer.
//!
//! | Rust module   | Python                                  |
//! |---------------|-----------------------------------------|
//! | `identity`    | `octop.infra.users.identity`            |
//! | `password`    | `octop.infra.users.password`            |
//! | `email`       | `octop.infra.users.email`               |
//! | `permissions` | `octop.infra.users.permissions`         |
//! | `policies`    | `octop.infra.users.resource_policy` (read side) |
//! | `repo`        | `octop.infra.db.repos.users` + `audit`  |
//! | `manager`     | `octop.infra.users.manager` (local accounts) |

pub mod email;
pub mod groups;
pub mod identity;
pub mod manager;
pub mod password;
pub mod permissions;
pub mod policies;
pub mod preferences;
pub mod repo;
pub mod roles;
