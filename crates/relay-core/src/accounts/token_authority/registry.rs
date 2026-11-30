use super::*;

impl TokenAuthority {
    pub async fn register(
        &self,
        account_id: &str,
        tokens: TokenSet,
        auth_state: AccountAuthState,
    ) -> Result<(), TokenAuthorityError> {
        self.register_when(account_id, tokens, auth_state, |_, _| true)
            .await
            .map(|_| ())
    }

    /// Registers a credential snapshot only when it is newer than the
    /// authority's current token generation. Request preparation uses this to
    /// initialize a missing slot without clearing an in-flight refresh,
    /// pending persistence, or a terminal authentication state from a newer
    /// in-memory result.
    pub async fn register_if_newer(
        &self,
        account_id: &str,
        tokens: TokenSet,
        auth_state: AccountAuthState,
    ) -> Result<bool, TokenAuthorityError> {
        self.register_when(account_id, tokens, auth_state, token_set_is_newer)
            .await
    }

    /// Registers a token snapshot unless an in-memory refresh has already
    /// produced an unmistakably newer generation. Desktop-profile import uses
    /// this after releasing its cross-process credential lock, so it cannot
    /// roll back a concurrent automatic refresh.
    pub async fn register_if_not_stale(
        &self,
        account_id: &str,
        tokens: TokenSet,
        auth_state: AccountAuthState,
    ) -> Result<bool, TokenAuthorityError> {
        self.register_when(account_id, tokens, auth_state, |candidate, existing| {
            !token_set_is_newer(existing, candidate)
        })
        .await
    }

    async fn register_when(
        &self,
        account_id: &str,
        tokens: TokenSet,
        auth_state: AccountAuthState,
        replace: impl FnOnce(&TokenSet, &TokenSet) -> bool,
    ) -> Result<bool, TokenAuthorityError> {
        match self.prepare_slot(account_id, TokenSlot::fresh(tokens, auth_state))? {
            PreparedTokenSlot::Inserted => Ok(true),
            PreparedTokenSlot::Existing { slot, candidate } => {
                let mut existing = slot.lock().await;
                let _slots = self.current_slots(account_id, &slot)?;
                if !replace(&candidate.tokens, &existing.tokens) {
                    return Ok(false);
                }
                slot.bump();
                *existing = candidate;
                Ok(true)
            }
        }
    }

    /// Replaces an authority slot only while it still contains the exact
    /// token/authentication state installed by the caller. Compensating
    /// account mutations use this instead of an unconditional `register` so a
    /// delayed rollback cannot replace a login or refresh that completed
    /// meanwhile.
    pub async fn replace_if_current(
        &self,
        account_id: &str,
        expected_tokens: &TokenSet,
        expected_auth_state: AccountAuthState,
        replacement_tokens: TokenSet,
        replacement_auth_state: AccountAuthState,
    ) -> Result<bool, TokenAuthorityError> {
        let account_id = account_id.trim();
        if account_id.is_empty() {
            return Err(TokenAuthorityError::InvalidAccountId);
        }
        let Some(slot_handle) = self.registered_slot(account_id) else {
            return Ok(false);
        };
        let mut slot = slot_handle.lock().await;
        if slot.auth_state != expected_auth_state || slot.tokens != *expected_tokens {
            return Ok(false);
        }
        // A failed mutation's rollback is a new authorization incarnation,
        // even when it restores the same persisted generation and bearer.
        let Ok(_slots) = self.current_slots(account_id, &slot_handle) else {
            return Ok(false);
        };
        slot_handle.bump();
        *slot = TokenSlot::fresh(replacement_tokens, replacement_auth_state);
        Ok(true)
    }

    /// Removes a newly-created authority slot only while it still belongs to
    /// the failed mutation. A concurrent login/refresh may reuse the same
    /// account id, so removing by id alone is not safe.
    pub async fn remove_if_current(
        &self,
        account_id: &str,
        expected_tokens: &TokenSet,
        expected_auth_state: AccountAuthState,
    ) -> Result<bool, TokenAuthorityError> {
        let account_id = account_id.trim();
        if account_id.is_empty() {
            return Err(TokenAuthorityError::InvalidAccountId);
        }
        let Some(slot) = self.registered_slot(account_id) else {
            return Ok(false);
        };
        let slot_guard = slot.lock().await;
        if slot_guard.auth_state != expected_auth_state || slot_guard.tokens != *expected_tokens {
            return Ok(false);
        }
        // All authority operations take the map lock only long enough to copy
        // an Arc, then await the slot lock. Holding this slot lock while
        // checking the Arc therefore prevents a remove/re-register race.
        let Ok(mut slots) = self.current_slots(account_id, &slot) else {
            return Ok(false);
        };
        slot.retire();
        slots.remove(account_id);
        Ok(true)
    }

    pub fn register_if_absent(
        &self,
        account_id: &str,
        tokens: TokenSet,
        auth_state: AccountAuthState,
    ) -> Result<bool, TokenAuthorityError> {
        Ok(matches!(
            self.prepare_slot(account_id, TokenSlot::fresh(tokens, auth_state))?,
            PreparedTokenSlot::Inserted
        ))
    }

