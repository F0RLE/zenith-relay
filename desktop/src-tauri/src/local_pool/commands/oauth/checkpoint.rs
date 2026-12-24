use crate::local_pool::{
    accounts::{
        NativeSecretBackend,
        credentials::{CredentialError, StoredCodexCredentials},
        import_session::SecretBackend,
        oauth::{CodexOAuthClient, OAuthClientKind, OAuthTokenSet},
        oauth_flow::callback_secret_ref,
        oauth_flow::{
            OAuthFlowEventSink, OAuthFlowManager, OAuthFlowProgress, OAuthFlowStage,
            OAuthFlowStatus,
        },
        records::{self},
    },
    error::{ErrorCode, LocalPoolError, Result as LocalResult},
    models::LocalAccountRecord,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;

use zenith_relay_core::ProxyConfig;

use super::flow::{flow_error, oauth_error};

pub(super) const COMPLETION_CHECKPOINT_VERSION: u32 = 1;
const MAX_COMPLETION_CHECKPOINT_BYTES: usize = 256 * 1024;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct DeviceBinding {
    target: Option<crate::local_pool::store::AccountRefreshFence>,
    proxy_digest: Option<[u8; 32]>,
    started_at_ms: u64,
}

impl DeviceBinding {
    pub(super) fn new(
        target: Option<crate::local_pool::store::AccountRefreshFence>,
        proxy: Option<&ProxyConfig>,
        started_at_ms: u64,
    ) -> Self {
        Self {
            target,
            proxy_digest: Self::digest(proxy),
            started_at_ms,
        }
    }

    fn digest(proxy: Option<&ProxyConfig>) -> Option<[u8; 32]> {
        proxy.map(|p| Sha256::digest(p.transport_url().as_bytes()).into())
    }

    pub(super) fn matches(&self, target: Option<&str>, proxy: Option<&ProxyConfig>) -> bool {
        self.target.as_ref().map(|f| f.account_id.as_str()) == target
            && self.proxy_digest == Self::digest(proxy)
    }

    pub(super) fn check_current(
        &self,
        state: &crate::local_pool::state::DesktopState,
        previous: Option<&StoredCodexCredentials>,
    ) -> LocalResult<()> {
        if let Some(fence) = &self.target {
            state.store()?.ensure_account_refresh_current(fence)?;
        }
        if previous.is_some_and(|prior| prior.issued_at_ms() >= self.started_at_ms) {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "Newer authorization already saved",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct OAuthCompletionCheckpoint {
    pub(super) version: u32,
    pub(super) login_id: String,
    #[serde(default)]
    pub(super) client_kind: OAuthClientKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) device_binding: Option<DeviceBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) siwc: Option<crate::local_pool::accounts::oauth::siwc::SiwcRegistration>,
    pub(super) access_token: String,
    pub(super) refresh_token: Option<String>,
    pub(super) id_token: Option<String>,
    pub(super) expires_at_ms: Option<u64>,
    pub(super) issued_at_ms: u64,
    pub(super) email: Option<String>,
    pub(super) provider_account_id: String,
    pub(super) provider_user_id: Option<String>,
    pub(super) plan_type: Option<String>,
    #[serde(default)]
    pub(super) subscription_active_until_ms: Option<u64>,
    pub(super) account_is_fedramp: bool,
}

impl OAuthCompletionCheckpoint {
    pub(super) fn from_tokens(
        login_id: &str,
        client_kind: OAuthClientKind,
        tokens: OAuthTokenSet,
        issued_at_ms: u64,
    ) -> LocalResult<Self> {
        client_kind
            .validate_token_hints(
                tokens.id_token(),
                (!tokens.access_token().is_empty()).then_some(tokens.access_token()),
            )
            .map_err(|message| LocalPoolError::new(ErrorCode::InvalidState, message))?;
        let claims = tokens
            .identity_claims()
            .map_err(oauth_error)?
            .ok_or_else(|| {
                LocalPoolError::new(
                    ErrorCode::InvalidState,
                    "OAuth response did not contain identity claims",
                )
            })?;
        let provider_account_id = claims
            .account_id()
            .map(str::trim)
            .filter(|account_id| !account_id.is_empty())
            .ok_or_else(|| {
                LocalPoolError::new(
                    ErrorCode::InvalidState,
                    "OAuth response did not contain a ChatGPT account id",
                )
            })?
            .to_string();
        let checkpoint = Self {
            version: COMPLETION_CHECKPOINT_VERSION,
            login_id: login_id.to_string(),
            client_kind,
            device_binding: None,
            siwc: tokens.siwc_registration().cloned(),
            access_token: tokens.access_token().to_string(),
            refresh_token: tokens.refresh_token().map(str::to_string),
            id_token: tokens.id_token().map(str::to_string),
            expires_at_ms: tokens.expires_at_ms(),
            issued_at_ms,
            email: claims.email().map(str::to_string),
            provider_account_id,
            provider_user_id: claims.user_id().map(str::to_string),
            plan_type: claims.plan_type().map(str::to_string),
            subscription_active_until_ms: claims.subscription_active_until_ms(),
            account_is_fedramp: claims.account_is_fedramp(),
        };
        checkpoint.validate(login_id)?;
        Ok(checkpoint)
    }

    fn validate(&self, expected_login_id: &str) -> LocalResult<()> {
        if self.version != COMPLETION_CHECKPOINT_VERSION
            || self.login_id != expected_login_id
            || self.issued_at_ms == 0
            || self.device_binding.as_ref().is_some_and(|binding| {
                self.client_kind != OAuthClientKind::Codex
                    || binding.started_at_ms == 0
                    || binding.started_at_ms > self.issued_at_ms
            })
            || self.id_token.is_none()
        {
            return Err(invalid_completion_checkpoint());
        }
        self.to_credentials("oauth_checkpoint", 1)
            .map(|_| ())
            .map_err(|_| invalid_completion_checkpoint())
    }

    pub(super) fn to_credentials(
        &self,
        local_account_id: &str,
        generation: u64,
    ) -> Result<StoredCodexCredentials, CredentialError> {
        if self.client_kind == OAuthClientKind::Siwc && self.access_token.is_empty() {
            let invalid = || CredentialError {
                code: crate::local_pool::accounts::credentials::CredentialErrorCode::InvalidSecret,
                message: "SIWC identity-only completion is invalid".into(),
            };
            let registration = self.siwc.clone().ok_or_else(invalid)?;
            if self.refresh_token.is_some()
                || self.expires_at_ms.is_some()
                || self.provider_account_id != registration.identity_key()
                || self.provider_user_id.as_deref() != Some(registration.subject.as_str())
                || self.account_is_fedramp
            {
                return Err(invalid());
            }
            return StoredCodexCredentials::new_siwc_identity(
                local_account_id,
                registration,
                self.id_token.clone().ok_or_else(invalid)?,
                self.email.clone(),
                self.issued_at_ms,
                generation,
            );
        }
        StoredCodexCredentials::new(
            local_account_id,
            self.access_token.clone(),
            self.refresh_token.clone(),
            self.id_token.clone(),
            self.expires_at_ms,
            self.issued_at_ms,
            generation,
            self.email.clone(),
            Some(self.provider_account_id.clone()),
            self.provider_user_id.clone(),
            None,
            self.plan_type.clone(),
            self.account_is_fedramp,
        )
        .map(|credentials| credentials.with_oauth_client_kind(self.client_kind))
        .and_then(|credentials| credentials.with_siwc_registration(self.siwc.clone()))
    }

    pub(super) fn identity_hash(&self) -> String {
        records::credential_identity_hash(
            self.client_kind,
            &self.provider_account_id,
            self.provider_user_id.as_deref(),
            self.email.as_deref(),
        )
    }

    pub(super) fn matches_saved_account(
        &self,
        record: &LocalAccountRecord,
        credentials: Option<&StoredCodexCredentials>,
    ) -> bool {
        if record.account.source_id != records::CODEX_SOURCE_ID
            || record
                .oauth_client_kind
                .is_some_and(|kind| kind != self.client_kind)
        {
            return false;
        }
        if let Some(credentials) = credentials {
            if credentials.oauth_client_kind() != self.client_kind
                || credentials.provider_account_id() != Some(self.provider_account_id.as_str())
            {
                return false;
            }
            // For SIWC the account key also binds the verified issuer, client and subject.
            if let Some(user_id) = credentials.provider_user_id() {
                return self.provider_user_id.as_deref() == Some(user_id);
            }
        }
        // Legacy records can use their saved identity; editable login notes are not evidence.
        self.email
            .as_ref()
            .is_some_and(|email| !email.trim().is_empty())
            && record.account.identity.identity_hash == self.identity_hash()
    }
}

impl fmt::Debug for OAuthCompletionCheckpoint {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OAuthCompletionCheckpoint")
            .field("version", &self.version)
            .field("login_id", &self.login_id)
            .field("client_kind", &self.client_kind)
            .field("access_token", &"[redacted]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[redacted]"),
            )
            .field("id_token", &self.id_token.as_ref().map(|_| "[redacted]"))
            .field("expires_at_ms", &self.expires_at_ms)
            .field("email", &self.email.as_ref().map(|_| "[redacted]"))
            .field("provider_account_id", &"[redacted]")
            .field(
                "provider_user_id",
                &self.provider_user_id.as_ref().map(|_| "[redacted]"),
            )
            .field("plan_type", &self.plan_type)
            .field(
                "subscription_active_until_ms",
                &self.subscription_active_until_ms,
            )
            .field("account_is_fedramp", &self.account_is_fedramp)
            .finish()
    }
}

