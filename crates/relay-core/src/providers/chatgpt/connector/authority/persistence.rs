use super::super::credentials::{CredentialErrorCode, CredentialStore};
use super::super::oauth::OAuthClientKind;
use super::{CredentialLockError, CredentialLocks};
use crate::accounts::SecretBackend;
use crate::accounts::{
    AccountAuthState, TokenDispatchRevision, TokenPersistenceAdapter, TokenPersistenceFailure,
    TokenSet,
};
use crate::error_codes;
use crate::providers::chatgpt::AgentIdentityCredential;
use std::{future::Future, pin::Pin, sync::Arc};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MetadataSinkError;

pub trait AccountMetadataSink: Send + Sync {
    fn persist_generation<'a>(
        &'a self,
        local_account_id: &'a str,
        generation: u64,
        updated_at_ms: u64,
    ) -> Pin<Box<dyn Future<Output = Result<(), MetadataSinkError>> + Send + 'a>>;

    fn persist_auth_state<'a>(
        &'a self,
        local_account_id: &'a str,
        auth_state: AccountAuthState,
    ) -> Pin<Box<dyn Future<Output = Result<(), MetadataSinkError>> + Send + 'a>>;
}

pub struct CredentialPersistence<B, M> {
    credentials: CredentialStore<B>,
    metadata: Arc<M>,
    locks: Arc<dyn CredentialLocks>,
}

impl<B, M> CredentialPersistence<B, M> {
    pub fn new(
        credentials: CredentialStore<B>,
        metadata: Arc<M>,
        locks: Arc<dyn CredentialLocks>,
    ) -> Self {
        Self {
            credentials,
            metadata,
            locks,
        }
    }
}

impl<B, M> CredentialPersistence<B, M>
where
    B: SecretBackend + Send + Sync,
    M: AccountMetadataSink,
{
    async fn persist_inner(
        &self,
        account_id: &str,
        tokens: &TokenSet,
        revision: Option<&TokenDispatchRevision>,
    ) -> Result<(), TokenPersistenceFailure> {
        let _lock = self
            .locks
            .acquire(account_id)
            .await
            .map_err(persistence_lock_failure)?;
        let stored = {
            // No await between the incarnation check, credential read and
            // write. Deletion and import also wait for the process lock.
            let _fence = revision
                .map(|revision| revision.guard().ok_or_else(superseded_persistence))
                .transpose()?;
            let mut stored_credentials = self
                .credentials
                .require(account_id)
                .map_err(|_| TokenPersistenceFailure::new(error_codes::CREDENTIAL_LOAD_FAILED))?;
            // invalidate_at advances the generation without issuing a new
            // bearer. A concurrent BPS rotation can have the same generation
            // and an earlier timestamp, even if only its checkpoint survived.
            let bps_rejection = stored_credentials.oauth_client_kind() == OAuthClientKind::ExcelBps
                && tokens.expires_at_ms() == Some(tokens.issued_at_ms());
            if bps_rejection && stored_credentials.generation() < tokens.generation() {
                match self.credentials.recover_token_rotation(&stored_credentials) {
                    Ok(Some(rotated)) => stored_credentials = rotated,
                    Ok(None) => {}
                    Err(error) if error.code == CredentialErrorCode::RotationOutcomeUnknown => {}
                    Err(_) => {
                        return Err(TokenPersistenceFailure::new(
                            error_codes::CREDENTIAL_PERSIST_FAILED,
                        ));
                    }
                }
            }
            if stored_credentials.token_version() >= tokens.version()
                || (bps_rejection && stored_credentials.generation() == tokens.generation())
            {
                stored_credentials
            } else {
                let updated = stored_credentials
                    .with_token_set(tokens)
                    .map_err(|_| TokenPersistenceFailure::new(error_codes::INVALID_TOKEN_SET))?;
                self.credentials.save(&updated).map_err(|_| {
                    TokenPersistenceFailure::new(error_codes::CREDENTIAL_PERSIST_FAILED)
                })?;
                updated
            }
        };
        // A pending write can also be a bearer invalidation, not a rotation.
        self.credentials
            .finish_token_persistence(&stored)
            .map_err(|_| TokenPersistenceFailure::new(error_codes::CREDENTIAL_PERSIST_FAILED))?;
        self.metadata
            .persist_generation(account_id, stored.generation(), stored.issued_at_ms())
            .await
            .map_err(|_| TokenPersistenceFailure::new(error_codes::METADATA_PERSIST_FAILED))
    }

    async fn persist_auth_state_inner(
        &self,
        account_id: &str,
        auth_state: AccountAuthState,
        revision: Option<&TokenDispatchRevision>,
    ) -> Result<(), TokenPersistenceFailure> {
        let _lock = self
            .locks
            .acquire(account_id)
            .await
            .map_err(persistence_lock_failure)?;
        if revision.is_some_and(|revision| revision.guard().is_none()) {
            return Err(superseded_persistence());
        }
        // The process lock is retained through the metadata sink's async
        // runtime update; delete/import cannot reuse this account id meanwhile.
        self.metadata
            .persist_auth_state(account_id, auth_state)
            .await
            .map_err(|_| TokenPersistenceFailure::new(error_codes::METADATA_PERSIST_FAILED))
    }

    async fn persist_agent_task_inner(
        &self,
        account_id: &str,
        expected_task_id: Option<&str>,
        expected_identity: Option<&AgentIdentityCredential>,
        task_id: &str,
    ) -> Result<String, TokenPersistenceFailure> {
        let _lock = self
            .locks
            .acquire(account_id)
            .await
            .map_err(persistence_lock_failure)?;
        let stored_credentials = self
            .credentials
            .require(account_id)
            .map_err(|_| TokenPersistenceFailure::new(error_codes::CREDENTIAL_LOAD_FAILED))?;
        let agent = stored_credentials
            .agent_identity()
            .ok_or_else(superseded_persistence)?;
        if expected_identity.is_some_and(|expected| {
            agent.private_key() != expected.private_key()
                || agent.runtime_id() != expected.runtime_id()
                || expected.task_id() != expected_task_id
        }) {
            return Err(superseded_persistence());
        }
        if let Some(stored_task_id) = agent
            .task_id()
            .filter(|stored_task_id| Some(*stored_task_id) != expected_task_id)
        {
            return Ok(stored_task_id.to_string());
        }
        let updated = stored_credentials
            .with_agent_task_id(task_id.to_string())
            .map_err(|_| TokenPersistenceFailure::new(error_codes::INVALID_AGENT_TASK_ID))?;
        self.credentials
            .save(&updated)
            .map_err(|_| TokenPersistenceFailure::new(error_codes::CREDENTIAL_PERSIST_FAILED))?;
        Ok(task_id.to_string())
    }
}

