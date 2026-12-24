use super::OAuthClientKind;
use super::error::{CredentialError, CredentialErrorCode};
use super::stored::StoredCodexCredentials;
use super::wire::validate_local_account_id;
use crate::accounts::SecretBackend;
use std::sync::Arc;

mod siwc;

const SIWC_ROTATION_SUFFIX: &str = "siwc-rotation";
const OAUTH_ROTATION_SUFFIX: &str = "oauth-rotation";

pub struct TokenRotationBackup(Vec<(String, String)>);

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenRotation {
    before: String,
    after: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_siwc: Option<super::super::oauth::siwc::PendingSiwcRefresh>,
}

impl TokenRotation {
    fn replacement(
        &self,
        current: &StoredCodexCredentials,
    ) -> Result<StoredCodexCredentials, CredentialError> {
        let after = self.after.as_deref().ok_or_else(|| CredentialError::new(
            CredentialErrorCode::RotationOutcomeUnknown,
            "token rotation outcome is unknown; sign in again without reusing the old refresh token",
        ))?;
        let after =
            StoredCodexCredentials::from_secret_json(after).map_err(|_| rotation_invalid())?;
        if !current.matches_account_binding(&after)
            || after.generation() != current.generation().saturating_add(1)
            || !current.matches_siwc_registration_identity(after.siwc_registration())
        {
            return Err(rotation_invalid());
        }
        // Restore authorization without replacing newer local settings.
        current
            .with_token_set(&after.to_token_set()?)?
            .with_siwc_registration(after.siwc_registration().cloned())
    }
}

pub struct CredentialStore<B> {
    backend: Arc<B>,
}

impl<B> Clone for CredentialStore<B> {
    fn clone(&self) -> Self {
        Self {
            backend: self.backend.clone(),
        }
    }
}

impl<B: SecretBackend> CredentialStore<B> {
    pub fn checkpoint_token_rotation(
        &self,
        before: &StoredCodexCredentials,
        after: Option<&StoredCodexCredentials>,
    ) -> Result<(), CredentialError> {
        let checkpoint = TokenRotation {
            before: before.to_secret_json()?,
            after: after
                .map(StoredCodexCredentials::to_secret_json)
                .transpose()?,
            pending_siwc: None,
        };
        self.write_token_rotation(before, checkpoint)
    }

    fn write_token_rotation(
        &self,
        before: &StoredCodexCredentials,
        checkpoint: TokenRotation,
    ) -> Result<(), CredentialError> {
        let reference = rotation_secret_ref(before)?;
        let encoded = serde_json::to_string(&checkpoint).map_err(|_| rotation_invalid())?;
        self.backend
            .save(&reference, &encoded)
            .map_err(|_| rotation_storage_error())?;
        if self
            .backend
            .load(&reference)
            .map_err(|_| rotation_storage_error())?
            .as_deref()
            != Some(&encoded)
        {
            return Err(rotation_storage_error());
        }
        Ok(())
    }

    pub fn clear_token_rotation(&self, account_id: &str) -> Result<(), CredentialError> {
        for reference in rotation_secret_refs(account_id)? {
            if self
                .backend
                .load(&reference)
                .map_err(|_| rotation_storage_error())?
                .is_some()
            {
                self.backend
                    .delete(&reference)
                    .map_err(|_| rotation_storage_error())?;
            }
        }
        Ok(())
    }

    /// A persisted bearer invalidation is not a successful refresh. Reconcile
    /// BPS against the actual stored grant while still holding the account lock.
    pub(in crate::providers::chatgpt::connector) fn finish_token_persistence(
        &self,
        stored: &StoredCodexCredentials,
    ) -> Result<(), CredentialError> {
        if stored.oauth_client_kind() == OAuthClientKind::ExcelBps {
            // Loading retires only a superseded checkpoint, not an active one.
            self.load_token_rotation(stored).map(|_| ())
        } else {
            self.clear_token_rotation(stored.local_account_id())
        }
    }

