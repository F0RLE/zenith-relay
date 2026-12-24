use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::upstream_usage::UpstreamUsage;
use super::*;
use crate::gateway::terminal::settle_successful_attempt;
use crate::runtime::CandidateLease;
use axum::http::HeaderMap;
use serde_json::Value;

pub(super) struct StreamCompletionSettlement {
    pub(super) discovery_progress:
        Option<Arc<Mutex<super::basis_points::discovery::DiscoveryProgress>>>,
    pub(super) block_degraded_at_open: bool,
    // Keep the request-local comparison alive until terminal usage is emitted.
    pub(super) _cache_context_observation:
        Option<crate::runtime::cache_context::CacheContextObservation>,
    pub(super) upstream_usage: Option<Arc<Mutex<UpstreamUsage>>>,
    pub(super) lease: CandidateLease,
    pub(super) runtime: std::sync::Arc<crate::GatewayRuntime>,
    pub(super) candidate_id: String,
    pub(super) route: crate::runtime::ExecutorRoute,
    pub(super) model: String,
    pub(super) headers: HeaderMap,
    pub(super) prompt_affinity: Option<String>,
    pub(super) uses_response_affinity: bool,
    pub(super) native_response: Option<Arc<Mutex<Option<Value>>>>,
    pub(super) tool_call_capture: Option<Arc<Mutex<crate::gateway::request::ToolCallCapture>>>,
    pub(super) native_template: Value,
    pub(super) local_key: String,
    pub(super) store_native_interaction: bool,
}

impl StreamCompletionSettlement {
    pub(super) fn observe_interaction(&self, payload: &Value) {
        crate::gateway::continuation::interactions::bind_response(
            &self.runtime,
            &self.local_key,
            &self.route,
            self.store_native_interaction,
            payload,
            now_ms(),
        );
    }

    pub(super) fn discovery_expected_model(&self) -> Option<&str> {
        (self.block_degraded_at_open || self.runtime.block_degraded_routes_enabled())
            .then_some(self.route.source_model.as_str())
    }

