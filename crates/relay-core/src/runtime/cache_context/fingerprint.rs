use crate::json_fingerprint::JsonFingerprinter;
use crate::usage::{
    CacheContextSection, CacheHistoryComparison, CacheHistoryDiagnostics, CacheInputKind,
    CachePolicyDiagnostics, LeadingContextAlignment,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

const MAX_FINGERPRINT_BYTES: usize = 8 * 1024 * 1024;
const MAX_INPUT_ITEMS: usize = 1_024;

pub(super) type Fingerprint = [u8; 32];

// Deliberately neither Debug nor Serialize: fingerprints never leave RAM.
pub(crate) struct RequestFingerprint {
    pub(super) sections: Vec<(CacheContextSection, Fingerprint)>,
    pub(super) policy: CachePolicyDiagnostics,
    input: Vec<InputFingerprint>,
    input_bytes: u64,
    continuation: bool,
    relay_prefix: std::ops::Range<usize>,
}

struct InputFingerprint {
    digest: Fingerprint,
    kind: CacheInputKind,
}

impl RequestFingerprint {
    pub(super) fn capture(request: &Value, salt: &[u8; 32]) -> Option<Self> {
        Self::capture_with_relay_prefix(request, salt, 0..0)
    }

    pub(super) fn capture_with_relay_prefix(
        request: &Value,
        salt: &[u8; 32],
        relay_prefix: std::ops::Range<usize>,
    ) -> Option<Self> {
        let mut fingerprints = JsonFingerprinter::new(salt, MAX_FINGERPRINT_BYTES);
        let mut sections = Vec::new();
        for (section, field) in [
            (CacheContextSection::Model, "model"),
            (CacheContextSection::Tools, "tools"),
            (CacheContextSection::Instructions, "instructions"),
            (CacheContextSection::Reasoning, "reasoning"),
            (CacheContextSection::ToolChoice, "tool_choice"),
            (
                CacheContextSection::ParallelToolCalls,
                "parallel_tool_calls",
            ),
            (CacheContextSection::CacheKey, "prompt_cache_key"),
            (CacheContextSection::ServiceTier, "service_tier"),
            (CacheContextSection::ContextManagement, "context_management"),
            (CacheContextSection::Truncation, "truncation"),
        ] {
            let value = request.get(field).or_else(|| {
                // BPS exposes the effective effort as a top-level string.
                // Observe it without changing the provider request shape.
                (field == "reasoning")
                    .then(|| request.get("reasoning_effort"))
                    .flatten()
            });
            sections.push((section, fingerprints.fingerprint(&value).ok()?.0));
        }
        for (section, value) in [
            (
                CacheContextSection::OutputFormat,
                request.pointer("/text/format"),
            ),
            (
                CacheContextSection::Verbosity,
                request.pointer("/text/verbosity"),
            ),
        ] {
            sections.push((section, fingerprints.fingerprint(&value).ok()?.0));
        }
        // comparison_response_id requests diagnostics; it does not alter caching.
        let cache_policy = (
            request.get("prompt_cache_retention"),
            request.pointer("/prompt_cache_options/mode"),
            request.pointer("/prompt_cache_options/ttl"),
        );
        sections.push((
            CacheContextSection::CachePolicy,
            fingerprints.fingerprint(&cache_policy).ok()?.0,
        ));
        let mut input = Vec::new();
        let mut input_bytes = 0;
        let items: &[Value] = match request.get("input") {
            Some(Value::Array(items)) => items,
            Some(item) => std::slice::from_ref(item),
            None => &[],
        };
        if items.len() > MAX_INPUT_ITEMS {
            return None;
        }
        for item in items {
            let (digest, bytes) = fingerprints.fingerprint(item).ok()?;
            input.push(InputFingerprint {
                digest,
                kind: input_kind(item),
            });
            input_bytes += bytes as u64;
        }
        if request.get("input").is_some_and(Value::is_array) {
            input_bytes += 2 + items.len().saturating_sub(1) as u64;
        }
        Some(Self {
            sections,
            policy: super::policy::observe(request),
            input,
            input_bytes,
            continuation: request
                .get("previous_response_id")
                .and_then(Value::as_str)
                .is_some(),
            relay_prefix,
        })
    }

    pub(super) fn changes_from(&self, previous: &Self) -> Vec<CacheContextSection> {
        self.sections
            .iter()
            .zip(&previous.sections)
            .filter_map(|(current, old)| (current.1 != old.1).then_some(current.0))
            .collect()
    }

    pub(super) fn history(&self, previous: Option<&Self>) -> CacheHistoryDiagnostics {
        self.compare_history(previous, false)
    }

    pub(super) fn relay_history(&self, client: &Self) -> CacheHistoryDiagnostics {
        let mut diagnostics = self.compare_history(Some(client), true);
        // Never align a continuation delta with materialized full history.
        if self.continuation || client.continuation {
            return diagnostics;
        }
        let leading = |request: &Self| {
            request
                .input
                .iter()
                .enumerate()
                .take_while(|(index, item)| {
                    item.kind == CacheInputKind::Developer
                        || (request.relay_prefix.contains(index)
                            && item.kind == CacheInputKind::AdditionalTools)
                })
                .count()
        };
        let client_prefix = leading(client);
        let upstream_prefix = leading(self);
        if diagnostics.shared_prefix_items.unwrap_or(0) >= client_prefix.max(upstream_prefix) as u32
            || (client_prefix == client.input.len() && upstream_prefix == self.input.len())
        {
            return diagnostics;
        }
        let (comparison, shared, _) = compare_items(
            &self.input[upstream_prefix..],
            &client.input[client_prefix..],
        );
        diagnostics.leading_context_alignment = Some(LeadingContextAlignment {
            skipped_client_items: client_prefix as u32,
            skipped_upstream_items: upstream_prefix as u32,
            skipped_upstream_relay_items: Some(
                upstream_prefix
                    .min(self.relay_prefix.end)
                    .saturating_sub(self.relay_prefix.start) as u32,
            ),
            shared_prefix_items: shared as u32,
            comparison,
        });
        diagnostics
    }

    fn compare_history(
        &self,
        previous: Option<&Self>,
        same_request: bool,
    ) -> CacheHistoryDiagnostics {
        let mut diagnostics = CacheHistoryDiagnostics {
            comparison: if self.continuation {
                CacheHistoryComparison::Continuation
            } else {
                CacheHistoryComparison::NotCompared
            },
            input_items: Some(self.input.len() as u32),
            input_bytes: Some(self.input_bytes),
            ..CacheHistoryDiagnostics::default()
        };
        let Some(previous) =
            previous.filter(|old| same_request || (!old.continuation && !self.continuation))
        else {
            return diagnostics;
        };
        let (comparison, shared, changed) = compare_items(&self.input, &previous.input);
        diagnostics.shared_prefix_items = Some(shared as u32);
        diagnostics.comparison = comparison;
        diagnostics.first_changed_item_kind = changed;
        diagnostics
    }
}

fn compare_items(
    current: &[InputFingerprint],
    previous: &[InputFingerprint],
) -> (CacheHistoryComparison, usize, Option<CacheInputKind>) {
    let shared = current
        .iter()
        .zip(previous)
        .take_while(|(current, old)| current.digest == old.digest)
        .count();
    let mut changed = None;
    let comparison = if shared < current.len().min(previous.len()) {
        changed = current.get(shared).map(|item| item.kind);
        CacheHistoryComparison::Rewritten
    } else if current.len() < previous.len() {
        CacheHistoryComparison::Truncated
    } else if current.len() > previous.len() {
        CacheHistoryComparison::Appended
    } else {
        CacheHistoryComparison::Unchanged
    };
    (comparison, shared, changed)
}

pub(super) fn identity(salt: &[u8; 32], parts: &[&[u8]]) -> Fingerprint {
    let mut digest = Sha256::new();
    digest.update(salt);
    for part in parts {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part);
    }
    digest.finalize().into()
}

