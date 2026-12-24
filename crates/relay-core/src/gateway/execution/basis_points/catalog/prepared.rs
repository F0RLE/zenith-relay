//! Content-addressed presentation only. Current request policy remains authoritative.
use super::super::cache::ToolCache;
use super::super::schema::{compact_prompt_schema, parameter_schema, prompt_schema};
use super::ClientTool;
use crate::gateway::CacheMemoryDiagnostics;
use crate::json_size::serialized_bytes;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::sync::{Arc, OnceLock};

const MAX_ENTRIES: usize = 1024;
const MAX_ENTRY_BYTES: usize = 512 * 1024;
const MAX_RETAINED_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug)]
pub(super) struct Presentation {
    compact: String,
    full: String,
    schema_bytes: u64,
    compact_schema_bytes: u64,
}

impl ClientTool {
    fn presentation(&self) -> &Presentation {
        self.presentation.get_or_init(|| {
            let mut line = format!("- {} ({})", self.key(), self.kind);
            if let Some(description) = self.spec.get("description").and_then(Value::as_str)
                && !description.is_empty()
            {
                line.push_str(": ");
                line.push_str(description);
            }
            if self.kind == "custom" {
                line.push_str(". It receives raw text in input.");
                if let Some(format) = self.spec.get("format").filter(|value| value.is_object()) {
                    line.push_str(" Input format: ");
                    line.push_str(&format.to_string());
                }
            } else if let Some(schema) = parameter_schema(self) {
                let full = schema.to_string();
                let compact = compact_prompt_schema(schema, full.len());
                let compact_schema = compact.as_deref().unwrap_or(&full);
                line.push_str(". Parameters: ");
                return Presentation {
                    compact: format!("{line}{compact_schema}"),
                    full: format!("{line}{full}"),
                    schema_bytes: full.len() as u64,
                    compact_schema_bytes: compact_schema.len() as u64,
                };
            }
            Presentation {
                compact: line.clone(),
                full: line,
                schema_bytes: parameter_schema(self)
                    .map(serialized_bytes)
                    .unwrap_or_default(),
                compact_schema_bytes: parameter_schema(self)
                    .map(|schema| prompt_schema(schema).len() as u64)
                    .unwrap_or_default(),
            }
        })
    }

    pub(in crate::gateway::execution::basis_points) fn description(&self, full: bool) -> &str {
        let presentation = self.presentation();
        if full {
            &presentation.full
        } else {
            &presentation.compact
        }
    }

    pub(in crate::gateway::execution::basis_points) fn schema_bytes(&self, full: bool) -> u64 {
        if full {
            *self.schema_size.get_or_init(|| {
                self.presentation
                    .get()
                    .map(|value| value.schema_bytes)
                    .unwrap_or_else(|| {
                        parameter_schema(self)
                            .map(serialized_bytes)
                            .unwrap_or_default()
                    })
            })
        } else {
            self.presentation().compact_schema_bytes
        }
    }
}

static CACHE: ToolCache<ClientTool> =
    ToolCache::new(MAX_ENTRIES, MAX_ENTRY_BYTES, MAX_RETAINED_BYTES);

pub(in crate::gateway::execution::basis_points) fn release_expired_cache_entries() {
    CACHE.release_expired();
}

pub(in crate::gateway::execution::basis_points) fn cache_memory_diagnostics()
-> CacheMemoryDiagnostics {
    CACHE.diagnostics("tool_presentations", "allocation_estimate")
}

pub(super) fn tool(
    name: &str,
    namespace: Option<&str>,
    kind: &str,
    spec: &Map<String, Value>,
) -> ClientTool {
    // Only declarations enter the key/cache, never history, arguments, credentials or policy.
    let bytes = serde_json::to_vec(spec).expect("JSON declaration serialization");
    let mut digest = Sha256::new();
    digest.update(b"bps-tool-presentation-v1");
    for part in [
        namespace.unwrap_or_default().as_bytes(),
        name.as_bytes(),
        kind.as_bytes(),
        bytes.as_slice(),
    ] {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part);
    }
    let key: [u8; 32] = digest.finalize().into();
    if let Some(tool) = CACHE.get(&key) {
        return tool;
    }
    let tool = ClientTool {
        name: name.to_owned(),
        namespace: namespace.map(str::to_owned),
        kind: kind.to_owned(),
        spec: Arc::new(spec.clone()),
        serialized_spec: Arc::from(std::str::from_utf8(&bytes).expect("serialized JSON is UTF-8")),
        schema_size: Arc::new(OnceLock::new()),
        schema_validated: Arc::new(OnceLock::new()),
        presentation: Arc::new(OnceLock::new()),
    };
    // Reserve for the parsed object plus both lazy presentations and string capacity.
    // This is conservative retained allocation accounting, not process RSS.
    let charged_bytes = crate::gateway::request_body::retained_object_bytes(&tool.spec)
        .saturating_add(bytes.len().saturating_mul(8))
        .saturating_add(4 * (name.len() + namespace.map_or(0, str::len) + kind.len()) + 1024);
    CACHE.remember(key, tool, charged_bytes)
}

#[cfg(test)]
mod tests;
