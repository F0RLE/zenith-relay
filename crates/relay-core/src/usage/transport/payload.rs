use super::TransportMode;
use crate::runtime::ExecutorRoute;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestPayloadMode {
    Full,
    Continuation,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FullRequestReason {
    #[serde(rename = "bps_transport", alias = "basis_points_transport")]
    BasisPointsTransport,
    ProtocolConversion,
    StatelessImageRequest,
    /// A fact about this payload, not an inferred client decision or cache miss.
    NoPreviousResponseId,
    SocketCheckpointUnavailable,
    SocketSettingsChanged,
    SocketHistoryChanged,
    SocketOutputChanged,
    SocketNoNewInput,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SocketSettingsChange {
    CatalogAdded,
    CatalogRemoved,
    CatalogChanged,
    Tools,
    ToolChoice,
    ParallelToolCalls,
    Instructions,
    Reasoning,
    Text,
    ServiceTier,
    PromptCacheKey,
    PromptCacheOptions,
    Other,
    Unclassified,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestContentEncoding {
    Identity,
    Gzip,
    Zstd,
    #[serde(rename = "permessage-deflate")]
    PerMessageDeflate,
}

/// Fixed labels only: never serialize client-defined keys or item values.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SocketReplayField {
    Type,
    Id,
    Status,
    Role,
    Content,
    Summary,
    EncryptedContent,
    Phase,
    Name,
    Namespace,
    Arguments,
    EncryptedArguments,
    EncryptedFunctionArgs,
    Async,
    CallId,
    Caller,
    Input,
    Output,
    Metadata,
    ItemMetadata,
    Execution,
    Tools,
    Action,
    Author,
    Recipient,
    Result,
    RevisedPrompt,
    CreatedBy,
    Agent,
    Other,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SocketReplayValueKind {
    Null,
    Boolean,
    Number,
    String,
    Array,
    Object,
}

impl From<&serde_json::Value> for SocketReplayValueKind {
    fn from(value: &serde_json::Value) -> Self {
        use serde_json::Value;
        match value {
            Value::Null => Self::Null,
            Value::Bool(_) => Self::Boolean,
            Value::Number(_) => Self::Number,
            Value::String(_) => Self::String,
            Value::Array(_) => Self::Array,
            Value::Object(_) => Self::Object,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SocketUnknownFieldChanges {
    pub added: u32,
    pub removed: u32,
    pub changed: u32,
    pub null_only: bool,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub single_removed_type: Option<SocketReplayValueKind>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SocketOutputMismatch {
    /// Relative to the completed response output, not the entire conversation.
    pub output_index: u32,
    pub fields: Vec<SocketReplayField>,
    /// Only fixed item-kind labels and aggregate changes; never item values or keys.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_kind: Option<SocketReplayItemKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown_fields: Option<SocketUnknownFieldChanges>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SocketReplayItemKind {
    Message,
    UserMessage,
    AssistantMessage,
    DeveloperMessage,
    Reasoning,
    FunctionCall,
    FunctionCallOutput,
    CustomToolCall,
    CustomToolCallOutput,
    AdditionalTools,
    ConfigurationUpdate,
    Compaction,
    ItemReference,
    WebSearchCall,
    ToolSearchCall,
    ToolSearchOutput,
    Other,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SocketOutputReconciliation {
    OmittedCompletedMessageStatus,
    OmittedCompletedFunctionStatus,
    OmittedParsedFunctionArguments,
    OmittedOptionalFunctionFields,
    OmittedReasoningCreatedBy,
    OmittedRootAgentAttribution,
    OmittedDuplicateTurnMetadata,
    OmittedAllowlistedOutputFields,
}

/// How the observed input prefixes compare after removing Relay's catalog headers.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SocketInputBoundary {
    PriorPrefix,
    Shorter,
    MarkersChanged,
    ItemChanged,
}

/// The actual check that returned `socket_history_changed`, not an inference
/// from the first unequal position in a diagnostic comparison.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SocketHistoryRejection {
    LookupParent,
    LookupPrefix,
    ToolLimit,
    LookupReceipt,
    PriorInput,
    VisibleLookupOutput,
    GeneratedDeclaration,
    ToolOverride,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SocketMarkerChange {
    Added,
    Removed,
    Changed,
}

/// Zero-based positions in the respective prepared arrays. No identifiers,
/// field names from the request, fingerprints or item bodies are exported.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SocketInputDifference {
    pub boundary: SocketInputBoundary,
    pub previous_index: u32,
    pub previous_kind: SocketReplayItemKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_kind: Option<SocketReplayItemKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_agent: Option<SocketMarkerChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_status: Option<SocketMarkerChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<SocketMarkerChange>,
}

/// Public input only, before lookup rounds and without certified catalog
/// insertions. Unequal positions count once, without guessing edits or shifts.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SocketPublicInput {
    pub previous_items: u32,
    pub current_items: u32,
    pub previous_generated: u32,
    pub current_generated: u32,
    pub shared_items: u32,
    pub marker_only_differences: u32,
    pub content_differences: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_difference: Option<SocketInputDifference>,
    /// First prior item that actually blocked a catalog prefix check, not
    /// necessarily the first difference. Absent for unobserved/other checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_unverified_difference: Option<SocketInputDifference>,
    /// Only when a marker difference precedes the first content difference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub later_content_difference: Option<SocketInputDifference>,
}

/// Publication of a routing graph, not the reason a particular socket was lost.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SocketRuntimeStart {
    FirstListener,
    ListenerRestart,
    RuntimeReplacement,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SocketRuntimeObservation {
    pub start: SocketRuntimeStart,
    /// Local to the gateway manager; never a process or session identifier.
    pub generation: u64,
    pub age_ms: u64,
    /// Previous observed setup for this exact lane, not a reusable checkpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_session_generation: Option<u64>,
    /// A completed non-prewarm turn was parked when that graph was replaced.
    /// A busy lane or incomplete observation leaves this unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_turn_parked: Option<bool>,
}

/// Differences between root tool controls and the written catalog-removal frame.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SocketCatalogWireChanges {
    pub tools: bool,
    pub tool_choice: bool,
    pub parallel_tool_calls: bool,
}

/// Usage from the exact completed WS parent, not usage of this send. Only
/// emitted for a proven delta, never used to decide whether to send one.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SocketCacheBaseline {
    pub previous_input_tokens: u64,
    pub previous_cached_input_tokens: u64,
    /// Absent for omitted, partial or unclassified parent transformations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_prefix_mismatch_count: Option<u32>,
    pub age_ms: u64,
    pub suffix_items: u32,
    pub first_suffix_kind: SocketReplayItemKind,
    /// Catalog-removal deltas only; a fixed kind, never an item value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub second_suffix_kind: Option<SocketReplayItemKind>,
    pub lookup_round: bool,
    pub previous_lookup_round: bool,
    /// No identifier is retained here. Absent when no comparison ID was sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison_matches_checkpoint: Option<bool>,
    /// Duplicate traces omitted while replaying the parent's output (including
    /// visible lookup output), not older input or items sent in this suffix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_turn_omissions: Option<u32>,
    /// Socket parent's controls vs. the written frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_wire_changes: Option<SocketCatalogWireChanges>,
    /// This request's prepared controls vs. the same frame after the tool ban.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_frame_rewrites: Option<SocketCatalogWireChanges>,
}

/// Input-only comparison with the completed checkpoint, never a replay grant.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SocketInputComparison {
    pub previous_items: u32,
    pub current_items: u32,
    pub shared_items: u32,
    pub previous_catalog_header_items: u32,
    pub current_catalog_header_items: u32,
    pub shared_after_catalog_headers: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boundary: Option<SocketInputBoundary>,
    /// Equal positions beyond the first difference, without realignment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matching_after_boundary: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_rejection: Option<SocketHistoryRejection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_input: Option<SocketPublicInput>,
}

/// Disjoint UTF-8 byte counts in the written frame before compression.
/// Catalog and system/developer input items belong to tools and instructions;
/// input holds the remaining array. Other includes top-level keys and syntax.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SocketFrameBytes {
    pub tools: u64,
    pub input: u64,
    pub instructions: u64,
    pub other: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestPayloadDiagnostics {
    pub mode: RequestPayloadMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_request_reason: Option<FullRequestReason>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub socket_settings_changes: Vec<SocketSettingsChange>,
    /// A prior discovery prefix was continued under an explicit tool ban.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_catalog_disabled: Option<bool>,
    /// Effective web-search declaration on the checkpoint before catalog removal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_previous_web_search_declared: Option<bool>,
    /// Proven duplicate traces omitted from older input. An exact public delta
    /// reports zero. Another difference can still require a full send.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_prior_turn_omissions: Option<u32>,
    /// Public output positions verified in this physical send, full or suffix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_materialized_turns: Option<u32>,
    /// Previously approved definitions rebuilt from the current full request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_restored_tools: Option<u32>,
    /// Whether preparation for this opening reported a completed OAuth refresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_preparation_refreshed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_cache_baseline: Option<Box<SocketCacheBaseline>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_input_comparison: Option<SocketInputComparison>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_runtime: Option<SocketRuntimeObservation>,
    /// Age of the physical connection at planning, only when reused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_age_ms: Option<u64>,
    /// Time since parking the prior connection, even if this send replaces it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_prior_idle_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_parse_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_plan_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_output_mismatch: Option<SocketOutputMismatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_output_reconciled: Option<SocketOutputReconciliation>,
    /// Declaration in the written SIWC frame, not provider acceptance or execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search_declared: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_frame_bytes: Option<SocketFrameBytes>,
    /// Subset of socket_frame_bytes.tools: unchanged top-level tools on a
    /// verified continuation. Excludes additional_tools and disabled turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_repeated_tools_bytes: Option<u64>,
    pub json_bytes: u64,
    pub body_bytes: u64,
    /// Additional identity body actually dispatched after a gzip 415.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plain_retry_bytes: Option<u64>,
    /// Restoration performed by a provider codec outside normal translation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_history: Option<bool>,
    pub content_encoding: RequestContentEncoding,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compression_ms: Option<u64>,
    /// Encoding wall time, including preparation and blocking-pool scheduling.
    /// Microseconds preserve sub-millisecond observations; not codec CPU time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compression_us: Option<u64>,
    /// Credential preparation and BPS access checks before this physical send.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization_ms: Option<u64>,
    /// Post-authorization setup through final WS admission. Includes the
    /// parse, lane wait, handshake and plan timers; do not sum them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_dispatch_preparation_ms: Option<u64>,
    /// Post-authorization setup before HTTP execute, including encoding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_dispatch_preparation_ms: Option<u64>,
    /// HTTP execute to response headers, excluding compression/authorization.
    /// Includes connection setup and upstream waiting; not isolated upload time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_send_to_headers_ms: Option<u64>,
}

impl RequestPayloadDiagnostics {
    pub(crate) fn identity(bytes: &[u8], mode: TransportMode) -> Self {
        // Borrow the top-level ID when possible, allowing JSON escapes. Never build
        // another history tree or retain/log the ID, prompts, schemas or arguments.
        use std::borrow::Cow;
        #[derive(Deserialize)]
        struct Thread<'a> {
            #[serde(borrow, rename = "type")]
            kind: Option<Cow<'a, str>>,
            #[serde(borrow)]
            previous_message_id: Option<Cow<'a, str>>,
        }
        #[derive(Deserialize)]
        struct Continuation<'a> {
            #[serde(borrow)]
            previous_response_id: Option<Cow<'a, str>>,
            #[serde(borrow)]
            previous_interaction_id: Option<Cow<'a, str>>,
            #[serde(borrow)]
            thread: Option<Thread<'a>>,
        }
        let present = |id: &str| !id.trim().is_empty();
        let continuation = serde_json::from_slice::<Continuation<'_>>(bytes).is_ok_and(|body| {
            body.previous_response_id.as_deref().is_some_and(present)
                || body.previous_interaction_id.as_deref().is_some_and(present)
                || body.thread.is_some_and(|thread| {
                    thread.kind.as_deref() == Some("continue")
                        && thread.previous_message_id.as_deref().is_some_and(present)
                })
        });
        Self::planned(
            bytes.len(),
            (!continuation).then_some(match mode {
                TransportMode::BasisPoints => FullRequestReason::BasisPointsTransport,
                TransportMode::ProtocolConversion => FullRequestReason::ProtocolConversion,
                TransportMode::Native => FullRequestReason::NoPreviousResponseId,
            }),
        )
    }

    pub(crate) fn planned(len: usize, full_request_reason: Option<FullRequestReason>) -> Self {
        Self {
            mode: if full_request_reason.is_some() {
                RequestPayloadMode::Full
            } else {
                RequestPayloadMode::Continuation
            },
            full_request_reason,
            socket_settings_changes: Vec::new(),
            socket_catalog_disabled: None,
            socket_previous_web_search_declared: None,
            socket_prior_turn_omissions: None,
            socket_materialized_turns: None,
            socket_restored_tools: None,
            socket_preparation_refreshed: None,
            socket_cache_baseline: None,
            socket_input_comparison: None,
            socket_runtime: None,
            socket_age_ms: None,
            socket_prior_idle_ms: None,
            socket_parse_ms: None,
            socket_plan_ms: None,
            socket_output_mismatch: None,
            socket_output_reconciled: None,
            web_search_declared: None,
            socket_frame_bytes: None,
            socket_repeated_tools_bytes: None,
            json_bytes: len as u64,
            body_bytes: len as u64,
            plain_retry_bytes: None,
            restored_history: None,
            content_encoding: RequestContentEncoding::Identity,
            compression_ms: None,
            compression_us: None,
            authorization_ms: None,
            socket_dispatch_preparation_ms: None,
            http_dispatch_preparation_ms: None,
            http_send_to_headers_ms: None,
        }
    }
}

