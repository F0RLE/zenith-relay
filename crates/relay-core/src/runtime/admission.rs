//! Bounded wait ownership and oldest-compatible, principal-fair admission.
//! No request bodies or upstream credentials are stored in this queue.

use super::*;
use crate::scheduler::rotation::{
    AdmissionStopReason, RequestId, RequestWaitDeadlines, RequestWaitKind, RetryCandidate,
    RotationOperation, SharedRequestBudget,
};
use crate::scheduler::{PrincipalOrder, SelectionQuery};
use crate::{Selection, SelectionRequest};
use std::collections::{HashMap, VecDeque};
use tokio::{
    sync::{Notify, futures::Notified},
    time::Instant,
};

#[cfg(test)]
mod tests;
mod waiting;

#[derive(Default)]
pub(super) struct AvailabilityEvents {
    policy: Notify,
    recovery: Notify,
    // Only the coordinator gets routine release events. The queue can also
    // signal a specific waiter when its route matches a different free slot.
    coordinator: Mutex<Option<Arc<Notify>>>,
}

impl AvailabilityEvents {
    pub(super) fn notified(&self) -> Notified<'_> {
        self.recovery.notified()
    }

    pub(super) fn notify_waiters(&self) {
        self.policy.notify_waiters();
        self.recovery.notify_waiters();
    }

    pub(super) fn capacity_released(&self) {
        self.check_capacity();
        self.recovery.notify_waiters();
    }

    fn check_capacity(&self) {
        if let Some(wake) = crate::poison::mutex(&self.coordinator).as_ref() {
            wake.notify_one();
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct AdmissionRoute<'a> {
    pub(crate) key: &'a AuthenticatedKey,
    pub(crate) model: &'a str,
    pub(crate) protocols: &'a [WireApi],
    pub(crate) tried: &'a HashSet<String>,
    pub(crate) response_affinity: Option<&'a str>,
    pub(crate) operation: RotationOperation,
}

impl<'a> AdmissionRoute<'a> {
    pub(crate) fn text(
        key: &'a AuthenticatedKey,
        model: &'a str,
        protocols: &'a [WireApi],
        tried: &'a HashSet<String>,
        response_affinity: Option<&'a str>,
    ) -> Self {
        Self {
            key,
            model,
            protocols,
            tried,
            response_affinity,
            operation: RotationOperation::Text,
        }
    }

    pub(super) fn selection(
        self,
        scope: &'a CandidateScope,
        prompt_affinity: Option<&'a str>,
        now_ms: u64,
    ) -> SelectionRequest<'a> {
        SelectionRequest {
            model: self.model,
            allowed_protocols: self.protocols,
            scope,
            tried: self.tried,
            response_affinity_key: self.response_affinity,
            prompt_affinity_key: prompt_affinity,
            now_ms,
        }
    }

    fn wait_charge(self, budget: &'a SharedRequestBudget) -> WaitCharge<'a> {
        WaitCharge {
            principal: &self.key.id,
            budget,
            metadata_bytes: self
                .tried
                .iter()
                .map(String::len)
                .fold(4096usize, usize::saturating_add)
                .saturating_add(self.model.len())
                .saturating_add(self.response_affinity.map_or(0, str::len)),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct WaitCharge<'a> {
    principal: &'a str,
    budget: &'a SharedRequestBudget,
    metadata_bytes: usize,
}

impl WaitCharge<'_> {
    fn retained_bytes(&self) -> usize {
        // Charge the retained envelope, including parsing/repair copies.
        self.budget
            .retained_input_bytes()
            .saturating_add(self.metadata_bytes)
    }
}

#[derive(Clone)]
pub(super) struct AdmissionRequest {
    pub key: AuthenticatedKey,
    pub model: String,
    pub protocols: Vec<WireApi>,
    pub tried: HashSet<String>,
    pub attempted_members: BTreeSet<String>,
    pub response_affinity: Option<String>,
    pub prompt_affinity: Option<String>,
    pub operation: RotationOperation,
    pub budget: SharedRequestBudget,
    pub retry: Option<RetryCandidate>,
}

impl AdmissionRequest {
    pub(super) fn for_route(
        route: AdmissionRoute<'_>,
        prompt_affinity: Option<&str>,
        budget: &SharedRequestBudget,
    ) -> Self {
        Self {
            key: route.key.clone(),
            model: route.model.into(),
            protocols: route.protocols.into(),
            tried: route.tried.clone(),
            attempted_members: BTreeSet::new(),
            response_affinity: route.response_affinity.map(str::to_owned),
            prompt_affinity: prompt_affinity.map(str::to_owned),
            operation: route.operation,
            budget: budget.clone(),
            retry: None,
        }
    }

    pub(super) fn route(&self) -> AdmissionRoute<'_> {
        AdmissionRoute {
            key: &self.key,
            model: &self.model,
            protocols: &self.protocols,
            tried: &self.tried,
            response_affinity: self.response_affinity.as_deref(),
            operation: self.operation,
        }
    }

    pub fn selection<'a>(
        &'a self,
        scope: &'a CandidateScope,
        now_ms: u64,
        budget: &'a mut crate::RotationRequestBudget,
    ) -> SelectionQuery<'a> {
        SelectionQuery {
            reasoning: self.budget.reasoning,
            work: self.budget.work,
            account_only: Some(std::cell::Cell::from_mut(&mut budget.account_only)),
            request: self
                .route()
                .selection(scope, self.prompt_affinity.as_deref(), now_ms),
            retry: self.retry.as_ref(),
            attempted_members: (!self.attempted_members.is_empty())
                .then_some(&self.attempted_members),
        }
    }

    pub(super) fn wait_charge(&self) -> WaitCharge<'_> {
        let mut charge = self.route().wait_charge(&self.budget);
        charge.metadata_bytes = self
            .attempted_members
            .iter()
            .map(String::len)
            .fold(charge.metadata_bytes, usize::saturating_add)
            .saturating_add(self.prompt_affinity.as_deref().map_or(0, str::len))
            .saturating_add(self.retry.as_ref().map_or(0, |retry| {
                retry.candidate_id.len().saturating_add(retry.model.len())
            }));
        charge
    }

    fn capacity_deadlines(
        &self,
        recovery_enabled: bool,
        deadlines: RequestWaitDeadlines,
    ) -> std::result::Result<RequestWaitDeadlines, ()> {
        let retry_deadline = self.retry.as_ref().map(|retry| retry.deadline);
        if retry_deadline.is_some() && !recovery_enabled {
            return Err(());
        }
        Ok(deadlines.bound_recovery(retry_deadline))
    }

    fn can_take_turn(&self, recovery_enabled: bool, now: Instant) -> bool {
        self.budget.can_dispatch()
            && self
                .capacity_deadlines(
                    recovery_enabled,
                    self.budget.wait_deadlines(recovery_enabled),
                )
                .is_ok_and(|limits| limits.deadline().is_none_or(|at| now < at))
    }
}

