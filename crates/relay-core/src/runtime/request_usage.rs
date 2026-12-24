//! Bounded active-request observations. No bodies, headers or credentials are retained.
use super::GatewayRuntime;
use crate::scheduler::RequestTimingPhases;
use crate::scheduler::rotation::{RequestWaitDiagnostics, SharedRequestBudget};
use crate::usage::{ClientCancellationPhase, RouteReservationDiagnostics};
use crate::{AttemptOutcome, AttemptTransition, UsageEvent};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::time::Instant;

#[derive(Default)]
pub(super) struct RequestUsageRegistry(BTreeMap<String, TrackedRequest>);

struct TrackedRequest {
    started: Instant,
    first_executor: Option<ExecutorTiming>,
    latest_executor_started: Option<Instant>,
    ingress: RequestIngressTiming,
    selection_ms: Option<u64>,
    compatibility_ms: Option<u64>,
    reservation: Option<(u64, Box<RouteReservationDiagnostics>)>,
    budget: Option<SharedRequestBudget>,
    last: Option<UsageEvent>,
    pending: Option<PendingAttempt>,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct RequestIngressTiming {
    pub(crate) body_read_and_parse_ms: Option<u64>,
    pub(crate) bps_access_refresh_ms: Option<u64>,
    pub(crate) cache_context_ms: Option<u64>,
}

struct ExecutorTiming {
    started: Instant,
    preparation_ms: Option<u64>,
}

impl TrackedRequest {
    fn observe_transition(&self, event: &mut UsageEvent) {
        // Exclusions and recovery leases are not evidence of another send.
        let Some(previous) = &self.last else { return };
        if previous.attempt == 0 || previous.attempt.checked_add(1) != Some(event.attempt) {
            return;
        }
        let Some(routing) = event.routing.as_mut() else {
            return;
        };
        routing.attempt_transition = match previous.routing.as_ref().and_then(|r| r.attempt_outcome)
        {
            Some(AttemptOutcome::ToolDiscovery) => Some(AttemptTransition::DiscoveryFollowup),
            Some(
                AttemptOutcome::RetrySelection
                | AttemptOutcome::RetryRepair
                | AttemptOutcome::RetryAuthorization,
            ) => previous
                .candidate_id
                .as_deref()
                .zip(event.candidate_id.as_deref())
                .filter(|(old, new)| !old.is_empty() && !new.is_empty())
                .map(|(old, new)| {
                    if old == new {
                        AttemptTransition::SameRouteRetry
                    } else {
                        AttemptTransition::RouteSwitch
                    }
                }),
            _ => None,
        };
    }

    fn phases(&self) -> Option<RequestTimingPhases> {
        let first = self.first_executor.as_ref()?;
        let offset = |start: Instant| {
            start
                .checked_duration_since(self.started)
                .map(|duration| duration.as_millis() as u64)
        };
        let pre_attempt_ms = offset(first.started)?;
        let latest_offset_ms = offset(self.latest_executor_started?)?;
        Some(RequestTimingPhases {
            pre_attempt_ms,
            prior_attempts_ms: Some(latest_offset_ms.checked_sub(pre_attempt_ms)?),
            body_read_and_parse_ms: self.ingress.body_read_and_parse_ms,
            bps_access_refresh_ms: self.ingress.bps_access_refresh_ms,
            cache_context_ms: self.ingress.cache_context_ms,
            candidate_selection_ms: self.selection_ms,
            route_compatibility_ms: self.compatibility_ms,
            route_reservation_ms: self.reservation.as_ref().map(|(ms, _)| *ms),
            route_reservation: self.reservation.as_ref().map(|(_, phases)| phases.clone()),
            request_preparation_ms: first.preparation_ms,
            ..Default::default()
        })
    }
}

struct PendingAttempt {
    event: UsageEvent,
    started: std::time::Instant,
}

pub(crate) struct RequestUsageScope {
    runtime: Arc<GatewayRuntime>,
    request_id: String,
    owned: bool,
}

impl GatewayRuntime {
    pub(crate) fn track_request_usage(
        self: &Arc<Self>,
        request_id: &str,
        budget: &SharedRequestBudget,
    ) -> RequestUsageScope {
        self.track_request_usage_from(request_id, budget, Instant::now(), Default::default())
    }

