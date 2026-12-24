//! Selection, physical reservations, circuit fencing and recovery permits.

use super::*;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

#[derive(Clone, Debug, Default)]
struct PhysicalGroup {
    ids: BTreeSet<String>,
    limit: u32,
    rpm: u32,
    // Model aliases of one source share a window, not one allowance each.
    recent_dispatches: VecDeque<u64>,
}

#[derive(Clone, Debug, Default)]
struct CircuitRuntime {
    state: CircuitState,
    failure_streak: u32,
    counted_requests: BTreeSet<RequestId>,
    not_before_ms: Option<u64>,
    epoch: u64,
    incident: u64,
    last_failure_at_ms: Option<u64>,
    half_open_lease: Option<LeaseId>,
    last_transition: CircuitTransition,
    internal_closes: health::InternalCloses,
    close_revision: Option<crate::accounts::TokenDispatchRevision>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum CircuitTransition {
    #[default]
    None,
    Failure,
    Success,
    RecoveryAbort,
}

impl CircuitRuntime {
    fn snapshot(&self) -> CircuitSnapshot {
        CircuitSnapshot {
            state: self.state,
            failure_streak: self.failure_streak,
            not_before_ms: self.not_before_ms,
            epoch: self.epoch,
        }
    }
}

/// One immutable pair per registration, shared by previews and pending
/// turns. Moving a route to another physical member starts a new generation.
#[derive(Debug)]
struct CandidateKeys {
    id: String,
    capacity_key: String,
}

#[derive(Clone, Debug)]
struct CandidateRuntime {
    keys: Arc<CandidateKeys>,
    candidate: RotationCandidate,
    in_flight: u32,
    pace: resources::PaceHistory,
}

impl CandidateRuntime {
    fn route_capacity_full(&self) -> bool {
        let limit = self.candidate.max_concurrency;
        limit > 0 && self.in_flight >= limit
    }
}

impl PhysicalGroup {
    const RATE_WINDOW_MS: u64 = 60_000;

    fn record_dispatch(&mut self, now: u64) {
        while self
            .recent_dispatches
            .front()
            .is_some_and(|at| now.saturating_sub(*at) >= Self::RATE_WINDOW_MS)
        {
            self.recent_dispatches.pop_front();
        }
        // Keep the ledger ordered even across a backwards wall-clock step.
        let last = self.recent_dispatches.back().copied().unwrap_or_default();
        self.recent_dispatches.push_back(now.max(last));
    }
}

impl RotationEngine {
    pub(in crate::scheduler) fn minute_limited(&self, id: &str, now: u64) -> bool {
        self.candidate(id)
            .is_some_and(|member| self.rpm_wait_until(member, now).is_some())
    }

    fn record_rate_charge(&mut self, id: &str, now: u64) {
        if let Some(runtime) = self.candidates.get(id)
            && let Some(group) = self.physical.get_mut(&runtime.candidate.capacity_key)
            && group.rpm != 0
        {
            group.record_dispatch(now);
        }
    }

