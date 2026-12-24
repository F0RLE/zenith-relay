use super::{AccountAuthState, ReauthReason};
use crate::poison::mutex as lock;
use crate::providers::chatgpt::AgentIdentityCredential;
use futures_util::future::BoxFuture;
use futures_util::lock::Mutex as AsyncMutex;
use std::collections::HashMap;
use std::ops::Deref;
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

mod failure;
mod renewal;
mod revision;

pub use failure::{
    TokenAuthorityError, TokenPersistenceFailure, TokenRefreshFailure, TokenRefreshFailureKind,
    TokenRefreshStage,
};
pub use renewal::{RenewalGuard, RenewalMonitor, RenewalOrigin, RenewalStage, TokenRenewal};
use revision::DispatchRevisionState;
pub use revision::{TokenDispatchRevision, TokenDispatchRevisionGuard};

pub use set::{TokenRefresh, TokenSet};

pub trait TokenRefreshAdapter: Send + Sync {
    /// An explicit action may need more than a still-usable access token.
    fn needs_grant_completion(&self, _account_id: &str, _tokens: &TokenSet) -> bool {
        false
    }

    fn refresh<'a>(
        &'a self,
        account_id: &'a str,
        refresh_token: &'a str,
        now_ms: u64,
    ) -> BoxFuture<'a, Result<TokenRefresh, TokenRefreshFailure>>;

    /// Adapters that write credentials as part of refresh must override this
    /// method and hold the revision guard over their final synchronous write.
    /// Adapters that only perform the provider exchange can use the default.
    fn refresh_fenced<'a>(
        &'a self,
        account_id: &'a str,
        refresh_token: &'a str,
        now_ms: u64,
        _revision: &'a TokenDispatchRevision,
        _renewal: &'a mut TokenRenewal,
    ) -> BoxFuture<'a, Result<TokenRefresh, TokenRefreshFailure>> {
        self.refresh(account_id, refresh_token, now_ms)
    }
}

pub trait TokenPersistenceAdapter: Send + Sync {
    fn persist<'a>(
        &'a self,
        account_id: &'a str,
        tokens: &'a TokenSet,
    ) -> BoxFuture<'a, Result<(), TokenPersistenceFailure>>;

    /// Secret stores with reusable account ids must override this and hold the
    /// revision guard over the final write after any asynchronous lock wait.
    fn persist_fenced<'a>(
        &'a self,
        account_id: &'a str,
        tokens: &'a TokenSet,
        _revision: &'a TokenDispatchRevision,
    ) -> BoxFuture<'a, Result<(), TokenPersistenceFailure>> {
        self.persist(account_id, tokens)
    }

    fn persist_auth_state<'a>(
        &'a self,
        account_id: &'a str,
        auth_state: AccountAuthState,
    ) -> BoxFuture<'a, Result<(), TokenPersistenceFailure>>;

    fn persist_auth_state_fenced<'a>(
        &'a self,
        account_id: &'a str,
        auth_state: AccountAuthState,
        _revision: &'a TokenDispatchRevision,
    ) -> BoxFuture<'a, Result<(), TokenPersistenceFailure>> {
        self.persist_auth_state(account_id, auth_state)
    }

    fn persist_agent_task_id<'a>(
        &'a self,
        account_id: &'a str,
        expected_task_id: Option<&'a str>,
        task_id: &'a str,
    ) -> BoxFuture<'a, Result<String, TokenPersistenceFailure>>;

    /// Host adapters compare the entire identity after the provider call and
    /// before the durable task write, not only a possibly empty task id.
    fn persist_agent_task_id_for_identity<'a>(
        &'a self,
        account_id: &'a str,
        expected: &'a AgentIdentityCredential,
        task_id: &'a str,
    ) -> BoxFuture<'a, Result<String, TokenPersistenceFailure>> {
        self.persist_agent_task_id(account_id, expected.task_id(), task_id)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrepareStatus {
    Ready,
    Refreshed,
}

#[derive(Clone, Debug)]
pub struct PreparedToken {
    pub status: PrepareStatus,
    pub tokens: TokenSet,
    pub(crate) dispatch_revision: TokenDispatchRevision,
}

/// Preparation failures carry the credential revision that produced them.
/// Callers may update runtime health only while that revision is current.
#[derive(Debug)]
pub struct TokenPreparationFailure {
    pub error: TokenAuthorityError,
    pub revision: Option<TokenDispatchRevision>,
}

impl PreparedToken {
    /// Identifies the exact credential incarnation used by an upstream request.
    pub fn dispatch_revision(&self) -> &TokenDispatchRevision {
        &self.dispatch_revision
    }
}

/// A point-in-time read of one registration, not a dispatch permit.
pub struct AccountAuthorizationSnapshot {
    pub tokens: TokenSet,
    pub auth_state: AccountAuthState,
}

struct TokenSlot {
    tokens: TokenSet,
    auth_state: AccountAuthState,
    token_persistence_pending: bool,
    auth_state_persistence_pending: bool,
    refresh_deferred_until_ms: Option<u64>,
}

