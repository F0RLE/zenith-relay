mod availability;
mod candidates;
mod lifecycle;
mod members;
pub use members::{account_member_key, source_member_key};
mod inspection;
mod ownership;
mod projection;
mod rate_limits;
mod recovery;
mod registry;
mod reservations;
mod snapshot;
pub use inspection::{RotationDebugCapture, RotationDebugSink};

use candidates::CandidateRegistry;
pub(crate) use reservations::ReservationId;
use reservations::Reservations;

use super::activity::{InFlightLane, SchedulerActivity};
use super::affinity::AffinityCache;
use super::candidate::{
    CandidateHealth, CandidateKind, CandidateQuotaReference, CandidateQuotaState, CandidateScope,
    RuntimeCandidate,
};
use super::capacity::{CandidateQuota, QUOTA_STALE_AFTER_MS};
use super::cooldown::{CooldownMetadata, CooldownReason, ProviderBackoff, ProviderClock};
use super::rotation::{
    AttemptId as RotationAttemptId, AttemptObservation as RotationAttemptObservation,
    AuthState as RotationAuthState, QuotaState as RotationQuotaState,
    RateState as RotationRateState, RequestBudget as RotationRequestBudget,
    RequestId as RotationRequestId, RotationCandidate, RotationEngine, RotationLease, RotationMode,
    RotationOperation, RotationRequest, RotationSettlement,
    SettlementError as RotationSettlementError,
};
use crate::WireApi;
use crate::quota::{AccountQuotaLimits, LinkedAccountQuotaEvidence, QuotaSpendDeadline};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub use snapshot::{
    ActiveModelRuntime, AttemptOutcome, CandidateResourceHeadroom, CandidateRuntimeSnapshot,
    ModelRetryRuntime, RequestTiming, RequestTimingPhases, RoutingDiagnostics, SelectionReason,
};

// Keep response ownership across busy personal pools without allowing an
// unbounded in-memory map. The durable store uses the same capacity policy.
const RESPONSE_AFFINITY_MAX_ENTRIES: usize = 16_384;
pub const RESPONSE_AFFINITY_TTL_MS: u64 = 30 * 24 * 60 * 60 * 1_000;
const PROMPT_AFFINITY_MAX_ENTRIES: usize = 16_384;
pub const PROMPT_AFFINITY_TTL_MS: u64 = 60 * 60 * 1_000;
const MAX_OAUTH_IMAGE_IN_FLIGHT: u32 = 1;

pub struct SelectionRequest<'a> {
    pub model: &'a str,
    pub allowed_protocols: &'a [WireApi],
    pub scope: &'a CandidateScope,
    pub tried: &'a HashSet<String>,
    pub response_affinity_key: Option<&'a str>,
    pub prompt_affinity_key: Option<&'a str>,
    pub now_ms: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct CooldownRequest<'a> {
    pub(crate) scope: &'a str,
    pub(crate) retry_at_ms: u64,
    pub(crate) reason: CooldownReason,
    /// Explicit provider clock evidence, separate from inferred/policy delays.
    pub(crate) provider_clock: Option<ProviderClock>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Selection {
    pub candidate_id: String,
    pub response_affinity_hit: bool,
    pub half_open_probe: bool,
    pub diagnostics: RoutingDiagnostics,
    pub(crate) rotation_request: RotationRequest,
}

/// Related account observations projected into routing together.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AccountSchedulingResources {
    pub quota_limits: BTreeMap<String, AccountQuotaLimits>,
    pub linked_quota_limit_readers: BTreeMap<String, Vec<LinkedAccountQuotaEvidence>>,
    pub quota_references: BTreeMap<String, CandidateQuotaReference>,
    pub siwc_without_plan: BTreeSet<String>,
    pub spend_deadlines: BTreeMap<String, QuotaSpendDeadline>,
}

