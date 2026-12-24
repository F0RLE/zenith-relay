//! On-demand admission evidence for one fixed request and scheduler snapshot.

use super::{CandidateBlockReason, RotationMode};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RotationDecisionStageKind {
    Eligibility,
    PhysicalMember,
    RecoveryBudget,
    Recovery,
    ManualOrder,
    Health,
    /// Deferred for cold text work, not blocked from dispatch.
    ColdQuotaReserve,
    /// Legacy traces only. A missing plan is not a priority.
    SubscriptionPlan,
    SubscriptionExpiry,
    ResourcePace,
    PurchaseCost,
    ParallelLoad,
    ResourceHeadroom,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RotationDecisionStage {
    pub kind: RotationDecisionStageKind,
    pub remaining: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RotationDecisionAvailability {
    Ready,
    Busy,
    Waiting,
    Blocked,
}

/// Diagnostics only. Neither axis grants a lease or authorizes paid fallback.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RotationQuotaStatus {
    VerifiedAvailable,
    VerifiedExhausted,
    #[default]
    Unknown,
    Stale,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RotationExecutionStatus {
    Ready,
    RateLimited,
    AuthorizationRequired,
    #[default]
    Unavailable,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RotationConfigurationBlock {
    RuntimeRetired,
    CandidateRetired,
    ExecutionFence,
    CapabilityBlocked,
    Disabled,
    Draining,
    SecretMissing,
    ProtocolUnsupported,
    ModelUnsupported,
    ModelRule,
    Scope,
    ScopeModelRule,
    SupplyPolicy,
    PhysicalAlias,
    LaneCapacity,
    RequestPreparation,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RotationExpiryEvidence {
    pub expires_at_ms: u64,
    pub valid_until_ms: u64,
    /// Zero-based three-day band, calculated at the snapshot's observation time.
    pub band: u64,
    pub reset_credits: Option<u32>,
    /// Potential urgency from fresh evidence; effective_weight records whether
    /// this request's final comparison actually applies it.
    pub urgency_multiplier: u32,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SiwcInternalCloseState {
    Observed,
    Quarantined,
    ProbeDue,
    Probing,
    Recovered,
}

/// Route-local 1011 evidence. A due probe is not a successful recovery.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SiwcInternalCloseEvidence {
    // `state` is reserved for sensitive OAuth values in diagnostic logs.
    #[serde(rename = "phase")]
    pub state: SiwcInternalCloseState,
    pub failures: u32,
    pub observed_at_ms: u64,
    pub not_before_ms: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RotationCandidateDecision {
    pub candidate_id: String,
    /// Fallback preference after excluding earlier physical members, without
    /// advancing credits or pretending to dispatch future requests.
    pub fallback_rank: Option<usize>,
    pub availability: RotationDecisionAvailability,
    #[serde(default)]
    pub quota_status: RotationQuotaStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_origin: Option<crate::quota::QuotaOrigin>,
    #[serde(default)]
    pub execution_status: RotationExecutionStatus,
    pub block_reason: Option<CandidateBlockReason>,
    pub configuration_block: Option<RotationConfigurationBlock>,
    pub retry_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub siwc_internal_close: Option<SiwcInternalCloseEvidence>,
    pub eliminated_at: Option<RotationDecisionStageKind>,
    pub priority: i32,
    pub configured_weight: u32,
    /// Actual weight in the first selection's final comparison, when admitted.
    pub effective_weight: Option<u32>,
    pub rotation_score: Option<i64>,
    pub in_flight: u32,
    pub effective_capacity: u32,
    #[serde(default)]
    pub load_target: u32,
    #[serde(default)]
    pub affinity_work: u32,
    #[serde(default)]
    pub reserve_guard: bool,
    #[serde(default)]
    pub quota_unobserved: bool,
    #[serde(default)]
    pub active_work: u32,
    #[serde(default)]
    pub requested_work: u32,
    pub quota_remaining_basis_points: Option<u64>,
    pub provider_credits_micro_units: Option<u64>,
    pub provider_credits_unlimited: bool,
    pub expiry: Option<RotationExpiryEvidence>,
    pub preferred: bool,
    pub warm_alternative: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RotationDecisionTrace {
    pub observed_at_ms: u64,
    pub mode: RotationMode,
    pub selected_candidate_id: Option<String>,
    pub owner_candidate_id: Option<String>,
    /// False when the bounded fallback walk stops before exhausting the pool.
    pub fallback_order_complete: bool,
    pub stages: Vec<RotationDecisionStage>,
    pub candidates: Vec<RotationCandidateDecision>,
}
