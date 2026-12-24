use super::{
    CatalogRefreshDeadline, CatalogRefreshOutcome, CatalogStatus, PRICING_REFRESH_INTERVAL_SECONDS,
    PricingCacheEnvelope, PricingCatalog, PricingCatalogHandle, PricingError,
};
use crate::catalog::refresh::{RefreshSchedule, cache_is_stale, http};
use crate::unix_time_ms as now_ms;
use reqwest::Client;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

pub const DEFAULT_CATALOG_MAX_AGE_MS: u64 = PRICING_REFRESH_INTERVAL_SECONDS * 1_000;
pub const MAX_CATALOG_RESPONSE_BYTES: usize = super::MAX_CACHE_BYTES;

mod refresh;
mod store;
pub use store::PricingCacheStore;
type RetainedPricingEnvelope = PricingCacheEnvelope<Arc<serde_json::value::RawValue>>;

struct PricingRefreshState {
    envelope: Option<RetainedPricingEnvelope>,
    status: CatalogStatus,
    last_error: Option<PricingError>,
    schedule: RefreshSchedule,
}

/// A refreshable immutable catalog. Construction only reads the local cache;
/// callers explicitly schedule `refresh` on a background task so startup and
/// request handling never wait on the network.
#[derive(Clone)]
pub struct PricingCatalogLoader {
    store: PricingCacheStore,
    client: Client,
    handle: PricingCatalogHandle,
    state: Arc<RwLock<PricingRefreshState>>,
    refresh_lock: Arc<tokio::sync::Mutex<()>>,
    schedule_changed: Arc<tokio::sync::Notify>,
    max_age_ms: u64,
}

impl PricingCatalogLoader {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, PricingError> {
        Self::open_with_max_age(path, DEFAULT_CATALOG_MAX_AGE_MS)
    }

    pub fn open_with_max_age(
        path: impl Into<PathBuf>,
        max_age_ms: u64,
    ) -> Result<Self, PricingError> {
        let store = PricingCacheStore::new(path);
        let (catalog, envelope, initial_error, status) = match store.read_catalog() {
            Ok(Some((envelope, catalog))) => {
                let status = if envelope_is_stale(&envelope, now_ms(), max_age_ms) {
                    CatalogStatus::Stale
                } else {
                    CatalogStatus::Current
                };
                (catalog, Some(envelope.into_compact()?), None, status)
            }
            Ok(None) => (PricingCatalog::empty(), None, None, CatalogStatus::Unloaded),
            Err(error) => (
                PricingCatalog::empty(),
                None,
                Some(error),
                CatalogStatus::Error,
            ),
        };
        let client = http::client().map_err(|_| PricingError::Network)?;
        Ok(Self {
            store,
            client,
            handle: catalog.handle(),
            state: Arc::new(RwLock::new(PricingRefreshState {
                envelope,
                status,
                last_error: initial_error,
                schedule: RefreshSchedule::default(),
            })),
            refresh_lock: Arc::new(tokio::sync::Mutex::new(())),
            schedule_changed: Arc::new(tokio::sync::Notify::new()),
            max_age_ms,
        })
    }

    pub fn snapshot(&self) -> Arc<PricingCatalog> {
        self.handle.snapshot()
    }

    pub fn source_memory_diagnostics(&self) -> Option<(usize, usize)> {
        let state = self.state.try_read().ok()?;
        Some((
            self.snapshot().entries.len(),
            state
                .envelope
                .as_ref()
                .map_or(0, |value| value.payload.get().len()),
        ))
    }

    pub fn status(&self) -> CatalogStatus {
        self.state
            .read()
            .expect("pricing state lock poisoned")
            .status
    }

    pub fn last_error(&self) -> Option<PricingError> {
        self.state
            .read()
            .expect("pricing state lock poisoned")
            .last_error
    }

    pub fn cache_path(&self) -> &Path {
        self.store.path()
    }

    pub fn refresh_due(&self, now_ms: u64) -> bool {
        self.next_refresh_deadline(now_ms).at_ms <= now_ms
    }

    /// Returns the next reason and wall-clock deadline for a background
    /// refresh. A startup validation is due once per loader instance even when
    /// the persisted cache is still fresh; after that, the cache TTL controls
    /// normal checks and the retry deadline takes precedence after failures.
    pub fn next_refresh_deadline(&self, now_ms: u64) -> CatalogRefreshDeadline {
        let state = self.state.read().expect("pricing state lock poisoned");
        state.schedule.deadline(now_ms, || {
            state
                .envelope
                .as_ref()
                .filter(|envelope| !envelope_is_stale(envelope, now_ms, self.max_age_ms))
                .map_or(now_ms, |envelope| {
                    envelope.fetched_at_ms.saturating_add(self.max_age_ms)
                })
        })
    }

    /// Wakes a background scheduler when a manual refresh or a completed
    /// attempt changes the next refresh deadline.
    pub async fn wait_for_schedule_change(&self) {
        self.schedule_changed.notified().await;
    }

    fn cached_envelope(&self) -> Option<RetainedPricingEnvelope> {
        self.state
            .read()
            .expect("pricing state lock poisoned")
            .envelope
            .clone()
    }
}

fn envelope_is_stale<P>(envelope: &PricingCacheEnvelope<P>, now_ms: u64, max_age_ms: u64) -> bool {
    cache_is_stale(envelope.fetched_at_ms, envelope.stale, now_ms, max_age_ms)
}

#[cfg(test)]
mod tests;
