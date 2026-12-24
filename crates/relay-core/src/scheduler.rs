mod activity;
mod policy;
mod principal_order;
pub mod refresh;
pub mod rotation;
pub use policy::{
    PoolMemberKind, PoolRoutingEdit, PoolRoutingMember, PoolRoutingMode, PoolRoutingPolicy,
    PoolSupply, RotationPreset, resolve_pool_routing,
};
pub use principal_order::PrincipalOrder;
mod affinity;
mod candidate;
mod capacity;
mod cooldown;
mod selection;

#[cfg(test)]
fn measurement_size(size: usize) -> bool {
    std::env::var("RELAY_TEST_POOL_SIZE").map_or(true, |v| {
        size == v.parse::<usize>().expect("invalid RELAY_TEST_POOL_SIZE")
    })
}

pub use crate::accounts::routing::account_candidate_health;
pub use affinity::AffinityCache;
pub use candidate::{
    CandidateHealth, CandidateKind, CandidateQuotaReference, CandidateQuotaState, CandidateScope,
    RuntimeCandidate,
};
pub use capacity::{CandidateQuota, QUOTA_STALE_AFTER_MS};
pub use cooldown::ProviderBackoff;
pub(crate) use cooldown::{CooldownReason, OrganizationMinuteLimit, ProviderClock};
pub use selection::{
    AccountSchedulingResources, ActiveModelRuntime, AttemptOutcome, AttemptTransition,
    CandidateResourceHeadroom, CandidateRuntimeSnapshot, ConnectionMethod, ModelReadiness,
    ModelRetryRuntime, PROMPT_AFFINITY_TTL_MS, PoolScheduler, RESPONSE_AFFINITY_TTL_MS,
    RecoveryProbe, RequestTiming, RequestTimingPhases, RotationDebugCapture, RotationDebugSink,
    RoutingDiagnostics, Selection, SelectionReason, SelectionRequest, account_member_key,
    source_member_key,
};
pub(crate) use selection::{
    AdmissionMiss, CooldownRequest, ReservationId, SelectionQuery, ValidatedPoolRoutingPolicy,
};
