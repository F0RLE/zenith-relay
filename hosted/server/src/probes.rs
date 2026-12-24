//! Operator probes on the private listeners, outside the public edge routes.
mod metrics;
pub(crate) use metrics::loopback_host;

use crate::{db, inference::TextProbes, vault::Vault};
use axum::{Router, extract::State, http::StatusCode, routing::get};
use sqlx::PgPool;
use std::{sync::Arc, time::Duration};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};

pub(crate) enum Stores {
    Control(PgPool),
    Text(Vault, TextProbes),
    Transfers(Vault),
}

struct Readiness {
    stores: Stores,
    origin: String,
    checking: Arc<Semaphore>,
}

pub(crate) fn routes<S: Clone + Send + Sync + 'static>(origin: &str, stores: Stores) -> Router<S> {
    Router::new()
        .route("/health/live", get(|| async { StatusCode::OK }))
        .route("/health/ready", get(ready))
        .route("/metrics", get(metrics::scrape))
        .with_state(Arc::new(Readiness {
            stores,
            origin: origin.to_owned(),
            checking: Arc::new(Semaphore::new(1)),
        }))
}

async fn ready(State(state): State<Arc<Readiness>>) -> StatusCode {
    let Some(slot) = state.slot() else {
        return StatusCode::SERVICE_UNAVAILABLE;
    };
    if state.check(slot).await {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}

impl Readiness {
    fn slot(&self) -> Option<Arc<OwnedSemaphorePermit>> {
        self.checking.clone().try_acquire_owned().ok().map(Arc::new)
    }

    async fn check(&self, slot: Arc<OwnedSemaphorePermit>) -> bool {
        matches!(
            tokio::time::timeout(Duration::from_secs(1), self.check_stores(slot)).await,
            Ok(true)
        )
    }

    async fn check_stores(&self, slot: Arc<OwnedSemaphorePermit>) -> bool {
        let vault = match &self.stores {
            Stores::Control(pool) => return db::storage_ready(pool, &self.origin, None).await,
            Stores::Text(vault, probes) => {
                let ready = db::storage_ready(&probes.db.pool, &self.origin, None);
                if !probes.db.limited(ready).await {
                    return false;
                }
                vault
            }
            Stores::Transfers(vault) => vault,
        };
        if !vault.storage_binding_ready(&self.origin).await {
            return false;
        }
        let vault = vault.clone();
        let (result, done) = oneshot::channel();
        // A stalled read holds the only probe slot but must not join Tokio shutdown.
        if std::thread::Builder::new()
            .name("relay-vault-probe".into())
            .spawn(move || {
                let ready = vault.storage_marker_ready();
                drop(slot);
                let _ = result.send(ready);
            })
            .is_err()
        {
            return false;
        }
        done.await.unwrap_or(false)
    }
}
