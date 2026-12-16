//! Port of the pure helpers under `octop.infra.auth.sso`:
//!
//! | Rust            | Python                                |
//! |-----------------|---------------------------------------|
//! | `pkce`          | `octop.infra.auth.sso.pkce`           |
//! | `redirect_after`| `octop.infra.auth.sso.redirect_after` |
//! | `public_base`   | `octop.infra.auth.sso.public_base`    |
//! | `crypto`        | `octop.infra.auth.sso.crypto`         |
//! | `discovery`     | `octop.infra.auth.sso.discovery`      |

pub mod crypto;
pub mod discovery;
pub mod pkce;
pub mod public_base;
pub mod redirect_after;