pub(super) async fn completion_checkpoint<E>(
    flow: &OAuthFlowManager<NativeSecretBackend, E>,
    login_id: &str,
    now_ms: u64,
    proxy: Option<&ProxyConfig>,
    progress: &mut OAuthFlowProgress,
) -> LocalResult<(OAuthCompletionCheckpoint, String, Option<String>)>
where
    E: OAuthFlowEventSink,
{
    let start = flow.status(login_id).map_err(flow_error)?;
    super::oauth_client_kind(start.target_account_id.as_deref(), Some(start.client_kind))?;
    if start.status != OAuthFlowStatus::CallbackReceived {
        return Err(LocalPoolError::new(
            ErrorCode::InvalidState,
            "OAuth callback has not been received",
        ));
    }
    let secret_ref = callback_secret_ref(&start.login_id);
    let stored = NativeSecretBackend
        .load(&secret_ref)
        .map_err(|_| completion_secret_error())?
        .ok_or_else(completion_secret_error)?;
    if let Some(checkpoint) = decode_completion_checkpoint(&stored, &start.login_id)? {
        if checkpoint.client_kind != start.client_kind {
            return Err(invalid_completion_checkpoint());
        }
        if checkpoint.device_binding.as_ref().is_some_and(|binding| {
            !binding.matches(start.target_account_id.as_deref(), proxy)
                || checkpoint.expires_at_ms.is_some_and(|end| end <= now_ms)
        }) {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "Device sign-in changed or expired",
            ));
        }
        flow.advance_diagnostic(login_id, progress, OAuthFlowStage::IdentityValidation);
        return Ok((checkpoint, stored, start.target_account_id));
    }
    drop(stored);

    let material = flow
        .exchange_material(&start.login_id)
        .map_err(flow_error)?;
    let (pending, callback) = material.into_parts();
    let client_kind = pending.client_kind();
    if client_kind != start.client_kind {
        return Err(invalid_completion_checkpoint());
    }
    flow.advance_diagnostic(login_id, progress, OAuthFlowStage::TokenExchange);
    let tokens = CodexOAuthClient::new_with_proxy_for_kind(client_kind, proxy)
        .map_err(oauth_error)?
        .exchange_code(&pending, callback, now_ms)
        .await
        .map_err(oauth_error)?;
    flow.advance_diagnostic(login_id, progress, OAuthFlowStage::IdentityValidation);
    let checkpoint =
        OAuthCompletionCheckpoint::from_tokens(&start.login_id, client_kind, tokens, now_ms)?;
    let encoded = encode_completion_checkpoint(&checkpoint)?;
    flow.store_exchange_checkpoint(&start.login_id, &encoded)
        .map_err(flow_error)?;
    Ok((checkpoint, encoded, start.target_account_id))
}