pub(super) struct AdmissionLimits {
    pub requests: usize,
    pub principal_requests: usize,
    pub bytes: usize,
    pub principal_bytes: usize,
}

impl Default for AdmissionLimits {
    fn default() -> Self {
        Self {
            requests: 1024,
            principal_requests: 256,
            // Queue retention only. Immediately executable requests incur no
            // wait charge. Include retained parsing/repair copies, not wire size.
            bytes: 512 * 1024 * 1024,
            principal_bytes: 128 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Copy)]
enum WaitRegistration<'a> {
    Capacity(&'a AdmissionRequest, AdmissionClock),
    Parked(WaitCharge<'a>, RequestWaitKind),
}

struct Waiter {
    bytes: usize,
    wait: QueuedWait,
}

enum QueuedWait {
    Capacity(CapacityWait),
    Parked {
        principal: String,
        budget: SharedRequestBudget,
    },
}

impl Waiter {
    fn capacity(&self) -> Option<&CapacityWait> {
        match &self.wait {
            QueuedWait::Capacity(capacity) => Some(capacity),
            QueuedWait::Parked { .. } => None,
        }
    }

    fn principal_and_budget(&self) -> (&String, &SharedRequestBudget) {
        match &self.wait {
            QueuedWait::Capacity(capacity) => (&capacity.request.key.id, &capacity.request.budget),
            QueuedWait::Parked { principal, budget } => (principal, budget),
        }
    }
}

struct CapacityWait {
    request: Box<AdmissionRequest>,
    wake: Arc<Notify>,
    clock: AdmissionClock,
}

#[derive(Clone, Copy)]
struct AdmissionClock {
    started: Instant,
    now_ms: u64,
}

impl AdmissionClock {
    fn now_ms(self) -> u64 {
        self.now_ms
            .saturating_add(self.started.elapsed().as_millis() as u64)
    }

    fn instant_at(self, at_ms: u64) -> Option<Instant> {
        self.started
            .checked_add(Duration::from_millis(at_ms.saturating_sub(self.now_ms)))
    }
}

#[derive(Default)]
struct PrincipalWaiters {
    requests: usize,
    bytes: usize,
    selecting: VecDeque<RequestId>,
}

#[derive(Default)]
pub(super) struct AdmissionQueue {
    pub limits: AdmissionLimits,
    waiters: HashMap<RequestId, Waiter>,
    principals: PrincipalOrder<String>,
    by_principal: HashMap<String, PrincipalWaiters>,
    retained_bytes: usize,
    coordinator: Option<RequestId>,
}

impl AdmissionQueue {
    /// An old task still owns its memory charge until it exits. It must not
    /// take a turn or receive release signals on behalf of the new router.
    pub(super) fn detach_waiters(&mut self, events: &AvailabilityEvents) {
        for state in self.by_principal.values_mut() {
            state.selecting.clear();
        }
        self.set_coordinator(None, events);
    }

    fn insert(
        &mut self,
        registration: WaitRegistration<'_>,
        events: &AvailabilityEvents,
    ) -> Option<(RequestId, Option<Arc<Notify>>)> {
        let (charge, kind) = match registration {
            WaitRegistration::Capacity(request, _) => {
                (request.wait_charge(), RequestWaitKind::Capacity)
            }
            WaitRegistration::Parked(charge, kind) => (charge, kind),
        };
        let bytes = charge.retained_bytes();
        let WaitCharge {
            principal, budget, ..
        } = charge;
        let request_id = budget.request_id();
        let state = self.by_principal.get(principal);
        if self.waiters.len() >= self.limits.requests
            || self.waiters.contains_key(&request_id)
            || state.map_or(0, |state| state.requests) >= self.limits.principal_requests
            || bytes > self.limits.bytes.saturating_sub(self.retained_bytes)
            || bytes
                > self
                    .limits
                    .principal_bytes
                    .saturating_sub(state.map_or(0, |state| state.bytes))
            || !budget.begin_queue_wait(kind)
        {
            budget.stop_admission(AdmissionStopReason::QueueFull);
            return None;
        }
        let wait = match registration {
            WaitRegistration::Capacity(request, clock) => QueuedWait::Capacity(CapacityWait {
                request: Box::new(request.clone()),
                wake: Arc::new(Notify::new()),
                clock,
            }),
            WaitRegistration::Parked(..) => QueuedWait::Parked {
                principal: principal.to_owned(),
                budget: budget.clone(),
            },
        };
        let waiter = Waiter { bytes, wait };
        let wake = waiter.capacity().map(|capacity| capacity.wake.clone());
        let state = self.by_principal.entry(principal.to_owned()).or_default();
        if state.requests == 0 {
            self.principals.register(principal.to_owned());
        }
        state.requests += 1;
        state.bytes += bytes;
        if wake.is_some() {
            state.selecting.push_back(request_id);
        }
        self.retained_bytes += bytes;
        self.waiters.insert(request_id, waiter);
        if self.coordinator.is_none() && wake.is_some() {
            self.set_coordinator(Some(request_id), events);
            // Capacity may have opened while there was no coordinator, after
            // this request checked the scheduler but before it parked.
            self.signal(request_id);
        }
        Some((request_id, wake))
    }

    fn turn(&self, runtime: &GatewayRuntime) -> Option<RequestId> {
        let persistent = runtime.route_recovery_enabled();
        let now = Instant::now();
        self.principals.next(|principal| {
            self.by_principal[principal]
                .selecting
                .iter()
                .copied()
                .find(|id| {
                    let waiter = self.waiters[id].capacity().expect("capacity waiter");
                    waiter.request.can_take_turn(persistent, now)
                        && runtime.admission_ready(&waiter.request, waiter.clock.now_ms())
                })
        })
    }

    fn signal(&self, id: RequestId) {
        if let Some(capacity) = self.waiters[&id].capacity() {
            capacity.wake.notify_one();
        }
    }

    fn set_coordinator(&mut self, id: Option<RequestId>, events: &AvailabilityEvents) {
        self.coordinator = id;
        *crate::poison::mutex(&events.coordinator) =
            id.and_then(|id| self.waiters[&id].capacity().map(|wait| wait.wake.clone()));
    }

    fn served(&mut self, principal: &str) {
        self.principals.served(principal);
    }

    fn remove(&mut self, request_id: RequestId, events: &AvailabilityEvents) -> bool {
        let Some(waiter) = self.waiters.remove(&request_id) else {
            return false;
        };
        self.retained_bytes -= waiter.bytes;
        let (principal, budget) = waiter.principal_and_budget();
        budget.finish_queue_wait();
        let capacity = waiter.capacity().is_some();
        let state = self
            .by_principal
            .get_mut(principal)
            .expect("queued principal");
        state.requests -= 1;
        state.bytes -= waiter.bytes;
        if capacity {
            state.selecting.retain(|id| *id != request_id);
        }
        if state.requests == 0 {
            self.by_principal.remove(principal);
            self.principals.remove(principal);
        }
        if self.coordinator == Some(request_id) {
            let next = self
                .principals
                .next(|principal| self.by_principal[principal].selecting.front().copied());
            self.set_coordinator(next, events);
        }
        capacity
    }
}

/// Dropping a cancelled future removes its waiter synchronously, without a
/// spawned cleanup task, a health vote, or an upstream dispatch.
pub(super) struct AdmissionGuard<'a> {
    runtime: &'a GatewayRuntime,
    id: Option<RequestId>,
    wake: Option<Arc<Notify>>,
}

impl AdmissionGuard<'_> {
    fn admitted(mut self, queue: &mut AdmissionQueue) {
        if let Some(id) = self.id.take() {
            queue.remove(id, &self.runtime.candidate_availability);
        }
    }
}

