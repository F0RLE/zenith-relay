use super::super::cache::ToolCache;
use crate::gateway::CacheMemoryDiagnostics;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::Arc;

const MAX_ENTRIES: usize = 512;
const MAX_SCHEMA_BYTES: usize = 128 * 1024;
const MAX_RETAINED_SCHEMA_BYTES: usize = 4 * 1024 * 1024;
static CACHE: ToolCache<Arc<jsonschema::Validator>> =
    ToolCache::new(MAX_ENTRIES, MAX_SCHEMA_BYTES, MAX_RETAINED_SCHEMA_BYTES);

pub(in crate::gateway::execution::basis_points) fn release_expired_cache_entries() {
    CACHE.release_expired();
}

pub(in crate::gateway::execution::basis_points) fn cache_memory_diagnostics()
-> CacheMemoryDiagnostics {
    CACHE.diagnostics("schema_validators", "schema_input")
}

pub(in crate::gateway::execution::basis_points) fn validator(
    schema: &Value,
) -> Result<Arc<jsonschema::Validator>, jsonschema::ValidationError<'_>> {
    let cache_key = serde_json::to_vec(schema)
        .ok()
        .filter(|bytes| bytes.len() <= MAX_SCHEMA_BYTES)
        .map(|bytes| (<[u8; 32]>::from(Sha256::digest(&bytes)), bytes.len()));
    if let Some((key, _)) = &cache_key
        && let Some(validator) = CACHE.get(key)
    {
        return Ok(validator);
    }
    // Compile outside the lock so a slow schema cannot stall unrelated cache hits.
    // Offline compilation preserves local $defs without enabling file or network references.
    let compiled = Arc::new(jsonschema::options().offline().build(schema)?);
    Ok(match cache_key {
        Some((key, bytes)) => CACHE.remember(key, compiled, bytes),
        None => compiled,
    })
}

#[cfg(test)]
mod tests;
