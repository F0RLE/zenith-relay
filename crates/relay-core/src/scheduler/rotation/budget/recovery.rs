use super::SharedRequestBudget;
use super::shared::BudgetState;
use crate::accounts::TokenDispatchRevision;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::time::Duration;
use tokio::time::Instant;

/// A request-local preference following a proven pre-execution rejection.
/// Continuation ownership and every physical dispatch keep their existing fences.
#[derive(Clone)]
pub(crate) struct RetryCandidate {
    pub(crate) candidate_id: String,
    pub(crate) model: String,
    pub(crate) permission_revision: u64,
    pub(crate) token_revision: Option<TokenDispatchRevision>,
    pub(crate) not_before: Instant,
    pub(crate) deadline: Instant,
    pub(crate) allow_fallback: bool,
    active: bool,
    failures: u32,
}

impl std::fmt::Debug for RetryCandidate {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RetryCandidate")
            .field("active", &self.active)
            .field("failures", &self.failures)
            .finish_non_exhaustive()
    }
}

impl BudgetState {
    fn active_candidate_retry(&self) -> Option<&RetryCandidate> {
        self.retry_candidate
            .as_ref()
            .filter(|candidate| candidate.active)
    }
}

impl SharedRequestBudget {
    pub(crate) fn retry_candidate(&self) -> Option<RetryCandidate> {
        self.with_state(|state| state.active_candidate_retry().cloned())
    }

    pub(crate) fn retry_candidate_deadline(&self) -> Option<Instant> {
        self.with_state(|state| {
            state
                .active_candidate_retry()
                .map(|candidate| candidate.deadline)
        })
    }

    pub(crate) fn finish_candidate_retry(&self) {
        self.with_state(|state| {
            if let Some(candidate) = &mut state.retry_candidate {
                candidate.active = false;
            }
        });
    }

    pub(crate) fn abandon_candidate_retry(&self, allow_fallback: bool) {
        self.with_state(|state| {
            state.retry_candidate = None;
            state.budget.replay_stopped |= !allow_fallback;
        });
    }

    pub(crate) fn prefer_retry_candidate(
        &self,
        candidate_id: &str,
        model: &str,
        permission_revision: u64,
        token_revision: Option<TokenDispatchRevision>,
        allow_fallback: bool,
        window_ms: u64,
    ) {
        self.with_state(|state| {
            let budget = &mut state.budget;
            if !budget.can_dispatch() || budget.image_generation {
                return;
            }
            let now = Instant::now();
            let quota_due = budget.repeated_tpm_not_before(now);
            let previous = state.retry_candidate.as_ref().filter(|candidate| {
                candidate.candidate_id == candidate_id
                    && candidate.model == model
                    && candidate.permission_revision == permission_revision
            });
            let failures = previous.map_or(1, |candidate| candidate.failures.saturating_add(1));
            let window = Duration::from_millis(window_ms.min(30_000));
            let deadline = previous.map_or(now + window, |candidate| candidate.deadline);
            let jitter =
                RandomState::new().hash_one((budget.request_id().0, candidate_id, failures)) % 251;
            let delay_ms = (1_000_u64 << failures.saturating_sub(1).min(5)).min(30_000) + jitter;
            let not_before = now + Duration::from_millis(delay_ms);
            // A repeated TPM pause preserves the owner's recovery window after the pause.
            let not_before = quota_due.map_or(not_before, |due| due.max(not_before));
            let deadline = quota_due.map_or(deadline, |due| deadline.max(due + window));
            if !allow_fallback && not_before >= deadline {
                // No pool event can shorten request-local pacing or make another owner valid.
                state.retry_candidate = None;
                budget.replay_stopped = true;
                return;
            }
            state.retry_candidate = Some(RetryCandidate {
                candidate_id: candidate_id.into(),
                model: model.into(),
                permission_revision,
                token_revision,
                not_before,
                deadline,
                allow_fallback,
                active: true,
                failures,
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefer(budget: &SharedRequestBudget, allow_fallback: bool) {
        budget.prefer_retry_candidate("candidate", "model", 1, None, allow_fallback, 30_000);
    }

    #[tokio::test(start_paused = true)]
    async fn handoff_preserves_backoff_deadline_and_physical_budget() {
        let budget = SharedRequestBudget::for_incoming_request(4);
        assert!(budget.start_dispatch().is_some());
        prefer(&budget, true);
        let first = budget.retry_candidate().unwrap();
        assert!((1_000..=1_250).contains(&(first.not_before - Instant::now()).as_millis()));
        budget.finish_candidate_retry();
        assert!(budget.retry_candidate().is_none());
        tokio::time::advance(Duration::from_secs(2)).await;
        let handoff = budget.clone();
        assert!(handoff.start_dispatch().is_some());
        prefer(&handoff, true);
        let second = handoff.retry_candidate().unwrap();
        assert_eq!(second.deadline, first.deadline);
        assert!((2_000..=2_250).contains(&(second.not_before - Instant::now()).as_millis()));
        assert_eq!(budget.dispatches(), 2);
        handoff.finish_candidate_retry();
        tokio::time::advance(Duration::from_secs(31)).await;
        prefer(&handoff, true);
        assert_eq!(handoff.retry_candidate_deadline(), Some(first.deadline));
    }

    #[tokio::test]
    async fn image_and_exhausted_requests_cannot_gain_an_extra_dispatch() {
        let image = SharedRequestBudget::for_incoming_request(4);
        image.mark_image_generation();
        prefer(&image, true);
        assert!(image.retry_candidate().is_none());
        let exhausted = SharedRequestBudget::for_incoming_request(1);
        assert!(exhausted.start_dispatch().is_some());
        prefer(&exhausted, true);
        assert!(exhausted.retry_candidate().is_none());
        for execution in [
            super::super::ExecutionObservation::unknown(),
            super::super::ExecutionObservation::committed(),
        ] {
            let started = SharedRequestBudget::for_incoming_request(4);
            started.with_budget(|budget| budget.observe_execution(execution));
            prefer(&started, true);
            assert!(started.retry_candidate().is_none());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn owner_only_overload_stops_as_soon_as_the_next_backoff_cannot_fit() {
        let budget = SharedRequestBudget::for_incoming_request(8);
        for seconds in [6, 8, 9] {
            assert!(budget.start_dispatch().is_some());
            prefer(&budget, false);
            assert!(budget.retry_candidate().is_some());
            tokio::time::advance(Duration::from_secs(seconds)).await;
            budget.finish_candidate_retry();
        }
        // Seven seconds remain in the original window; the fourth refusal needs at least eight.
        assert!(budget.start_dispatch().is_some());
        prefer(&budget, false);
        assert!(budget.retry_candidate().is_none());
        assert!(budget.clone().start_dispatch().is_none());
        assert_eq!(budget.dispatches(), 4);
    }

    #[tokio::test]
    async fn a_nonportable_route_cannot_fall_back_when_its_wait_ends() {
        let strict = SharedRequestBudget::for_incoming_request(4);
        prefer(&strict, false);
        strict.abandon_candidate_retry(false);
        assert!(!strict.can_dispatch());
        let portable = SharedRequestBudget::for_incoming_request(4);
        prefer(&portable, true);
        portable.abandon_candidate_retry(true);
        assert!(portable.can_dispatch());
        assert!(portable.retry_candidate().is_none());
    }
}