fn input_kind(item: &Value) -> CacheInputKind {
    match item.get("type").and_then(Value::as_str) {
        Some("function_call_output" | "custom_tool_call_output") => CacheInputKind::ToolResult,
        Some("function_call" | "custom_tool_call") => CacheInputKind::ToolCall,
        Some("reasoning") => CacheInputKind::Reasoning,
        Some("compaction" | "compaction_trigger") => CacheInputKind::Compaction,
        Some("additional_tools") => CacheInputKind::AdditionalTools,
        Some("configuration_update") => CacheInputKind::ConfigurationUpdate,
        _ => match item.get("role").and_then(Value::as_str) {
            Some("developer" | "system") => CacheInputKind::Developer,
            Some("user") => CacheInputKind::User,
            Some("assistant") => CacheInputKind::Assistant,
            Some("tool") => CacheInputKind::ToolResult,
            _ => CacheInputKind::Other,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::random_bytes;
    use serde_json::json;

    #[test]
    fn bps_cache_fingerprint_detects_effective_reasoning_changes() {
        let salt = random_bytes();
        let before =
            RequestFingerprint::capture(&json!({"reasoning_effort":"low","input":[]}), &salt)
                .unwrap();
        let after =
            RequestFingerprint::capture(&json!({"reasoning_effort":"high","input":[]}), &salt)
                .unwrap();
        assert_eq!(
            after.changes_from(&before),
            vec![CacheContextSection::Reasoning]
        );
    }

    #[test]
    fn capture_rejects_more_than_the_allowed_input_items() {
        let salt = random_bytes();
        assert!(
            RequestFingerprint::capture(
                &json!({"input":vec![Value::Null; MAX_INPUT_ITEMS]}),
                &salt
            )
            .is_some()
        );
        assert!(
            RequestFingerprint::capture(
                &json!({"input":vec![Value::Null; MAX_INPUT_ITEMS + 1]}),
                &salt
            )
            .is_none()
        );
    }

    mod measurements;
}
