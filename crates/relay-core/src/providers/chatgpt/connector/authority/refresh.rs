use super::super::{
    credentials::{
        CredentialError, CredentialErrorCode, CredentialRefresh, CredentialStore,
        StoredCodexCredentials,
    },
    oauth::{
        CodexOAuthClient, OAuthClientKind, OAuthTokenSet,
        siwc::{PendingSiwcRefresh, SiwcRefreshGrant},
    },
};
use super::{CredentialLocks, RenewalAttempt, lock_refresh_failure};
use crate::accounts::SecretBackend;
use crate::accounts::{
    RenewalStage, TokenDispatchRevision, TokenRefresh, TokenRefreshAdapter, TokenRefreshFailure,
    TokenRefreshFailureKind, TokenRefreshStage, TokenRenewal, TokenSet, TokenVersion,
};
use crate::error_codes;
use crate::providers::connectors::AccountAction;
use std::{future::Future, pin::Pin, sync::Arc};

mod siwc;

pub trait CodexRefreshClient: Send + Sync {
    fn siwc_refresh_delay(&self) -> Option<std::time::Duration> {
        None
    }

    fn refresh_siwc<'a>(
        &'a self,
        _local_account_id: &'a str,
        _registration: &'a super::super::oauth::siwc::SiwcRegistration,
        _grant: SiwcRefreshGrant<'a>,
        _now_ms: u64,
    ) -> Pin<Box<dyn Future<Output = Result<PendingSiwcRefresh, TokenRefreshFailure>> + Send + 'a>>
    {
        Box::pin(async {
            Err(TokenRefreshFailure::before_send(
                "siwc_refresh_client_missing",
            ))
        })
    }
    fn verify_siwc_refresh<'a>(
        &'a self,
        _local_account_id: &'a str,
        _pending: PendingSiwcRefresh,
        _now_ms: u64,
    ) -> Pin<Box<dyn Future<Output = Result<CredentialRefresh, TokenRefreshFailure>> + Send + 'a>>
    {
        Box::pin(async {
            Err(TokenRefreshFailure::new(
                TokenRefreshFailureKind::Transient,
                "siwc_refresh_client_missing",
            ))
        })
    }
    fn refresh<'a>(
        &'a self,
        local_account_id: &'a str,
        provider_account_id: Option<&'a str>,
        refresh_token: &'a str,
        now_ms: u64,
        kind: OAuthClientKind,
    ) -> Pin<Box<dyn Future<Output = Result<CredentialRefresh, TokenRefreshFailure>> + Send + 'a>>;
}

impl CodexRefreshClient for CodexOAuthClient {
    fn siwc_refresh_delay(&self) -> Option<std::time::Duration> {
        self.current_siwc_refresh_delay()
    }

    fn refresh_siwc<'a>(
        &'a self,
        _local_account_id: &'a str,
        registration: &'a super::super::oauth::siwc::SiwcRegistration,
        grant: SiwcRefreshGrant<'a>,
        now_ms: u64,
    ) -> Pin<Box<dyn Future<Output = Result<PendingSiwcRefresh, TokenRefreshFailure>> + Send + 'a>>
    {
        Box::pin(self.exchange_siwc_refresh(registration, grant, now_ms))
    }
    fn verify_siwc_refresh<'a>(
        &'a self,
        _local_account_id: &'a str,
        pending: PendingSiwcRefresh,
        now_ms: u64,
    ) -> Pin<Box<dyn Future<Output = Result<CredentialRefresh, TokenRefreshFailure>> + Send + 'a>>
    {
        Box::pin(async move {
            let tokens = self.verify_pending_siwc_refresh(pending, now_ms).await?;
            validate_refresh_reply(tokens)
        })
    }
    fn refresh<'a>(
        &'a self,
        local_account_id: &'a str,
        _provider_account_id: Option<&'a str>,
        refresh_token: &'a str,
        now_ms: u64,
        kind: OAuthClientKind,
    ) -> Pin<Box<dyn Future<Output = Result<CredentialRefresh, TokenRefreshFailure>> + Send + 'a>>
    {
        Box::pin(async move {
            let tokens = self
                .for_kind(kind)
                .exchange_refresh_token_for_account(refresh_token, now_ms, local_account_id)
                .await?;
            validate_refresh_reply(tokens)
        })
    }
}

fn validate_refresh_reply(tokens: OAuthTokenSet) -> Result<CredentialRefresh, TokenRefreshFailure> {
    CredentialRefresh::from_oauth(tokens).map_err(|_| {
        TokenRefreshFailure::new(
            TokenRefreshFailureKind::Transient,
            "invalid_refresh_response",
        )
        .with_stage(TokenRefreshStage::ResponseDecode)
    })
}

