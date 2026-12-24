use super::*;
use tokio::time::Instant;

impl GatewayRuntime {
    pub(super) async fn wait_for_repeated_tpm(&self, request: &AdmissionRequest) -> bool {
        while let Some(due) = request.budget.repeated_tpm_not_before() {
            let notified = self.candidate_availability.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let persistent = self.route_recovery_enabled();
            request
                .budget
                .configure_retry_window(self.route_recovery_window_ms(), persistent);
            if !request.budget.can_dispatch()
                || !self.model_enabled(&request.model)
                || self.lock_scheduler().is_retired()
            {
                return false;
            }
            // An automatic retry that cannot fit must return the provider refusal,
            // not a queue timeout or a send on another credential.
            if request
                .budget
                .wait_deadlines(persistent)
                .deadline()
                .is_some_and(|deadline| due >= deadline)
            {
                request.budget.abandon_candidate_retry(false);
                return false;
            }
            if !self
                .park_for_recovery(
                    request.wait_charge(),
                    notified,
                    Instant::now(),
                    Some(due),
                    None,
                )
                .await
            {
                return false;
            }
        }
        true
    }

    /// Wait without a lease, using the existing bounded admission queue. The
    /// provider's cooldown and the request's own pacing must both have elapsed.
    pub(super) async fn retry_preferred_candidate(
        &self,
        request: &AdmissionRequest,
        mut timing: Option<&mut crate::usage::RouteReservationDiagnostics>,
    ) -> std::result::Result<Option<(Selection, CandidateLease)>, ()> {
        let Some(preferred) = &request.retry else {
            return Ok(None);
        };
        loop {
            let notified = self.candidate_availability.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !request.budget.can_dispatch()
                || !self.model_enabled(&request.model)
                || self.lock_scheduler().is_retired()
            {
                return Err(());
            }
            let now = Instant::now();
            if !self.route_recovery_enabled() || now >= preferred.deadline {
                break;
            }
            let valid = {
                let scope = request.key.scope_read();
                let authorization = preferred
                    .token_revision
                    .as_ref()
                    .map(crate::accounts::TokenDispatchRevision::guard);
                let scheduler = self.lock_scheduler();
                authorization.as_ref().is_none_or(Option::is_some)
                    && scheduler
                        .matching_retry_id(preferred, &request.model)
                        .and_then(|id| scheduler.candidate(id))
                        .is_some_and(|candidate| {
                            candidate.is_visible(
                                &request.model,
                                &request.protocols,
                                scope.candidates(),
                            )
                        })
            };
            if !valid {
                break;
            }
            let now_ms = crate::unix_time_ms();
            if preferred.not_before <= now {
                let selected = self
                    .admit_observed(request, now_ms, timing.as_deref_mut())
                    .await;
                if selected.is_some() {
                    request.budget.finish_candidate_retry();
                    return Ok(selected);
                }
                if !request.budget.can_dispatch() {
                    return Err(());
                }
            }
            let now = Instant::now();
            let now_ms = crate::unix_time_ms();
            let retry_at =
                self.inspect_admission(request, now_ms, PoolScheduler::recovery_retry_at_for);
            if retry_at.is_none() && preferred.not_before <= now {
                break;
            }
            let due = preferred.not_before.max(
                now + std::time::Duration::from_millis(
                    retry_at.unwrap_or(now_ms).saturating_sub(now_ms),
                ),
            );
            if due <= now {
                break;
            }
            let deadline = request
                .budget
                .check_admission_wait(self.route_recovery_enabled())
                .ok_or(())?
                .bound_recovery(Some(preferred.deadline))
                .deadline();
            if deadline.is_some_and(|deadline| now >= deadline) {
                break;
            }
            if !self
                .park_for_recovery(request.wait_charge(), notified, now, Some(due), deadline)
                .await
            {
                return Err(());
            }
        }
        request
            .budget
            .abandon_candidate_retry(preferred.allow_fallback);
        if preferred.allow_fallback {
            Ok(None)
        } else {
            Err(())
        }
    }
}