    /// Keep the account credential lock held through deletion and any rollback.
    pub fn has_token_rotation(&self, account_id: &str) -> Result<bool, CredentialError> {
        for reference in rotation_secret_refs(account_id)? {
            if self
                .backend
                .load(&reference)
                .map_err(|_| rotation_storage_error())?
                .map(zeroize::Zeroizing::new)
                .is_some()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Keep the account credential lock held through deletion and any rollback.
    pub fn backup_token_rotation(
        &self,
        account_id: &str,
    ) -> Result<TokenRotationBackup, CredentialError> {
        let mut saved = Vec::new();
        for reference in rotation_secret_refs(account_id)? {
            if let Some(value) = self
                .backend
                .load(&reference)
                .map_err(|_| rotation_storage_error())?
            {
                saved.push((reference, value));
            }
        }
        Ok(TokenRotationBackup(saved))
    }

    pub fn restore_token_rotation(
        &self,
        backup: &TokenRotationBackup,
    ) -> Result<(), CredentialError> {
        for (reference, value) in &backup.0 {
            self.backend.save(reference, value).map_err(|_| {
                CredentialError::new(
                    CredentialErrorCode::SecretStoreUnavailable,
                    "failed to restore token rotation checkpoint",
                )
            })?;
        }
        Ok(())
    }

    fn load_token_rotation(
        &self,
        current: &StoredCodexCredentials,
    ) -> Result<Option<TokenRotation>, CredentialError> {
        let reference = rotation_secret_ref(current)?;
        let Some(encoded) = self
            .backend
            .load(&reference)
            .map_err(|_| rotation_storage_error())?
        else {
            return Ok(None);
        };
        if encoded.len() > 2 * super::wire::MAX_SECRET_JSON_BYTES + 4096 {
            return Err(rotation_invalid());
        }
        let checkpoint: TokenRotation =
            serde_json::from_str(&encoded).map_err(|_| rotation_invalid())?;
        if checkpoint.after.is_some() && checkpoint.pending_siwc.is_some() {
            return Err(rotation_invalid());
        }
        let before = StoredCodexCredentials::from_secret_json(&checkpoint.before)
            .map_err(|_| rotation_invalid())?;
        if current.local_account_id() != before.local_account_id() {
            return Err(rotation_invalid());
        }
        if !current.matches_refresh_grant(&before) {
            if current.generation() <= before.generation() {
                return Err(rotation_invalid());
            }
            // A 401 can advance the local version and expire access without
            // replacing either token. It must not re-enable a spent grant.
            if current.oauth_client_kind() == OAuthClientKind::ExcelBps
                && current.matches_account_binding(&before)
                && current.access_token() == before.access_token()
                && current.refresh_token() == before.refresh_token()
                && checkpoint.after.is_none()
            {
                return Ok(Some(checkpoint));
            }
            // A newer login or a completed primary write wins over this checkpoint.
            self.clear_token_rotation(current.local_account_id())?;
            return Ok(None);
        }
        Ok(Some(checkpoint))
    }

    pub fn recover_token_rotation(
        &self,
        current: &StoredCodexCredentials,
    ) -> Result<Option<StoredCodexCredentials>, CredentialError> {
        let Some(checkpoint) = self.load_token_rotation(current)? else {
            return Ok(None);
        };
        let after = checkpoint.replacement(current)?;
        self.save(&after)?;
        if !self
            .require(current.local_account_id())?
            .matches_snapshot(&after)
        {
            return Err(rotation_storage_error());
        }
        self.clear_token_rotation(current.local_account_id())?;
        Ok(Some(after))
    }
    pub fn new(backend: Arc<B>) -> Self {
        Self { backend }
    }

    pub fn from_backend(backend: B) -> Self {
        Self::new(Arc::new(backend))
    }

    pub fn save(&self, credentials: &StoredCodexCredentials) -> Result<(), CredentialError> {
        let secret_ref = credential_secret_ref(credentials.local_account_id())?;
        let secret_json = credentials.to_secret_json()?;
        self.backend.save(&secret_ref, &secret_json).map_err(|_| {
            CredentialError::new(
                CredentialErrorCode::SecretStoreUnavailable,
                "failed to save ChatGPT credentials",
            )
        })
    }

    pub fn load(
        &self,
        local_account_id: &str,
    ) -> Result<Option<StoredCodexCredentials>, CredentialError> {
        let secret_ref = credential_secret_ref(local_account_id)?;
        let Some(secret_json) = self.backend.load(&secret_ref).map_err(|_| {
            CredentialError::new(
                CredentialErrorCode::SecretStoreUnavailable,
                "failed to load ChatGPT credentials",
            )
        })?
        else {
            return Ok(None);
        };
        let credentials = StoredCodexCredentials::from_secret_json(&secret_json)?;
        if credentials.local_account_id() != local_account_id {
            return Err(CredentialError::new(
                CredentialErrorCode::InvalidIdentity,
                "stored ChatGPT credential identity does not match",
            ));
        }
        Ok(Some(credentials))
    }

    pub fn require(
        &self,
        local_account_id: &str,
    ) -> Result<StoredCodexCredentials, CredentialError> {
        self.load(local_account_id)?.ok_or_else(|| {
            CredentialError::new(
                CredentialErrorCode::SecretMissing,
                "stored ChatGPT credentials are missing",
            )
        })
    }

    pub fn delete(&self, local_account_id: &str) -> Result<(), CredentialError> {
        let secret_ref = credential_secret_ref(local_account_id)?;
        self.backend.delete(&secret_ref).map_err(|_| {
            CredentialError::new(
                CredentialErrorCode::SecretStoreUnavailable,
                "failed to delete ChatGPT credentials",
            )
        })?;
        self.clear_token_rotation(local_account_id)
    }
}

fn rotation_storage_error() -> CredentialError {
    CredentialError::new(
        CredentialErrorCode::SecretStoreUnavailable,
        "token rotation storage is unavailable; the recovery checkpoint was retained",
    )
}

fn rotation_invalid() -> CredentialError {
    CredentialError::new(
        CredentialErrorCode::RotationCheckpointInvalid,
        "token rotation checkpoint is invalid; sign in again without reusing the old refresh token",
    )
}

fn rotation_secret_ref(credentials: &StoredCodexCredentials) -> Result<String, CredentialError> {
    // Keep existing SIWC checkpoints readable; native OAuth uses its own key.
    let suffix = if credentials.siwc_registration().is_some() {
        SIWC_ROTATION_SUFFIX
    } else {
        OAUTH_ROTATION_SUFFIX
    };
    Ok(format!(
        "{}:{suffix}",
        credential_secret_ref(credentials.local_account_id())?
    ))
}

fn rotation_secret_refs(account_id: &str) -> Result<[String; 2], CredentialError> {
    let primary = credential_secret_ref(account_id)?;
    Ok([SIWC_ROTATION_SUFFIX, OAUTH_ROTATION_SUFFIX].map(|suffix| format!("{primary}:{suffix}")))
}

pub fn credential_secret_ref(local_account_id: &str) -> Result<String, CredentialError> {
    validate_local_account_id(local_account_id)?;
    Ok(format!("account:codex:{local_account_id}"))
}
