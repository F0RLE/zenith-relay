//! Cache-affinity inputs for candidate selection.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheAffinitySelection {
    Preferred,
    WarmAlternative,
    Other,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheAffinityReason {
    Retained,
    NoBinding,
    RoutingPolicy,
    ResponseOwner,
    OwnerUnavailable,
    RecoveryProbe,
    ParallelLoad,
    QuotaHeadroom,
    ProviderCredits,
    Health,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheAffinityHealthFilter {
    FailureScore,
    FirstOutputLatency,
}

/// A measured read protected this binding from the latency cutoff only.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheLatencyOverride {
    pub read_units: u32,
    pub best_ms: u64,
    pub preferred_ms: u64,
}

/// Historical bounded allowance, retained for reading older usage records.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheLatencyMargin {
    pub read_units: u32,
    pub best_ms: u64,
    pub preferred_ms: u64,
    pub extra_ms: u64,
    /// Surviving this cut does not bypass later load or resource decisions.
    pub passed: bool,
}

/// Counts for volatile alternatives only, never the primary binding.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WarmRanking {
    pub measured: u8,
    pub removed_by_failure: u8,
    pub removed_by_latency: u8,
    pub passed_with_margin: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_overrides: Option<u8>,
    pub removed_by_load: u8,
    pub removed_by_resources: u8,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheAffinityMember {
    /// Only fresh observations; missing values are not zero headroom.
    pub quota_remaining_basis_points: Option<u64>,
    pub provider_credits_micro_units: Option<u64>,
    pub provider_credits_unlimited: bool,
    pub in_flight: u32,
    pub effective_capacity: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheAffinityDiagnostics {
    pub selection: CacheAffinitySelection,
    pub reason: CacheAffinityReason,
    /// The first health check that excluded the preferred member, not the
    /// ranking reason that eventually selected another one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health_filter: Option<CacheAffinityHealthFilter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_override: Option<CacheLatencyOverride>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_margin: Option<CacheLatencyMargin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_block_reason: Option<super::CandidateBlockReason>,
    /// Previously successful spillovers projected onto this request's routes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warm_alternatives: Option<u32>,
    /// Ready without a recovery probe, before load/resource/health ranking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready_warm_alternatives: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warm_ranking: Option<WarmRanking>,
    pub preferred: Option<CacheAffinityMember>,
    pub selected: CacheAffinityMember,
    /// Resource baselines are taken after the actual load filter, before health.
    pub best_quota_remaining_basis_points: Option<u64>,
    pub best_provider_credits_micro_units: Option<u64>,
    pub best_provider_credits_unlimited: bool,
    /// Above this fresh remaining quota, the primary warm member is protected
    /// from quota-only rebalancing. Absent outside the automatic soft policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_low_water_basis_points: Option<u64>,
    pub quota_switch_margin_basis_points: u64,
    pub provider_credit_switch_margin_micro_units: u64,
    pub load_allowance_requests: u32,
}
