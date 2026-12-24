mod affinity;
mod api_equivalent;
mod cache_context;
mod context_size;
mod event;
mod image;
mod image_diagnostics;
mod reasoning;
mod recovery;
mod report_totals;
mod structured;
mod tools;
mod transport;
pub(crate) use transport::{SiwcResponseTransport, SocketTimer, SocketTiming};
mod upstream_error;
pub(crate) mod workload;

pub use crate::pricing::context_band::{USAGE_CONTEXT_BAND_SQL, UsageContextBand};
pub use affinity::{
    AffinityBatchTiming, AffinityWriteTiming, RouteReservationDiagnostics, StoreWriter,
};
pub use api_equivalent::{
    API_EQUIVALENT_AGGREGATE_SQL, API_EQUIVALENT_ARCHIVE_AGGREGATE_SQL, ApiEquivalentBreakdown,
    ApiEquivalentUsage, ApiModelPriceOverride, CatalogPriceResolver, ImagePriceComponent,
    ImagePriceKind, ObservedUsageSums, PRICED_AGGREGATE_CACHE_WRITE_1H_TOKENS,
    PRICED_AGGREGATE_CACHE_WRITE_5M_TOKENS, PRICED_AGGREGATE_CACHE_WRITE_12H_TOKENS,
    PRICED_AGGREGATE_CACHE_WRITE_30M_TOKENS, PRICED_AGGREGATE_CACHE_WRITE_SAMPLES,
    PRICED_AGGREGATE_CACHED_INPUT_TOKENS, PRICED_AGGREGATE_CACHED_SAMPLES,
    PRICED_AGGREGATE_INPUT_SAMPLES, PRICED_AGGREGATE_INPUT_TOKENS, PRICED_AGGREGATE_OUTPUT_SAMPLES,
    PRICED_AGGREGATE_OUTPUT_TOKENS, PRICED_AGGREGATE_TOTAL_SAMPLES, PRICED_AGGREGATE_TOTAL_TOKENS,
    PRICED_AGGREGATE_UNKNOWN_CACHE_WRITE_TOKENS, PRICED_AGGREGATE_WIDTH, USAGE_PRICE_CLASS_SQL,
    UsagePriceClass, image_price_components, normalize_model_price_keys,
    normalize_model_price_overrides, split_reported_cache_write_tokens,
    validate_model_price_overrides,
};
pub use cache_context::{
    CacheBreakpointDiagnostics, CacheContextBaseline, CacheContextDiagnostics, CacheContextScope,
    CacheContextSection, CacheHistoryComparison, CacheHistoryDiagnostics, CacheInputKind,
    CacheKeyPresence, CachePolicyDiagnostics, CachePolicyMode, CachePolicyTtl, CachePrewarm,
    LeadingContextAlignment, ProviderCacheDiagnostics, ProviderCacheMissReason, ReasoningRemovals,
};
pub(crate) use context_size::InputItemKind;
pub use context_size::{ConversationSizeBreakdown, InstructionPlacement, RequestContextSize};
pub use event::{ErrorOrigin, UsageEvent, UsageTransport};
pub use image::{ImageUsage, SvgUsage};
pub use image_diagnostics::{
    ImageDiagnostics, ImageDimensions, ImageHeaderStatus, ImageOptionsDiagnostics,
    ImageOutputDiagnostics,
};
pub use reasoning::normalize_reasoning_effort;
pub(crate) use reasoning::{ReasoningEffortDiagnostics, implicit_reasoning_effort};
pub use recovery::RequestRecovery;
pub use report_totals::measured_generation_output_tokens;
pub use structured::ProviderUsageDetails;
pub use tools::{
    BasisPointsCatalogDiagnostics, BasisPointsCatalogSelectionReason, CatalogLookupDiagnostics,
    CatalogLookupIssue, TerminalOutputKind, ToolCatalogRepresentation, ToolChoiceMode,
    ToolUseDiagnostics,
};
pub use transport::{
    AttachmentPreparationDiagnostics, ClientCancellationPhase, CodexServerTiming,
    ConnectionResetReason, FullRequestReason, NativeReplayPressure, ProtocolConversionDiagnostics,
    RequestContentEncoding, RequestPayloadDiagnostics, RequestPayloadMode,
    RequestPreparationDiagnostics, SocketCacheBaseline, SocketCatalogWireChanges, SocketFrameBytes,
    SocketHistoryRejection, SocketInputBoundary, SocketInputComparison, SocketInputDifference,
    SocketMarkerChange, SocketOutputMismatch, SocketOutputReconciliation, SocketPublicInput,
    SocketReplayField, SocketReplayItemKind, SocketReplayValueKind, SocketRuntimeObservation,
    SocketRuntimeStart, SocketSettingsChange, SocketUnknownFieldChanges, StreamResponseDiagnostics,
    StreamSettlementDiagnostics, TransportDiagnostics, TransportFailureKind,
    TransportFallbackReason, TransportMode, TransportResponseFormat, WebsocketReadDiagnostics,
};
pub use upstream_error::{
    ContinuationMismatch, ContinuationRejection, NativeReplayMiss, ReasoningConstraint,
    ReasoningLevel, ReasoningRejection, UpstreamErrorDetails, WebsocketStreamDetail,
    WebsocketStreamFailure,
};
pub(crate) use upstream_error::{
    safe_identifier, safe_request_id, sanitize_error_message, validation_url_from_body,
};
pub use workload::{UsageWorkload, codex_history_markers, observed_codex_task_origin};

