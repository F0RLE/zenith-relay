use sqlx::{Connection, PgConnection, PgPool};
use std::time::Duration;
use tokio::time::{sleep, timeout};

pub struct ControlLease(PgConnection);

impl ControlLease {
    pub async fn acquire(pool: &PgPool) -> Result<Self, &'static str> {
        Self::try_acquire(pool)
            .await?
            .ok_or("serve already runs for this installation")
    }

    pub async fn try_acquire(pool: &PgPool) -> Result<Option<Self>, &'static str> {
        const UNAVAILABLE: &str = "cannot acquire the serve process lock";
        // Never return a session holding the lock to the pool.
        let mut connection = pool.acquire().await.map_err(|_| UNAVAILABLE)?.detach();
        let acquired: bool = sqlx::query_scalar(
            "SELECT pg_catalog.pg_try_advisory_lock(
                pg_catalog.hashtextextended('zenith-relay-hosted:serve', 0)
            )",
        )
        .fetch_one(&mut connection)
        .await
        .map_err(|_| UNAVAILABLE)?;
        Ok(acquired.then_some(Self(connection)))
    }

    pub async fn reset_owner_sessions(&mut self, origin: &str) -> Result<(), &'static str> {
        sqlx::query("SELECT relay_hosted.reset_owner_browser_sessions($1)")
            .bind(origin)
            .execute(&mut self.0)
            .await
            .map_err(|_| "could not invalidate previous owner browser sessions")?;
        Ok(())
    }

    pub async fn wait_lost(&mut self) -> &'static str {
        let budget = Duration::from_secs(2);
        loop {
            sleep(budget).await;
            if !matches!(timeout(budget, self.0.ping()).await, Ok(Ok(()))) {
                return "serve process lock lost";
            }
        }
    }
}
