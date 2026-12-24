use super::*;
use crate::scheduler::AdmissionMiss;
use tokio::time::sleep_until;

const CACHE_GRACE: Duration = Duration::from_millis(25);

impl GatewayRuntime {
    /// Do not occupy a dispatch slot, the front of a principal's queue, or a
    /// retry permit while waiting. Under queue pressure take the ordinary path.
    async fn wait_for_cache_owner(&self, request: &AdmissionRequest, clock: AdmissionClock) {
        let due = clock.started + CACHE_GRACE;
        let enabled = self.route_recovery_enabled();
        if !request.can_take_turn(enabled, due) {
            return;
        }
        let changed = self.candidate_availability.notified();
        let waiter = {
            let mut queue = crate::poison::mutex(&self.admission);
            let charge = request.wait_charge();
            if !queue.waiters.is_empty()
                || queue.limits.requests == 0
                || queue.limits.principal_requests == 0
                || charge.retained_bytes() > queue.limits.bytes.min(queue.limits.principal_bytes)
                || !self.inspect_admission(request, clock.now_ms(), PoolScheduler::busy_cache_owner)
            {
                return;
            }
            self.enqueue_waiter(
                &mut queue,
                WaitRegistration::Parked(charge, RequestWaitKind::Capacity),
            )
        };
        if waiter.is_some() {
            await_event(changed, Some(due), None).await;
        }
    }

    #[cfg(test)]
    pub(in crate::runtime) async fn admit(
        &self,
        request: &AdmissionRequest,
        now_ms: u64,
    ) -> Option<(Selection, CandidateLease)> {
        self.admit_observed(request, now_ms, None).await
    }

    pub(in crate::runtime) async fn admit_observed(
        &self,
        request: &AdmissionRequest,
        now_ms: u64,
        mut timing: Option<&mut crate::usage::RouteReservationDiagnostics>,
    ) -> Option<(Selection, CandidateLease)> {
        let clock = AdmissionClock {
            started: Instant::now(),
            now_ms,
        };
        let events = &self.candidate_availability;
        let mut waiter: Option<AdmissionGuard<'_>> = None;
        let id = request.budget.request_id();
        if request.prompt_affinity.is_some() && request.budget.work.large_input() {
            self.wait_for_cache_owner(request, clock).await;
        }
        loop {
            // Policy changes may invalidate every route and must wake everyone.
            // Routine releases instead signal a coordinator through the queue.
            let policy_changed = events.policy.notified();
            let recovery_enabled = self.route_recovery_enabled();
            let deadlines = request.budget.check_admission_wait(recovery_enabled)?;
            if !request.budget.can_dispatch() {
                return None;
            }
            let deadlines = request
                .capacity_deadlines(recovery_enabled, deadlines)
                .ok()?;
            let deadline = deadlines.deadline();
            let reserve_by = if waiter.is_none() {
                deadlines.immediate_deadline()
            } else {
                deadline
            };
            if reserve_by.is_some_and(|at| Instant::now() >= at) {
                return None;
            }
            if !self.model_enabled(&request.model) {
                return None;
            }
            let now_ms = clock.now_ms();
            let retry_at_ms = {
                // Queue -> budget/scope -> scheduler is the only admission
                // lock order. Never invoke a host callback under this lock.
                let started = timing.as_ref().map(|_| std::time::Instant::now());
                let mut queue = crate::poison::mutex(&self.admission);
                if let (Some(stats), Some(start)) = (timing.as_deref_mut(), started) {
                    *stats.queue_lock_wait_ms.get_or_insert(0) +=
                        start.elapsed().as_millis() as u64;
                }
                // When every physical capacity is occupied, scanning every
                // queued waiter cannot find a ready turn. Check the incoming
                // route under the same scheduler lock: unsupported requests
                // must still fail immediately instead of joining the queue.
                let saturated = if queue.waiters.is_empty() {
                    None
                } else {
                    self.inspect_admission(request, now_ms, |scheduler, query, operation| {
                        scheduler
                            .all_capacity_reserved(now_ms)
                            .then(|| scheduler.capacity_wait_for(query, operation, false))
                    })
                };
                let reserved = if let Some(miss) = saturated {
                    Err(miss)
                } else if let Some(other) = queue.turn(self).filter(|turn| *turn != id) {
                    queue.signal(other);
                    Err(
                        self.inspect_admission(request, now_ms, |scheduler, query, operation| {
                            scheduler.capacity_wait_for(query, operation, true)
                        }),
                    )
                } else {
                    if reserve_by.is_some_and(|at| Instant::now() >= at) {
                        request
                            .budget
                            .check_admission_wait(self.route_recovery_enabled())?;
                        return None;
                    }
                    let started = timing.as_ref().map(|_| std::time::Instant::now());
                    let reserved = self.try_reserve_admission(request, now_ms);
                    if let (Some(stats), Some(start)) = (timing.as_deref_mut(), started) {
                        *stats.reserve_ms.get_or_insert(0) += start.elapsed().as_millis() as u64;
                    }
                    reserved
                };
                match reserved {
                    Ok((selection, lease)) => {
                        queue.served(&request.key.id);
                        if let Some(waiter) = waiter.take() {
                            waiter.admitted(&mut queue);
                        }
                        // Multiple releases can coalesce into one signal. Pass
                        // the turn on if there could still be another free slot.
                        if queue.coordinator.is_some()
                            && !self.lock_scheduler().all_capacity_reserved(now_ms)
                        {
                            events.check_capacity();
                        }
                        drop(queue);
                        self.admission_activity(&selection, &lease, request, now_ms, timing);
                        return Some((selection, lease));
                    }
                    Err(AdmissionMiss::Unavailable) => return None,
                    Err(AdmissionMiss::Capacity { retry_at_ms }) => {
                        if waiter.is_none() {
                            if !deadlines.recovery_open_at(Instant::now()) {
                                return None;
                            }
                            waiter = Some(self.enqueue_waiter(
                                &mut queue,
                                WaitRegistration::Capacity(request, clock),
                            )?);
                        }
                        retry_at_ms
                    }
                }
            };
            let due = retry_at_ms.and_then(|at| clock.instant_at(at));
            let wake = waiter
                .as_ref()
                .and_then(|waiter| waiter.wake.as_ref())
                .expect("capacity wait owns a wake signal");
            tokio::select! {
                _ = await_event(policy_changed, due, deadline) => {},
                _ = wake.notified() => {},
            }
        }
    }