/// Escapes a user value for a `LIKE ? ESCAPE '\\'` contains query.
pub fn sql_like_contains_pattern(search_text: &str) -> String {
    let mut escaped = String::with_capacity(search_text.len() + 2);
    escaped.push('%');
    for character in search_text.chars() {
        if matches!(character, '%' | '_' | '\\') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped.push('%');
    escaped
}

/// Stores a counter in SQLite. A value that does not fit in `i64` stays at the top.
pub fn sql_u64(counter_value: u64) -> i64 {
    i64::try_from(counter_value).unwrap_or(i64::MAX)
}

/// Reads a stored counter. A negative or overflowing value becomes zero.
pub fn sql_count_u64(stored_count: i64) -> u64 {
    u64::try_from(stored_count).unwrap_or_default()
}

/// `NULL` and a negative stored integer are both absent. Zero stays zero.
pub fn sql_optional_u64(stored_count: Option<i64>) -> Option<u64> {
    stored_count.and_then(|signed_count| u64::try_from(signed_count).ok())
}

pub const DELETE_ACCOUNT_CANDIDATE_ROLLUPS_SQL: &str =
    "DELETE FROM usage_candidate_rollups WHERE candidate_kind = 'account' AND candidate_id = ?1";

#[cfg(test)]
mod sql_int_tests {
    use super::sql_optional_u64;

    #[test]
    fn null_and_negative_measurements_stay_absent() {
        assert_eq!(sql_optional_u64(None), None);
        assert_eq!(sql_optional_u64(Some(-1)), None);
        assert_eq!(sql_optional_u64(Some(0)), Some(0));
        assert_eq!(sql_optional_u64(Some(12)), Some(12));
    }
}

use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub type UsageCallback = Arc<dyn Fn(UsageEvent) + Send + Sync>;

struct ClientSocketClock {
    opened: tokio::time::Instant,
    hard_limit: std::cell::Cell<bool>,
}

tokio::task_local! {
    // Scoped to the physical ingress owner, including its in-task HTTP lanes.
    // Unrelated work and detached tasks must not inherit a socket age.
    static CLIENT_SOCKET: ClientSocketClock;
}

pub(crate) fn track_client_socket(
    opened: tokio::time::Instant,
    owner: impl Future<Output = ()>,
) -> impl Future<Output = ()> {
    let clock = ClientSocketClock {
        opened,
        hard_limit: std::cell::Cell::new(false),
    };
    // One allocation per physical upgrade. Never wrap the large HTTP/WS
    // owner in another inline async state machine on the acceptor's stack.
    CLIENT_SOCKET.scope(clock, Box::pin(owner))
}

pub(crate) fn mark_client_socket_limit() {
    let _ = CLIENT_SOCKET.try_with(|clock| clock.hard_limit.set(true));
}

pub(crate) fn emit_callback(callback: &UsageCallback, mut event: UsageEvent) {
    if event.transport == UsageTransport::Websocket
        && let Some(transport) = event.routing.as_mut().and_then(|r| r.transport.as_mut())
        && transport.client_websocket_age_ms.is_none()
    {
        let _ = CLIENT_SOCKET.try_with(|clock| {
            transport.client_websocket_age_ms = Some(clock.opened.elapsed().as_millis() as u64);
            if !event.success
                && matches!(
                    event.error_category.as_deref(),
                    Some(
                        crate::error_codes::CLIENT_CANCELLED
                            | crate::error_codes::WEBSOCKET_CONNECTION_LIMIT
                    )
                )
            {
                transport.client_websocket_limit_reached = Some(clock.hard_limit.get());
            }
        });
    }
    if let Some(transport) = event.routing.as_mut().and_then(|r| r.transport.as_mut())
        && let Some(timer) = transport.pending_socket_timer.take()
        && transport.upstream == UsageTransport::Websocket
    {
        transport.record_socket_timing(timer.get());
    }
    event.normalize_client_cancellation();
    let local_failure = event.error_origin() == Some(ErrorOrigin::Relay);
    if !event.success
        && event.error_category.as_deref() != Some(crate::error_codes::CLIENT_CANCELLED)
        && let Some(transport) = event.routing.as_mut().and_then(|r| r.transport.as_mut())
        && transport.failure_kind.is_none()
    {
        transport.failure_kind = if local_failure {
            Some(TransportFailureKind::Local)
        } else if event.upstream_error.is_some()
            || transport
                .upstream_http_status
                .is_some_and(|status| status >= 400)
        {
            Some(TransportFailureKind::Upstream)
        } else {
            None
        };
    }
    if event.success
        && let Some(routing) = event.routing.as_mut()
    {
        routing.attempt_outcome = Some(crate::AttemptOutcome::Completed);
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| callback(event)));
}

