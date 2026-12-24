use super::{
    CACHE_FORMAT, MAX_CACHE_BYTES, ModelMetadataError, SOURCE_COUNT, SOURCES, SourceEnvelope,
    SourceState, loaded_state, map_io_error,
};
use crate::{bounded_json, catalog_io};
use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};
use std::{collections::BTreeMap, path::Path};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CacheHeader<'a> {
    format: String,
    schema_version: u32,
    #[serde(default, borrow)]
    sources: Option<&'a RawValue>,
    #[serde(default, borrow)]
    pending: Option<&'a RawValue>,
}

/// Same v2 source envelopes, without the untrusted, rebuildable merged tree.
pub(super) fn write_states(
    path: &Path,
    states: &[SourceState; SOURCE_COUNT],
    merged_revision: &str,
) -> Result<(), ModelMetadataError> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct SourceCache<'a> {
        format: &'static str,
        schema_version: u32,
        sources: BTreeMap<&'static str, &'a SourceEnvelope>,
        #[serde(skip_serializing_if = "BTreeMap::is_empty")]
        pending: BTreeMap<&'static str, (&'a str, &'a str)>,
        merged_revision: &'a str,
    }
    let cache = SourceCache {
        format: CACHE_FORMAT,
        schema_version: 2,
        sources: states
            .iter()
            .enumerate()
            .filter_map(|(i, state)| {
                state
                    .envelope
                    .as_ref()
                    .map(|envelope| (SOURCES[i], envelope))
            })
            .collect(),
        pending: states
            .iter()
            .zip(SOURCES)
            .filter_map(|(state, source)| {
                let prior = state.envelope.as_ref()?.revision.as_str();
                let pending = state.pending_revision.as_deref()?;
                Some((source, (prior, pending)))
            })
            .collect(),
        merged_revision,
    };
    catalog_io::write_json_if_changed(path, &cache, MAX_CACHE_BYTES)
        .map(|_| ())
        .map_err(|error| map_io_error(error, true))
}

pub(super) fn read_states(
    path: &Path,
    now: u64,
    age: u64,
) -> ([SourceState; SOURCE_COUNT], [Option<Value>; SOURCE_COUNT]) {
    let mut states = std::array::from_fn(|_| SourceState::new(None, None, now, age));
    let mut parsed = std::array::from_fn(|_| None);
    let cache_bytes = match catalog_io::read_bytes(path, MAX_CACHE_BYTES) {
        Ok(Some(cache_bytes)) => cache_bytes,
        Ok(None) => return (states, parsed),
        Err(error) => {
            states[0] = loaded_state(Err(map_io_error(error, true)), now, age);
            return (states, parsed);
        }
    };
    let header =
        match bounded_json::from_slice_with_limit::<CacheHeader<'_>, MAX_CACHE_BYTES>(&cache_bytes)
        {
            Ok(header) => header,
            Err(_) => {
                states[0] = loaded_state(Err(ModelMetadataError::InvalidCache), now, age);
                return (states, parsed);
            }
        };
    if header.format != CACHE_FORMAT || header.schema_version != 2 {
        states[0] = loaded_state(Err(ModelMetadataError::InvalidCache), now, age);
        return (states, parsed);
    }
    // Borrow each source envelope from the bounded input. Do not allocate the
    // stored merged tree: it is only a derivative and never trusted on reload.
    let sources = header.sources.and_then(|source_map_raw| {
        serde_json::from_str::<BTreeMap<String, &RawValue>>(source_map_raw.get()).ok()
    });
    // The hint can never supply data or HTTP validators. A matching candidate
    // must still be downloaded, validated and hashed in this process.
    let pending = header
        .pending
        .and_then(|raw| serde_json::from_str::<BTreeMap<&str, (&str, &str)>>(raw.get()).ok());
    if let Some(sources) = sources {
        for (i, state) in states.iter_mut().enumerate() {
            if let Some(source_envelope_raw) = sources.get(SOURCES[i]) {
                let envelope = serde_json::from_str::<SourceEnvelope>(source_envelope_raw.get())
                    .map_err(|_| ModelMetadataError::InvalidCache)
                    .and_then(|mut envelope| {
                        let payload = envelope.validate(i)?;
                        envelope.profile = super::guard::Profile::measure(i, &payload);
                        parsed[i] = Some(payload);
                        Ok(envelope)
                    });
                // A malformed source cannot discard the remaining sources.
                *state = loaded_state(envelope, now, age);
                if let Some(valid) = &state.envelope
                    && valid.stale
                    && let Some(&(prior, candidate)) =
                        pending.as_ref().and_then(|hints| hints.get(SOURCES[i]))
                    && prior == valid.revision
                    && candidate.strip_prefix("sha256:").is_some_and(|hash| {
                        hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                    })
                {
                    state.pending_revision = Some(candidate.to_owned());
                }
            }
        }
    }
    (states, parsed)
}