/// The POST may already have rotated the BPS grant. A failed connection
/// before sending or a negative HTTP response is not a lost success reply.
fn bps_rotation_uncertain(failure: &TokenRefreshFailure) -> bool {
    failure.kind == TokenRefreshFailureKind::Transient
        && match failure.stage {
            Some(TokenRefreshStage::Transport | TokenRefreshStage::ResponseDecode) => true,
            Some(TokenRefreshStage::ResponseRead) => failure
                .http_status
                .is_none_or(|status| (200..300).contains(&status)),
            _ => false,
        }
}

type GrantCheck = dyn Fn(&StoredCodexCredentials, AccountAction) -> bool + Send + Sync;

pub struct StoredRefreshAdapter<B, C> {
    credentials: CredentialStore<B>,
    client: Arc<C>,
    locks: Arc<dyn CredentialLocks>,
    refresh_skew_ms: u64,
    incomplete_login: Option<(String, TokenVersion)>,
    allowed: Box<GrantCheck>,
}

impl<B, C> StoredRefreshAdapter<B, C> {
    pub fn new(
        credentials: CredentialStore<B>,
        client: Arc<C>,
        locks: Arc<dyn CredentialLocks>,
        refresh_skew_ms: u64,
        allowed: impl Fn(&StoredCodexCredentials, AccountAction) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            credentials,
            client,
            locks,
            refresh_skew_ms,
            incomplete_login: None,
            allowed: Box::new(allowed),
        }
    }

    /// Only the selected revision may trigger an early exchange. A concurrent
    /// rotation or a recovered checkpoint must not cause a second exchange.
    pub fn for_codex_login(mut self, grant: &StoredCodexCredentials) -> Self {
        if grant.oauth_client_kind() == OAuthClientKind::Codex
            && grant.has_oauth()
            && grant.refresh_token().is_some()
            && grant.id_token().is_none()
        {
            self.incomplete_login =
                Some((grant.local_account_id().to_owned(), grant.token_version()));
        }
        self
    }

    fn completing(&self, account_id: &str, version: TokenVersion) -> bool {
        self.incomplete_login
            .as_ref()
            .is_some_and(|(id, expected)| id == account_id && *expected == version)
    }

    fn check_use(
        &self,
        grant: &StoredCodexCredentials,
        action: AccountAction,
    ) -> Result<(), TokenRefreshFailure> {
        if !(self.allowed)(grant, action) {
            return Err(TokenRefreshFailure::before_send("credential_superseded"));
        }
        Ok(())
    }
}