    pub(super) fn settle(
        &self,
        event: &mut crate::UsageEvent,
        response_id: Option<&str>,
        mut hint: crate::gateway::errors::RateLimitBodyHint,
    ) {
        if let Some(capture) = &self.upstream_usage {
            let capture = crate::poison::mutex(capture);
            capture.apply_to(event);
            capture.apply_failure(event, &mut hint);
        }
        let mut discovery_headers = None;
        if let Some(progress) = &self.discovery_progress {
            let progress = crate::poison::mutex(progress);
            event.attempt = u16::from(progress.budget.dispatches());
            event
                .tool_use
                .basis_points_catalog
                .clone_from(&progress.tool_use.basis_points_catalog);
            event
                .tool_use
                .upstream_context
                .clone_from(&progress.tool_use.upstream_context);
            event.tool_use.forwarded_tool_count = progress.tool_use.forwarded_tool_count;
            event.tool_use.forwarded_schema_bytes = progress.tool_use.forwarded_schema_bytes;
            if let Some(transport) = event
                .routing
                .as_mut()
                .and_then(|routing| routing.transport.as_mut())
            {
                if let Some(observation) = &progress.siwc_transport {
                    observation.observe(transport);
                }
                transport
                    .request_payload
                    .clone_from(&progress.request_payload);
            }
            discovery_headers.clone_from(&progress.headers);
            // Canonical client errors omit the original provider's retry fields.
            hint.merge_retry_clocks(&progress.cooldown_hint);
            hint.global |= progress.cooldown_hint.global;
            if let Some(details) = &progress.upstream_error {
                event.upstream_error = Some(details.clone());
            }
        }
        if self.route.client_wire_api == crate::WireApi::Gemini
            && self.route.adapter.is_passthrough()
            && event.error_category.as_deref() == Some(error_codes::RESPONSE_INCOMPLETE)
            && let Some(shared) = &self.native_response
            && let Some(response) = crate::poison::mutex(shared).take()
        {
            crate::gateway::continuation::gemini::bind_response(
                &self.runtime,
                &self.local_key,
                &self.route,
                &self.native_template,
                &response,
                now_ms(),
            );
        }
        if self.route.message_thread.is_some()
            && let Some(id) = response_id
        {
            self.runtime
                .bind_message_thread_response(&self.route, id, now_ms());
        }
        let mut timing = event
            .tool_use
            .client_context
            .as_ref()
            .map(|_| crate::usage::StreamSettlementDiagnostics::default());
        let start = timing.as_ref().map(|_| Instant::now());
        if event.success {
            settle_successful_attempt(&self.lease, event);
        } else {
            // This callback belongs to an already returned response body.
            // A terminal failure may affect health, but can never replay it.
            let health = if event.error_category.as_deref().is_some_and(|category| {
                matches!(
                    category,
                    error_codes::UPSTREAM_SERVER_ERROR
                        | error_codes::UPSTREAM_OVERLOADED
                        | error_codes::UPSTREAM_UNAVAILABLE
                )
            }) {
                crate::scheduler::rotation::HealthObservation::CountableTransient {
                    provider_not_before_ms: None,
                }
            } else {
                crate::scheduler::rotation::HealthObservation::Unknown
            };
            let now = std::time::SystemTime::now();
            let cooldown = event.error_category.as_deref().and_then(|category| {
                failure_cooldown(CooldownInput {
                    runtime: &self.runtime,
                    candidate_id: &self.candidate_id,
                    model: &self.model,
                    status: StatusCode::from_u16(event.http_status)
                        .unwrap_or(StatusCode::BAD_GATEWAY),
                    category,
                    headers: discovery_headers.as_ref().unwrap_or(&self.headers),
                    hint,
                    now,
                })
            });
            self.runtime.settle_rotation_failure(
                &self.lease,
                crate::scheduler::rotation::AttemptObservation {
                    execution: crate::scheduler::rotation::ExecutionObservation::committed(),
                    health,
                },
                cooldown,
                hint.shared_bucket,
                crate::unix_time_ms_at(now),
            );
        }
        if let (Some(stats), Some(start)) = (&mut timing, start) {
            stats.rotation_ms = start.elapsed().as_millis() as u64;
        }
        // A response is healthy only after the upstream has emitted its
        // successful terminal event. An incomplete response may have
        // delivered bytes to the client, but it must not warm affinity or
        // reset the selected slot's failure state.
        if event.success {
            let started = timing.as_ref().map(|_| Instant::now());
            let calls = self
                .tool_call_capture
                .as_ref()
                .map(|capture| std::mem::take(&mut *crate::poison::mutex(capture)))
                .unwrap_or_default();
            let native = self
                .native_response
                .as_ref()
                .and_then(|shared| crate::poison::mutex(shared).take());
            let capture_ms = started.map(|start| start.elapsed().as_millis() as u64);
            let persistence = self.runtime.prepare_stream_affinity(
                self.prompt_affinity.as_deref(),
                &self.lease,
                now_ms(),
                timing.as_mut(),
            );
            let started = capture_ms.map(|_| Instant::now());
            // Sparse terminals can omit streamed calls; legacy IDs can also
            // appear only in the native body. Bind their union exactly once.
            self.runtime.bind_turn_affinity(
                &self.local_key,
                calls
                    .ids()
                    .chain(native.iter().flat_map(response_tool_call_ids)),
                response_id.filter(|_| self.uses_response_affinity),
                &self.route,
                now_ms(),
                Some(persistence),
            );
            if let Some(stats) = &mut timing {
                stats.route_affinity_ms = started
                    .zip(capture_ms)
                    .map(|(start, capture)| capture + start.elapsed().as_millis() as u64);
            }
            if let Some(native_response_payload) = native {
                let started = timing.as_ref().map(|_| Instant::now());
                let pressure = self.runtime.capture_native_replay_for_route(
                    &self.local_key,
                    &self.route,
                    &self.native_template,
                    &self.model,
                    &native_response_payload,
                    now_ms(),
                );
                if let Some(stats) = &mut timing {
                    stats.native_replay_pressure = pressure;
                    stats.native_replay_ms =
                        started.map(|start| start.elapsed().as_millis() as u64);
                }
            }
        } else if event
            .error_category
            .as_deref()
            .is_some_and(failure_category_requires_cooldown)
        {
            let failure_state =
                current_failure_state(&self.runtime, &self.candidate_id, &self.model);
            apply_failure_state(event, failure_state);
        }
        if let Some(transport) = event.routing.as_mut().and_then(|r| r.transport.as_mut()) {
            transport.stream_settlement = timing.map(Box::new);
        }
    }
}