pub(crate) enum SiwcResponseTransport {
    Socket(crate::runtime::siwc_socket::SocketDiagnostics),
    HttpFallback {
        fallback: crate::runtime::siwc_socket::SocketHttpFallback,
        version: reqwest::Version,
        status: u16,
        format: Option<super::TransportResponseFormat>,
        headers_ms: Option<u64>,
    },
}

impl SiwcResponseTransport {
    pub(crate) fn capture(response: &reqwest::Response, headers_ms: Option<u64>) -> Option<Self> {
        let extensions = response.extensions();
        if let Some(socket) = extensions.get::<crate::runtime::siwc_socket::SocketDiagnostics>() {
            Some(Self::Socket(socket.clone()))
        } else {
            Some(Self::HttpFallback {
                fallback: *extensions.get()?,
                version: response.version(),
                status: response.status().as_u16(),
                format: super::response_format(response.headers()),
                headers_ms,
            })
        }
    }

    pub(crate) fn observe(&self, transport: &mut super::TransportDiagnostics) {
        match self {
            Self::Socket(socket) => socket.observe(transport),
            Self::HttpFallback {
                fallback,
                version,
                status,
                format,
                headers_ms,
            } => {
                fallback.observe(transport);
                transport.http_version = Some(format!("{version:?}"));
                transport.upstream_http_status = Some(*status);
                transport.response_format = *format;
                transport.response_headers_ms = *headers_ms;
            }
        }
    }
}