struct TokenSlotEntry {
    slot: AsyncMutex<TokenSlot>,
    revision: Arc<RwLock<DispatchRevisionState>>,
    // The credential lock is held across the exchange. Presentation must never wait for it.
    renewing_generation: Mutex<Option<u64>>,
}

impl TokenSlotEntry {
    fn new(slot: TokenSlot) -> Self {
        Self {
            slot: AsyncMutex::new(slot),
            renewing_generation: Mutex::new(None),
            revision: Arc::new(RwLock::new(DispatchRevisionState {
                revision_number: 0,
                active: true,
            })),
        }
    }

    fn bump(&self) {
        let mut revision = crate::poison::write(&self.revision);
        revision.revision_number = revision
            .revision_number
            .checked_add(1)
            .expect("token revision exhausted");
    }

    fn retire(&self) {
        let mut revision = crate::poison::write(&self.revision);
        revision.active = false;
    }

    fn snapshot(&self) -> TokenDispatchRevision {
        let expected_revision = crate::poison::read(&self.revision).revision_number;
        TokenDispatchRevision {
            state: self.revision.clone(),
            expected_revision,
        }
    }

    fn prepared(&self, slot: &TokenSlot, status: PrepareStatus) -> PreparedToken {
        PreparedToken {
            status,
            tokens: slot.tokens.clone(),
            dispatch_revision: self.snapshot(),
        }
    }
}

impl Deref for TokenSlotEntry {
    type Target = AsyncMutex<TokenSlot>;

    fn deref(&self) -> &Self::Target {
        &self.slot
    }
}

impl TokenSlot {
    fn fresh(tokens: TokenSet, auth_state: AccountAuthState) -> Self {
        Self {
            tokens,
            auth_state,
            token_persistence_pending: false,
            auth_state_persistence_pending: false,
            refresh_deferred_until_ms: None,
        }
    }
}

enum PreparedTokenSlot {
    Existing {
        slot: Arc<TokenSlotEntry>,
        candidate: TokenSlot,
    },
    Inserted,
}

pub struct TokenAuthority {
    slots: Mutex<HashMap<String, Arc<TokenSlotEntry>>>,
    max_accounts: usize,
    renewal_monitor: Option<Arc<dyn RenewalMonitor>>,
}

impl TokenAuthority {
    pub fn new(max_accounts: usize) -> Result<Self, TokenAuthorityError> {
        if max_accounts == 0 {
            return Err(TokenAuthorityError::InvalidCapacity);
        }
        Ok(Self {
            slots: Mutex::new(HashMap::new()),
            max_accounts,
            renewal_monitor: None,
        })
    }

    pub fn with_renewal_monitor(mut self, monitor: Arc<dyn RenewalMonitor>) -> Self {
        self.renewal_monitor = Some(monitor);
        self
    }

    /// Read-only progress for the current registration, not an authorization decision.
    pub fn renewing_generation(&self, account_id: &str) -> Option<u64> {
        let slots = crate::poison::try_mutex(&self.slots)?;
        *lock(&slots.get(account_id)?.renewing_generation)
    }

    /// Validates an account identifier and atomically either creates its
    /// initial slot or returns the existing slot with the caller's candidate.
    /// The standard mutex is released before any async slot lock is awaited.
    fn prepare_slot(
        &self,
        account_id: &str,
        candidate: TokenSlot,
    ) -> Result<PreparedTokenSlot, TokenAuthorityError> {
        let account_id = account_id.trim();
        if account_id.is_empty() {
            return Err(TokenAuthorityError::InvalidAccountId);
        }

        let mut slots = lock(&self.slots);
        if let Some(slot) = slots.get(account_id) {
            return Ok(PreparedTokenSlot::Existing {
                slot: slot.clone(),
                candidate,
            });
        }
        if slots.len() >= self.max_accounts {
            return Err(TokenAuthorityError::CapacityReached);
        }
        slots.insert(
            account_id.to_string(),
            Arc::new(TokenSlotEntry::new(candidate)),
        );
        Ok(PreparedTokenSlot::Inserted)
    }

    fn registered_slot(&self, account_id: &str) -> Option<Arc<TokenSlotEntry>> {
        lock(&self.slots).get(account_id).cloned()
    }

    fn current_slots<'a>(
        &'a self,
        account_id: &str,
        entry: &Arc<TokenSlotEntry>,
    ) -> Result<MutexGuard<'a, HashMap<String, Arc<TokenSlotEntry>>>, TokenAuthorityError> {
        let slots = lock(&self.slots);
        if slots
            .get(account_id.trim())
            .is_none_or(|registered| !Arc::ptr_eq(registered, entry))
        {
            return Err(TokenAuthorityError::AccountNotFound);
        }
        Ok(slots)
    }

    fn ensure_current_slot(
        &self,
        account_id: &str,
        entry: &Arc<TokenSlotEntry>,
    ) -> Result<(), TokenAuthorityError> {
        self.current_slots(account_id, entry).map(|_| ())
    }
}

mod persistence;
mod prepare;
mod registry;
mod set;

#[cfg(test)]
mod tests;
