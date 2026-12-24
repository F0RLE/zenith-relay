use super::*;

impl TokenAuthority {
    pub async fn prepare(
        &self,
        account_id: &str,
        now_ms: u64,
        refresh_skew_ms: u64,
        adapter: &dyn TokenRefreshAdapter,
    ) -> Result<PreparedToken, TokenAuthorityError> {
        self.prepare_inner(
            account_id,
            now_ms,
            refresh_skew_ms,
            adapter,
            None,
            TokenRenewal::new(self.renewal_monitor.clone()),
        )
        .await
        .map_err(|failure| failure.error)
    }

    pub async fn prepare_and_persist(
        &self,
        account_id: &str,
        now_ms: u64,
        refresh_skew_ms: u64,
        adapter: &dyn TokenRefreshAdapter,
        persistence: &dyn TokenPersistenceAdapter,
    ) -> Result<PreparedToken, TokenAuthorityError> {
        self.prepare_and_persist_with_revision(
            account_id,
            now_ms,
            refresh_skew_ms,
            adapter,
            persistence,
        )
        .await
        .map_err(|failure| failure.error)
    }

    pub async fn prepare_and_persist_with_revision(
        &self,
        account_id: &str,
        now_ms: u64,
        refresh_skew_ms: u64,
        adapter: &dyn TokenRefreshAdapter,
        persistence: &dyn TokenPersistenceAdapter,
    ) -> Result<PreparedToken, TokenPreparationFailure> {
        self.prepare_inner(
            account_id,
            now_ms,
            refresh_skew_ms,
            adapter,
            Some(persistence),
            TokenRenewal::new(self.renewal_monitor.clone()),
        )
        .await
    }