    /// Open a bounded retry window only when a route is ready or has a due time.
    /// Persistent recovery without a due time waits for a pool event.
    pub(crate) async fn wait_for_recovery_event(
        &self,
        route: AdmissionRoute<'_>,
        budget: &SharedRequestBudget,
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
        let now_ms = crate::unix_time_ms();
        let retry_at = self.recovery_retry_at(route, now_ms, budget);
        let retry_deadline = if persistent {
            None
        } else {
            if retry_at.is_none() {
                return false;
            }
            let deadline = budget.retry_wait_deadline(self.route_recovery_window_ms());
            // The window may have started at an earlier rejection.
            if !budget.can_dispatch() {
                return false;
            }
            Some(deadline)
        };
        let Some(deadlines) = budget.check_admission_wait(self.route_recovery_enabled()) else {
            return false;
        };
        let deadlines = deadlines.bound_recovery(retry_deadline);
        let deadline = deadlines.deadline();
        let now = Instant::now();
        let due = match retry_at {
            Some(at) if at <= now_ms => return deadlines.recovery_open_at(now),
            Some(at) => Some(now + Duration::from_millis(at - now_ms)),
            None => None,
        };
        if due.is_some_and(|at| budget.skip_unreachable_quota_wait(now, at)) {
            return false;
        }
        if !deadlines.recovery_open_at(now) {
            return false;
        }
        if !persistent
            && due
                .zip(deadline)
                .is_some_and(|(due, deadline)| due > deadline)
        {
            return false;
        }
        self.park_for_recovery(route.wait_charge(budget), notified, now, due, deadline)
            .await
            && !self.lock_scheduler().is_retired()
            && self.model_enabled(route.model)
            && budget
                .check_admission_wait(self.route_recovery_enabled())
                .is_some()
            && deadlines.recovery_open_at(Instant::now())
            && budget.can_dispatch()
    }

    pub(in crate::runtime) async fn park_for_recovery(
        &self,
        charge: WaitCharge<'_>,
        notified: impl std::future::Future<Output = ()>,
        now: Instant,
        due: Option<Instant>,
        deadline: Option<Instant>,
    ) -> bool {
        let kind = due.map_or(RequestWaitKind::PoolEvent, |at| RequestWaitKind::Recovery {
            delay_ms: at.saturating_duration_since(now).as_millis() as u64,
        });
        let waiter = {
            let mut queue = crate::poison::mutex(&self.admission);
            self.enqueue_waiter(&mut queue, WaitRegistration::Parked(charge, kind))
        };
        let Some(_waiter) = waiter else { return false };
        await_event(notified, due, deadline).await;
        true
    }
}

async fn await_event(
    notified: impl std::future::Future<Output = ()>,
    due: Option<Instant>,
    deadline: Option<Instant>,
) {
    match due.into_iter().chain(deadline).min() {
        Some(at) => tokio::select! { _ = notified => {}, _ = sleep_until(at) => {} },
        None => notified.await,
    }
}