#[derive(Clone, Debug)]
pub struct PoolScheduler {
    candidates: CandidateRegistry,
    account_resources: AccountSchedulingResources,
    keep_unknown_quota_affinity: BTreeSet<String>,
    cooldown_metadata: BTreeMap<(String, String), CooldownMetadata>,
    shared_rate_limits: BTreeMap<(String, String), rate_limits::RateLimitObservation>,
    response_affinity: AffinityCache,
    prompt_affinity: AffinityCache,
    activity: SchedulerActivity,
    member_activity: SchedulerActivity,
    pool_routing: Option<crate::PoolRoutingPolicy>,
    member_ranks: BTreeMap<crate::PoolMemberKind, BTreeMap<String, usize>>,
    native_routes: BTreeSet<String>,
    reservations: Reservations,
    quota_stale_after_ms: u64,
    protected_candidate: Option<(String, u64)>,
    execution_fences: BTreeMap<String, (u64, u32)>,
    next_execution_fence_epoch: u64,
    capability_blocks: BTreeSet<(String, String)>,
    /// Registrations and structural permission edits share one sequence so a
    /// removed ID cannot match a pending retry when it is registered again.
    next_candidate_permission_revision: u64,
    candidate_permission_revisions: BTreeMap<String, u64>,
    /// Removed candidates remain as tombstones while leases are active.
    retired_candidates: BTreeSet<String>,
    /// The sole admission engine; candidate records hold provider observations.
    rotation: RotationEngine,
    projected_image_model: Option<String>,
    rotation_leases: BTreeMap<ReservationId, RotationLease>,
    /// A superseded runtime may settle existing work, but cannot start more.
    retired: bool,
}

impl Default for PoolScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl PoolScheduler {
    pub fn new() -> Self {
        Self {
            candidates: CandidateRegistry::default(),
            account_resources: AccountSchedulingResources::default(),
            keep_unknown_quota_affinity: BTreeSet::new(),
            cooldown_metadata: BTreeMap::new(),
            shared_rate_limits: BTreeMap::new(),
            response_affinity: AffinityCache::new(
                RESPONSE_AFFINITY_MAX_ENTRIES,
                RESPONSE_AFFINITY_TTL_MS,
            ),
            prompt_affinity: AffinityCache::new(
                PROMPT_AFFINITY_MAX_ENTRIES,
                PROMPT_AFFINITY_TTL_MS,
            ),
            activity: SchedulerActivity::default(),
            member_activity: SchedulerActivity::default(),
            pool_routing: None,
            member_ranks: BTreeMap::new(),
            native_routes: BTreeSet::new(),
            reservations: Reservations::default(),
            quota_stale_after_ms: QUOTA_STALE_AFTER_MS,
            protected_candidate: None,
            execution_fences: BTreeMap::new(),
            next_execution_fence_epoch: 0,
            capability_blocks: BTreeSet::new(),
            next_candidate_permission_revision: 0,
            candidate_permission_revisions: BTreeMap::new(),
            retired_candidates: BTreeSet::new(),
            rotation: RotationEngine::default(),
            projected_image_model: None,
            rotation_leases: BTreeMap::new(),
            retired: false,
        }
    }

    pub(crate) fn retire_for_replacement(&mut self) {
        self.retired = true;
    }

    pub(crate) fn is_retired(&self) -> bool {
        self.retired
    }

    pub fn select(&mut self, request: SelectionRequest<'_>) -> Option<Selection> {
        self.select_for_operation(request, RotationOperation::Text, None, false)
    }

    pub(crate) fn select_image(&mut self, request: SelectionRequest<'_>) -> Option<Selection> {
        self.select_for_operation(request, RotationOperation::Image, None, false)
    }

    pub(crate) fn select_compaction(&mut self, request: SelectionRequest<'_>) -> Option<Selection> {
        self.select_for_operation(request, RotationOperation::Compaction, None, false)
    }

    pub(crate) fn select_with_rotation_capture(
        &mut self,
        request: SelectionRequest<'_>,
        operation: RotationOperation,
        capture: Option<&mut Option<RotationDebugCapture>>,
    ) -> Option<Selection> {
        self.select_for_operation(request, operation, capture, true)
    }