    pub(super) async fn prepare_inner(
        &self,
        account_id: &str,
        now_ms: u64,
        refresh_skew_ms: u64,
        adapter: &dyn TokenRefreshAdapter,
        persistence: Option<&dyn TokenPersistenceAdapter>,
        renewal: TokenRenewal,
    ) -> Result<PreparedToken, TokenPreparationFailure> {
        let slot_handle = self
            .registered_slot(account_id)
            .ok_or(TokenPreparationFailure {
                error: TokenAuthorityError::AccountNotFound,
                revision: None,
            })?;
        let mut locked_slot = slot_handle.lock().await;
        // Drop progress before releasing the slot, including on cancellation.
        let mut renewal = renewal;
        let slot = &mut *locked_slot;
        let started = std::time::Instant::now();
        let result = async {
            self.ensure_current_slot(account_id, &slot_handle)?;
            self.flush_preparation_writes(account_id, &slot_handle, slot, persistence)
                .await?;
            if matches!(
                slot.auth_state,
                AccountAuthState::RequiresReauth(ReauthReason::ReusedRefreshToken)
            ) {
                // Older Relay versions persisted this transient OAuth race as a
                // hard reauthentication state. Heal the record before selecting a
                // token so an update can retry or use the still-valid access token.
                slot_handle.bump();
                slot.auth_state = AccountAuthState::Active;
                self.persist_auth_state(account_id, &slot_handle, slot, persistence)
                    .await?;
            }
            if let AccountAuthState::RequiresReauth(reason) = slot.auth_state {
                return Err(TokenAuthorityError::RequiresReauth(reason));
            }
            // Renewal scheduling leaves the current access token's real expiry intact.
            let deferred_until = slot.refresh_deferred_until_ms.filter(|at| *at > now_ms);
            let access_only =
                slot.auth_state == AccountAuthState::DegradedAccessOnly || deferred_until.is_some();
            if slot
                .tokens
                .is_access_usable(now_ms, if access_only { 0 } else { refresh_skew_ms })
                && (access_only || !adapter.needs_grant_completion(account_id, &slot.tokens))
            {
                return Ok(slot_handle.prepared(slot, PrepareStatus::Ready));
            }
            if let Some(retry_at_ms) = deferred_until {
                return Err(TokenAuthorityError::RefreshDeferred { retry_at_ms });
            }
            slot.refresh_deferred_until_ms = None;
            let Some(refresh_token) = slot.tokens.refresh_token() else {
                slot_handle.bump();
                slot.auth_state = AccountAuthState::DegradedAccessOnly;
                self.persist_auth_state(account_id, &slot_handle, slot, persistence)
                    .await?;
                return Err(TokenAuthorityError::AccessTokenExpired);
            };

            let previous_auth_state = slot.auth_state;
            slot_handle.bump();
            // The slot lock already serializes refresh. Leave its prior state
            // intact if a pre-admission wait is cancelled.
            let refresh_revision = slot_handle.snapshot();
            renewal.slot = Some(slot_handle.clone());
            let refreshed = adapter
                .refresh_fenced(
                    account_id,
                    refresh_token,
                    now_ms,
                    &refresh_revision,
                    &mut renewal,
                )
                .await;
            match refreshed {
                Ok(refreshed) => {
                    slot.refresh_deferred_until_ms = None;
                    let tokens = slot.tokens.with_refresh(refreshed, now_ms);
                    {
                        let _slots = self.current_slots(account_id, &slot_handle)?;
                        slot_handle.bump();
                        slot.tokens = tokens;
                        slot.auth_state = AccountAuthState::Active;
                    }
                    if persistence.is_some() {
                        slot.token_persistence_pending = true;
                        self.flush_preparation_writes(account_id, &slot_handle, slot, persistence)
                            .await?;
                    }
                    Ok(slot_handle.prepared(slot, PrepareStatus::Refreshed))
                }
                Err(failure) => {
                    self.ensure_current_slot(account_id, &slot_handle)?;
                    let observed_at_ms = now_ms
                        .saturating_add(started.elapsed().as_millis().min(u64::MAX as u128) as u64);
                    if failure.kind == TokenRefreshFailureKind::Deferred {
                        slot.auth_state = previous_auth_state;
                        if let Some(retry_at_ms) =
                            failure.retry_at_ms.filter(|at| *at > observed_at_ms)
                        {
                            slot.refresh_deferred_until_ms = Some(retry_at_ms);
                            if slot
                                .tokens
                                .expires_at_ms()
                                .is_some_and(|expiry| expiry > observed_at_ms)
                            {
                                return Ok(slot_handle.prepared(slot, PrepareStatus::Ready));
                            }
                            return Err(TokenAuthorityError::RefreshDeferred { retry_at_ms });
                        }
                        return Err(TokenAuthorityError::RefreshFailed(failure.code));
                    }
                    if failure.kind == TokenRefreshFailureKind::RotationOutcomeUnknown {
                        // The durable rotation owner blocks grant replay; current access
                        // remains usable only until its independently known expiry.
                        let usable = slot
                            .tokens
                            .expires_at_ms()
                            .is_some_and(|expiry| expiry > observed_at_ms);
                        slot.auth_state = if usable {
                            AccountAuthState::DegradedAccessOnly
                        } else {
                            AccountAuthState::RequiresReauth(
                                ReauthReason::TokenRotationRecoveryRequired,
                            )
                        };
                        self.persist_auth_state(account_id, &slot_handle, slot, persistence)
                            .await?;
                        if usable {
                            return Ok(slot_handle.prepared(slot, PrepareStatus::Ready));
                        }
                        return Err(TokenAuthorityError::RequiresReauth(
                            ReauthReason::TokenRotationRecoveryRequired,
                        ));
                    }
                    if let Some(reason) = failure.reauth_reason() {
                        slot.auth_state = AccountAuthState::RequiresReauth(reason);
                        self.persist_auth_state(account_id, &slot_handle, slot, persistence)
                            .await?;
                        Err(TokenAuthorityError::RequiresReauth(reason))
                    } else {
                        // Network, timeout, lock, and temporary storage failures do
                        // not change whether the account credentials are valid.
                        // Keep the last durable auth state so an offline launch
                        // cannot turn a usable account into a permanent auth error.
                        slot.auth_state = previous_auth_state;
                        Err(TokenAuthorityError::RefreshFailed(failure.code))
                    }
                }
            }
        }
        .await;
        renewal.settled(result.as_ref().ok().map(|prepared| prepared.status));
        result.map_err(|error| TokenPreparationFailure {
            error,
            revision: Some(slot_handle.snapshot()),
        })
    }
}