impl ExecutorRoute {
    pub(crate) fn observe_websocket_reuse(&mut self) {
        self.observe_websocket_dispatch(None);
        if let Some(transport) = self.attempt.transport_mut() {
            transport.connection_reused = Some(true);
        }
    }

    pub(crate) fn observe_http_payload(&mut self, response: &reqwest::Response) {
        let client_transport = self.attempt.client_transport;
        if let Some(transport) = self.attempt.transport_mut() {
            if let Some(observation) = SiwcResponseTransport::capture(response, None) {
                observation.observe(transport);
            } else {
                if transport.upstream == crate::UsageTransport::Websocket {
                    transport.upstream = crate::UsageTransport::Http;
                    transport.handshake_ms = None;
                    transport.connection_reused = None;
                    transport.session_wait_ms = None;
                    transport.set_socket_timer(None);
                    transport.connection_reset_reason = None;
                    transport.response_format = None;
                    transport.fallback_reason = (client_transport
                        == crate::UsageTransport::Websocket)
                        .then_some(super::TransportFallbackReason::ExistingHttpBridge);
                }
                transport.http_version = Some(format!("{:?}", response.version()));
                transport.upstream_http_status = Some(response.status().as_u16());
            }
            transport.request_payload = response
                .extensions()
                .get::<RequestPayloadDiagnostics>()
                .cloned();
        }
    }

