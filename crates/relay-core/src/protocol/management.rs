use crate::pricing::{
    ImageRequestPrice, PricingCatalog, PricingContext, PricingMetadata, PricingSourceSummary,
};
pub use crate::usage::UsageWorkload;
use crate::{
    DefaultServiceTier, TokenPrice, WireApi,
    automations::{WakeHistory, WakeTask},
    codex_model_display_name, codex_model_is_picker_eligible,
};
mod account;
mod desktop_capabilities;
mod model;
mod model_policy;
mod model_protocols;
mod routing;
mod usage;

pub use account::{
    AccountEconomics, AccountMethodUsage, AccountRefreshState, AccountSummary,
    CredentialDiagnostics, CredentialRecovery, CredentialStatus, QuotaWindowUsage, RefreshStatus,
    RevealedAccountIdentity, SourceRefreshState, SourceSummary, SourceSummaryRecord,
    WEEKLY_CAPACITY_MAX_AGE_MS, WEEKLY_CAPACITY_MIN_CONSUMED_BP, WeeklyCapacityCoverageSummary,
    WeeklyValueCalibration, linked_weekly_ledger, model_has_native_account_route,
    project_account_economics, same_weekly_capacity_cycle, settled_weekly_consumption,
    weekly_capacity_micro_usd, weekly_capacity_source, weekly_capacity_source_is_usable,
};
pub use desktop_capabilities::DesktopCapabilities;
#[cfg(test)]
pub use model::apply_pool_model_configuration;
pub use model::{
    GatewaySummary, ModelCatalogIdentity, ModelDisplayProjection, ModelSummary,
    PoolModelConfigurationInput, SetModelContextInput, SetModelEnabledInput, SetModelOrderInput,
    SetModelReasoningInput, SetModelServiceTierInput, apply_member_model_display_order,
    apply_model_display_order, apply_model_display_order_with_catalog, apply_model_metadata,
    apply_model_reasoning_summary, apply_model_speed_summary,
    apply_pool_model_configuration_with_context, member_model_catalog, model_has_api_source_route,
    pool_candidate_count,
};
pub use model_policy::{
    ModelPolicyError, canonical_pool_model_id, complete_model_display_order,
    configured_source_model_ids, update_model_reasoning_policy,
};
pub use model_protocols::ModelProtocolRoute;
pub use routing::{
    AccountOperationalInput, AccountOperationalSource, AccountOperationalState,
    AccountRoutingBlockReason, AccountRuntimeAvailability, OperationalStatus,
    PoolRotationProjection, PoolRotationView, ProxyMode, QuotaRefreshStatus, RuntimeMemberIndex,
    account_candidate_enabled, account_operational_state, operational_status, quota_refresh_status,
};
pub use usage::{
    UsageBucket, UsageGroup, UsagePage, UsageQuery, UsageRange, UsageSummary, UsageTokenBreakdown,
    UsageTotals,
};

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

mod pool;
mod runtime;

#[cfg(test)]
pub use pool::pool_model_summaries;
pub use pool::{PoolMembershipInput, PoolModelProjection, pool_model_projection_with_pricing};
pub use runtime::{
    ClientWireApi, DEFAULT_MAX_RETRY_CANDIDATES, DEFAULT_QUOTA_REQUEST_TIMEOUT_SECONDS,
    MAX_MAX_RETRY_CANDIDATES, MAX_QUOTA_REQUEST_TIMEOUT_SECONDS, MIN_MAX_RETRY_CANDIDATES,
    MIN_QUOTA_REQUEST_TIMEOUT_SECONDS, local_gateway_client_wire_apis,
    max_retry_candidates_in_range, quota_request_timeout_in_range,
};

/// Live listener state. Never include OS errors, paths or provider details.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum GatewayLifecycle {
    Stopped,
    Starting,
    Running,
    Degraded { reason: GatewayIssue },
    Failed { reason: GatewayIssue },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum GatewayIssue {
    PortInUse,
    Bind,
    Credentials,
    Prepare,
    Settings,
    AccountSync,
    ListenerExited,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayDiagnostic {
    pub stream: bool,
    pub model: String,
    pub latency_ms: u64,
    pub bytes_received: usize,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeStateSnapshot {
    pub schema_version: u32,
    /// Display-only local history revision; no quota or routing semantics.
    #[serde(default)]
    pub weekly_capacity_revision: u64,
    pub gateway: GatewaySummary,
    pub platform: String,
    pub capabilities: DesktopCapabilities,
    pub sources: Vec<SourceSummary>,
    pub accounts: Vec<AccountSummary>,
    pub automations: Vec<WakeTask>,
    pub wake_history: Vec<WakeHistory>,
    pub warnings: Vec<String>,
    #[serde(default)]
    pub pricing: PricingMetadata,
}

#[cfg(test)]
mod tests;