    pub(crate) fn track_request_usage_from(
        self: &Arc<Self>,
        request_id: &str,
        budget: &SharedRequestBudget,
        started: Instant,
        ingress: RequestIngressTiming,
    ) -> RequestUsageScope {
        let mut registry = crate::poison::mutex(&self.control.request_usage);
        // Recursive compatibility repairs share the original clock and owner.
        let owned = registry.0.len() < 4096 && !registry.0.contains_key(request_id);
        if owned {
            registry.0.insert(
                request_id.to_owned(),
                TrackedRequest {
                    started,
                    first_executor: None,
                    latest_executor_started: None,
                    ingress,
                    selection_ms: None,
                    compatibility_ms: None,
                    reservation: None,
                    budget: self.diagnostics_enabled().then(|| budget.clone()),
                    last: None,
                    pending: None,
                },
            );
        }
        RequestUsageScope {
            runtime: self.clone(),
            request_id: request_id.to_owned(),
            owned,
        }
    }

    pub(crate) fn record_request_selection(
        &self,
        request_id: &str,
        started: std::time::Instant,
        compatibility_ms: Option<u64>,
        reservation: Option<(u64, Box<RouteReservationDiagnostics>)>,
    ) {
        let elapsed = started.elapsed().as_millis() as u64;
        if let Some(request) = crate::poison::mutex(&self.control.request_usage)
            .0
            .get_mut(request_id)
            && request.first_executor.is_none()
        {
            request.selection_ms = Some(elapsed);
            request.compatibility_ms = compatibility_ms;
            request.reservation = reservation;
        }
    }

    /// Retain one physical send until its response/stream owner emits usage.
    /// Cancellation before that handoff must not turn a real send into no attempt.
    pub(crate) fn track_dispatch_usage(&self, mut event: UsageEvent, started: std::time::Instant) {
        if let Some(request) = crate::poison::mutex(&self.control.request_usage)
            .0
            .get_mut(&event.request_id)
        {
            let executor_started = Instant::from_std(started);
            request
                .first_executor
                .get_or_insert_with(|| ExecutorTiming {
                    started: executor_started,
                    preparation_ms: event
                        .routing
                        .as_ref()
                        .and_then(|routing| routing.transport.as_ref()?.request_preparation_ms),
                });
            request.latest_executor_started = Some(executor_started);
            request.observe_transition(&mut event);
            request.pending = Some(PendingAttempt { event, started });
        }
    }

    pub(crate) fn observe_request_usage(&self, event: &mut UsageEvent) {
        let mut registry = crate::poison::mutex(&self.control.request_usage);
        let Some(request) = registry.0.get_mut(&event.request_id) else {
            return;
        };
        request.observe_transition(event);
        if let Some(pending) = request
            .pending
            .take_if(|pending| pending.event.attempt == event.attempt)
            && let Some(transport) = event.routing.as_mut().and_then(|r| r.transport.as_mut())
            && transport.request_payload.is_none()
        {
            // After a 415 we know the first body reached the provider. The
            // identity send can fail before it returns response extensions.
            transport.request_payload = pending
                .event
                .routing
                .and_then(|r| r.transport?.request_payload)
                .filter(|p| p.plain_retry_bytes.is_some());
        }
        let terminal = event.success
            || matches!(
                event
                    .routing
                    .as_ref()
                    .and_then(|routing| routing.attempt_outcome),
                Some(
                    AttemptOutcome::Completed
                        | AttemptOutcome::ReturnedFailure
                        | AttemptOutcome::ExecutionUncertain
                        | AttemptOutcome::ClientDisconnected
                )
            );
        apply_timing(
            event,
            request.started.elapsed().as_millis() as u64,
            false,
            request
                .budget
                .as_ref()
                .filter(|_| self.diagnostics_enabled())
                .and_then(SharedRequestBudget::wait_diagnostics),
            request.phases(),
        );
        if terminal {
            registry.0.remove(&event.request_id);
        } else {
            // Only one safe observation is retained, irrespective of retry count.
            request.last = Some(event.clone());
        }
    }

    /// Amend the current physical send without emitting usage or resetting its clock.
    pub(crate) fn observe_pending_dispatch(
        &self,
        request_id: &str,
        attempt: u16,
        observe: impl FnOnce(&mut UsageEvent),
    ) {
        let mut registry = crate::poison::mutex(&self.control.request_usage);
        let Some(pending) = registry
            .0
            .get_mut(request_id)
            .and_then(|request| request.pending.as_mut())
            .filter(|pending| pending.event.attempt == attempt)
        else {
            return;
        };
        observe(&mut pending.event);
    }