    fn rpm_wait_until(&self, candidate: &RotationCandidate, now: u64) -> Option<u64> {
        let group = self.physical.get(&candidate.capacity_key)?;
        let limit = group.rpm;
        if limit == 0 {
            return None;
        }
        let times = &group.recent_dispatches;
        let oldest = times[times.len().checked_sub(limit as usize)?];
        if now.saturating_sub(oldest) >= PhysicalGroup::RATE_WINDOW_MS {
            return None;
        }
        let jitter = if candidate.jitter_ms == 0 {
            0
        } else {
            let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
            for byte in candidate.capacity_key.bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
            hash % candidate.jitter_ms.saturating_add(1)
        };
        Some(
            oldest
                .saturating_add(PhysicalGroup::RATE_WINDOW_MS)
                .saturating_add(jitter),
        )
    }
}

#[derive(Clone, Debug, Default)]
struct HealthRuntime {
    failure_score_milli: u32,
    observed_at_ms: Option<u64>,
    latency: BTreeMap<Option<crate::usage::ReasoningLevel>, LatencyRuntime>,
}

#[derive(Clone, Debug, Default)]
struct LatencyRuntime {
    first_output_latency_ms: Option<u64>,
    latency_observed_at_ms: Option<u64>,
    latency_window: LatencyWindow,
    duration: [workload::DurationEstimate; 3],
}

#[derive(Clone, Debug)]
struct LeaseRuntime {
    lease_id: LeaseId,
    candidate_id: String,
    candidate_generation: u64,
    request_id: RequestId,
    route_key: String,
    route: RotationRoute,
    reasoning: Option<crate::usage::ReasoningLevel>,
    capacity_key: String,
    work: u32,
    affinity_turn: bool,
    predicted_extra: u32,
    sent_at_ms: Option<u64>,
    parallelism: u32,
    reserved_ms: u64,
    recovery: bool,
    recovery_credit_required: bool,
    turn: Option<ReservedTurn>,
    external_claimed: bool,
    attempt_id: Option<AttemptId>,
    circuit_epoch: u64,
    circuit_incident: u64,
    quota: QuotaState,
    rate: RateState,
    route_rate: Option<RateState>,
}

/// Deterministic pool-rotation admission and state reducer.
#[derive(Clone, Debug)]
pub struct RotationEngine {
    mode: RotationMode,
    max_in_flight: u32,
    candidates: BTreeMap<String, CandidateRuntime>,
    candidate_generations: BTreeMap<String, u64>,
    quota_revisions: BTreeMap<String, u64>,
    circuits: health::RouteHistory<CircuitRuntime>,
    health: health::RouteHistory<HealthRuntime>,
    // The outer key is the route. Selection looks up one ledger per wave;
    // only the deterministic candidate list, never a hash map, orders turns.
    rotation_credit: BTreeMap<String, HashMap<String, Credit>>,
    capacity_in_flight: HashMap<String, u32>,
    workload: HashMap<String, workload::PhysicalWork>,
    physical: HashMap<String, PhysicalGroup>,
    leases: BTreeMap<LeaseId, LeaseRuntime>,
    next_lease_id: u64,
    next_candidate_generation: u64,
    recovery_policy: RecoveryPolicy,
    recovery_credits: u32,
    recovery_in_flight: u32,
    successful_requests_since_recovery: u32,
    quota_stale_after_ms: u64,
    round_robin_cursor: BTreeMap<String, RoundRobinCursor>,
    shadow: RotationComparison,
}

impl Default for RotationEngine {
    fn default() -> Self {
        let policy = RecoveryPolicy::default();
        Self {
            mode: RotationMode::Automatic,
            // Safety ceiling of this standalone engine, not a migration of a
            // saved member limit. Hosts must install their validated policy.
            max_in_flight: 1024,
            candidates: BTreeMap::new(),
            candidate_generations: BTreeMap::new(),
            quota_revisions: BTreeMap::new(),
            circuits: Default::default(),
            health: Default::default(),
            rotation_credit: BTreeMap::new(),
            capacity_in_flight: HashMap::new(),
            workload: HashMap::new(),
            physical: HashMap::new(),
            leases: BTreeMap::new(),
            next_lease_id: 0,
            next_candidate_generation: 0,
            recovery_credits: policy.initial_credits,
            recovery_in_flight: 0,
            successful_requests_since_recovery: 0,
            recovery_policy: policy,
            quota_stale_after_ms: super::super::QUOTA_STALE_AFTER_MS,
            round_robin_cursor: BTreeMap::new(),
            shadow: RotationComparison::default(),
        }
    }
}

#[derive(Clone, Debug)]
struct ReadyCandidate {
    keys: Arc<CandidateKeys>,
    active_work: u32,
    affinity_work: u32,
    effective_capacity: u32,
    priority: i32,
    weight: u32,
    recovery: bool,
    resources: resources::Resources,
    due_at_ms: Option<u64>,
    failure_score_milli: u32,
    first_output_latency_ms: Option<u64>,
}

#[derive(Clone, Debug, Default)]
struct RoundRobinCursor {
    committed: u64,
    capacity_key: String,
    priority: i32,
    last_turn: BTreeMap<String, u64>,
    pending: BTreeMap<u64, (String, i32)>,
}

#[derive(Clone, Debug)]
enum ReservedTurn {
    Ordered,
    Weighted {
        deltas: Vec<(Arc<CandidateKeys>, i64)>,
        limit: i64,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Credit {
    since: u64,
    // Exact even if overlapping waves never drain: at most u64::MAX issued
    // lease IDs, each with a signed i64 delta. Confirmation never adds again.
    balance: i128,
    pending: u32,
    // Different eligible groups can overlap. Use issuance order, not ACK order.
    latest_claim: Option<(u64, i64)>,
}

mod admission;
mod health;
mod incidents;
mod lifecycle;
mod registry;
mod resources;
mod workload;
pub(in crate::scheduler) use admission::LocalityDecision;
pub(crate) use incidents::SiwcIncident;

#[cfg(test)]
use health::failure_backoff_ms;

#[cfg(test)]
mod load_tests;
#[cfg(test)]
mod regression;
#[cfg(test)]
mod tests;