pub(super) fn decode_completion_checkpoint(
    checkpoint_json: &str,
    expected_login_id: &str,
) -> LocalResult<Option<OAuthCompletionCheckpoint>> {
    if !checkpoint_json.trim_start().starts_with('{') {
        return Ok(None);
    }
    if checkpoint_json.len() > MAX_COMPLETION_CHECKPOINT_BYTES {
        return Err(invalid_completion_checkpoint());
    }
    let checkpoint: OAuthCompletionCheckpoint =
        serde_json::from_str(checkpoint_json).map_err(|_| invalid_completion_checkpoint())?;
    checkpoint.validate(expected_login_id)?;
    Ok(Some(checkpoint))
}

pub(super) fn encode_completion_checkpoint(
    checkpoint: &OAuthCompletionCheckpoint,
) -> LocalResult<String> {
    let encoded = serde_json::to_string(checkpoint).map_err(|_| invalid_completion_checkpoint())?;
    if encoded.len() > MAX_COMPLETION_CHECKPOINT_BYTES {
        Err(invalid_completion_checkpoint())
    } else {
        Ok(encoded)
    }
}

pub(super) fn store_completion_checkpoint(login_id: &str, encoded: &str) -> LocalResult<()> {
    let secret_ref = callback_secret_ref(login_id);
    NativeSecretBackend
        .save(&secret_ref, encoded)
        .map_err(|_| completion_secret_error())?;
    let stored = NativeSecretBackend
        .load(&secret_ref)
        .map_err(|_| completion_secret_error())?;
    if stored.as_deref() != Some(encoded) {
        return Err(LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            "OAuth completion checkpoint could not be verified",
        ));
    }
    Ok(())
}

pub(super) fn restore_completion_checkpoint(login_id: &str, encoded: &str) -> LocalResult<()> {
    store_completion_checkpoint(login_id, encoded)
}

pub(super) fn invalid_completion_checkpoint() -> LocalPoolError {
    LocalPoolError::new(
        ErrorCode::RecoveryRequired,
        "OAuth completion checkpoint requires recovery",
    )
}

pub(super) fn completion_secret_error() -> LocalPoolError {
    LocalPoolError::new(
        ErrorCode::SecretStoreUnavailable,
        "OAuth completion secret storage is unavailable",
    )
}

#[cfg(test)]
#[path = "checkpoint/siwc_tests.rs"]
mod siwc_tests;
