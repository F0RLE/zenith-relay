//! Reservation ownership from dispatch through settlement and cancellation.

use super::*;

mod lease;
use crate::scheduler::rotation::{
    AttemptId as RotationAttemptId, AttemptObservation as RotationAttemptObservation,
    DispatchStartError as RotationDispatchStartError, ExecutionCertainty,
    ExecutionObservation as RotationExecutionObservation,
    HealthObservation as RotationHealthObservation, RequestBudget, RotationSettlement,
    SettlementError as RotationSettlementError, SharedRequestBudget,
};

pub(crate) struct CandidateLease {
    pub(super) scheduler: Arc<Mutex<PoolScheduler>>,
    pub(super) hidden_models: Arc<RwLock<BTreeSet<String>>>,
    pub(super) availability: Arc<admission::AvailabilityEvents>,
    pub(super) candidate_id: String,
    pub(super) candidate_permission_revision: u64,
    pub(super) member_key: String,
    pub(super) principal_scope: Arc<RwLock<CandidateScope>>,
    pub(super) principal_scope_revision: (Arc<AtomicU64>, u64),
    pub(super) model: String,
    pub(super) allowed_protocols: Vec<WireApi>,
    /// A bound opaque continuation must still belong to this candidate when
    /// its pending lease finally reaches the wire. Soft prompt affinity is
    /// deliberately excluded: it is a preference, not an owner constraint.
    pub(super) response_owner: Option<(String, u64)>,
    /// Soft affinity observed at admission fences late completion writes;
    /// it never restricts dispatch or authorizes an opaque continuation.
    pub(super) prompt_owner: Option<(String, Option<u64>)>,
    /// Captured under the scheduler lock for a virtual OAuth image route.
    pub(super) image_bridge_revision: Option<(Arc<AtomicU64>, u64)>,
    pub(super) reservation_id: crate::scheduler::ReservationId,
    pub(super) rotation_budget: SharedRequestBudget,
    /// Replaced under the request-budget lock when a generation is sent.
    pub(super) dispatched_attempt: Mutex<DispatchedAttempt>,
    /// Owner-retaining retries keep the rejected credential incarnation.
    pub(super) retry_token_revision: Option<TokenDispatchRevision>,
    pub(super) rotation_started: AtomicBool,
    pub(super) rotation_settled: AtomicBool,
    pub(super) activity_callback: Arc<Mutex<RuntimeActivityCallback>>,
    pub(super) activity_runtime_id: u64,
    pub(super) activity_revision: Arc<AtomicU64>,
    pub(super) released: AtomicBool,
}

#[derive(Default)]
pub(super) struct DispatchedAttempt {
    token_revision: Option<TokenDispatchRevision>,
    siwc_peer_close: Option<SiwcPeerClose>,
}

/// A close frame before the terminal event of this physical generation.
#[derive(Clone, Default)]
pub(super) struct SiwcPeerClose(Arc<AtomicBool>);