impl Drop for AdmissionGuard<'_> {
    fn drop(&mut self) {
        let Some(id) = self.id.take() else {
            return;
        };
        let events = &self.runtime.candidate_availability;
        if crate::poison::mutex(&self.runtime.admission).remove(id, events) {
            events.check_capacity();
        }
    }
}

impl GatewayRuntime {
    /// Waiters have not necessarily selected a member yet. Sample the whole
    /// queue without blocking admission or reporting a contested lock as zero.
    pub fn queued_requests(&self) -> Option<usize> {
        Some(self.admission.try_lock().ok()?.waiters.len())
    }

    fn admission_ready(&self, request: &AdmissionRequest, now_ms: u64) -> bool {
        if !self.model_enabled(&request.model) {
            return false;
        }
        self.inspect_admission(request, now_ms, PoolScheduler::admission_ready_for)
    }

    pub(super) fn inspect_admission<T>(
        &self,
        request: &AdmissionRequest,
        now_ms: u64,
        check: impl FnOnce(&mut PoolScheduler, SelectionQuery<'_>, RotationOperation) -> T,
    ) -> T {
        request.budget.with_budget(|budget| {
            let scope = request.key.scope_read();
            check(
                &mut self.lock_scheduler(),
                request.selection(scope.candidates(), now_ms, budget),
                request.operation,
            )
        })
    }

    fn enqueue_waiter(
        &self,
        queue: &mut AdmissionQueue,
        registration: WaitRegistration<'_>,
    ) -> Option<AdmissionGuard<'_>> {
        if self.detached.get().is_some() {
            return None;
        }
        let (id, wake) = queue.insert(registration, &self.candidate_availability)?;
        Some(AdmissionGuard {
            runtime: self,
            id: Some(id),
            wake,
        })
    }
}
