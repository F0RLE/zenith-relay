use sqlx::PgPool;
use std::{future::Future, time::Duration};
use tokio::sync::Semaphore;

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
        let slots = (pool.options().get_max_connections() / 2).clamp(1, 4);
        Self::bounded(slots as usize, queued)
    }

    pub(crate) fn bounded(running: usize, queued: usize) -> Self {
        Self {
            running: Semaphore::new(running),
            waiting: Semaphore::new(queued),
        }
    }

    pub(crate) async fn run<T>(&self, read: impl Future<Output = T>) -> Result<T, ReadError> {
        tokio::time::timeout(READ_DEADLINE, async {
            let _slot = match self.running.try_acquire() {
                Ok(slot) => slot,
                Err(_) => {
                    let _queued = self.waiting.try_acquire().map_err(|_| ReadError::Busy)?;
                    self.running.acquire().await.map_err(|_| ReadError::Busy)?
                }
            };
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