    pub(crate) fn observe_websocket_payload(&mut self, payload: &str) {
        if let Some(transport) = self.attempt.transport_mut() {
            transport.request_payload = Some(RequestPayloadDiagnostics::identity(
                payload.as_bytes(),
                transport.mode,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_socket_mismatch_defaults_optional_diagnostics() {
        let restored: SocketOutputMismatch =
            serde_json::from_value(serde_json::json!({"outputIndex":0,"fields":["other"]}))
                .unwrap();
        assert_eq!(restored.item_kind, None);
        assert_eq!(restored.unknown_fields, None);
        assert_eq!(
            serde_json::to_value(restored).unwrap(),
            serde_json::json!({"outputIndex":0,"fields":["other"]})
        );
        let legacy = serde_json::json!({"added":0,"removed":1,"changed":0,"nullOnly":false,"truncated":false});
        let restored: SocketUnknownFieldChanges = serde_json::from_value(legacy.clone()).unwrap();
        assert!(restored.single_removed_type.is_none());
        assert_eq!(serde_json::to_value(restored).unwrap(), legacy);
    }

    #[test]
    fn payload_timings_preserve_missing_legacy_fields_and_measured_zero() {
        let mut observed = RequestPayloadDiagnostics::identity(b"{}", TransportMode::Native);
        let legacy = serde_json::to_value(&observed).unwrap();
        assert!(legacy.get("compressionUs").is_none());
        assert!(legacy.get("authorizationMs").is_none());
        assert!(legacy.get("httpDispatchPreparationMs").is_none());
        assert!(legacy.get("httpSendToHeadersMs").is_none());
        assert!(legacy.get("socketOutputMismatch").is_none());
        let restored: RequestPayloadDiagnostics = serde_json::from_value(legacy).unwrap();
        assert_eq!(restored.compression_us, None);
        assert_eq!(restored.authorization_ms, None);
        assert_eq!(restored.http_dispatch_preparation_ms, None);
        assert_eq!(restored.http_send_to_headers_ms, None);
        assert_eq!(restored.socket_output_mismatch, None);
        observed.compression_ms = Some(0);
        observed.compression_us = Some(420);
        observed.authorization_ms = Some(0);
        observed.http_dispatch_preparation_ms = Some(0);
        observed.http_send_to_headers_ms = Some(0);
        let encoded = serde_json::to_value(observed).unwrap();
        assert_eq!(encoded["compressionUs"], 420);
        assert_eq!(encoded["authorizationMs"], 0);
        assert_eq!(encoded["httpDispatchPreparationMs"], 0);
        assert_eq!(encoded["httpSendToHeadersMs"], 0);
    }

    #[test]
    fn websocket_payload_diagnostics_preserve_encoding_and_reconciliation() {
        let mut observed = RequestPayloadDiagnostics::identity(
            br#"{"previous_response_id":"resp_synthetic","input":[]}"#,
            TransportMode::Native,
        );
        observed.socket_output_reconciled =
            Some(SocketOutputReconciliation::OmittedReasoningCreatedBy);
        observed.content_encoding = RequestContentEncoding::PerMessageDeflate;
        let encoded = serde_json::to_value(&observed).unwrap();
        assert_eq!(
            encoded["socketOutputReconciled"],
            "omitted_reasoning_created_by"
        );
        assert_eq!(encoded["contentEncoding"], "permessage-deflate");
        assert_eq!(
            serde_json::from_value::<RequestPayloadDiagnostics>(encoded).unwrap(),
            observed
        );
    }

    #[test]
    fn payload_mode_uses_actual_top_level_continuation_without_private_values() {
        let body = br#"{"previous_response_id":"resp_synthetic","input":[{"role":"user","content":"synthetic private text"}]}"#;
        let observed = RequestPayloadDiagnostics::identity(body, TransportMode::Native);
        assert_eq!(observed.mode, RequestPayloadMode::Continuation);
        assert_eq!(observed.full_request_reason, None);
        assert_eq!(observed.body_bytes, body.len() as u64);
        let encoded = serde_json::to_string(&observed).unwrap();
        assert!(!encoded.contains("resp_synthetic"));
        assert!(!encoded.contains("private text"));
        let escaped = RequestPayloadDiagnostics::identity(
            br#"{"previous_response_id":"resp\u005fsynthetic"}"#,
            TransportMode::Native,
        );
        assert_eq!(escaped.mode, RequestPayloadMode::Continuation);
        for (body, delta) in [
            (r#"{"previous_interaction_id":"private_ref"}"#, true),
            (
                r#"{"thread":{"type":"continue","previous_message_id":"private_ref"}}"#,
                true,
            ),
            (
                r#"{"thread":{"type":"create","previous_message_id":"private_ref"}}"#,
                false,
            ),
            (
                r#"{"thread":{"type":"continue","previous_message_id":" "}}"#,
                false,
            ),
            (
                r#"{"metadata":{"previous_interaction_id":"private_ref"}}"#,
                false,
            ),
        ] {
            let observed =
                RequestPayloadDiagnostics::identity(body.as_bytes(), TransportMode::Native);
            assert_eq!(observed.mode == RequestPayloadMode::Continuation, delta);
            assert!(
                !serde_json::to_string(&observed)
                    .unwrap()
                    .contains("private_ref")
            );
        }
        for (mode, reason) in [
            (
                TransportMode::Native,
                FullRequestReason::NoPreviousResponseId,
            ),
            (
                TransportMode::BasisPoints,
                FullRequestReason::BasisPointsTransport,
            ),
            (
                TransportMode::ProtocolConversion,
                FullRequestReason::ProtocolConversion,
            ),
        ] {
            let full = RequestPayloadDiagnostics::identity(
                br#"{"input":[{"previous_response_id":"nested_only"}]}"#,
                mode,
            );
            assert_eq!(full.mode, RequestPayloadMode::Full);
            assert_eq!(full.full_request_reason, Some(reason));
        }
        assert_eq!(
            serde_json::to_value(FullRequestReason::BasisPointsTransport).unwrap(),
            "bps_transport"
        );
        for name in ["bps_transport", "basis_points_transport"] {
            assert_eq!(
                serde_json::from_value::<FullRequestReason>(serde_json::json!(name)).unwrap(),
                FullRequestReason::BasisPointsTransport
            );
        }
    }
}
