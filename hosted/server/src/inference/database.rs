use super::recovery::RecoveryMetrics;
use sqlx::PgPool;
use std::future::Future;
use tokio::sync::{Semaphore, SemaphorePermit};

/// One worker pool, shared by ingress, probes and both maintenance loops.
/// Planning and background work together leave the last connection available
/// for execution and settlement. A one-connection pool can only serialize.
pub struct WorkerDatabase {
    pub(crate) pool: PgPool,
    pub(crate) recovery: RecoveryMetrics,
    planning: Semaphore,
}

impl WorkerDatabase {
    pub(crate) fn new(pool: PgPool) -> Self {
        let size = pool.options().get_max_connections();
        Self {
            pool,
            recovery: RecoveryMetrics::default(),
            planning: Semaphore::new(size.saturating_sub(1).max(1) as usize),
        }
    }

    pub(crate) async fn slot(&self) -> SemaphorePermit<'_> {
        self.planning.acquire().await.expect("private semaphore")
    }

    pub(super) fn try_slot(&self) -> Option<SemaphorePermit<'_>> {
        self.planning.try_acquire().ok()
    }

    pub(crate) async fn check_installation(
        &self,
        origin: &str,
    ) -> Result<(), crate::db::InstallationError> {
        self.limited(crate::db::check_installation(&self.pool, origin))
            .await
    }

    /// Poll one database operation only after admission, inside its deadline.
    pub(crate) async fn limited<T>(&self, work: impl Future<Output = T>) -> T {
        let _slot = self.slot().await;
        work.await
    }
}