fn persistence_lock_failure(error: CredentialLockError) -> TokenPersistenceFailure {
    TokenPersistenceFailure::new(&super::lock_refresh_failure(error).code)
}

fn superseded_persistence() -> TokenPersistenceFailure {
    TokenPersistenceFailure::new("credential_superseded")
}

impl<B, M> TokenPersistenceAdapter for CredentialPersistence<B, M>
where
    B: SecretBackend + Send + Sync,
    M: AccountMetadataSink,
{
    fn persist<'a>(
        &'a self,
        local_account_id: &'a str,
        tokens: &'a TokenSet,
    ) -> Pin<Box<dyn Future<Output = Result<(), TokenPersistenceFailure>> + Send + 'a>> {
        Box::pin(self.persist_inner(local_account_id, tokens, None))
    }

    fn persist_fenced<'a>(
        &'a self,
        local_account_id: &'a str,
        tokens: &'a TokenSet,
        revision: &'a TokenDispatchRevision,
    ) -> Pin<Box<dyn Future<Output = Result<(), TokenPersistenceFailure>> + Send + 'a>> {
        Box::pin(self.persist_inner(local_account_id, tokens, Some(revision)))
    }

    fn persist_auth_state<'a>(
        &'a self,
        local_account_id: &'a str,
        auth_state: AccountAuthState,
    ) -> Pin<Box<dyn Future<Output = Result<(), TokenPersistenceFailure>> + Send + 'a>> {
        Box::pin(self.persist_auth_state_inner(local_account_id, auth_state, None))
    }

    fn persist_auth_state_fenced<'a>(
        &'a self,
        local_account_id: &'a str,
        auth_state: AccountAuthState,
        revision: &'a TokenDispatchRevision,
    ) -> Pin<Box<dyn Future<Output = Result<(), TokenPersistenceFailure>> + Send + 'a>> {
        Box::pin(self.persist_auth_state_inner(local_account_id, auth_state, Some(revision)))
    }

    fn persist_agent_task_id<'a>(
        &'a self,
        local_account_id: &'a str,
        expected_task_id: Option<&'a str>,
        task_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, TokenPersistenceFailure>> + Send + 'a>> {
        Box::pin(self.persist_agent_task_inner(local_account_id, expected_task_id, None, task_id))
    }

    fn persist_agent_task_id_for_identity<'a>(
        &'a self,
        local_account_id: &'a str,
        expected: &'a AgentIdentityCredential,
        task_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, TokenPersistenceFailure>> + Send + 'a>> {
        Box::pin(self.persist_agent_task_inner(
            local_account_id,
            expected.task_id(),
            Some(expected),
            task_id,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistence_failures_preserve_safe_lock_and_revision_causes() {
        for (failure, expected) in [
            (
                CredentialLockError::Timeout,
                error_codes::REFRESH_LOCK_TIMEOUT,
            ),
            (
                CredentialLockError::InvalidIdentity,
                error_codes::INVALID_ACCOUNT_ID,
            ),
            (
                CredentialLockError::InvalidConfiguration,
                error_codes::REFRESH_LOCK_CONFIGURATION,
            ),
            (
                CredentialLockError::Io,
                error_codes::REFRESH_LOCK_UNAVAILABLE,
            ),
            (
                CredentialLockError::UnsafePath,
                error_codes::REFRESH_LOCK_UNAVAILABLE,
            ),
        ] {
            assert_eq!(persistence_lock_failure(failure).code, expected);
        }
        assert_eq!(superseded_persistence().code, "credential_superseded");
    }
}
