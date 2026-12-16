//! Port of `octop.infra.auth.sso.crypto`: Fernet encryption for SSO secrets.

use crate::crypto::fernet::{decrypt_str, encrypt_str, FernetError, PURPOSE_SSO};
use crate::crypto::secrets_store::SecretStore;

/// Encrypt an SSO secret using the installation-specific Fernet key.
pub fn encrypt_secret(
    secret_repo: &dyn SecretStore,
    plain: &str,
) -> Result<Vec<u8>, FernetError> {
    encrypt_str(secret_repo, PURPOSE_SSO, plain)
}

/// Decrypt an SSO secret using the installation-specific Fernet key.
pub fn decrypt_secret(
    secret_repo: &dyn SecretStore,
    encrypted: &[u8],
) -> Result<String, FernetError> {
    decrypt_str(secret_repo, PURPOSE_SSO, encrypted)
}
