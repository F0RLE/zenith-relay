mod account_trash;
mod adapter;
pub(crate) mod agent_messages;
pub(crate) mod client_metadata;
pub(crate) mod completion;
pub(crate) mod error_payload;
pub(crate) mod images;
pub(crate) mod interactions;
mod management;
pub(crate) mod message_threads;
pub(crate) mod request_controls;
pub(crate) mod response_events;
pub(crate) mod response_models;
pub(crate) mod response_snapshots;
pub(crate) mod response_text;
pub(crate) mod sse;
pub(crate) mod token_counts;
pub(crate) mod tool_links;

pub use account_trash::TrashedAccountSummary;
pub use adapter::AdapterStreamBridge;
pub(crate) use adapter::NativeReplayOrigin;
pub use adapter::{
    AdapterContinuationState, AdapterContinuationStore, AdapterError, AdapterRequestContext,
    AdapterResponse, AdapterResult, MessagesReasoningMode, NativeResponsesReplayState,
    NativeResponsesReplayStore, PreparedAdapterRequest, SourceAdapter, TranslatedResponse,
    TranslationRequest, TranslationStream, UpstreamProtocol, bridged_response_id,
    bridged_response_id_scoped, prepare_responses_to_messages,
    prepare_responses_to_messages_scoped, translate_messages_response,
};
pub(crate) use adapter::{
    BridgedCompaction, candidate_incomplete_reason, ensure_compaction_trigger,
    foreign_compaction_payload, gemini_incomplete, is_compaction_checkpoint_type, merge_usage,
    portable_history_key, prepare_bridged_compaction, prepare_compaction_with_tool_declarations,
    previous_response_id, prompt_blocked, reject_foreign_compaction,
    remove_item_prefixed_message_ids, repair_call_prefixed_function_item_ids,
    repair_custom_tool_item_ids, repair_tool_search_item_ids, validate_message_controls,
    wrap_compaction_response,
};
#[cfg(test)]
pub use management::pool_model_summaries;
pub use management::{
    AccountEconomics, AccountMethodUsage, AccountOperationalInput, AccountOperationalSource,
    AccountOperationalState, AccountRefreshState, AccountRoutingBlockReason,
    AccountRuntimeAvailability, AccountSummary, ClientWireApi, CredentialDiagnostics,
    CredentialRecovery, CredentialStatus, DEFAULT_MAX_RETRY_CANDIDATES,
    DEFAULT_QUOTA_REQUEST_TIMEOUT_SECONDS, DesktopCapabilities, GatewayDiagnostic, GatewaySummary,
    MAX_MAX_RETRY_CANDIDATES, MAX_QUOTA_REQUEST_TIMEOUT_SECONDS, MIN_MAX_RETRY_CANDIDATES,
    MIN_QUOTA_REQUEST_TIMEOUT_SECONDS, ModelCatalogIdentity, ModelDisplayProjection,
    ModelPolicyError, ModelProtocolRoute, ModelSummary, OperationalStatus, PoolMembershipInput,
    PoolModelConfigurationInput, PoolModelProjection, PoolRotationProjection, PoolRotationView,
    ProxyMode, QuotaRefreshStatus, QuotaWindowUsage, RefreshStatus, RevealedAccountIdentity,
    RuntimeMemberIndex, RuntimeStateSnapshot, SetModelContextInput, SetModelEnabledInput,
    SetModelOrderInput, SetModelReasoningInput, SetModelServiceTierInput, SourceRefreshState,
    SourceSummary, SourceSummaryRecord, UsageBucket, UsageGroup, UsagePage, UsageQuery, UsageRange,
    UsageSummary, UsageTokenBreakdown, UsageTotals, UsageWorkload, WEEKLY_CAPACITY_MAX_AGE_MS,
    WEEKLY_CAPACITY_MIN_CONSUMED_BP, WeeklyCapacityCoverageSummary, WeeklyValueCalibration,
    account_candidate_enabled, account_operational_state, apply_member_model_display_order,
    apply_model_display_order, apply_model_display_order_with_catalog, apply_model_metadata,
    apply_model_reasoning_summary, apply_model_speed_summary,
    apply_pool_model_configuration_with_context, canonical_pool_model_id,
    complete_model_display_order, configured_source_model_ids, linked_weekly_ledger,
    local_gateway_client_wire_apis, max_retry_candidates_in_range, member_model_catalog,
    model_has_api_source_route, model_has_native_account_route, operational_status,
    pool_candidate_count, pool_model_projection_with_pricing, project_account_economics,
    quota_refresh_status, quota_request_timeout_in_range, same_weekly_capacity_cycle,
    settled_weekly_consumption, update_model_reasoning_policy, weekly_capacity_micro_usd,
    weekly_capacity_source, weekly_capacity_source_is_usable,
};
pub use management::{GatewayIssue, GatewayLifecycle};
pub use response_events::{RESPONSES_WEBSOCKET_LIFETIME, responses_websocket_limit_event};
#[cfg(test)]
pub(crate) use sse::take_event as take_sse_event;
pub(crate) use sse::{
    event_data as sse_data, event_end as sse_event_end, lines as sse_lines,
    push_pending_frames as push_pending_sse_frames,
};