impl<B, C> StoredRefreshAdapter<B, C>
where
    B: SecretBackend + Send + Sync,
    C: CodexRefreshClient,
{
    async fn refresh_inner(
        &self,
        local_account_id: &str,
        now_ms: u64,
        revision: Option<&TokenDispatchRevision>,
        renewal: &mut TokenRenewal,
    ) -> Result<TokenRefresh, TokenRefreshFailure> {
        let started = std::time::Instant::now();
        let guard = self
            .locks
            .acquire(local_account_id)
            .await
            .map_err(lock_refresh_failure)?;
        let lock_wait = started.elapsed();
        if revision.is_some_and(|revision| revision.guard().is_none()) {
            return Err(TokenRefreshFailure::before_send("credential_superseded"));
        }
        let stored_credentials = self.credentials.require(local_account_id).map_err(|_| {
            TokenRefreshFailure::new(
                TokenRefreshFailureKind::Transient,
                error_codes::CREDENTIAL_LOAD_FAILED,
            )
        })?;
        let client_kind = stored_credentials.oauth_client_kind();
        let loaded_generation = stored_credentials.generation();
        let loaded_access_remaining_ms = stored_credentials
            .expires_at_ms()
            .map(|at| at.saturating_sub(now_ms));
        let prior_refresh_failures = stored_credentials.prior_refresh_failures();
        let result = self
            .refresh_locked(
                local_account_id,
                stored_credentials,
                now_ms,
                revision,
                renewal,
            )
            .await;
        drop(guard);
        if let Err(failure) = &result {
            let attempt = RenewalAttempt {
                client_kind,
                loaded_generation,
                loaded_access_remaining_ms,
                prior_refresh_failures,
                lock_wait,
                elapsed: started.elapsed(),
            };
            self.locks
                .renewal_failed(local_account_id, attempt, failure);
        }
        result
    }

    async fn refresh_locked(
        &self,
        local_account_id: &str,
        mut stored_credentials: StoredCodexCredentials,
        now_ms: u64,
        revision: Option<&TokenDispatchRevision>,
        renewal: &mut TokenRenewal,
    ) -> Result<TokenRefresh, TokenRefreshFailure> {
        let superseded = || {
            TokenRefreshFailure::new(TokenRefreshFailureKind::Transient, "credential_superseded")
        };
        self.check_use(&stored_credentials, AccountAction::Prepare)?;
        let pending_siwc = {
            let _revision_guard = revision
                .map(|revision| revision.guard().ok_or_else(superseded))
                .transpose()?;
            let pending = if stored_credentials.siwc_registration().is_some() {
                self.credentials
                    .pending_siwc_rotation(&stored_credentials)
                    .map_err(|error| {
                        rotation_refresh_failure(error, stored_credentials.oauth_client_kind())
                    })?
            } else {
                None
            };
            if pending.is_none()
                && let Some(recovered) = self
                    .credentials
                    .recover_token_rotation(&stored_credentials)
                    .map_err(|error| {
                        rotation_refresh_failure(error, stored_credentials.oauth_client_kind())
                    })?
            {
                stored_credentials = recovered;
            }
            pending
        };
        super::super::credentials::require_plan_permission(&stored_credentials).map_err(|_| {
            TokenRefreshFailure::new(TokenRefreshFailureKind::Transient, "siwc_plan_use_disabled")
        })?;
        self.check_use(&stored_credentials, AccountAction::Prepare)?;
        if pending_siwc.is_none()
            && stored_credentials.is_access_usable(now_ms, self.refresh_skew_ms)
            && !(stored_credentials.oauth_client_kind() == OAuthClientKind::Codex
                && stored_credentials.id_token().is_none()
                && self.completing(local_account_id, stored_credentials.token_version()))
        {
            return stored_credentials.to_token_refresh().map_err(|_| {
                TokenRefreshFailure::new(
                    TokenRefreshFailureKind::Transient,
                    "invalid_stored_credential",
                )
            });
        }
        if pending_siwc.is_none()
            && let Some(retry_at_ms) = stored_credentials
                .siwc_registration()
                .and_then(|registration| registration.earliest_refresh_at_ms)
                .filter(|at| *at > now_ms)
        {
            return Err(TokenRefreshFailure::deferred(
                "siwc_refresh_too_early",
                retry_at_ms,
            ));
        }
        if stored_credentials.refresh_is_paused(now_ms) {
            return Err(TokenRefreshFailure::new(
                TokenRefreshFailureKind::Transient,
                "token_refresh_backoff",
            ));
        }
        if pending_siwc.is_none() && stored_credentials.siwc_registration().is_some() {
            super::super::oauth::siwc::require_refresh_host_ready(
                self.client.siwc_refresh_delay(),
            )?;
        }
        let refresh_token = stored_credentials.refresh_token().ok_or_else(|| {
            TokenRefreshFailure::new(
                TokenRefreshFailureKind::ExpiredRefreshToken,
                error_codes::REFRESH_TOKEN_MISSING,
            )
        })?;
        self.check_use(&stored_credentials, AccountAction::Renew)?;
        let refresh_started = std::time::Instant::now();
        // SIWC claims its grant after HTTP admission, not while queued.
        if stored_credentials.siwc_registration().is_none() {
            let _revision_guard = revision
                .map(|revision| revision.guard().ok_or_else(superseded))
                .transpose()?;
            renewal.start(local_account_id, stored_credentials.generation())?;
            self.credentials
                .checkpoint_token_rotation(&stored_credentials, None)
                .map_err(|_| {
                    TokenRefreshFailure::new(
                        TokenRefreshFailureKind::Transient,
                        error_codes::CREDENTIAL_PERSIST_FAILED,
                    )
                })?;
        }
        let refresh_result = if stored_credentials.siwc_registration().is_some() {
            self.receive_and_verify_siwc(
                &stored_credentials,
                pending_siwc,
                now_ms,
                revision,
                renewal,
            )
            .await
        } else {
            self.client
                .refresh(
                    local_account_id,
                    stored_credentials.provider_account_id(),
                    refresh_token,
                    now_ms,
                    stored_credentials.oauth_client_kind(),
                )
                .await
        };
        renewal.stage(RenewalStage::Persisting);
        let current = match self.credentials.require(local_account_id) {
            Ok(current) => current,
            Err(error)
                if refresh_result.is_ok()
                    && error.code == CredentialErrorCode::SecretStoreUnavailable
                    && stored_credentials.siwc_registration().is_none() =>
            {
                stored_credentials.clone()
            }
            Err(_) => {
                return Err(TokenRefreshFailure::new(
                    TokenRefreshFailureKind::Transient,
                    error_codes::CREDENTIAL_LOAD_FAILED,
                ));
            }
        };
        if !(self.allowed)(&current, AccountAction::Prepare) {
            return Err(superseded());
        }
        let same_siwc_grant = current.matches_siwc_grant(&stored_credentials);
        if !current.matches_snapshot(&stored_credentials) && !same_siwc_grant {
            // A newer authorization wins even if the old grant failed. Never
            // turn a concurrent login into a persisted reauthentication state.
            if current.matches_account_binding(&stored_credentials)
                && !current.is_agent_identity()
                && current.is_access_usable(now_ms, self.refresh_skew_ms)
            {
                return current.to_token_refresh().map_err(|_| superseded());
            }
            return Err(superseded());
        }
        if revision.is_some_and(|revision| revision.guard().is_none()) {
            return Err(superseded());
        }
        let refreshed = match refresh_result {
            Ok(refreshed) => refreshed,
            Err(mut error)
                if stored_credentials.oauth_client_kind() == OAuthClientKind::ExcelBps
                    && bps_rotation_uncertain(&error) =>
            {
                // Keep the durable pre-send checkpoint across adapter/process
                // restarts. Do not retry the possibly consumed grant on backoff.
                error.kind = TokenRefreshFailureKind::RotationOutcomeUnknown;
                return Err(error);
            }
            Err(error) => {
                if stored_credentials.siwc_registration().is_none() {
                    let _revision_guard = revision
                        .map(|revision| revision.guard().ok_or_else(superseded))
                        .transpose()?;
                    // Preserve native OAuth's existing failure/backoff policy;
                    // this barrier protects known successful rotations.
                    self.credentials
                        .clear_token_rotation(local_account_id)
                        .map_err(|_| {
                            TokenRefreshFailure::new(
                                TokenRefreshFailureKind::Transient,
                                error_codes::CREDENTIAL_PERSIST_FAILED,
                            )
                        })?;
                }
                if matches!(
                    error.kind,
                    TokenRefreshFailureKind::Transient
                        | TokenRefreshFailureKind::ReusedRefreshToken
                ) {
                    let _revision_guard = revision
                        .map(|revision| revision.guard().ok_or_else(superseded))
                        .transpose()?;
                    let failed_at_ms = now_ms.saturating_add(
                        refresh_started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                    );
                    self.credentials
                        .save(&current.with_refresh_failure(failed_at_ms))
                        .map_err(|_| {
                            TokenRefreshFailure::new(
                                TokenRefreshFailureKind::Transient,
                                error_codes::CREDENTIAL_PERSIST_FAILED,
                            )
                        })?;
                }
                return Err(error);
            }
        };
        let stored_credentials = if same_siwc_grant {
            current
        } else {
            stored_credentials
        };
        let updated = stored_credentials
            .apply_refresh(refreshed, now_ms)
            .map_err(|_| {
                TokenRefreshFailure::new(
                    TokenRefreshFailureKind::Transient,
                    "invalid_refresh_response",
                )
            })?;
        {
            // The on-disk secret write is synchronous. Hold the slot read
            // guard while saving so a removed/re-added slot cannot receive
            // the old provider result, even if it uses the same account id.
            let _revision_guard = revision
                .map(|revision| revision.guard().ok_or_else(superseded))
                .transpose()?;
            let persisted = self
                .credentials
                .checkpoint_token_rotation(&stored_credentials, Some(&updated))
                .and_then(|()| self.credentials.save(&updated))
                .and_then(|()| self.credentials.clear_token_rotation(local_account_id));
            if persisted.is_err() {
                if updated.siwc_registration().is_some() {
                    return Err(TokenRefreshFailure::new(
                        TokenRefreshFailureKind::Transient,
                        error_codes::CREDENTIAL_PERSIST_FAILED,
                    ));
                }
                // Transfer the known successful result to TokenAuthority's
                // existing pending-persistence owner. It retains this pair
                // across failed writes and will not exchange the old grant again.
                return updated.to_token_refresh().map_err(|_| {
                    TokenRefreshFailure::new(
                        TokenRefreshFailureKind::Transient,
                        "invalid_stored_credential",
                    )
                });
            }
        }
        super::super::credentials::require_plan_permission(&updated).map_err(|_| {
            TokenRefreshFailure::new(TokenRefreshFailureKind::Transient, "siwc_plan_use_disabled")
        })?;
        updated.to_token_refresh().map_err(|_| {
            TokenRefreshFailure::new(
                TokenRefreshFailureKind::Transient,
                "invalid_stored_credential",
            )
        })
    }
}

