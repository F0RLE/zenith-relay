mod error;
mod store;
mod stored;
mod totp;
mod wire;

use super::oauth::OAuthClientKind;
use crate::accounts::AccountRecord;
pub use error::{CredentialError, CredentialErrorCode, bearer_authorization};
pub use store::{CredentialStore, TokenRotationBackup, credential_secret_ref};
pub use stored::{CredentialRefresh, StoredCodexCredentials};
pub use totp::totp_code;

/// Start a new credential generation above both durable snapshots.
pub fn next_credential_generation(
    account: Option<&AccountRecord>,
    credentials: Option<&StoredCodexCredentials>,
) -> u64 {
    account
        .map_or(0, |account| account.token_generation)
        .max(credentials.map_or(0, StoredCodexCredentials::generation))
        .saturating_add(1)
}

const PLAN_PERMISSION_REQUIRED: &str =
    "ChatGPT plan use is disabled. Sign in again to authorize plan usage.";

pub fn require_plan_permission(credentials: &StoredCodexCredentials) -> Result<(), &'static str> {
    if credentials.oauth_client_kind() == OAuthClientKind::Siwc
        && !credentials
            .siwc_registration()
            .is_some_and(|registration| registration.plan_use_enabled())
    {
        return Err(PLAN_PERMISSION_REQUIRED);
    }
    Ok(())
}

pub fn validate_pool_account(
    credentials: &StoredCodexCredentials,
    image_pool_enabled: bool,
) -> Result<(), &'static str> {
    validate_pool_credential_permission(
        credentials.oauth_client_kind(),
        require_plan_permission(credentials).is_ok(),
        image_pool_enabled,
    )
}

/// The same decision can use the redacted facts of a stored credential.
pub fn validate_pool_credential_permission(
    oauth_client_kind: OAuthClientKind,
    plan_use_enabled: bool,
    image_pool_enabled: bool,
) -> Result<(), &'static str> {
    if oauth_client_kind == OAuthClientKind::Codex && !image_pool_enabled {
        return Err(
            "Enable this Codex connection explicitly for image generation before adding it to the pool.",
        );
    }
    plan_use_enabled
        .then_some(())
        .ok_or(PLAN_PERMISSION_REQUIRED)
}

#[cfg(test)]
mod tests;
