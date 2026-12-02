use super::*;
use tokio::time::sleep_until;

impl GatewayRuntime {
    pub(in crate::runtime) async fn admit(
        &self,
        request: AdmissionRequest,
        now_ms: u64,
    ) -> Option<(Selection, CandidateLease)> {
        let clock = AdmissionClock {
            started: Instant::now(),
            now_ms,
        };
        let events = &self.candidate_availability;
        let mut waiter: Option<AdmissionGuard<'_>> = None;
        let id = request.budget.request_id();
        loop {
            // Policy changes may invalidate every route and must wake everyone.
            // Routine releases instead signal a coordinator through the queue.
            let policy_changed = events.policy.notified();
            let deadline = earliest(
                self.admission_deadline(&request.budget).ok()?,
                request.budget.rate_limit_deadline(),
            );
            if !request.budget.can_dispatch() {
                return None;
            }
            let retry_deadline = request.budget.retry_candidate_deadline();
            let deadline = earliest(deadline, retry_deadline);
            if retry_deadline.is_some() && !self.route_recovery_enabled() {
                return None;
            }
            if deadline.is_some_and(|at| Instant::now() >= at) {
                return None;
            }
            if !self.model_enabled(&request.model) {
                return None;
            }
            let now_ms = clock.now_ms();
            let reserved = {
                // Queue -> budget/scope -> scheduler is the only admission
                // lock order. Never invoke a host callback under this lock.
                let mut queue = crate::poison::mutex(&self.admission);
                // When every physical capacity is occupied, scanning every
                // queued waiter cannot find a ready turn. Check the incoming
                // route under the same scheduler lock: unsupported requests
                // must still fail immediately instead of joining the queue.
                let saturated_busy = if queue.waiters.is_empty() {
                    None
                } else {
                    let scope = request.key.scope_read();
                    let mut scheduler = self.lock_scheduler();
                    scheduler.all_capacity_reserved().then(|| {
                        scheduler.capacity_blocked_for(
                            request.selection(&scope, now_ms),
                            request.operation,
                        )
                    })
                };
                let turn = if saturated_busy.is_some() {
                    None
                } else {
                    queue.turn(self)
                };
                let (reserved, busy) = if let Some(busy) = saturated_busy {
                    (None, busy)
                } else if let Some(other) = turn.filter(|turn| *turn != id) {
                    queue.signal(other);
                    let scope = request.key.scope_read();
                    let mut scheduler = self.lock_scheduler();
                    (
                        None,
                        scheduler.can_wait_for_turn(
                            request.selection(&scope, now_ms),
                            request.operation,
                        ),
                    )
                } else {
                    if deadline.is_some_and(|at| Instant::now() >= at) {
                        self.admission_deadline(&request.budget).ok()?;
                        return None;
                    }
                    self.try_reserve_admission(&request, now_ms)
                };
                if reserved.is_some() {
                    queue.served(&request.key.id);
                    if let Some(waiter) = waiter.take() {
                        waiter.admitted(&mut queue);
                    }
                    // Multiple releases can coalesce into one signal. Pass
                    // the turn on if there could still be another free slot.
                    if queue.coordinator.is_some() && !self.lock_scheduler().all_capacity_reserved()
                    {
                        events.check_capacity();
                    }
                } else if !busy {
                    return None;
                } else if waiter.is_none() {
                    waiter = Some(self.enqueue_waiter(
                        &mut queue,
                        &request,
                        RequestWaitKind::Capacity,
                        Some(clock),
                    )?);
                }
                reserved
            };
            if let Some((selection, lease)) = reserved {
                self.admission_activity(&selection, &request, now_ms);
                return Some((selection, lease));
            }
            let due = self
                .earliest_retry_at(request.route(), now_ms)
                .filter(|at| *at > now_ms)
                .map(|at| Instant::now() + Duration::from_millis(at - now_ms));
            let wake = waiter
                .as_ref()
                .and_then(|waiter| waiter.wake.as_ref())
                .expect("capacity wait owns a wake signal");
            tokio::select! {
                _ = await_event(policy_changed, earliest(deadline, due)) => {},
                _ = wake.notified() => {},
            }
        }
    }

    /// Recovery waits share the same finite queue and accumulated budget as
    /// capacity waits. With no known due time, persistent mode waits for an
    /// actual pool event, not a fabricated one-second retry timer.
    pub(crate) async fn wait_for_recovery_event(
        &self,
        route: AdmissionRoute<'_>,
        budget: &SharedRequestBudget,
        retry_deadline: Option<Instant>,
        persistent: bool,
    ) -> bool {
        let notified = self.candidate_availability.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if !budget.can_dispatch()
            || !self.model_enabled(route.model)
            || self.lock_scheduler().is_retired()
        {
            return false;
        }
        let Ok(queue_deadline) = self.admission_deadline(budget) else {
            return false;
        };
        let retry_deadline = earliest(retry_deadline, budget.rate_limit_deadline());
        let deadline = earliest(queue_deadline, retry_deadline);
        let now_ms = crate::unix_time_ms();
        let retry_at = self.recovery_retry_at(route, now_ms);
        let due = match retry_at {
            Some(at) if at <= now_ms => return true,
            Some(at) => Some(Instant::now() + Duration::from_millis(at - now_ms)),
            None if persistent => None,
            None => return false,
        };
        if !persistent
            && due
                .zip(deadline)
                .is_some_and(|(due, deadline)| due > deadline)
        {
            return false;
        }
        let request = AdmissionRequest::for_route(route, None, budget);
        let _waiter = {
            let mut queue = crate::poison::mutex(&self.admission);
            let kind = match retry_at {
                Some(at) => RequestWaitKind::Recovery {
                    delay_ms: at.saturating_sub(now_ms),
                },
                None => RequestWaitKind::PoolEvent,
            };
            let Some(waiter) = self.register_waiter(&mut queue, &request, kind) else {
                return false;
            };
            waiter
        };
        await_event(notified, earliest(deadline, due)).await;
        !self.lock_scheduler().is_retired()
            && self.model_enabled(route.model)
            && self.admission_deadline(budget).is_ok()
            && retry_deadline.is_none_or(|deadline| Instant::now() < deadline)
            && budget.can_dispatch()
    }
}

fn earliest(a: Option<Instant>, b: Option<Instant>) -> Option<Instant> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

async fn await_event(notified: impl std::future::Future<Output = ()>, deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::select! { _ = notified => {}, _ = sleep_until(at) => {} },
        None => notified.await,
    }
}
