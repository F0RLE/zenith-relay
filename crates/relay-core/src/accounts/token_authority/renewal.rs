use super::{
    PrepareStatus, PreparedToken, TokenAuthority, TokenPersistenceAdapter, TokenPreparationFailure,
    TokenRefreshAdapter, TokenRefreshFailure, TokenRefreshFailureKind, TokenRefreshStage,
    TokenSlotEntry, lock,
};
use futures_util::future::BoxFuture;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenewalOrigin {
    Gateway,
    Management,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenewalStage {
    Exchange,
    VerifyingSavedReply,
    Persisting,
    Settled,
}

/// A host can close admission atomically with observing its outstanding rotations.
pub trait RenewalMonitor: Send + Sync {
    fn start(self: Arc<Self>, account_id: &str, generation: u64) -> Option<Box<dyn RenewalGuard>>;
}

pub trait RenewalGuard: Send {
    fn stage(&mut self, stage: RenewalStage);
    fn origin(&mut self, _origin: RenewalOrigin) {}
    fn detached(&mut self) {}
    fn settled(&mut self, _status: Option<PrepareStatus>) {
        self.stage(RenewalStage::Settled);
    }
}

type Admission = Arc<Mutex<Option<Box<dyn RenewalGuard>>>>;

/// The connector admits the exchange, but the authority owns its lifetime
/// through the final generation/auth-state write. No token material is retained.
#[derive(Default)]
pub struct TokenRenewal {
    monitor: Option<Arc<dyn RenewalMonitor>>,
    admission: Option<Admission>,
    origin: Option<RenewalOrigin>,
    pub(super) slot: Option<Arc<TokenSlotEntry>>,
}

impl Drop for TokenRenewal {
    fn drop(&mut self) {
        if let Some(slot) = &self.slot {
            *lock(&slot.renewing_generation) = None;
        }
    }
}

impl TokenRenewal {
    pub(super) fn new(monitor: Option<Arc<dyn RenewalMonitor>>) -> Self {
        Self {
            admission: monitor.as_ref().map(|_| Admission::default()),
            monitor,
            origin: None,
            slot: None,
        }
    }

    pub(crate) fn start(
        &mut self,
        account_id: &str,
        generation: u64,
    ) -> Result<(), TokenRefreshFailure> {
        if let (Some(monitor), Some(admission)) = (self.monitor.take(), &self.admission) {
            let mut guard = monitor.start(account_id, generation).ok_or_else(|| {
                // No exchange, failure backoff, or retry timer in a closing process.
                TokenRefreshFailure::new(TokenRefreshFailureKind::Deferred, "renewal_stopping")
                    .with_stage(TokenRefreshStage::Preflight)
            })?;
            if let Some(origin) = self.origin {
                guard.origin(origin);
            }
            *lock(admission) = Some(guard);
        }
        if let Some(slot) = &self.slot {
            *lock(&slot.renewing_generation) = Some(generation);
        }
        Ok(())
    }

    pub(crate) fn stage(&mut self, stage: RenewalStage) {
        self.with_guard(|guard| guard.stage(stage));
    }

    pub(super) fn settled(&mut self, status: Option<PrepareStatus>) {
        self.with_guard(|guard| guard.settled(status));
    }

    fn with_guard(&self, apply: impl FnOnce(&mut dyn RenewalGuard)) {
        if let Some(admission) = &self.admission
            && let Some(guard) = lock(admission).as_mut()
        {
            apply(guard.as_mut());
        }
    }
}

type Preparation = Result<PreparedToken, TokenPreparationFailure>;

/// Only the authority's future may outlive a cancelled caller. Never detach the
/// surrounding request, its lease, or a second invocation of the adapter.
struct PendingPreparation {
    work: Option<BoxFuture<'static, Preparation>>,
    admission: Admission,
    runtime: tokio::runtime::Handle,
}

impl Drop for PendingPreparation {
    fn drop(&mut self) {
        let Some(work) = self.work.take() else {
            return;
        };
        // Resuming a panicked future is invalid. A queued waiter, including
        // one awaiting provider admission, has no exchange to finish.
        if std::thread::panicking() {
            return;
        }
        {
            let mut admission = lock(&self.admission);
            let Some(guard) = admission.as_mut() else {
                return;
            };
            guard.detached();
        }
        self.runtime.spawn(async move {
            let _ = work.await;
        });
    }
}

impl TokenAuthority {
    /// Desktop monitors grant admission. Poll inline on the normal path, but
    /// let an admitted exchange finish its existing fenced writes on cancellation.
    pub async fn prepare_for_host(
        self: &Arc<Self>,
        account_id: &str,
        now_ms: u64,
        refresh_skew_ms: u64,
        adapter: Arc<dyn TokenRefreshAdapter>,
        persistence: Arc<dyn TokenPersistenceAdapter>,
        origin: RenewalOrigin,
    ) -> Preparation {
        let mut renewal = TokenRenewal::new(self.renewal_monitor.clone());
        renewal.origin = Some(origin);
        let (Some(admission), Ok(runtime)) = (
            renewal.admission.clone(),
            tokio::runtime::Handle::try_current(),
        ) else {
            return self
                .prepare_inner(
                    account_id,
                    now_ms,
                    refresh_skew_ms,
                    adapter.as_ref(),
                    Some(persistence.as_ref()),
                    renewal,
                )
                .await;
        };
        let authority = self.clone();
        let id = account_id.to_owned();
        let mut pending = PendingPreparation {
            admission,
            runtime,
            work: Some(Box::pin(async move {
                authority
                    .prepare_inner(
                        &id,
                        now_ms,
                        refresh_skew_ms,
                        adapter.as_ref(),
                        Some(persistence.as_ref()),
                        renewal,
                    )
                    .await
            })),
        };
        let result = pending
            .work
            .as_mut()
            .expect("preparation not yet polled")
            .await;
        pending.work = None;
        result
    }
}
