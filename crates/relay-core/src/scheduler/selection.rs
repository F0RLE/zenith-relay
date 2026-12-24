mod admit;
mod availability;
mod candidates;
mod lifecycle;
mod members;
pub(crate) use members::ValidatedPoolRoutingPolicy;
pub use members::{account_member_key, source_member_key};
mod inspection;
mod ownership;
mod projection;
mod rate_limits;
mod recovery;
mod registry;
mod reservations;
mod snapshot;
pub(crate) use availability::AdmissionMiss;
pub use inspection::{RotationDebugCapture, RotationDebugSink};

use candidates::CandidateRegistry;
pub(crate) use reservations::ReservationId;
use reservations::Reservations;

use super::activity::InFlightLane;
use super::affinity::AffinityCache;
use super::candidate::{
    CandidateHealth, CandidateKind, CandidateQuotaReference, CandidateQuotaState, CandidateScope,
    RuntimeCandidate,
};
use super::capacity::{CandidateQuota, QUOTA_STALE_AFTER_MS};
use super::cooldown::{
    CooldownMetadata, CooldownReason, ProviderBackoff, ProviderClock, cooldown_applies,
};
use super::rotation::{
    AttemptId as RotationAttemptId, AttemptObservation as RotationAttemptObservation,
    AuthState as RotationAuthState, QuotaState as RotationQuotaState,
    RateState as RotationRateState, RequestBudget as RotationRequestBudget,
    RequestId as RotationRequestId, RetryCandidate, RotationCandidate, RotationEngine,
    RotationLease, RotationMode, RotationOperation, RotationRequest, RotationSettlement,
    SettlementError as RotationSettlementError,
};
use crate::WireApi;
use crate::quota::{AccountQuotaLimits, LinkedAccountQuotaEvidence, QuotaSpendDeadline};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub use snapshot::{
    ActiveModelRuntime, AttemptOutcome, AttemptTransition, CandidateResourceHeadroom,
    CandidateRuntimeSnapshot, ConnectionMethod, ModelReadiness, ModelRetryRuntime, RecoveryProbe,
    RequestTiming, RequestTimingPhases, RoutingDiagnostics, SelectionReason,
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

/// Local preparation excludes exact routes, sends exclude physical members,
/// and an exact retry narrows eligibility without creating response ownership.
pub(crate) struct SelectionQuery<'a> {
    pub(crate) request: SelectionRequest<'a>,
    pub(crate) reasoning: Option<crate::usage::ReasoningLevel>,
    pub(crate) work: super::rotation::WorkEstimate,
    // Only live admission owns a budget. Catalog and status projections
    // must not acquire or change spending consent.
    pub(crate) account_only: Option<&'a std::cell::Cell<bool>>,
    pub(crate) retry: Option<&'a RetryCandidate>,
    pub(crate) attempted_members: Option<&'a BTreeSet<String>>,
}

impl<'a> From<SelectionRequest<'a>> for SelectionQuery<'a> {
    fn from(request: SelectionRequest<'a>) -> Self {
        Self {
            request,
            reasoning: None,
            work: Default::default(),
            account_only: None,
            retry: None,
            attempted_members: None,
        }
    }
}

use super::candidate::SupplyClass;

impl SelectionQuery<'_> {
    fn initial_unowned_text(&self, operation: RotationOperation) -> bool {
        operation == RotationOperation::Text
            && self.request.response_affinity_key.is_none()
            && !self.retry_wave()
    }

    fn retry_wave(&self) -> bool {
        self.retry.is_some()
            || !self.request.tried.is_empty()
            || self
                .attempted_members
                .is_some_and(|members| !members.is_empty())
    }

    fn excludes_supply(&self, allowed: Option<SupplyClass>, kind: SupplyClass) -> bool {
        (kind != SupplyClass::Subscription && self.account_only.is_some_and(std::cell::Cell::get))
            || allowed.is_some_and(|required| required != kind)
    }

    fn retry_id(&self) -> Option<&str> {
        self.retry.map(|retry| retry.candidate_id.as_str())
    }

    fn excludes_tried(&self, rotation: &RotationEngine, id: &str) -> bool {
        self.retry_id() != Some(id)
            && (self.request.tried.contains(id)
                || self.attempted_members.is_some_and(|members| {
                    rotation
                        .candidate(id)
                        .is_some_and(|candidate| members.contains(&candidate.capacity_key))
                }))
    }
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
    #[cfg(test)]
    pub(crate) rotation_request: RotationRequest,
}

