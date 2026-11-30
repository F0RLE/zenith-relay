use super::super::*;
#[cfg(test)]
use super::AttemptId;
use super::{ExecutionObservation, QueueWaitBudget, RequestBudget, RequestId};

/// A request may cross an async transport boundary (WebSocket to HTTP), but
/// its dispatch counter must not be copied or held locked across an await.
#[derive(Clone, Debug)]
pub(crate) struct SharedRequestBudget {
    budget: Arc<Mutex<RequestBudget>>,
    pub(super) waiting: Arc<Mutex<QueueWaitBudget>>,
    /// Admission incompatibility excludes an exact route. A real dispatch
    /// instead visits a physical member, across every driver of this request.
    /// At most one entry per dispatch can be added, so this is budget-bounded.
    attempted_members: Arc<Mutex<BTreeSet<String>>>,
    pub(super) retry_candidate: Arc<Mutex<Option<super::RetryCandidate>>>,
}

impl SharedRequestBudget {
    pub(crate) fn for_incoming_request(configured_limit: usize) -> Self {
        Self {
            budget: Arc::new(Mutex::new(RequestBudget::for_incoming_request(
                configured_limit,
            ))),
            attempted_members: Arc::default(),
            waiting: Arc::default(),
            retry_candidate: Arc::default(),
        }
    }

    pub(crate) fn can_dispatch(&self) -> bool {
        crate::poison::mutex(&self.budget).can_dispatch()
    }

    #[cfg(test)]
    pub(crate) fn start_dispatch(&self) -> Option<AttemptId> {
        self.with_budget(RequestBudget::start_dispatch)
    }

    pub(crate) fn dispatches(&self) -> u8 {
        crate::poison::mutex(&self.budget).dispatches()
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
        crate::poison::mutex(&self.budget).request_id()
    }

    pub(crate) fn with_budget<R>(&self, callback: impl FnOnce(&mut RequestBudget) -> R) -> R {
        let mut budget = crate::poison::mutex(&self.budget);
        callback(&mut budget)
    }

    pub(crate) fn start_wire_attempt(&self) -> Option<u16> {
        crate::poison::mutex(&self.budget).start_wire_attempt()
    }

    pub(crate) fn configure_retry_window(&self, window_ms: u64, persistent: bool) {
        self.with_budget(|budget| budget.configure_retry_window(window_ms, persistent));
        crate::poison::mutex(&self.waiting).persistent = persistent;
    }

    /// Bound rate-limit recovery unless the user explicitly opted into waiting
    /// for capacity. Retain the original deadline across policy changes; neither
    /// persistent waiting nor a transport handoff refunds dispatches.
    pub(crate) fn limit_rate_limit_recovery(&self, window_ms: u64) {
        self.with_budget(|budget| {
            let deadline = tokio::time::Instant::now()
                + std::time::Duration::from_millis(window_ms.min(30_000));
            budget.rate_limit_deadline = Some(
                budget
                    .rate_limit_deadline
                    .map_or(deadline, |old| old.min(deadline)),
            );
        });
    }

    pub(crate) fn rate_limit_deadline(&self) -> Option<tokio::time::Instant> {
        self.with_budget(|budget| {
            budget
                .rate_limit_deadline
                .filter(|_| !budget.persistent_retry)
        })
    }

    pub(crate) fn repeated_tpm_not_before(&self) -> Option<tokio::time::Instant> {
        self.with_budget(|budget| budget.repeated_tpm_not_before())
    }

    pub(crate) fn attempted_members(&self) -> BTreeSet<String> {
        crate::poison::mutex(&self.attempted_members).clone()
    }

    pub(crate) fn record_member_attempt(&self, member: &str) {
        crate::poison::mutex(&self.attempted_members).insert(member.to_owned());
    }

    /// A verified compatibility repair may retry its owner; it cannot refund
    /// dispatches or undo unknown/commit/cancel evidence.
    pub(crate) fn allow_member_repair(&self, member: &str) {
        crate::poison::mutex(&self.attempted_members).remove(member);
    }

    /// Called only after the controller awaited actionable scheduler recovery.
    pub(crate) fn begin_recovery_pass(&self) {
        crate::poison::mutex(&self.attempted_members).clear();
    }

    pub(crate) fn retry_wait_deadline(&self, window_ms: u64) -> tokio::time::Instant {
        self.with_budget(|budget| {
            let started = *budget
                .retry_started_at
                .get_or_insert_with(tokio::time::Instant::now);
            budget.retry_deadline = budget
                .retry_window_ms
                .map(|window_ms| started + std::time::Duration::from_millis(window_ms));
            let deadline = started + std::time::Duration::from_millis(window_ms);
            budget
                .rate_limit_deadline
                .filter(|_| !budget.persistent_retry)
                .map_or(deadline, |rate_limit| deadline.min(rate_limit))
        })
    }

    pub(crate) fn observe_rejection(&self) {
        self.with_budget(|budget| budget.observe_execution(ExecutionObservation::not_sent()));
    }
}
