//! HTTP client-request attempt pipeline.
//!
//! `client` validates and admits a request; `request::execute` owns candidate
//! selection and retry state; `drive` runs one candidate through `prepare`,
//! `dispatch`, and either `completion` or `stream`. `failure` owns upstream
//! rejection handling and pre-output repairs. Responses continuation ownership
//! is shared from `gateway::continuation`; account-only calls use `account`.

use super::super::request::{RequestToolPolicy, ServiceTierPolicy};
use super::rejection::RejectedRequest;
use super::state::AttemptState;
use crate::runtime::AuthenticatedKey;
use crate::scheduler::rotation::SharedRequestBudget;
use crate::{GatewayRuntime, UsageTransport, WireApi};
use axum::http::{HeaderMap, HeaderValue};
use serde_json::Value;
use std::sync::Arc;

/// A transport handoff retains the original admission and pool choice.
pub(in crate::gateway) struct ReservedCandidate {
    pub(in crate::gateway) local_key_id: String,
    pub(in crate::gateway) model: String,
    pub(in crate::gateway) selection: crate::Selection,
    pub(in crate::gateway) lease: crate::runtime::CandidateLease,
}

pub(super) struct RequestExecution {
    pub(super) started: tokio::time::Instant,
    pub(super) ingress_timing: crate::runtime::RequestIngressTiming,
    pub(super) tool_policy: RequestToolPolicy,
    pub(super) runtime: Arc<GatewayRuntime>,
    pub(super) key: AuthenticatedKey,
    pub(super) request: Value,
    pub(super) service_tier_policy: ServiceTierPolicy,
    pub(super) requested_model: String,
    pub(super) resolved_model: String,
    pub(super) stream: bool,
    pub(super) request_id: String,
    pub(super) forwarded_headers: HeaderMap,
    pub(super) client_context_id: Option<String>,
    pub(super) explicit_dialog: bool,
    pub(super) prompt_affinity_key: Option<String>,
    pub(super) siwc_socket_context: Option<String>,
    pub(super) state: AttemptState,
    pub(super) client_wire_api: WireApi,
    pub(super) message_thread: Option<crate::protocol::message_threads::MessageThread>,
    pub(super) responses_lite: Option<HeaderValue>,
    pub(super) allow_previous_response_reset: bool,
    pub(super) budget: SharedRequestBudget,
    pub(super) transport: UsageTransport,
    pub(super) transport_fallback: Option<crate::usage::TransportFallbackReason>,
    pub(super) reserved_candidate: Option<ReservedCandidate>,
}

/// The same owned turn travels through preparation, retries and stream handoff.
struct RequestTurn {
    request: Value,
    request_id: String,
    requested_model: String,
    prompt_affinity_key: Option<String>,
}

struct HttpRequestContext<'a> {
    key: &'a AuthenticatedKey,
    resolved_model: &'a str,
    wire_api: WireApi,
    transport: UsageTransport,
    service_tier_policy: &'a ServiceTierPolicy,
    client_context_id: &'a Option<String>,
    explicit_dialog: bool,
}

impl HttpRequestContext<'_> {
    fn rejection<'a>(&'a self, turn: &'a RequestTurn, attempt: u16) -> RejectedRequest<'a> {
        RejectedRequest {
            request_id: &turn.request_id,
            attempt,
            local_key_id: &self.key.id,
            requested_model: &turn.requested_model,
            resolved_model: Some(self.resolved_model),
            client_context_id: self.client_context_id.as_deref(),
            wire_api: self.wire_api,
            transport: self.transport,
            service_tier: self.service_tier_policy.selected_tier(),
        }
    }
}

mod completion;
mod dispatch;
mod drive;
mod execute;
mod failure;
mod prelude;
mod prepare;
mod recovery;
mod selection;
mod stream;
mod translate;

pub(super) use execute::execute_request;
pub(super) use recovery::should_wait_for_candidate_availability;

#[cfg(test)]
mod tests;
