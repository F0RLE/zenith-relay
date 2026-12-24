use sqlx::PgPool;
use std::{future::Future, time::Duration};
use tokio::sync::{Semaphore, SemaphorePermit};

const READ_DEADLINE: Duration = Duration::from_secs(3);

pub(crate) enum ReadError {
    Busy,
    TimedOut,
}

pub(crate) struct ReadBudget {
    running: Semaphore,
    waiting: Semaphore,
}

impl ReadBudget {
    pub(crate) fn new(pool: &PgPool, queued: usize) -> Self {
        Self::bounded(crate::db::shared_parallelism(pool), queued)
    }

    pub(crate) const fn bounded(running: usize, queued: usize) -> Self {
        Self {
            running: Semaphore::const_new(running),
            waiting: Semaphore::const_new(queued),
        }
    }

    async fn acquire(&self) -> Result<SemaphorePermit<'_>, ReadError> {
        if let Ok(slot) = self.running.try_acquire() {
            return Ok(slot);
        }
        let _queued = self.waiting.try_acquire().map_err(|_| ReadError::Busy)?;
        self.running.acquire().await.map_err(|_| ReadError::Busy)
    }

    /// Exports bound queue time separately from their database statement.
    pub(super) async fn wait(&self) -> Result<SemaphorePermit<'_>, ReadError> {
        tokio::time::timeout(READ_DEADLINE, self.acquire())
            .await
            .map_err(|_| ReadError::TimedOut)?
    }

    pub(crate) async fn run<T>(&self, read: impl Future<Output = T>) -> Result<T, ReadError> {
        tokio::time::timeout(READ_DEADLINE, async {
            let _slot = self.acquire().await?;
            Ok(read.await)
        })
        .await
        .map_err(|_| ReadError::TimedOut)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::postgres::PgPoolOptions;
    use std::{future::ready, pin::pin};

    #[tokio::test]
    async fn wider_pools_lend_reads_more_slots_but_leave_room_for_writes() {
        for (connections, expected) in [(1, 1), (4, 2), (19, 9), (64, 32)] {
            let pool = PgPoolOptions::new()
                .max_connections(connections)
                .connect_lazy("postgresql://fixture@localhost/fixture")
                .unwrap();
            let budget = ReadBudget::new(&pool, 0);
            assert_eq!(budget.running.available_permits(), expected);
            assert_eq!(pool.size(), 0);
        }
    }

    #[tokio::test]
    async fn a_full_read_queue_rejects_without_polling_work() {
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect_lazy("postgresql://fixture@localhost/fixture")
            .unwrap();
        let budget = ReadBudget::new(&pool, 1);
        let slot = budget.running.try_acquire().unwrap();
        let mut waiting = pin!(budget.run(async { "read" }));
        tokio::select! {
            biased;
            _ = &mut waiting => panic!("read should wait"),
            () = ready(()) => (),
        }
        assert!(matches!(
            budget
                .run(async { panic!("no database work on overload") })
                .await,
            Err(ReadError::Busy)
        ));
        drop(slot);
        assert_eq!(waiting.await.ok(), Some("read"));
        assert_eq!(budget.waiting.available_permits(), 1);
    }
}
