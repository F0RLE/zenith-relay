use super::{
    CEREBRAS_MODELS_SOURCE_URL, CatalogChange, LITELLM_MODELS_SOURCE_URL,
    MODELS_DEV_DETAILS_SOURCE_URL, MODELS_DEV_SOURCE_URL, MODELS_DEV_V2_SOURCE_URL,
    MetadataSourceStatus, ModelMetadataCatalog, ModelMetadataCatalogHandle,
    OPENROUTER_MODELS_SOURCE_URL, VERCEL_MODELS_SOURCE_URL, merged_metadata_payload_hash,
    metadata_payload_hash,
};
use crate::{
    catalog::refresh::{CatalogRefreshDeadline, CatalogRefreshOutcome, CatalogStatus, http},
    catalog_io::CatalogIoError,
};
use reqwest::Client;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

mod cache;
mod guard;
mod source;

use source::{
    PreparedCatalog, SourceEnvelope, SourceState, catalog_from_payload, merge_payloads,
    refresh_catalog_status,
};

const REFRESH_INTERVAL_MS: u64 = 60 * 60 * 1_000;
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_AUXILIARY_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_CACHE_BYTES: usize = 64 * 1024 * 1024;
const SOURCE_COUNT: usize = 7;
const SOURCES: [&str; SOURCE_COUNT] = [
    "models_dev",
    "models_dev_details",
    "openrouter",
    "litellm",
    "models_dev_v2",
    "vercel",
    "cerebras",
];
const URLS: [&str; SOURCE_COUNT] = [
    MODELS_DEV_SOURCE_URL,
    MODELS_DEV_DETAILS_SOURCE_URL,
    OPENROUTER_MODELS_SOURCE_URL,
    LITELLM_MODELS_SOURCE_URL,
    MODELS_DEV_V2_SOURCE_URL,
    VERCEL_MODELS_SOURCE_URL,
    CEREBRAS_MODELS_SOURCE_URL,
];
const CACHE_FORMAT: &str = "zenith-relay-merged-model-metadata-cache";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelMetadataError {
    InvalidCatalog,
    SuspiciousReplacement,
    InvalidCache,
    CacheTooLarge,
    Io,
    Network,
    HttpStatus(u16),
}
impl std::fmt::Display for ModelMetadataError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidCatalog => formatter.write_str("model metadata catalog is invalid"),
            Self::SuspiciousReplacement => {
                formatter.write_str("model catalog shrinkage needs confirmation")
            }
            Self::InvalidCache => formatter.write_str("model metadata cache is invalid"),
            Self::CacheTooLarge => formatter.write_str("model metadata catalog is too large"),
            Self::Io => formatter.write_str("model metadata cache I/O failed"),
            Self::Network => formatter.write_str("model metadata refresh failed"),
            Self::HttpStatus(status) => write!(formatter, "model metadata returned HTTP {status}"),
        }
    }
}
impl std::error::Error for ModelMetadataError {}

