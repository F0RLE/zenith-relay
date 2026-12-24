use super::*;
use crate::accounts::TokenRefreshStage;

impl<B, C> StoredRefreshAdapter<B, C>
where
    B: SecretBackend + Send + Sync,
    C: CodexRefreshClient,
{
    pub(super) async fn receive_and_verify_siwc(
        &self,
        before: &StoredCodexCredentials,
        pending: Option<PendingSiwcRefresh>,
        now_ms: u64,
        revision: Option<&TokenDispatchRevision>,
        renewal: &mut TokenRenewal,
    ) -> Result<CredentialRefresh, TokenRefreshFailure> {
        let superseded = || {
            TokenRefreshFailure::new(TokenRefreshFailureKind::Transient, "credential_superseded")
        };
        let persist_failed = || {
            TokenRefreshFailure::new(
                TokenRefreshFailureKind::Transient,
                error_codes::CREDENTIAL_PERSIST_FAILED,
            )
        };
        let mut checkpoint_attempted = false;
        let mut received = match pending {
            Some(pending) => {
                renewal.start(before.local_account_id(), before.generation())?;
                Ok(pending)
            }
            None => {
                let token = before.refresh_token().ok_or_else(superseded)?;
                let grant = SiwcRefreshGrant::new(token, || {
                    self.check_use(before, AccountAction::Renew)?;
                    let _revision_guard = revision
                        .map(|revision| revision.guard().ok_or_else(superseded))
                        .transpose()?;
                    renewal.start(before.local_account_id(), before.generation())?;
                    checkpoint_attempted = true;
                    self.credentials
                        .checkpoint_token_rotation(before, None)
                        .map_err(|_| {
                            TokenRefreshFailure::before_send(error_codes::CREDENTIAL_PERSIST_FAILED)
                        })
                });
                let exchange = self
                    .client
                    .refresh_siwc(
                        before.local_account_id(),
                        before.siwc_registration().ok_or_else(superseded)?,
                        grant,
                        now_ms,
                    )
                    .await;
                if !checkpoint_attempted {
                    return Err(exchange.err().unwrap_or_else(|| {
                        TokenRefreshFailure::before_send("siwc_refresh_not_claimed")
                    }));
                }
                exchange
            }
        };
        if let Err(error) = &mut received {
            mark_uncertain_exchange(error);
        }
        // A replacement login/removal wins over both the response and its checkpoint.
        // No guard is held across network or signature verification awaits.
        {
            let _revision_guard = revision
                .map(|revision| revision.guard().ok_or_else(superseded))
                .transpose()?;
            let current = self
                .credentials
                .require(before.local_account_id())
                .map_err(|_| persist_failed())?;
            if !current.matches_siwc_grant(before) {
                return Err(superseded());
            }
            match &received {
                Ok(pending) => self
                    .credentials
                    .checkpoint_pending_siwc_rotation(&current, pending)
                    .map_err(|_| persist_failed())?,
                Err(error) if can_release_exchange_checkpoint(error) => {
                    self.credentials
                        .clear_token_rotation(before.local_account_id())
                        .map_err(|_| persist_failed())?;
                }
                Err(_) => {}
            }
        }
        // Restart/cancellation/JWKS outages resume verification of this exact reply.
        // Unverified material never enters TokenAuthority or the primary credentials.
        let received = received?;
        renewal.stage(RenewalStage::VerifyingSavedReply);
        self.client
            .verify_siwc_refresh(before.local_account_id(), received, now_ms)
            .await
    }
}

fn mark_uncertain_exchange(failure: &mut TokenRefreshFailure) {
    if failure.kind == TokenRefreshFailureKind::Transient
        && !can_release_exchange_checkpoint(failure)
    {
        failure.kind = TokenRefreshFailureKind::RotationOutcomeUnknown;
    }
}

fn can_release_exchange_checkpoint(failure: &TokenRefreshFailure) -> bool {
    match failure.stage {
        Some(TokenRefreshStage::Preflight) => true,
        Some(TokenRefreshStage::ResponseStatus) => matches!(
            failure.code.as_str(),
            "invalid_grant"
                | "invalid_refresh_token"
                | "token_expired"
                | "refresh_token_expired"
                | "refresh_token_invalidated"
                | "refresh_token_reused"
                | "invalid_client"
                | "invalid_request"
                | "invalid_scope"
                | "unsupported_grant_type"
                | "access_denied"
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unsent_or_explicitly_rejected_exchanges_release_the_checkpoint() {
        for failure in [
            TokenRefreshFailure::before_send("siwc_refresh_connect_failed"),
            TokenRefreshFailure::deferred("siwc_refresh_too_early", 5_000),
            TokenRefreshFailure::new(TokenRefreshFailureKind::InvalidGrant, "invalid_grant")
                .with_stage(TokenRefreshStage::ResponseStatus),
            TokenRefreshFailure::new(TokenRefreshFailureKind::Transient, "invalid_client")
                .with_stage(TokenRefreshStage::ResponseStatus),
        ] {
            assert!(can_release_exchange_checkpoint(&failure));
        }
        for (code, stage) in [
            ("transport", TokenRefreshStage::Transport),
            (
                "invalid_siwc_refresh_response",
                TokenRefreshStage::ResponseDecode,
            ),
            ("server_error", TokenRefreshStage::ResponseStatus),
            ("temporarily_unavailable", TokenRefreshStage::ResponseStatus),
            (
                "siwc_refresh_connect_failed",
                TokenRefreshStage::ResponseStatus,
            ),
        ] {
            let mut failure = TokenRefreshFailure::new(TokenRefreshFailureKind::Transient, code)
                .with_stage(stage);
            assert!(!can_release_exchange_checkpoint(&failure));
            mark_uncertain_exchange(&mut failure);
            assert_eq!(
                failure.kind,
                TokenRefreshFailureKind::RotationOutcomeUnknown
            );
        }
    }

    #[test]
    fn exchange_uncertainty_preserves_typed_auth_failures_and_scheduling() {
        for kind in [
            TokenRefreshFailureKind::InvalidGrant,
            TokenRefreshFailureKind::ReusedRefreshToken,
            TokenRefreshFailureKind::ExpiredRefreshToken,
            TokenRefreshFailureKind::InvalidatedRefreshToken,
            TokenRefreshFailureKind::RotationRecoveryRequired,
            TokenRefreshFailureKind::Deferred,
        ] {
            let mut failure = TokenRefreshFailure::new(kind, "synthetic_provider_code");
            mark_uncertain_exchange(&mut failure);
            assert_eq!(failure.kind, kind);
        }
        let mut rejected = TokenRefreshFailure::before_send("siwc_refresh_connect_failed");
        mark_uncertain_exchange(&mut rejected);
        assert_eq!(rejected.kind, TokenRefreshFailureKind::Transient);
        let mut lost = TokenRefreshFailure::new(TokenRefreshFailureKind::Transient, "transport")
            .with_stage(TokenRefreshStage::ResponseRead)
            .with_request_id(Some("req_synthetic-response"));
        mark_uncertain_exchange(&mut lost);
        assert_eq!(lost.kind, TokenRefreshFailureKind::RotationOutcomeUnknown);
        assert_eq!(lost.stage, Some(TokenRefreshStage::ResponseRead));
        assert_eq!(lost.request_id.as_deref(), Some("req_synthetic-response"));
    }
}
