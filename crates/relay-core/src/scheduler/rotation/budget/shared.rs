use super::super::*;
#[cfg(test)]
use super::AttemptId;
use super::{ExecutionObservation, QueueWaitBudget, RequestBudget, RequestId, RetryCandidate};

#[derive(Debug)]
pub(super) struct BudgetState {
    pub(super) budget: RequestBudget,
    waiting: QueueWaitBudget,
    /// Only a real dispatch visits a physical member, across all drivers.
    attempted_members: BTreeSet<String>,
    pub(super) retry_candidate: Option<RetryCandidate>,
}

/// A request may cross an async transport boundary (WebSocket to HTTP), but
/// the same attempt history and retry policy travel with it. No lock spans an await.
#[derive(Clone, Debug)]
pub(crate) struct SharedRequestBudget {
    state: Arc<Mutex<BudgetState>>,
    pub(crate) reasoning: Option<crate::usage::ReasoningLevel>,
    pub(crate) work: WorkEstimate,
}

impl SharedRequestBudget {
    pub(crate) fn for_owned_text(configured_limit: usize) -> Self {
        let owned = Self::for_incoming_request(1);
        owned.with_budget(|budget| {
            budget.quota_dispatch_ceiling = Some(u8::try_from(configured_limit).unwrap_or(u8::MAX));
        });
        owned
    }

    pub(crate) fn for_incoming_request(configured_limit: usize) -> Self {
        Self {
            reasoning: None,
            work: WorkEstimate::default(),
            state: Arc::new(Mutex::new(BudgetState {
                budget: RequestBudget::for_incoming_request(configured_limit),
                waiting: QueueWaitBudget::default(),
                attempted_members: BTreeSet::new(),
                retry_candidate: None,
            })),
        }
    }

    pub(crate) fn can_dispatch(&self) -> bool {
        self.with_budget(|budget| budget.can_dispatch())
    }

    pub(crate) fn mark_websocket_ingress(&self, started: tokio::time::Instant) {
        self.with_budget(|budget| {
            budget.websocket_ingress.get_or_insert(started);
        });
    }

    pub(crate) fn websocket_ingress(&self) -> Option<tokio::time::Instant> {
        self.with_budget(|budget| budget.websocket_ingress)
    }

    #[cfg(test)]
    pub(crate) fn start_dispatch(&self) -> Option<AttemptId> {
        self.with_budget(RequestBudget::start_dispatch)
    }

    pub(crate) fn dispatches(&self) -> u8 {
        self.with_budget(|budget| budget.dispatches())
    }

    pub(crate) fn mark_image_generation(&self) {
        self.with_budget(|budget| budget.image_generation = true);
    }

    pub(crate) fn is_image_generation(&self) -> bool {
        self.with_budget(|budget| budget.image_generation)
    }

    pub(crate) fn http_headers_deadline(
        &self,
        timeout: std::time::Duration,
    ) -> tokio::time::Instant {
        self.with_budget(|budget| {
            let proposed = tokio::time::Instant::now() + timeout;
            let deadline = budget
                .http_headers_deadline
                .map_or(proposed, |current| current.min(proposed));
            budget.http_headers_deadline = Some(deadline);
            deadline
        })
    }

    pub(crate) fn request_id(&self) -> RequestId {
        self.with_budget(|budget| budget.request_id())
    }

    pub(crate) fn with_budget<R>(&self, callback: impl FnOnce(&mut RequestBudget) -> R) -> R {
        self.with_state(|state| callback(&mut state.budget))
    }

    pub(super) fn with_state<R>(&self, callback: impl FnOnce(&mut BudgetState) -> R) -> R {
        callback(&mut crate::poison::mutex(&self.state))
    }

    pub(super) fn with_waiting<R>(
        &self,
        callback: impl FnOnce(&mut RequestBudget, &mut QueueWaitBudget) -> R,
    ) -> R {
        self.with_state(|state| callback(&mut state.budget, &mut state.waiting))
    }

    pub(crate) fn start_wire_attempt(&self) -> Option<u16> {
        self.with_budget(RequestBudget::start_wire_attempt)
    }

    pub(crate) fn configure_retry_window(&self, window_ms: u64, persistent: bool) {
        self.with_budget(|budget| budget.configure_retry_window(window_ms, persistent));
    }

    /// Bound rate-limit recovery unless the user explicitly opted into waiting
    /// for capacity. Retain the original deadline across policy changes; neither
    /// persistent waiting nor a transport handoff refunds dispatches.
    pub(crate) fn limit_rate_limit_recovery(&self, window_ms: u64) {
        self.with_budget(|budget| {
            bound_recovery(
                &mut budget.rate_limit_deadline,
                tokio::time::Instant::now(),
                window_ms,
            );
        });
    }

    /// Only a proven refusal arms these limits. Time already spent on the
    /// WebSocket turn reduces waiting, not the chance to take a ready route.
    pub(crate) fn limit_siwc_quota_recovery(&self, window_ms: u64) {
        self.with_waiting(|budget, waiting| {
            bound_recovery(
                &mut budget.siwc_quota_deadline,
                tokio::time::Instant::now(),
                window_ms,
            );
            if let Some(received) = budget.websocket_ingress {
                bound_recovery(&mut waiting.websocket_quota_deadline, received, window_ms);
            }
        });
    }

    pub(crate) fn repeated_tpm_not_before(&self) -> Option<tokio::time::Instant> {
        self.with_budget(|budget| budget.repeated_tpm_not_before(tokio::time::Instant::now()))
    }

    pub(crate) fn attempted_members(&self) -> BTreeSet<String> {
        self.with_state(|state| state.attempted_members.clone())
    }

    /// Publish the generation charge and its visited member together.
    pub(crate) fn start_member_dispatch<T, E>(
        &self,
        member: &str,
        start: impl FnOnce(&mut RequestBudget) -> Result<T, E>,
    ) -> Result<T, E> {
        self.with_state(|state| {
            let attempt = start(&mut state.budget)?;
            state.attempted_members.insert(member.to_owned());
            Ok(attempt)
        })
    }

    /// A verified compatibility repair may retry its owner; it cannot refund
    /// dispatches or undo unknown/commit/cancel evidence.
    pub(crate) fn allow_member_repair(&self, member: &str) {
        self.with_state(|state| {
            state.attempted_members.remove(member);
        });
    }

    /// Called only after the controller awaited actionable scheduler recovery.
    pub(crate) fn begin_recovery_pass(&self) {
        self.with_state(|state| state.attempted_members.clear());
    }

    pub(crate) fn retry_wait_deadline(&self, window_ms: u64) -> tokio::time::Instant {
        self.with_budget(|budget| {
            let deadline = budget.start_retry_clock() + std::time::Duration::from_millis(window_ms);
            budget
                .recovery_deadline()
                .map_or(deadline, |rate_limit| deadline.min(rate_limit))
        })
    }

    pub(crate) fn observe_rejection(&self) {
        self.with_budget(|budget| budget.observe_execution(ExecutionObservation::not_sent()));
    }
}

fn bound_recovery(
    deadline: &mut Option<tokio::time::Instant>,
    start: tokio::time::Instant,
    window_ms: u64,
) {
    let next = start + std::time::Duration::from_millis(window_ms.min(30_000));
    *deadline = Some(deadline.map_or(next, |old| old.min(next)));
}
