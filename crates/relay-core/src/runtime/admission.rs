//! Bounded wait ownership and oldest-compatible, principal-fair admission.
//! No request bodies or upstream credentials are stored in this queue.

use super::*;
use crate::scheduler::PrincipalOrder;
use crate::scheduler::rotation::{
    AdmissionStopReason, RequestId, RequestWaitKind, RotationOperation, SharedRequestBudget,
};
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
}

#[derive(Clone)]
pub(super) struct AdmissionRequest {
    pub key: AuthenticatedKey,
    pub model: String,
    pub protocols: Vec<WireApi>,
    pub tried: HashSet<String>,
    pub response_affinity: Option<String>,
    pub prompt_affinity: Option<String>,
    pub operation: RotationOperation,
    pub budget: SharedRequestBudget,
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
            response_affinity: route.response_affinity.map(str::to_owned),
            prompt_affinity: prompt_affinity.map(str::to_owned),
            operation: route.operation,
            budget: budget.clone(),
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

    pub fn selection<'a>(&'a self, scope: &'a CandidateScope, now_ms: u64) -> SelectionRequest<'a> {
        self.route()
            .selection(scope, self.prompt_affinity.as_deref(), now_ms)
    }

    fn retained_bytes(&self) -> usize {
        // Envelope estimates include parsing/repair copies. Add the bounded
        // queue metadata separately; never use serialized/compressed length.
        let metadata = self
            .tried
            .iter()
            .map(String::capacity)
            .fold(4096usize, usize::saturating_add)
            .saturating_add(self.model.capacity())
            .saturating_add(self.response_affinity.as_ref().map_or(0, String::capacity))
            .saturating_add(self.prompt_affinity.as_ref().map_or(0, String::capacity));
        self.budget.retained_input_bytes().saturating_add(metadata)
    }

    fn can_take_turn(&self, persistent: bool, now: Instant) -> bool {
        self.budget.can_dispatch()
            && self
                .budget
                .queue_deadline(persistent)
                .is_none_or(|at| now < at)
            && self
                .budget
                .retry_candidate_deadline()
                .is_none_or(|at| persistent && now < at)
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
            // Waiter counts stay bounded. Body size is not a reason to refuse
            // the request; the provider makes that decision.
            bytes: usize::MAX,
            principal_bytes: usize::MAX,
        }
    }
}

struct Waiter {
    request: AdmissionRequest,
    bytes: usize,
    capacity: Option<CapacityWait>,
}

struct CapacityWait {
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
    fn insert(
        &mut self,
        request: AdmissionRequest,
        kind: RequestWaitKind,
        capacity: Option<CapacityWait>,
        events: &AvailabilityEvents,
    ) -> bool {
        let request_id = request.budget.request_id();
        let bytes = request.retained_bytes();
        let principal = &request.key.id;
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
            || !request.budget.begin_queue_wait(kind)
        {
            return false;
        }
        let state = self.by_principal.entry(principal.clone()).or_default();
        if state.requests == 0 {
            self.principals.register(principal.clone());
        }
        state.requests += 1;
        state.bytes += bytes;
        if capacity.is_some() {
            state.selecting.push_back(request_id);
        }
        self.retained_bytes += bytes;
        self.waiters.insert(
            request_id,
            Waiter {
                request,
                bytes,
                capacity,
            },
        );
        if self.coordinator.is_none() && self.waiters[&request_id].capacity.is_some() {
            self.set_coordinator(Some(request_id), events);
            // Capacity may have opened while there was no coordinator, after
            // this request checked the scheduler but before it parked.
            self.signal(request_id);
        }
        true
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
                    let waiter = &self.waiters[id];
                    let clock = waiter.capacity.as_ref().expect("capacity waiter").clock;
                    waiter.request.can_take_turn(persistent, now)
                        && runtime.admission_ready(&waiter.request, clock.now_ms())
                })
        })
    }

    fn signal(&self, id: RequestId) {
        if let Some(capacity) = self.waiters[&id].capacity.as_ref() {
            capacity.wake.notify_one();
        }
    }

    fn set_coordinator(&mut self, id: Option<RequestId>, events: &AvailabilityEvents) {
        self.coordinator = id;
        *crate::poison::mutex(&events.coordinator) = id.and_then(|id| {
            self.waiters[&id]
                .capacity
                .as_ref()
                .map(|wait| wait.wake.clone())
        });
    }

    fn served(&mut self, principal: &str) {
        self.principals.served(principal);
    }

    fn remove(&mut self, request_id: RequestId, events: &AvailabilityEvents) -> bool {
        let Some(waiter) = self.waiters.remove(&request_id) else {
            return false;
        };
        self.retained_bytes -= waiter.bytes;
        waiter.request.budget.finish_queue_wait();
        let principal = &waiter.request.key.id;
        let state = self
            .by_principal
            .get_mut(principal)
            .expect("queued principal");
        state.requests -= 1;
        state.bytes -= waiter.bytes;
        if waiter.capacity.is_some() {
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
        waiter.capacity.is_some()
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
    fn admission_ready(&self, request: &AdmissionRequest, now_ms: u64) -> bool {
        if !self.model_enabled(&request.model) {
            return false;
        }
        let scope = request.key.scope_read();
        self.lock_scheduler()
            .admission_ready_for(request.selection(&scope, now_ms), request.operation)
    }

    pub(super) fn register_waiter<'a>(
        &'a self,
        queue: &mut AdmissionQueue,
        request: &AdmissionRequest,
        kind: RequestWaitKind,
    ) -> Option<AdmissionGuard<'a>> {
        self.enqueue_waiter(queue, request, kind, None)
    }

    fn enqueue_waiter<'a>(
        &'a self,
        queue: &mut AdmissionQueue,
        request: &AdmissionRequest,
        kind: RequestWaitKind,
        clock: Option<AdmissionClock>,
    ) -> Option<AdmissionGuard<'a>> {
        let wake = clock.map(|_| Arc::new(Notify::new()));
        let capacity = clock.zip(wake.as_ref()).map(|(clock, wake)| CapacityWait {
            wake: wake.clone(),
            clock,
        });
        if !queue.insert(
            request.clone(),
            kind,
            capacity,
            &self.candidate_availability,
        ) {
            request
                .budget
                .stop_admission(AdmissionStopReason::QueueFull);
            return None;
        }
        Some(AdmissionGuard {
            runtime: self,
            id: Some(request.budget.request_id()),
            wake,
        })
    }

    pub(super) fn admission_deadline(
        &self,
        budget: &SharedRequestBudget,
    ) -> Result<Option<tokio::time::Instant>> {
        let deadline = budget.queue_deadline(self.route_recovery_enabled());
        if deadline.is_some_and(|deadline| tokio::time::Instant::now() >= deadline) {
            budget.stop_admission(AdmissionStopReason::WaitExpired);
            return Err(Error::Validation("request admission wait expired".into()));
        }
        Ok(deadline)
    }
}