#[derive(Clone)]
pub struct ModelMetadataCatalogLoader {
    path: PathBuf,
    client: Client,
    handle: ModelMetadataCatalogHandle,
    state: Arc<RwLock<[SourceState; SOURCE_COUNT]>>,
    change: Arc<RwLock<Option<Arc<CatalogChange>>>>,
    refresh_lock: Arc<tokio::sync::Mutex<()>>,
    schedule_changed: Arc<tokio::sync::Notify>,
    max_age_ms: u64,
    // Private injection point for deterministic HTTP tests; production URLs
    // are fixed, never obtained from a provider response or cache payload.
    urls: [String; SOURCE_COUNT],
}
impl ModelMetadataCatalogLoader {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, ModelMetadataError> {
        Self::open_with_max_age(path, REFRESH_INTERVAL_MS)
    }
    pub fn open_with_max_age(
        path: impl Into<PathBuf>,
        max_age_ms: u64,
    ) -> Result<Self, ModelMetadataError> {
        let path = path.into();
        let max_age_ms = max_age_ms.max(1);
        let now = crate::unix_time_ms();
        let (mut states, parsed) = cache::read_states(&path, now, max_age_ms);
        // Consume the already-validated trees instead of retaining all sources
        // alongside the merged records. The immutable raw envelopes stay intact.
        let merged_catalog_payload =
            match merge_payloads(parsed, source::stale_sources(&states, now, max_age_ms)) {
                Ok(payload) => payload,
                Err(_) => {
                    // Valid individual envelopes may exceed the combined budget.
                    // Keep their bytes for recovery, but never publish a subset.
                    for state in &mut states {
                        if let Some(mut envelope) = state.envelope.take() {
                            envelope.stale = true;
                            *state = SourceState::new(
                                Some(envelope),
                                Some(ModelMetadataError::InvalidCache),
                                now,
                                max_age_ms,
                            );
                        }
                    }
                    serde_json::json!({})
                }
            };
        let revision = merged_metadata_payload_hash(&merged_catalog_payload).ok();
        let catalog =
            catalog_from_payload(&states, merged_catalog_payload, revision, now, max_age_ms);
        let client = http::client().map_err(|_| ModelMetadataError::Network)?;
        Ok(Self {
            path,
            client,
            handle: ModelMetadataCatalogHandle::new(catalog),
            state: Arc::new(RwLock::new(states)),
            change: Default::default(),
            refresh_lock: Arc::new(tokio::sync::Mutex::new(())),
            schedule_changed: Arc::new(tokio::sync::Notify::new()),
            max_age_ms,
            urls: URLS.map(str::to_string),
        })
    }
    pub fn snapshot(&self) -> Arc<ModelMetadataCatalog> {
        self.handle.snapshot()
    }

    /// Last distinct merged revision in this process, never a cold-start diff.
    pub fn last_change(&self) -> Option<Arc<CatalogChange>> {
        self.change
            .read()
            .expect("metadata change lock poisoned")
            .clone()
    }

