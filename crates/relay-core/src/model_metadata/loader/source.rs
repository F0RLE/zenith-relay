use super::super::parsing::metadata_records;
use super::{
    MetadataSourceStatus, ModelMetadataCatalog, ModelMetadataError, RETRY_DELAYS_MS, SOURCES, URLS,
    enrich_reasoning_metadata_with_models_dev_details, merged_metadata_payload_hash,
    metadata_payload_hash,
};
use crate::pricing::{CatalogRefreshDeadline, CatalogRefreshKind, CatalogStatus};
use reqwest::header;
use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};
use std::{collections::BTreeMap, sync::Arc};

#[cfg(test)]
mod freshness_tests;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SourceEnvelope {
    pub(super) source_url: String,
    pub(super) revision: String,
    pub(super) etag: Option<String>,
    pub(super) last_modified: Option<String>,
    pub(super) fetched_at_ms: u64,
    pub(super) stale: bool,
    // Requests use the resolved catalog. Keep source data as compact JSON
    // between refreshes instead of retaining thousands of allocated objects.
    pub(super) payload: Arc<RawValue>,
}
impl SourceEnvelope {
    pub(super) fn new(
        index: usize,
        source_payload: Value,
        now: u64,
    ) -> Result<Self, ModelMetadataError> {
        if !valid_source_payload(index, &source_payload) {
            return Err(ModelMetadataError::InvalidCatalog);
        }
        Ok(Self {
            source_url: URLS[index].into(),
            revision: metadata_payload_hash(&source_payload)?,
            etag: None,
            last_modified: None,
            fetched_at_ms: now,
            stale: false,
            payload: serde_json::value::to_raw_value(&source_payload)
                .map(Arc::from)
                .map_err(|_| ModelMetadataError::InvalidCatalog)?,
        })
    }
    pub(super) fn validate(&self, index: usize) -> Result<Value, ModelMetadataError> {
        if self.source_url != URLS[index] || self.fetched_at_ms == 0 {
            return Err(ModelMetadataError::InvalidCache);
        }
        let parsed_payload = self
            .parse_source_payload()
            .map_err(|_| ModelMetadataError::InvalidCache)?;
        if self.revision != metadata_payload_hash(&parsed_payload)?
            || !valid_source_payload(index, &parsed_payload)
        {
            return Err(ModelMetadataError::InvalidCache);
        }
        Ok(parsed_payload)
    }
    pub(super) fn parse_source_payload(&self) -> Result<Value, ModelMetadataError> {
        serde_json::from_str(self.payload.get()).map_err(|_| ModelMetadataError::InvalidCatalog)
    }
    pub(super) fn validators(&mut self, headers: &header::HeaderMap) {
        for (target, name) in [
            (&mut self.etag, header::ETAG),
            (&mut self.last_modified, header::LAST_MODIFIED),
        ] {
            if let Some(header_value) = headers
                .get(name)
                .and_then(|header_value| header_value.to_str().ok())
            {
                *target = Some(header_value.into());
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct SourceState {
    pub(super) envelope: Option<SourceEnvelope>,
    pub(super) status: CatalogStatus,
    pub(super) error: Option<ModelMetadataError>,
    pub(super) failures: usize,
    pub(super) retry_at_ms: Option<u64>,
    pub(super) startup_pending: bool,
}
impl SourceState {
    pub(super) fn new(
        envelope: Option<SourceEnvelope>,
        error: Option<ModelMetadataError>,
        now: u64,
        max_age: u64,
    ) -> Self {
        let status = envelope.as_ref().map_or_else(
            || {
                if error.is_some() {
                    CatalogStatus::Error
                } else {
                    CatalogStatus::Unloaded
                }
            },
            |source_envelope| {
                if source_envelope.stale
                    || now.saturating_sub(source_envelope.fetched_at_ms) >= max_age
                {
                    CatalogStatus::Stale
                } else {
                    CatalogStatus::Current
                }
            },
        );
        Self {
            envelope,
            status,
            error,
            failures: 0,
            retry_at_ms: None,
            startup_pending: true,
        }
    }
    pub(super) fn deadline(&self, now: u64, max_age: u64) -> CatalogRefreshDeadline {
        if let Some(at_ms) = self.retry_at_ms {
            return CatalogRefreshDeadline {
                at_ms,
                kind: CatalogRefreshKind::Retry,
            };
        }
        if self.startup_pending {
            return CatalogRefreshDeadline {
                at_ms: now,
                kind: CatalogRefreshKind::Startup,
            };
        }
        CatalogRefreshDeadline {
            at_ms: self.envelope.as_ref().map_or(now, |source_envelope| {
                if source_envelope.stale {
                    now
                } else {
                    source_envelope.fetched_at_ms.saturating_add(max_age)
                }
            }),
            kind: CatalogRefreshKind::Scheduled,
        }
    }
    pub(super) fn accept(&mut self, envelope: SourceEnvelope) {
        self.envelope = Some(envelope);
        self.status = CatalogStatus::Current;
        self.error = None;
        self.failures = 0;
        self.retry_at_ms = None;
        self.startup_pending = false;
    }
    pub(super) fn fail(&mut self, error: ModelMetadataError, now: u64) {
        self.failures = self.failures.saturating_add(1);
        self.retry_at_ms =
            Some(now.saturating_add(RETRY_DELAYS_MS[self.failures.saturating_sub(1).min(2)]));
        self.error = Some(error);
        self.startup_pending = false;
        self.status = if let Some(envelope) = self.envelope.as_mut() {
            envelope.stale = true;
            CatalogStatus::Stale
        } else {
            CatalogStatus::Error
        };
    }
}

pub(super) struct PreparedCatalog {
    pub(super) revision: String,
    pub(super) payload: Value,
}
impl PreparedCatalog {
    pub(super) fn new(
        states: &[SourceState; 4],
        now: u64,
        max_age: u64,
    ) -> Result<Self, ModelMetadataError> {
        let mut parsed: [Option<Value>; 4] = std::array::from_fn(|_| None);
        for (slot, state) in parsed.iter_mut().zip(states) {
            *slot = state
                .envelope
                .as_ref()
                .map(SourceEnvelope::parse_source_payload)
                .transpose()?;
        }
        let payload = merge_payloads(parsed, stale_sources(states, now, max_age))?;
        Ok(Self {
            revision: merged_metadata_payload_hash(&payload)?,
            payload,
        })
    }
}

pub(super) fn stale_sources(states: &[SourceState; 4], now: u64, max_age: u64) -> [bool; 4] {
    states.each_ref().map(|state| {
        state.envelope.as_ref().is_none_or(|envelope| {
            envelope.stale || now.saturating_sub(envelope.fetched_at_ms) >= max_age
        })
    })
}

pub(super) fn merge_payloads(
    mut parsed: [Option<Value>; 4],
    stale: [bool; 4],
) -> Result<Value, ModelMetadataError> {
    let mut old = std::array::from_fn(|_| None);
    for index in 0..4 {
        if stale[index] {
            old[index] = parsed[index].take();
        }
    }
    if parsed.iter().all(Option::is_none) {
        return merge_source_payloads(old);
    }
    let fresh = merge_source_payloads(parsed)?;
    if old.iter().all(Option::is_none) {
        return Ok(fresh);
    }
    super::super::reference::fill_stale_gaps(fresh, merge_source_payloads(old)?)
}

fn merge_source_payloads(parsed: [Option<Value>; 4]) -> Result<Value, ModelMetadataError> {
    let [models_dev, details, openrouter, litellm] = parsed;
    enrich_reasoning_metadata_with_models_dev_details(
        models_dev.unwrap_or_else(|| serde_json::json!({})),
        details,
        openrouter,
        litellm,
    )
}
pub(super) fn catalog_from_payload(
    states: &[SourceState; 4],
    merged_catalog_payload: Value,
    revision: Option<String>,
    now: u64,
    max_age: u64,
) -> ModelMetadataCatalog {
    let statuses = source_statuses(states, now, max_age);
    let revisions = statuses
        .iter()
        .map(|(source, status)| (source.as_str(), status.revision.as_deref().map(Into::into)))
        .collect();
    let mut catalog =
        ModelMetadataCatalog::from_metadata_payload(merged_catalog_payload, revision, &revisions)
            .unwrap_or_else(|_| ModelMetadataCatalog::empty());
    apply_source_statuses(&mut catalog, statuses);
    catalog
}

pub(super) fn refresh_catalog_status(
    catalog: &mut ModelMetadataCatalog,
    states: &[SourceState; 4],
    now: u64,
    max_age: u64,
) {
    apply_source_statuses(catalog, source_statuses(states, now, max_age));
}

fn source_statuses(
    states: &[SourceState; 4],
    now: u64,
    max_age: u64,
) -> BTreeMap<String, MetadataSourceStatus> {
    states
        .iter()
        .enumerate()
        .map(|(source_index, source_state)| {
            (
                SOURCES[source_index].into(),
                MetadataSourceStatus {
                    revision: source_state
                        .envelope
                        .as_ref()
                        .map(|source_envelope| source_envelope.revision.clone()),
                    fetched_at_ms: source_state
                        .envelope
                        .as_ref()
                        .map(|source_envelope| source_envelope.fetched_at_ms),
                    stale: source_state
                        .envelope
                        .as_ref()
                        .is_none_or(|source_envelope| {
                            source_envelope.stale
                                || now.saturating_sub(source_envelope.fetched_at_ms) >= max_age
                        }),
                },
            )
        })
        .collect()
}

fn apply_source_statuses(
    catalog: &mut ModelMetadataCatalog,
    statuses: BTreeMap<String, MetadataSourceStatus>,
) {
    catalog.stale = statuses.values().any(|s| s.stale);
    catalog.fetched_at_ms = statuses.values().filter_map(|s| s.fetched_at_ms).max();
    catalog.sources = statuses;
}

pub(super) fn valid_source_payload(index: usize, source_payload: &Value) -> bool {
    match index {
        0 => valid_primary_source_payload(source_payload),
        1 => valid_details_source_payload(source_payload),
        2 => source_payload
            .get("data")
            .and_then(Value::as_array)
            .is_some_and(|model_records| {
                !model_records.is_empty()
                    && model_records.len() <= super::super::MAX_RECORDS
                    && model_records.iter().all(|model_record| {
                        model_record
                            .get("id")
                            .and_then(Value::as_str)
                            .is_some_and(valid_source_identity)
                    })
            }),
        3 => source_payload.as_object().is_some_and(|model_entries| {
            !model_entries.is_empty()
                && model_entries.len() <= super::super::MAX_RECORDS
                && model_entries.iter().all(|(model_id, model_metadata)| {
                    model_id == "sample_spec"
                        || (valid_source_identity(model_id)
                            && model_metadata.is_object()
                            && model_metadata
                                .get("litellm_provider")
                                .is_none_or(|provider| {
                                    provider.as_str().is_some_and(valid_source_identity)
                                }))
                })
                && model_entries.iter().any(|(model_id, model_metadata)| {
                    model_id != "sample_spec" && model_metadata.is_object()
                })
        }),
        _ => false,
    }
}

fn valid_source_identity(identity: &str) -> bool {
    !identity.trim().is_empty() && identity.len() <= super::super::MAX_STRING_LENGTH
}

fn valid_primary_source_payload(payload: &Value) -> bool {
    // The shared reader tolerates malformed legacy rows. A source refresh
    // must validate the entire replacement before retiring its saved data.
    metadata_records(payload).is_ok_and(|(count, records)| records.count() == count)
}

fn valid_details_source_payload(payload: &Value) -> bool {
    let Some(providers) = payload.as_object() else {
        return false;
    };
    if providers.is_empty() || providers.len() > super::super::MAX_RECORDS {
        return false;
    }
    let mut model_count = 0usize;
    for (provider_id, provider) in providers {
        if !valid_source_identity(provider_id) {
            return false;
        }
        let Some(models) = provider.get("models").and_then(Value::as_object) else {
            return false;
        };
        model_count = model_count.saturating_add(models.len());
        if model_count > super::super::MAX_RECORDS
            || !models.iter().all(|(model_id, metadata)| {
                valid_source_identity(model_id)
                    && metadata.is_object()
                    && metadata
                        .get("id")
                        .is_none_or(|identity| identity.as_str().is_some_and(valid_source_identity))
            })
        {
            return false;
        }
    }
    model_count > 0
}