    pub fn remove(&self, account_id: &str) -> bool {
        let mut slots = lock(&self.slots);
        if let Some(slot) = slots.get(account_id) {
            slot.retire();
        }
        slots.remove(account_id).is_some()
    }

    pub fn len(&self) -> usize {
        lock(&self.slots).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub async fn auth_state(&self, account_id: &str) -> Option<AccountAuthState> {
        self.read_current_slot(account_id, |slot| slot.auth_state)
            .await
    }

    pub async fn tokens(&self, account_id: &str) -> Option<TokenSet> {
        self.read_current_slot(account_id, |slot| slot.tokens.clone())
            .await
    }

    async fn read_current_slot<T>(
        &self,
        account_id: &str,
        read: impl FnOnce(&TokenSlot) -> T,
    ) -> Option<T> {
        let slot = self.registered_slot(account_id)?;
        let slot_state = slot.lock().await;
        let _slots = self.current_slots(account_id, &slot).ok()?;
        Some(read(&slot_state))
    }

    /// Apply a synchronous observation only to the still-current credential.
    /// Skip busy refreshes/replacements; never wait or expose credential material.
    pub(crate) fn with_usage_observation<T>(
        &self,
        account_id: &str,
        generation: u64,
        revision: &TokenDispatchRevision,
        observe: impl FnOnce(AccountAuthState) -> T,
    ) -> Option<T> {
        let entry = self.registered_slot(account_id.trim())?;
        let slot = entry.try_lock()?;
        if slot.tokens.generation() != generation || *revision != entry.snapshot() {
            return None;
        }
        let registered = self.current_slots(account_id, &entry).ok()?;
        let _revision_guard = revision.guard()?;
        drop(registered);
        // The slot lock prevents token/auth changes; the existing revision
        // guard also fences removal, which does not acquire the async slot.
        Some(observe(slot.auth_state))
    }

    pub async fn invalidate_access_and_persist(
        &self,
        account_id: &str,
        now_ms: u64,
        persistence: &dyn TokenPersistenceAdapter,
    ) -> Result<(), TokenAuthorityError> {
        self.invalidate_access_generation_and_persist(account_id, None, now_ms, persistence)
            .await
            .map(|_| ())
    }

    pub async fn invalidate_access_generation_and_persist(
        &self,
        account_id: &str,
        failed_generation: Option<u64>,
        now_ms: u64,
        persistence: &dyn TokenPersistenceAdapter,
    ) -> Result<bool, TokenAuthorityError> {
        self.invalidate_access_with_fence(
            account_id,
            failed_generation,
            None,
            None,
            now_ms,
            persistence,
        )
        .await
    }

    /// A delayed refusal may reuse a persisted generation from another login.
    /// Bind invalidation to the exact in-memory credential incarnation.
    pub async fn invalidate_access_revision_and_persist(
        &self,
        account_id: &str,
        rejected_revision: &TokenDispatchRevision,
        now_ms: u64,
        persistence: &dyn TokenPersistenceAdapter,
    ) -> Result<bool, TokenAuthorityError> {
        self.invalidate_access_with_fence(
            account_id,
            None,
            None,
            Some(rejected_revision),
            now_ms,
            persistence,
        )
        .await
    }

    /// A remote 401 belongs to the exact bearer that was sent. Generation
    /// alone can be reused by a replacement login with the same account id.
    pub async fn invalidate_access_if_current_and_persist(
        &self,
        account_id: &str,
        rejected_tokens: &TokenSet,
        now_ms: u64,
        persistence: &dyn TokenPersistenceAdapter,
    ) -> Result<bool, TokenAuthorityError> {
        self.invalidate_access_with_fence(
            account_id,
            None,
            Some(rejected_tokens),
            None,
            now_ms,
            persistence,
        )
        .await
    }

    async fn invalidate_access_with_fence(
        &self,
        account_id: &str,
        failed_generation: Option<u64>,
        rejected_tokens: Option<&TokenSet>,
        rejected_revision: Option<&TokenDispatchRevision>,
        now_ms: u64,
        persistence: &dyn TokenPersistenceAdapter,
    ) -> Result<bool, TokenAuthorityError> {
        let slot_handle = self
            .registered_slot(account_id)
            .ok_or(TokenAuthorityError::AccountNotFound)?;
        let mut slot = slot_handle.lock().await;
        if failed_generation.is_some_and(|generation| slot.tokens.generation() != generation)
            || rejected_tokens.is_some_and(|tokens| slot.tokens != *tokens)
            || rejected_revision.is_some_and(|revision| *revision != slot_handle.snapshot())
        {
            return Ok(false);
        }
        {
            let Ok(_slots) = self.current_slots(account_id, &slot_handle) else {
                return Ok(false);
            };
            slot_handle.bump();
            slot.tokens.invalidate_at(now_ms);
        }
        self.persist_tokens(account_id, &slot_handle, &mut slot, persistence)
            .await?;
        Ok(true)
    }
}