    fn finish_request_usage(&self, request_id: &str, status: u16, cancelled: bool) {
        let request = crate::poison::mutex(&self.control.request_usage)
            .0
            .remove(request_id);
        let Some(request) = request else { return };
        let phases = request.phases();
        let (mut event, projection_only) = match request.pending {
            Some(pending) => {
                let mut event = pending.event;
                event.latency_ms = pending.started.elapsed().as_millis() as u64;
                (event, false)
            }
            None => {
                let Some(event) = request.last else { return };
                (event, true)
            }
        };
        if event
            .account_id
            .as_deref()
            .is_some_and(|id| !self.account_candidate_is_active(id))
        {
            return;
        }
        let Some(routing) = event.routing.as_mut() else {
            return;
        };
        routing.attempt_outcome = Some(if cancelled {
            AttemptOutcome::ClientDisconnected
        } else {
            AttemptOutcome::ReturnedFailure
        });
        event.success = false;
        event.http_status = status;
        if cancelled {
            event.error_category = Some(crate::error_codes::CLIENT_CANCELLED.to_owned());
            // The preceding provider rejection remains on its physical attempt,
            // not on the logical client-disconnection result.
            event.upstream_error = None;
            if let Some(transport) = routing.transport.as_mut() {
                if event.transport == crate::UsageTransport::Http {
                    transport.client_cancellation_phase =
                        Some(ClientCancellationPhase::BeforeResponseHandoff);
                }
                if projection_only {
                    transport.failure_kind = None;
                }
            }
        }
        event.normalize_client_cancellation();
        apply_timing(
            &mut event,
            request.started.elapsed().as_millis() as u64,
            projection_only,
            request
                .budget
                .as_ref()
                .filter(|_| self.diagnostics_enabled())
                .and_then(SharedRequestBudget::wait_diagnostics),
            phases,
        );
        if !projection_only {
            self.finish_cache_context(&mut event, super::runtime_now_ms());
        }
        // Cancellation is not a health/quota vote. An already recorded send is
        // updated only through its logical projection; a pending send is new.
        crate::usage::emit_callback(&self.usage, event);
    }
}

fn apply_timing(
    event: &mut UsageEvent,
    duration_ms: u64,
    projection_only: bool,
    waiting: Option<RequestWaitDiagnostics>,
    mut phases: Option<RequestTimingPhases>,
) {
    let Some(routing) = event.routing.as_mut() else {
        return;
    };
    if projection_only {
        phases = routing
            .request_timing
            .as_mut()
            .and_then(|timing| timing.phases.take());
    }
    if let Some(phases) = phases.as_mut() {
        let executor_offset = phases.executor_offset_ms();
        let absolute = |offset: u64| {
            executor_offset
                .and_then(|start| start.checked_add(offset))
                .filter(|time| *time <= duration_ms)
        };
        phases.post_attempt_ms = absolute(event.latency_ms).map(|end| duration_ms - end);
        if let Some(transport) = routing.transport.as_ref() {
            if !projection_only {
                phases.upstream_ttft_ms = transport
                    .stream_response
                    .as_ref()
                    .and_then(|stream| stream.upstream_output_first_ms)
                    .and_then(absolute);
                phases.client_first_output_ms = transport.client_first_output_ms.and_then(absolute);
            }
            phases.after_client_ready_ms = transport
                .client_response_ready_ms
                .and_then(absolute)
                .map(|ready| duration_ms - ready);
        }
    }
    let ttft_ms = if projection_only {
        routing
            .request_timing
            .as_ref()
            .and_then(|timing| timing.ttft_ms)
    } else if let Some(phases) = &phases {
        event
            .ttft_ms
            .and_then(|ttft| phases.executor_offset_ms()?.checked_add(ttft))
            .filter(|ttft| *ttft <= duration_ms)
    } else {
        event.ttft_ms.map(|ttft| {
            duration_ms
                .saturating_sub(event.latency_ms)
                .saturating_add(ttft)
        })
    };
    routing.request_timing = Some(crate::scheduler::RequestTiming {
        duration_ms,
        ttft_ms,
        projection_only,
        waiting,
        phases: phases.filter(|_| routing.transport.is_some()),
    });
}

impl RequestUsageScope {
    pub(crate) fn finish(mut self, status: u16, streaming: bool) {
        if self.owned && !streaming {
            self.runtime
                .finish_request_usage(&self.request_id, status, false);
        }
        // A streaming UsageStream owns completion/cancellation from this point.
        self.owned = false;
    }
}

impl Drop for RequestUsageScope {
    fn drop(&mut self) {
        if self.owned {
            self.runtime
                .finish_request_usage(&self.request_id, 502, true);
        }
    }
}

#[cfg(test)]
mod tests;