/// A provider-neutral monetary value attached to measured token usage.
///
/// The OpenAI catalog is one way to produce this value; the estimate does not
/// imply that the provider charged or debited the same amount.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageValue {
    pub micro_usd: u64,
    pub priced_tokens: u64,
    pub unpriced_tokens: u64,
}

impl UsageValue {
    pub fn merge(&mut self, other: Self) {
        self.micro_usd = self.micro_usd.saturating_add(other.micro_usd);
        self.priced_tokens = self.priced_tokens.saturating_add(other.priced_tokens);
        self.unpriced_tokens = self.unpriced_tokens.saturating_add(other.unpriced_tokens);
    }
}

/// Compatibility name used by the management and desktop DTOs. New provider
/// code should use `UsageValue` so it does not imply an OpenAI-only source.
pub type ApiEquivalentSummary = UsageValue;

/// A safe, provider-reported service-tier diagnostic.
///
/// It intentionally remains separate from [`DefaultServiceTier`], which is
/// Relay's Normal/Fast pool policy. Upstreams can add tier names, so Relay
/// stores safe normalized text instead of silently discarding a new value.
pub type ObservedServiceTier = String;

pub fn normalize_observed_service_tier(tier_text: &str) -> Option<ObservedServiceTier> {
    let trimmed_tier = tier_text.trim();
    if trimmed_tier.is_empty()
        || trimmed_tier.len() > 48
        || !trimmed_tier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return None;
    }
    Some(trimmed_tier.to_ascii_lowercase())
}

/// Validates and normalizes provider-reported cache-window durations.
/// Multiple values are kept in ascending duration order, for example
/// `"5m, 1h"`. Unknown or malformed values stay unreported in the UI.
pub fn normalize_reported_cache_ttls(cache_ttl_text: &str) -> Option<String> {
    let mut windows = Vec::new();
    for ttl_text in cache_ttl_text.split([',', '+']) {
        let normalized_ttl = ttl_text.trim().to_ascii_lowercase();
        let (amount, unit) = ["ms", "s", "m", "h", "d"].into_iter().find_map(|unit| {
            normalized_ttl
                .strip_suffix(unit)
                .map(|amount| (amount, unit))
        })?;
        let amount = amount.parse::<u32>().ok()?;
        if amount == 0 {
            return None;
        }
        let multiplier = match unit {
            "ms" => 1_u64,
            "s" => 1_000,
            "m" => 60_000,
            "h" => 3_600_000,
            "d" => 86_400_000,
            _ => return None,
        };
        let duration_ms = u64::from(amount).checked_mul(multiplier)?;
        if !windows.iter().any(|(duration, _)| *duration == duration_ms) {
            windows.push((duration_ms, format!("{amount}{unit}")));
        }
        if windows.len() > 8 {
            return None;
        }
    }
    if windows.is_empty() {
        return None;
    }
    windows.sort_by_key(|(duration, _)| *duration);
    Some(
        windows
            .into_iter()
            .map(|(_, label)| label)
            .collect::<Vec<_>>()
            .join(", "),
    )
}

#[cfg(test)]
mod tests;
