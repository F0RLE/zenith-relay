use serde::{Deserialize, Serialize};

/// Local prefix comparisons and separate, allowlisted provider diagnostics.
/// Only classifications and counts leave the in-memory comparison store.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheContextDiagnostics {
    pub baseline: CacheContextBaseline,
    pub scope: CacheContextScope,
    pub client_changes: Vec<CacheContextSection>,
    pub upstream_changes: Vec<CacheContextSection>,
    pub relay_changes: Vec<CacheContextSection>,
    pub client_history: CacheHistoryDiagnostics,
    pub upstream_history: CacheHistoryDiagnostics,
    pub relay_history: CacheHistoryDiagnostics,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_policy: Option<CachePolicyDiagnostics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_policy: Option<CachePolicyDiagnostics>,
    pub candidate_changed: Option<bool>,
    pub previous_completed_age_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderCacheDiagnostics>,
    /// Completed response evidence, independent of cache comparison availability.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_removals: Option<Box<ReasoningRemovals>>,
    #[serde(skip)]
    pub(crate) provider_response_id: Option<String>,
}

/// Counts only. Never retain reasoning IDs or arbitrary provider labels.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningRemovals {
    pub prefix_mismatch: u32,
    pub turn_boundary: u32,
    pub organization_mismatch: u32,
    pub end_user_mismatch: u32,
    pub model_mismatch: u32,
    pub unclassified: u32,
    pub complete: bool,
}

impl ReasoningRemovals {
    /// Comparing two partial scans could turn an unknown count into a false rise.
    pub fn exact_prefix_mismatch_count(&self) -> Option<u32> {
        (self.complete && self.unclassified == 0).then_some(self.prefix_mismatch)
    }

    pub(crate) fn observe(items: &[serde_json::Value]) -> Self {
        const LIMIT: usize = 1_024;
        let mut counts = Self {
            complete: items.len() <= LIMIT,
            ..Self::default()
        };
        for item in items.iter().take(LIMIT) {
            if item["type"] != "reasoning"
                || item["action"] != "removed"
                || !item["id"].as_str().is_some_and(|s| !s.is_empty())
            {
                counts.unclassified += 1;
                continue;
            }
            match item["reason"].as_str() {
                Some("prefix_mismatch") => counts.prefix_mismatch += 1,
                Some("turn_boundary") => counts.turn_boundary += 1,
                Some("organization_mismatch") => counts.organization_mismatch += 1,
                Some("end_user_mismatch") => counts.end_user_mismatch += 1,
                Some("model_mismatch") => counts.model_mismatch += 1,
                _ => counts.unclassified += 1,
            }
        }
        counts
    }
}

/// Observed request controls, not inferred model support, defaults or cache hits.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CachePolicyDiagnostics {
    pub mode: CachePolicyMode,
    pub ttl: CachePolicyTtl,
    pub prewarm: CachePrewarm,
    pub key: CacheKeyPresence,
    pub breakpoints: CacheBreakpointDiagnostics,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CachePolicyMode {
    Omitted,
    Implicit,
    Explicit,
    Other,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CachePolicyTtl {
    Omitted,
    #[serde(rename = "30m")]
    ThirtyMinutes,
    #[serde(rename = "12h")]
    TwelveHours,
    Other,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CachePrewarm {
    Omitted,
    Enabled,
    Disabled,
    Other,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheKeyPresence {
    Omitted,
    Present,
    Empty,
    Other,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheBreakpointDiagnostics {
    /// Explicit markers on message content or function/custom tool output blocks.
    pub explicit: u32,
    pub ttl_overrides: u32,
    pub other: u32,
    /// One-based position in input, never a token offset.
    pub last_input_item: Option<u32>,
    /// False means counts describe only the bounded inspected prefix.
    pub complete: bool,
}

/// Provider classifications, not a substitute for observed cache-token counters.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProviderCacheDiagnostics {
    CacheHit,
    CacheMiss {
        reason: ProviderCacheMissReason,
        cache_missed_tokens: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        comparison_reusable_tokens: Option<u64>,
    },
    ComparisonResponseNotFound,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderCacheMissReason {
    ModelChanged,
    PromptCacheKeyChanged,
    ServiceTierChanged,
    ToolsChanged,
    TextFormatChanged,
    ReasoningEffortChanged,
    VerbosityChanged,
    ContextCompacted,
    InputChanged,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheContextBaseline {
    FirstObservation,
    CompletedRequest,
    OverlappingRequests,
    Unavailable,
    SizeLimit,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheContextScope {
    ClientSession,
    CacheKey,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheContextSection {
    Model,
    Tools,
    Instructions,
    Reasoning,
    OutputFormat,
    Verbosity,
    ToolChoice,
    ParallelToolCalls,
    CacheKey,
    CachePolicy,
    ServiceTier,
    ContextManagement,
    Truncation,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheHistoryDiagnostics {
    pub comparison: CacheHistoryComparison,
    pub input_items: Option<u32>,
    /// Compact JSON bytes, never a token count or a billing estimate.
    pub input_bytes: Option<u64>,
    pub shared_prefix_items: Option<u32>,
    pub first_changed_item_kind: Option<CacheInputKind>,
    /// Same-request comparison after leading developer/system and Relay-owned catalog blocks.
    /// The literal prefix above remains authoritative; this is not cache reuse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leading_context_alignment: Option<LeadingContextAlignment>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeadingContextAlignment {
    pub skipped_client_items: u32,
    pub skipped_upstream_items: u32,
    /// Subset of skipped upstream items known to be Relay-added catalog blocks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_upstream_relay_items: Option<u32>,
    pub shared_prefix_items: u32,
    pub comparison: CacheHistoryComparison,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheHistoryComparison {
    #[default]
    NotCompared,
    Unchanged,
    Appended,
    Rewritten,
    Truncated,
    /// Delta-only input cannot be compared with a full history or another delta.
    Continuation,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheInputKind {
    Developer,
    User,
    Assistant,
    ToolResult,
    ToolCall,
    Reasoning,
    Compaction,
    AdditionalTools,
    ConfigurationUpdate,
    Other,
}