fn rotation_refresh_failure(error: CredentialError, kind: OAuthClientKind) -> TokenRefreshFailure {
    let siwc = kind == OAuthClientKind::Siwc;
    let (kind, code) = match error.code {
        CredentialErrorCode::RotationOutcomeUnknown => (
            if matches!(kind, OAuthClientKind::Siwc | OAuthClientKind::ExcelBps) {
                TokenRefreshFailureKind::RotationOutcomeUnknown
            } else {
                TokenRefreshFailureKind::RotationRecoveryRequired
            },
            if siwc {
                "siwc_rotation_outcome_unknown"
            } else {
                "token_rotation_outcome_unknown"
            },
        ),
        CredentialErrorCode::RotationCheckpointInvalid => (
            TokenRefreshFailureKind::RotationRecoveryRequired,
            if siwc {
                "siwc_rotation_checkpoint_invalid"
            } else {
                "token_rotation_checkpoint_invalid"
            },
        ),
        _ => (
            TokenRefreshFailureKind::Transient,
            if siwc {
                "siwc_rotation_store_unavailable"
            } else {
                "token_rotation_store_unavailable"
            },
        ),
    };
    TokenRefreshFailure::new(kind, code).with_stage(crate::accounts::TokenRefreshStage::Recovery)
}

#[test]
fn bps_rotation_requires_a_lost_exchange_not_a_connect_error_or_explicit_refusal() {
    use TokenRefreshStage::{Preflight, ResponseDecode, ResponseRead, ResponseStatus, Transport};
    for (stage, status, uncertain) in [
        (Preflight, None, false),
        (Transport, None, true),
        (ResponseRead, Some(200), true),
        (ResponseRead, Some(429), false),
        (ResponseStatus, Some(503), false),
        (ResponseDecode, Some(200), true),
    ] {
        let mut failure = TokenRefreshFailure::new(TokenRefreshFailureKind::Transient, "transport")
            .with_stage(stage);
        failure.http_status = status;
        assert_eq!(bps_rotation_uncertain(&failure), uncertain, "{stage:?}");
    }
    let denial = TokenRefreshFailure::new(
        TokenRefreshFailureKind::InvalidatedRefreshToken,
        "refresh_token_invalidated",
    )
    .with_stage(ResponseStatus);
    assert!(!bps_rotation_uncertain(&denial));
}