    pub fn pending_confirmation(&self) -> Vec<&'static str> {
        self.state
            .read()
            .expect("metadata state lock poisoned")
            .iter()
            .zip(SOURCES)
            .filter_map(|(state, name)| state.pending_revision.as_ref().map(|_| name))
            .collect()
    }

    /// Source JSON bytes only: parsed model allocations are deliberately not guessed.
    pub fn source_memory_diagnostics(&self) -> Option<(usize, usize)> {
        let states = self.state.try_read().ok()?;
        Some((
            self.snapshot().entries.len(),
            states
                .iter()
                .filter_map(|state| state.envelope.as_ref())
                .map(|envelope| envelope.payload.get().len())
                .sum(),
        ))
    }
    pub fn catalog_handle(&self) -> ModelMetadataCatalogHandle {
        self.handle.clone()
    }
    pub fn cache_path(&self) -> &Path {
        &self.path
    }
    pub fn status(&self) -> CatalogStatus {
        let states = self.state.read().expect("metadata state lock poisoned");
        if states.iter().any(|s| s.status == CatalogStatus::Updating) {
            CatalogStatus::Updating
        } else if states.iter().all(|s| s.status == CatalogStatus::Current) {
            CatalogStatus::Current
        } else if states.iter().any(|s| s.envelope.is_some()) {
            CatalogStatus::Stale
        } else if states.iter().any(|s| s.error.is_some()) {
            CatalogStatus::Error
        } else {
            CatalogStatus::Unloaded
        }
    }
    pub fn auxiliary_status(&self, source: &str) -> CatalogStatus {
        SOURCES
            .iter()
            .position(|s| *s == source)
            .map_or(CatalogStatus::Unloaded, |i| {
                self.state.read().expect("metadata state lock poisoned")[i].status
            })
    }
    pub fn refresh_due(&self, now_ms: u64) -> bool {
        self.next_refresh_deadline(now_ms).at_ms <= now_ms
    }
    pub fn next_refresh_deadline(&self, now_ms: u64) -> CatalogRefreshDeadline {
        self.state
            .read()
            .expect("metadata state lock poisoned")
            .iter()
            .map(|s| s.deadline(now_ms, self.max_age_ms))
            .min_by_key(|d| d.at_ms)
            .expect("nonempty catalog sources")
    }
    pub async fn wait_for_schedule_change(&self) {
        self.schedule_changed.notified().await;
    }
    pub async fn refresh(&self, force: bool) -> Result<CatalogRefreshOutcome, ModelMetadataError> {
        let _guard = self.refresh_lock.lock().await;
        let now = crate::unix_time_ms();
        let cached_states = self
            .state
            .read()
            .expect("metadata state lock poisoned")
            .clone();
        let due = cached_states
            .each_ref()
            .map(|s| force || s.deadline(now, self.max_age_ms).at_ms <= now);
        if !due.iter().any(|source_is_due| *source_is_due) {
            return Ok(CatalogRefreshOutcome::Skipped);
        }
        {
            let mut states = self.state.write().expect("metadata state lock poisoned");
            for (source_index, source_state) in states.iter_mut().enumerate() {
                if due[source_index] {
                    source_state.status = CatalogStatus::Updating;
                }
            }
        }
        let results = futures_util::future::join_all((0..SOURCE_COUNT).map(|source_index| {
            let source_state = cached_states[source_index].clone();
            async move {
                if due[source_index] {
                    Some(self.fetch_source(source_index, source_state.envelope).await)
                } else {
                    None
                }
            }
        }))
        .await;
        let mut updated_states = cached_states.clone();
        let mut first_error = None;
        let mut successes = 0;
        for (source_index, source_load_result) in results.into_iter().enumerate() {
            let state = &mut updated_states[source_index];
            let source_load_result = source_load_result
                .map(|result| result.and_then(|envelope| guard::check(state, envelope)));
            match source_load_result {
                Some(Ok(envelope)) => {
                    state.accept(envelope);
                    successes += 1;
                }
                Some(Err(error)) => {
                    first_error.get_or_insert(error);
                    state.fail(error, crate::unix_time_ms());
                }
                None => {}
            }
        }
        let previous = self.snapshot();
        let stale = source::stale_sources(&updated_states, now, self.max_age_ms);
        let freshness_unchanged = SOURCES.iter().enumerate().all(|(index, source)| {
            previous
                .sources
                .get(*source)
                .is_some_and(|status| status.stale == stale[index])
        });
        let sources_unchanged = cached_states
            .iter()
            .zip(&updated_states)
            .all(|(before, after)| {
                before.envelope.as_ref().map(|value| &value.revision)
                    == after.envelope.as_ref().map(|value| &value.revision)
            });
        let prepared = if previous.revision.is_some() && freshness_unchanged && sources_unchanged {
            None
        } else {
            match PreparedCatalog::new(&updated_states, now, self.max_age_ms) {
                Ok(prepared) => Some(prepared),
                Err(error) => {
                    return self.reject_refresh(cached_states, due, error, crate::unix_time_ms());
                }
            }
        };
        let revision = prepared
            .as_ref()
            .map(|catalog| &catalog.revision)
            .or(previous.revision.as_ref())
            .expect("prepared or unchanged catalog has a revision");
        let changed = previous.revision.as_ref() != Some(revision);
        let revision = revision.clone();
        // A feed may change only unprojected fields. Rebind field revisions
        // even when its normalized content and the merged hash are unchanged.
        let replacement = prepared
            .filter(|_| changed || !sources_unchanged)
            .map(|prepared| {
                catalog_from_payload(
                    &updated_states,
                    prepared.payload,
                    Some(prepared.revision),
                    now,
                    self.max_age_ms,
                )
            });
        if replacement
            .as_ref()
            .is_some_and(|catalog| catalog.entries.is_empty())
        {
            return self.reject_refresh(
                cached_states,
                due,
                first_error.unwrap_or(ModelMetadataError::InvalidCatalog),
                now,
            );
        }
        if let Err(error) = cache::write_states(&self.path, &updated_states, &revision) {
            return self.reject_refresh(cached_states, due, error, now);
        }
        if changed
            && previous.revision.is_some()
            && let Some(next) = &replacement
        {
            *self.change.write().expect("metadata change lock poisoned") =
                Some(Arc::new(CatalogChange::between(&previous, next)));
        }
        self.publish(updated_states, replacement);
        if successes == 0
            && let Some(error) = first_error
        {
            return Err(error);
        }
        Ok(if changed {
            CatalogRefreshOutcome::Updated { revision }
        } else {
            CatalogRefreshOutcome::NotModified { revision }
        })
    }

    fn reject_refresh(
        &self,
        mut cached_states: [SourceState; SOURCE_COUNT],
        due: [bool; SOURCE_COUNT],
        error: ModelMetadataError,
        now: u64,
    ) -> Result<CatalogRefreshOutcome, ModelMetadataError> {
        for (state, due) in cached_states.iter_mut().zip(due) {
            if due {
                state.fail(error, now);
            }
        }
        self.publish(cached_states, None);
        Err(error)
    }

    fn publish(
        &self,
        states: [SourceState; SOURCE_COUNT],
        replacement: Option<ModelMetadataCatalog>,
    ) {
        let now = crate::unix_time_ms();
        let catalog = match replacement {
            Some(catalog) => catalog,
            None => {
                let mut catalog = (*self.snapshot()).clone();
                refresh_catalog_status(&mut catalog, &states, now, self.max_age_ms);
                catalog
            }
        };
        self.handle.replace(catalog);
        *self.state.write().expect("metadata state lock poisoned") = states;
        self.schedule_changed.notify_one();
    }
    async fn fetch_source(
        &self,
        index: usize,
        cached_envelope: Option<SourceEnvelope>,
    ) -> Result<SourceEnvelope, ModelMetadataError> {
        let cached = cached_envelope.as_ref();
        let request = http::conditional_get(
            &self.client,
            &self.urls[index],
            cached.and_then(|envelope| envelope.etag.as_deref()),
            cached.and_then(|envelope| envelope.last_modified.as_deref()),
        );
        let limit = match index {
            0 | 5 | 6 => MAX_RESPONSE_BYTES,
            4 => 24 * 1024 * 1024,
            _ => MAX_AUXILIARY_RESPONSE_BYTES,
        };
        let (payload, headers) =
            http::download(&self.client, request, limit)
                .await
                .map_err(|error| match error {
                    http::DownloadError::Io(error) => map_io_error(error, false),
                    http::DownloadError::HttpStatus(status) => {
                        ModelMetadataError::HttpStatus(status)
                    }
                    http::DownloadError::InvalidEncoding => ModelMetadataError::InvalidCatalog,
                })?;
        let now = crate::unix_time_ms();
        let mut envelope = match payload {
            Some(payload) => SourceEnvelope::new(index, payload, now)?,
            None => {
                let mut envelope = cached_envelope.ok_or(ModelMetadataError::InvalidCache)?;
                envelope.fetched_at_ms = now;
                envelope.stale = false;
                envelope
            }
        };
        http::update_validators(&headers, &mut envelope.etag, &mut envelope.last_modified);
        Ok(envelope)
    }
}
fn loaded_state(
    source_load_result: Result<SourceEnvelope, ModelMetadataError>,
    now: u64,
    age: u64,
) -> SourceState {
    match source_load_result {
        Ok(source_envelope) => SourceState::new(Some(source_envelope), None, now, age),
        Err(source_error) => SourceState::new(None, Some(source_error), now, age),
    }
}
fn map_io_error(error: CatalogIoError, cache: bool) -> ModelMetadataError {
    match error {
        CatalogIoError::TooLarge => ModelMetadataError::CacheTooLarge,
        CatalogIoError::Io => ModelMetadataError::Io,
        CatalogIoError::Network => ModelMetadataError::Network,
        CatalogIoError::InvalidJson if cache => ModelMetadataError::InvalidCache,
        CatalogIoError::InvalidJson => ModelMetadataError::InvalidCatalog,
    }
}

#[cfg(test)]
mod tests;
