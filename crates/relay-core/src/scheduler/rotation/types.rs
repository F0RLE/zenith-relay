//! Exact routes, independent availability states and lifecycle observations.

use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthState {
    Ready,
    NeedsRefresh,
    Blocked,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuotaState {
    Unknown,
    Available,
    /// Admission depends on the separate, still-fresh provider ledger.
    CreditFallback {
        reset_at_ms: Option<u64>,
    },
    Stale,
    Exhausted {
        reset_at_ms: Option<u64>,
    },
}

/// Minimum lead required before a cached session affinity moves to another
/// member based on provider-reported credits.
pub(crate) const PROVIDER_CREDIT_SWITCH_MARGIN_MICRO_UNITS: u64 = 15_000_000;

/// Ordinary candidates remain in the same band below a five-point quota lead.
pub(crate) const QUOTA_SWITCH_MARGIN_BASIS_POINTS: u64 = 500;
/// Prefer a known larger balance over starting a cold chat on the last 1%.
pub(crate) const COLD_QUOTA_RESERVE_BASIS_POINTS: u64 = 100;
/// A primary warm member considers quota-only rebalancing at or below 10%.
/// Freshness, load, health and admission remain independent gates.
pub(crate) const CACHE_AFFINITY_QUOTA_LOW_WATER_BASIS_POINTS: u64 = 1_000;
/// A verified indirect estimate has less authority than a direct reading.
pub(crate) const LINKED_QUOTA_LOW_WATER_BASIS_POINTS: u64 = 200;
/// Minimum headroom gain to move a warm chat or defer a low linked estimate.
pub(crate) const MATERIAL_QUOTA_LEAD_BASIS_POINTS: u64 = 1_000;
pub(crate) const CACHE_AFFINITY_EXTRA_REQUESTS: u32 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RateState {
    Ready,
    Limited { not_before_ms: u64 },
}

/// Inference operations are explicit; an inventory entry is not permission
/// to execute every operation through every protocol.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum RotationOperation {
    Text,
    Image,
    Compaction,
    Metadata,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RotationRoute {
    pub model: String,
    pub operation: RotationOperation,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RotationMode {
    #[default]
    Automatic,
    /// Prefer the earliest fresh subscription deadline for independent work.
    SubscriptionExpiry,
    /// Cycle through ready members in the user-configured order.
    RoundRobin,
    WeightedRoundRobin,
    Failover,
}

impl RotationMode {
    pub fn is_adaptive(self) -> bool {
        matches!(self, Self::Automatic | Self::SubscriptionExpiry)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RecoveryPolicy {
    /// Initial demand/exploration permits while a healthy alternative exists.
    pub initial_credits: u32,
    /// One additional exploration permit after this many successful ordinary
    /// completions.  A value of zero is normalized to one.
    pub successful_requests_per_credit: u32,
    /// Maximum simultaneous recovery trials for the runtime/fault domain.
    pub max_in_flight: u32,
}

impl Default for RecoveryPolicy {
    fn default() -> Self {
        Self {
            initial_credits: 1,
            successful_requests_per_credit: 8,
            max_in_flight: 1,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RotationCandidate {
    pub id: String,
    /// Verified physical resource identity.  Aliases with the same key share
    /// the capacity permit; an unknown relationship must use distinct keys.
    pub capacity_key: String,
    pub priority: i32,
    pub weight: u32,
    pub max_concurrency: u32,
    pub capacity_limit: u32,
    pub requests_per_minute: u32,
    pub jitter_ms: u64,
    pub cooldown_ms: u64,
    pub session_affinity: bool,
    pub enabled: bool,
    pub draining: bool,
    /// Each adapter-owned route key binds one model, protocol/execution
    /// profile and operation. Never cross-product independent inventories.
    pub routes: BTreeMap<String, RotationRoute>,
    /// Provider cooldown observations may be scoped to one model route. The
    /// candidate-level rate is reserved for a verified global cooldown.
    pub route_rates: BTreeMap<String, RateState>,
    pub auth: AuthState,
    pub quota: QuotaState,
    /// Known remainder in basis points. Ranking uses it only while `quota` is
    /// `Available`; zero and missing values do not outrank anyone.
    pub quota_remaining_basis_points: Option<u64>,
    pub quota_observed_at_ms: Option<u64>,
    pub provider_budget: crate::quota::ProviderBudget,
    pub(crate) grant_expires_at_ms: Option<u64>,
    pub(crate) quota_limits: crate::quota::AccountQuotaLimits,
    pub(crate) quota_limit_evidence: crate::quota::AccountQuotaEvidence,
    pub(crate) linked_quota_limit_readers: Vec<crate::quota::LinkedAccountQuotaEvidence>,
    pub quota_reference: Option<crate::CandidateQuotaReference>,
    /// Fresh subscription deadlines guide independent adaptive selections.
    pub spend_deadline: Option<crate::quota::QuotaSpendDeadline>,
    /// Provider-reported balance in millionths of one credit. This is a
    /// separate fallback signal and never changes percentage-quota state.
    pub provider_credits_micro_units: Option<u64>,
    pub provider_credits_unlimited: bool,
    pub provider_credits_observed_at_ms: Option<u64>,
    pub rate: RateState,
}

const MAX_ROTATION_ROUTES: usize = 4_096;

fn valid_rotation_route(key: &str, model: &str) -> bool {
    // Desktop composes the key from a model ID and its operation suffix.
    !key.is_empty()
        && key.len() <= 256 + ":Compaction".len()
        && key.trim() == key
        && !key.chars().any(char::is_control)
        && crate::is_valid_model_id(model)
        && model.trim() == model
}

impl RotationCandidate {
    fn limit_evidence(
        &self,
        now_ms: u64,
        stale_after_ms: u64,
    ) -> crate::quota::AccountQuotaEvidence {
        self.quota_limit_evidence
            .resolve_for_limits(&self.linked_quota_limit_readers, now_ms, stale_after_ms)
            .0
    }

    pub(super) fn quota_limit_blocks(&self, now_ms: u64, stale_after_ms: u64) -> bool {
        if self.quota_limits.is_unlimited() {
            return false;
        }
        self.quota_limits.blocks(
            self.limit_evidence(now_ms, stale_after_ms),
            now_ms,
            stale_after_ms,
        )
    }

    pub(super) fn guarded_observation(&self, now_ms: u64, stale_after_ms: u64) -> Option<u64> {
        let provider = self
            .provider_budget
            .guarded_observation(None, now_ms, stale_after_ms);
        if self.quota_limits.is_unlimited() {
            return provider;
        }
        self.quota_limits
            .guarded_observation(
                self.limit_evidence(now_ms, stale_after_ms),
                now_ms,
                stale_after_ms,
            )
            .into_iter()
            .chain(provider)
            .min()
    }

    pub(super) fn linked_quota(&self) -> Option<&crate::CandidateQuotaReference> {
        if self.quota != QuotaState::Unknown || self.quota_limit_evidence.has_reported_base_quota()
        {
            return None;
        }
        self.quota_reference.as_ref()
    }

    pub(super) fn linked_quota_wait_until(&self, now_ms: u64, stale_after_ms: u64) -> Option<u64> {
        self.linked_quota()?
            .exhaustion_wait_until(now_ms, stale_after_ms)
    }

    pub fn new(
        candidate_id: impl Into<String>,
        route_key: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        let candidate_id = candidate_id.into();
        let route_key = route_key.into();
        let routes = BTreeMap::from([(
            route_key.clone(),
            RotationRoute {
                model: model.into(),
                operation: RotationOperation::Text,
            },
        )]);
        Self {
            capacity_key: candidate_id.clone(),
            id: candidate_id,
            priority: 0,
            weight: 1,
            max_concurrency: 0,
            capacity_limit: 0,
            requests_per_minute: 0,
            jitter_ms: 0,
            cooldown_ms: 0,
            session_affinity: true,
            enabled: true,
            draining: false,
            routes,
            route_rates: BTreeMap::from([(route_key, RateState::Ready)]),
            auth: AuthState::Ready,
            quota: QuotaState::Unknown,
            quota_remaining_basis_points: None,
            quota_observed_at_ms: None,
            provider_budget: Default::default(),
            grant_expires_at_ms: None,
            quota_limits: Default::default(),
            quota_limit_evidence: Default::default(),
            linked_quota_limit_readers: Vec::new(),
            quota_reference: None,
            spend_deadline: None,
            provider_credits_micro_units: None,
            provider_credits_unlimited: false,
            provider_credits_observed_at_ms: None,
            rate: RateState::Ready,
        }
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if self.id.trim().is_empty()
            || self.id.trim() != self.id
            || self.id.len() > 256
            || self.id.chars().any(char::is_control)
        {
            return Err("rotation candidate id is invalid");
        }
        if !self.provider_budget.valid() {
            return Err("invalid provider quota evidence");
        }
        if self.capacity_key.trim().is_empty()
            || self.capacity_key.trim() != self.capacity_key
            || self.capacity_key.len() > 256
            || self.capacity_key.chars().any(char::is_control)
        {
            return Err("rotation candidate capacity key is invalid");
        }
        if !(1..=100).contains(&self.weight) {
            return Err("rotation candidate weight is invalid");
        }
        if self.routes.is_empty()
            || self.routes.len() > MAX_ROTATION_ROUTES
            || self
                .routes
                .iter()
                .any(|(key, route)| !valid_rotation_route(key, &route.model))
        {
            return Err("rotation candidate route or model is invalid");
        }
        Ok(())
    }

    pub fn with_capacity(mut self, capacity_key: impl Into<String>, limit: u32) -> Self {
        self.capacity_key = capacity_key.into();
        self.capacity_limit = limit;
        self
    }

    pub fn with_operation(mut self, operation: RotationOperation) -> Self {
        for route in self.routes.values_mut() {
            route.operation = operation;
        }
        self
    }

    pub fn add_route(
        &mut self,
        route_key: impl Into<String>,
        model: impl Into<String>,
        operation: RotationOperation,
    ) {
        let route_key = route_key.into();
        self.routes.insert(
            route_key.clone(),
            RotationRoute {
                model: model.into(),
                operation,
            },
        );
        self.route_rates
            .entry(route_key)
            .or_insert(RateState::Ready);
    }

    /// An explicit request must not invalidate or overwrite configured routes.
    pub(crate) fn add_optional_route(
        &mut self,
        key: String,
        model: &str,
        operation: RotationOperation,
    ) {
        if self.routes.len() < MAX_ROTATION_ROUTES
            && !self.routes.contains_key(&key)
            && valid_rotation_route(&key, model)
        {
            self.add_route(key, model, operation);
        }
    }

    pub(super) fn supports_route(
        &self,
        route_key: &str,
        model: &str,
        operation: RotationOperation,
    ) -> Result<(), CandidateBlockReason> {
        if !self.enabled {
            return Err(CandidateBlockReason::Disabled);
        }
        if self.draining {
            return Err(CandidateBlockReason::Draining);
        }
        let Some(route) = self.routes.get(route_key) else {
            return Err(CandidateBlockReason::RouteUnavailable);
        };
        if !route.model.eq_ignore_ascii_case(model) {
            return Err(CandidateBlockReason::ModelUnavailable);
        }
        if route.operation != operation {
            return Err(CandidateBlockReason::OperationUnavailable);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CircuitState {
    #[default]
    Closed,
    Degraded,
    Open,
    HalfOpen,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CircuitSnapshot {
    pub state: CircuitState,
    pub failure_streak: u32,
    pub not_before_ms: Option<u64>,
    pub epoch: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateBlockReason {
    AlreadyTried,
    NotAllowed,
    OwnerMismatch,
    Disabled,
    Draining,
    RouteUnavailable,
    ModelUnavailable,
    OperationUnavailable,
    AuthRequired,
    AuthBlocked,
    QuotaExhausted,
    LinkedQuotaExhausted,
    AccountQuotaLimit,
    RateLimited,
    CircuitOpen,
    RecoveryBusy,
    CapacityBusy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CandidateAvailability {
    Ready {
        recovery: bool,
    },
    Busy(CandidateBlockReason),
    WaitUntil {
        at_ms: u64,
        reason: CandidateBlockReason,
    },
    Blocked(CandidateBlockReason),
}

/// Sampled read-only comparison with static work estimates. No request,
/// customer, candidate, session or pricing identifiers are retained.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RotationComparison {
    pub sampled: u64,
    pub changed: u64,
}

/// Coarse bounded work classes. A missing estimate costs one ordinary slot.
/// No body, cache key, or user-controlled allocation is held by a lease.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct WorkEstimate {
    pub(super) input: u32,
    pub(super) output: u32,
}

impl WorkEstimate {
    pub(crate) fn large_input(self) -> bool {
        self.input > 0
    }

    pub(crate) fn new(input_bytes: usize, output_limit: u32) -> Self {
        Self {
            input: (input_bytes / (128 * 1024)).min(8) as u32,
            output: (output_limit / 4_096).min(4),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RotationRequest {
    pub request_id: RequestId,
    pub route_key: String,
    pub model: String,
    pub operation: RotationOperation,
    /// A bounded comparison class only. Never changes the route, capacity,
    /// owner, cooldown, billing or quota key.
    pub reasoning: Option<crate::usage::ReasoningLevel>,
    /// Bounded relative work, never a token count or billing input.
    pub(crate) work: WorkEstimate,
    pub(crate) cache_read_units: u32,
    pub(crate) allow_cache_priority: bool,
    /// The pool may have removed tried members before building this wave.
    pub(crate) retry_wave: bool,
    /// Occupied slots in this quote, including any local dispatches.
    pub(super) shared_load: BTreeMap<String, u32>,
    pub(super) shared_affinity_work: BTreeMap<String, u32>,
    pub owner: Option<String>,
    /// Soft locality preference, considered only within the ordinary
    /// Automatic selection group. It cannot replace a recovery trial.
    pub preferred: Option<String>,
    /// Previously successful alternatives, newest first. Used in adaptive
    /// ranking without granting additional load allowance or ownership.
    pub warm_fallbacks: Vec<String>,
    /// Exact routes with a recent qualifying read among the volatile alternatives.
    /// Not a load discount and never transferable to another protocol alias.
    pub(crate) measured_fallbacks: Vec<String>,
    pub tried: BTreeSet<String>,
    /// Principal/spend policy is a hard gate independent of priority. An
    /// empty set permits nothing; None is for an explicitly unrestricted pool.
    pub allowed_candidates: Option<BTreeSet<String>>,
}

impl RotationRequest {
    pub fn new(
        request_id: RequestId,
        route_key: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            request_id,
            route_key: route_key.into(),
            model: model.into(),
            operation: RotationOperation::Text,
            reasoning: None,
            work: WorkEstimate::default(),
            cache_read_units: 0,
            allow_cache_priority: true,
            retry_wave: false,
            shared_load: BTreeMap::new(),
            shared_affinity_work: BTreeMap::new(),
            owner: None,
            preferred: None,
            warm_fallbacks: Vec::new(),
            measured_fallbacks: Vec::new(),
            tried: BTreeSet::new(),
            allowed_candidates: None,
        }
    }

    pub fn with_owner(mut self, owner: impl Into<String>) -> Self {
        self.owner = Some(owner.into());
        self
    }

    pub fn set_work_estimate(&mut self, input_bytes: usize, output_limit: u32) {
        self.work = WorkEstimate::new(input_bytes, output_limit);
    }

    /// Replace, never merge, a physical occupancy snapshot. It is only a
    /// ranking hint, not a lease, a change to hard limits or a grant.
    pub fn set_shared_load(&mut self, slots: impl IntoIterator<Item = (String, u32)>) {
        self.shared_load.clear();
        for (key, count) in slots {
            if count != 0 {
                let value = self.shared_load.entry(key).or_default();
                *value = (*value).max(count);
            }
        }
    }

    /// One control-process snapshot for this quote, not accumulated deltas.
    pub fn set_shared_affinity_work(&mut self, work: impl IntoIterator<Item = (String, u32)>) {
        self.shared_affinity_work.clear();
        for (key, count) in work {
            if count > 0 {
                let value = self.shared_affinity_work.entry(key).or_default();
                *value = (*value).max(count);
            }
        }
    }

    /// Only a measured large-prefix hit is useful evidence about input work.
    /// This does not change the price or the bound for a subsequent request.
    pub fn measured_read_units(input: u64, cached: u64) -> u32 {
        if cached >= 4_096 && cached <= input && cached >= input - input / 4 {
            cached.div_ceil(32_768).min(8) as u32
        } else {
            0
        }
    }

    pub fn set_cached_input(&mut self, input: u64, cached: u64) -> u32 {
        self.cache_read_units = Self::measured_read_units(input, cached);
        self.cache_read_units
    }

    pub fn with_allowed_candidates(mut self, candidates: BTreeSet<String>) -> Self {
        self.allowed_candidates = Some(candidates);
        self
    }

    pub fn with_operation(mut self, operation: RotationOperation) -> Self {
        self.operation = operation;
        self
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RotationSelectionReason {
    HardOwner,
    ManualPriority,
    WeightedRotation,
    Recovery,
    OnlyEligible,
    LeastLoaded,
    /// Automatic mode excluded members outside the fresh quota headroom band.
    QuotaHeadroom,
    /// Automatic mode used provider credits because no fresh quota ranked.
    ProviderCredits,
    /// An expiry changed the automatic share or determined explicit deadline order.
    SubscriptionExpiry,
    ResourcePace,
    Stability,
    PurchaseCost,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RotationSelection {
    pub candidate_id: String,
    pub priority: i32,
    pub recovery: bool,
    pub eligible_candidates: u32,
    pub reason: RotationSelectionReason,
    pub(in crate::scheduler) locality: super::engine::LocalityDecision,
}

/// Soft ranking evidence for a reservation whose physical dispatch and
/// settlement are controlled externally (Hosted PostgreSQL).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExternalOutcome {
    /// The external permit committed, but the result is not health evidence.
    Unscored,
    Completed {
        first_output_ms: Option<u64>,
    },
    TransientFailure,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HealthObservation {
    Success,
    CountableTransient {
        provider_not_before_ms: Option<u64>,
    },
    /// Typed peer close 1011 before an SIWC terminal, never replay evidence.
    SiwcInternalClose,
    Busy,
    Cancelled,
    ClientError,
    LocalError,
    MonitoringFailure,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AttemptObservation {
    pub execution: ExecutionObservation,
    pub health: HealthObservation,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RotationLease {
    pub lease_id: LeaseId,
    pub candidate_id: String,
    pub request_id: RequestId,
    pub route_key: String,
    pub recovery: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DispatchStartError {
    UnknownLease,
    BudgetRequestMismatch,
    BudgetExhausted,
    AlreadyStarted,
    RecoveryBudgetExhausted,
    CandidateChanged,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AdmissionError {
    NoEligibleCandidate,
    CandidateChanged,
    InvalidCandidate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettlementError {
    UnknownLease,
    BudgetRequestMismatch,
    NotDispatched,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RotationSettlement {
    pub candidate_id: String,
    pub attempt_id: Option<AttemptId>,
    pub retry: RetryDecision,
    pub circuit: CircuitSnapshot,
    /// Late outcomes may release their own lease, but cannot update the
    /// observations of a replaced member or route.
    pub(crate) observation_current: bool,
}