impl SiwcPeerClose {
    pub(super) fn observe(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn observed(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Blocks new reservations and pending final dispatches until dropped. An
/// already started attempt is allowed to settle; no provider work is canceled.
pub struct ExecutionFence {
    pub(super) scheduler: Arc<Mutex<PoolScheduler>>,
    pub(super) availability: Arc<admission::AvailabilityEvents>,
    pub(super) candidate_id: String,
    pub(super) epoch: u64,
    pub(super) released: AtomicBool,
}

#[derive(Clone, Copy)]
pub(super) enum CandidateLeaseLane {
    Text,
    Image,
}

impl GatewayRuntime {
    #[cfg(test)]
    pub(crate) fn set_cooldown_with_reason_for_model_at(
        &self,
        candidate_id: &str,
        request: CooldownRequest<'_>,
    ) -> bool {
        let mut scheduler = self.lock_scheduler();
        self.apply_cooldown_locked(&mut scheduler, candidate_id, request)
    }

    pub(crate) fn settle_rotation_failure(
        &self,
        lease: &CandidateLease,
        observation: crate::scheduler::rotation::AttemptObservation,
        cooldown: Option<CooldownRequest<'_>>,
        shared_bucket: Option<crate::scheduler::OrganizationMinuteLimit>,
        now_ms: u64,
    ) -> bool {
        let settled = lease.settle_rotation_with(observation, now_ms, |scheduler, budget| {
            if let Some(request) = cooldown {
                let shared_bucket = shared_bucket.filter(|_| {
                    self.is_basis_points_account(lease.candidate_id())
                        && request.reason == crate::scheduler::CooldownReason::RateLimit
                        && request.scope != "*"
                });
                if let Some(limit) = shared_bucket {
                    use sha2::{Digest, Sha256};
                    let account = &self.account_state.executors[lease.candidate_id()];
                    let mut digest = Sha256::new();
                    digest.update(account.basis_points_url.as_str().as_bytes());
                    digest.update([0]);
                    digest.update(limit.bucket());
                    let pause = scheduler.observe_shared_rate_limit(
                        lease.candidate_id(),
                        digest.finalize().into(),
                        request,
                        now_ms,
                    );
                    if matches!(limit, crate::scheduler::OrganizationMinuteLimit::Tokens(_))
                        && observation.execution == RotationExecutionObservation::not_sent()
                        && let Some(pause) = pause.filter(|pause| pause.repeated)
                    {
                        budget.defer_repeated_tpm(pause.retry_at_ms);
                    }
                } else {
                    self.apply_cooldown_locked(scheduler, lease.candidate_id(), request);
                }
            }
        });
        let current = matches!(settled, Ok(Some(settlement)) if settlement.observation_current);
        if current && cooldown.is_some() {
            self.candidate_availability.notify_waiters();
        }
        current
    }

    fn apply_cooldown_locked(
        &self,
        scheduler: &mut PoolScheduler,
        candidate_id: &str,
        request: CooldownRequest<'_>,
    ) -> bool {
        // All source protocol routes share the candidate's physical quota,
        // activity and cooldown. No sibling candidate needs synchronization.
        scheduler.set_cooldown_with_reason_for_model_at(candidate_id, request)
    }

    pub(crate) fn failure_state_for(
        &self,
        candidate_id: &str,
        model: &str,
        now_ms: u64,
    ) -> (
        u32,
        Option<(String, u64)>,
        Option<crate::scheduler::ProviderBackoff>,
    ) {
        let scheduler = self.lock_scheduler();
        let (streak, circuit_deadline) = scheduler.circuit_state_for(candidate_id, model);
        let cooldown = scheduler
            .candidate(candidate_id)
            .into_iter()
            .flat_map(|candidate| &candidate.cooldowns)
            .filter(|(scope, deadline)| {
                (scope.as_str() == "*" || scope.eq_ignore_ascii_case(model)) && **deadline > now_ms
            })
            .map(|(scope, deadline)| (scope.clone(), *deadline))
            .chain(
                circuit_deadline
                    .filter(|at| *at > now_ms)
                    .map(|at| (model.to_owned(), at)),
            )
            // Equal circuit and mandatory deadlines still describe a global
            // block when the provider scoped it to the whole member.
            .max_by_key(|(scope, at)| (*at, scope == "*"));
        let provider_backoff = scheduler.provider_backoff_for(candidate_id, model, now_ms);
        (streak, cooldown, provider_backoff)
    }
}

impl Drop for CandidateLease {
    fn drop(&mut self) {
        self.release();
    }
}

impl Drop for ExecutionFence {
    fn drop(&mut self) {
        if self.released.swap(true, Ordering::AcqRel) {
            return;
        }
        crate::poison::mutex(&self.scheduler).end_execution_fence(&self.candidate_id, self.epoch);
        self.availability.notify_waiters();
    }
}

#[cfg(test)]
mod tests;