/// Related account observations projected into routing together.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AccountSchedulingResources {
    /// Physical account card by execution grant. A new grant can use the
    /// same capacity, never the old authorization or its opaque responses.
    pub capacity_cards: BTreeMap<String, String>,
    /// Operator intent, independent of whether the executor can currently sign in.
    pub configured_accounts: BTreeSet<String>,
    /// A missing executor (e.g. a locked credential store) cannot authorize a
    /// purchase. These records are never registered as dispatch candidates.
    pub unavailable_accounts: BTreeMap<String, RuntimeCandidate>,
    pub quota_limits: BTreeMap<String, AccountQuotaLimits>,
    pub linked_quota_limit_readers: BTreeMap<String, Vec<LinkedAccountQuotaEvidence>>,
    pub quota_references: BTreeMap<String, CandidateQuotaReference>,
    pub spend_deadlines: BTreeMap<String, QuotaSpendDeadline>,
}

impl AccountSchedulingResources {
    pub fn guard_unavailable_subscription(
        &mut self,
        id: &str,
        access: crate::providers::keys::KeyAccess,
        models: &[String],
        bindings: &[crate::SourceProtocolBinding],
        rules: crate::ModelRules,
    ) {
        if !access.connector.subscription() {
            return;
        }
        let mut route = RuntimeCandidate::configured(
            CandidateKind::ApiSource,
            id.into(),
            id.into(),
            WireApi::Responses,
        );
        route.key_access = Some(access);
        route.enabled = false;
        route.secret_available = false;
        route.models.extend(models.iter().cloned());
        route.model_rules = rules;
        for binding in bindings {
            for model in &binding.model_ids {
                route
                    .model_protocols
                    .entry(crate::model_id_key(model))
                    .or_default()
                    .insert(binding.wire_api);
            }
        }
        if route.model_protocols.is_empty() {
            // Broken catalog: protect configured models without creating a route.
            for model in models {
                route
                    .model_protocols
                    .insert(crate::model_id_key(model), WireApi::ALL_NATIVE.into());
            }
        }
        self.unavailable_accounts.insert(id.into(), route);
    }

    pub fn guard_unavailable_account(
        &mut self,
        id: &str,
        source: &str,
        catalog: crate::AccountPoolCatalog<'_>,
        rules: crate::ModelRules,
    ) {
        self.configured_accounts.insert(id.into());
        let mut route = RuntimeCandidate::configured(
            CandidateKind::OAuthAccount,
            id.into(),
            source.into(),
            WireApi::Responses,
        );
        route.enabled = false;
        route.secret_available = false;
        route.models = catalog.model_ids().map(str::to_owned).collect();
        route.native_images = catalog.native_images;
        route.model_rules = rules;
        self.unavailable_accounts.insert(id.into(), route);
    }
}

#[derive(Clone, Debug)]
pub struct PoolScheduler {
    candidates: CandidateRegistry,
    account_resources: AccountSchedulingResources,
    shared_rate_limits: BTreeMap<(String, String), rate_limits::RateLimitObservation>,
    response_affinity: AffinityCache,
    prompt_affinity: AffinityCache,
    pool_routing: Option<crate::PoolRoutingPolicy>,
    pub(crate) rotate_mixed_supply: bool,
    member_ranks: BTreeMap<crate::PoolMemberKind, BTreeMap<String, usize>>,
    native_routes: BTreeSet<String>,
    reservations: Reservations,
    quota_stale_after_ms: u64,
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
            shared_rate_limits: BTreeMap::new(),
            response_affinity: AffinityCache::new(
                RESPONSE_AFFINITY_MAX_ENTRIES,
                RESPONSE_AFFINITY_TTL_MS,
            ),
            prompt_affinity: AffinityCache::new(
                PROMPT_AFFINITY_MAX_ENTRIES,
                PROMPT_AFFINITY_TTL_MS,
            ),
            pool_routing: None,
            rotate_mixed_supply: false,
            member_ranks: BTreeMap::new(),
            native_routes: BTreeSet::new(),
            reservations: Reservations::default(),
            quota_stale_after_ms: QUOTA_STALE_AFTER_MS,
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
}

#[cfg(test)]
mod tests;