#[test]
fn siwc_rotation_recovery_errors_keep_storage_outages_retryable() {
    for (code, kind, expected) in [
        (
            CredentialErrorCode::SecretStoreUnavailable,
            TokenRefreshFailureKind::Transient,
            "siwc_rotation_store_unavailable",
        ),
        (
            CredentialErrorCode::RotationOutcomeUnknown,
            TokenRefreshFailureKind::RotationOutcomeUnknown,
            "siwc_rotation_outcome_unknown",
        ),
        (
            CredentialErrorCode::RotationCheckpointInvalid,
            TokenRefreshFailureKind::RotationRecoveryRequired,
            "siwc_rotation_checkpoint_invalid",
        ),
    ] {
        let error = rotation_refresh_failure(
            CredentialError {
                code,
                message: "private diagnostic must not escape".into(),
            },
            OAuthClientKind::Siwc,
        );
        assert_eq!(error.kind, kind);
        assert_eq!(error.code, expected);
    }
}

impl<B, C> TokenRefreshAdapter for StoredRefreshAdapter<B, C>
where
    B: SecretBackend + Send + Sync,
    C: CodexRefreshClient,
{
    fn needs_grant_completion(&self, account_id: &str, tokens: &TokenSet) -> bool {
        tokens.id_token().is_none()
            && tokens.refresh_token().is_some()
            && self.completing(account_id, tokens.version())
    }

    fn refresh<'a>(
        &'a self,
        local_account_id: &'a str,
        _stale_refresh_token: &'a str,
        now_ms: u64,
    ) -> Pin<Box<dyn Future<Output = Result<TokenRefresh, TokenRefreshFailure>> + Send + 'a>> {
        Box::pin(async move {
            self.refresh_inner(local_account_id, now_ms, None, &mut TokenRenewal::default())
                .await
        })
    }

    fn refresh_fenced<'a>(
        &'a self,
        local_account_id: &'a str,
        _stale_refresh_token: &'a str,
        now_ms: u64,
        revision: &'a TokenDispatchRevision,
        renewal: &'a mut TokenRenewal,
    ) -> Pin<Box<dyn Future<Output = Result<TokenRefresh, TokenRefreshFailure>> + Send + 'a>> {
        Box::pin(self.refresh_inner(local_account_id, now_ms, Some(revision), renewal))
    }
}
