use super::*;

impl TokenAuthority {
    /// Finish interrupted writes before a token can be returned or refreshed again.
    pub(super) async fn flush_preparation_writes(
        &self,
        account_id: &str,
        entry: &Arc<TokenSlotEntry>,
        slot: &mut TokenSlot,
        persistence: Option<&dyn TokenPersistenceAdapter>,
    ) -> Result<(), TokenAuthorityError> {
        if !slot.token_persistence_pending && !slot.auth_state_persistence_pending {
            return Ok(());
        }
        let persistence = persistence.ok_or(TokenAuthorityError::PersistenceRequired)?;
        if slot.token_persistence_pending {
            self.persist_tokens(account_id, entry, slot, persistence)
                .await?;
        }
        self.persist_auth_state(account_id, entry, slot, Some(persistence))
            .await
    }

    pub(super) async fn persist_tokens(
        &self,
        account_id: &str,
        entry: &Arc<TokenSlotEntry>,
        slot: &mut TokenSlot,
        persistence: &dyn TokenPersistenceAdapter,
    ) -> Result<(), TokenAuthorityError> {
        slot.token_persistence_pending = true;
        persistence
            .persist_fenced(account_id, &slot.tokens, &entry.snapshot())
            .await
            .map_err(|failure| TokenAuthorityError::PersistenceFailed(failure.code))?;
        self.ensure_current_slot(account_id, entry)?;
        slot.token_persistence_pending = false;
        Ok(())
    }

    pub(super) async fn persist_auth_state(
        &self,
        account_id: &str,
        entry: &Arc<TokenSlotEntry>,
        slot: &mut TokenSlot,
        persistence: Option<&dyn TokenPersistenceAdapter>,
    ) -> Result<(), TokenAuthorityError> {
        let Some(persistence) = persistence else {
            return self.ensure_current_slot(account_id, entry);
        };
        slot.auth_state_persistence_pending = true;
        persistence
            .persist_auth_state_fenced(account_id, slot.auth_state, &entry.snapshot())
            .await
            .map_err(|failure| TokenAuthorityError::PersistenceFailed(failure.code))?;
        self.ensure_current_slot(account_id, entry)?;
        slot.auth_state_persistence_pending = false;
        Ok(())
    }
}