    fn select_for_operation(
        &mut self,
        request: SelectionRequest<'_>,
        operation: RotationOperation,
        capture: Option<&mut Option<RotationDebugCapture>>,
        diagnostics_enabled: bool,
    ) -> Option<Selection> {
        let lane = operation.into();
        let mut prepared = self.prepare_rotation_request(&request, operation);
        if let Some(projected) = &mut prepared {
            self.retain_free_lanes(projected);
        }
        if let Some(capture) = capture {
            *capture = Some(self.capture_rotation(&request, prepared.as_ref(), lane, operation));
        }
        let rotation_request = prepared?;
        let owner = rotation_request.owner.clone();
        let selected = self.rotation.select(&rotation_request, request.now_ms)?;
        let reason = if owner.is_none()
            && !selected.recovery
            && self.rotation.mode().is_adaptive()
            && !matches!(
                selected.reason,
                super::rotation::RotationSelectionReason::QuotaHeadroom
                    | super::rotation::RotationSelectionReason::ProviderCredits
            )
            && (rotation_request.preferred.as_deref() == Some(selected.candidate_id.as_str())
                || rotation_request
                    .warm_fallbacks
                    .contains(&selected.candidate_id))
        {
            SelectionReason::PromptCacheAffinity
        } else {
            match selected.reason {
                super::rotation::RotationSelectionReason::HardOwner if owner.is_some() => {
                    SelectionReason::ResponseAffinity
                }
                super::rotation::RotationSelectionReason::LeastLoaded => {
                    SelectionReason::ParallelLoad
                }
                super::rotation::RotationSelectionReason::QuotaHeadroom => {
                    SelectionReason::QuotaHeadroom
                }
                super::rotation::RotationSelectionReason::ProviderCredits => {
                    SelectionReason::ProviderCredits
                }
                super::rotation::RotationSelectionReason::SubscriptionExpiry => {
                    SelectionReason::SubscriptionExpiry
                }
                super::rotation::RotationSelectionReason::SubscriptionPlan => {
                    SelectionReason::SubscriptionPlan
                }
                super::rotation::RotationSelectionReason::ManualPriority => {
                    SelectionReason::ManualPriority
                }
                super::rotation::RotationSelectionReason::WeightedRotation => {
                    SelectionReason::FairRotation
                }
                super::rotation::RotationSelectionReason::Recovery => {
                    SelectionReason::FallbackAttempt
                }
                super::rotation::RotationSelectionReason::HardOwner
                | super::rotation::RotationSelectionReason::OnlyEligible => {
                    SelectionReason::OnlyEligible
                }
            }
        };
        let mut diagnostics = self.diagnostics(
            &selected.candidate_id,
            reason,
            usize::try_from(selected.eligible_candidates).unwrap_or(usize::MAX),
            lane,
        )?;
        if diagnostics_enabled {
            diagnostics.route_latency = Some(self.rotation.latency_diagnostics(
                &selected.candidate_id,
                &rotation_request.route_key,
                request.now_ms,
            ));
        }
        if let Some(key) = request.prompt_affinity_key.filter(|_| diagnostics_enabled) {
            let preferred = rotation_request
                .preferred
                .as_deref()
                .or_else(|| self.prompt_affinity.get(key, request.now_ms));
            diagnostics.cache_affinity = self
                .rotation
                .cache_affinity_diagnostics(
                    &rotation_request,
                    preferred,
                    &selected.candidate_id,
                    request.now_ms,
                )
                .map(|mut evidence| {
                    // Projection removes tried members from the allowed set;
                    // preserve that known exclusion without changing admission.
                    if evidence.owner_block_reason
                        == Some(super::rotation::CandidateBlockReason::NotAllowed)
                        && preferred.is_some_and(|id| request.tried.contains(id))
                    {
                        evidence.owner_block_reason =
                            Some(super::rotation::CandidateBlockReason::AlreadyTried);
                    }
                    evidence
                });
        }
        Some(Selection {
            candidate_id: selected.candidate_id,
            response_affinity_hit: owner.is_some(),
            half_open_probe: selected.recovery,
            diagnostics,
            rotation_request,
        })
    }
}

#[cfg(test)]
mod tests;
