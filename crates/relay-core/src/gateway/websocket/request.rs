use super::{ExecutorRoute, GatewayFailure, WEBSOCKET_PROTOCOLS, request_scope};
use crate::error_codes;
use crate::gateway::continuation::ContinuationOwnership;
use crate::gateway::execution::rejection::RejectedRequest;
use crate::gateway::request::{ClientRequestIdentity, RequestToolPolicy, ServiceTierPolicy};
use crate::runtime::{AdmissionRoute, AuthenticatedKey, CodexBackgroundTask};
use crate::scheduler::rotation::SharedRequestBudget;
use crate::usage::ReasoningEffortDiagnostics;
use crate::{DefaultServiceTier, GatewayRuntime, ToolUseDiagnostics, WireApi};
use axum::http::HeaderMap;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::time::Instant;

mod continuation;
mod envelope;
mod parse;
pub(super) use envelope::RequestEnvelope;

#[derive(Clone)]
pub(super) struct WebsocketAuthorization {
    pub(super) candidate_id: String,
    pub(super) credential_fingerprint: [u8; 32],
    pub(super) incarnation: crate::runtime::AuthorizationIncarnation,
}

pub(super) struct PreparedPayload {
    pub(super) payload: String,
    pub(super) reasoning_effort: ReasoningEffortDiagnostics,
    pub(super) tool_use: ToolUseDiagnostics,
    pub(super) native_search_declared: Option<bool>,
}

pub(super) struct ClientRequest {
    local_key_id: String,
    pub(super) upstream_protocol: crate::UpstreamProtocolPolicy,
    pub(super) tool_policy: RequestToolPolicy,
    pub(super) request_id: String,
    pub(super) budget: SharedRequestBudget,
    // WebSocket envelope fields are kept separately from the request body.
    request_body: Value,
    pub(super) requested_model: String,
    pub(super) resolved_model: String,
    pub(super) stream_id: Option<String>,
    pub(super) responses_lite: bool,
    pub(in crate::gateway::websocket) service_tier_policy: ServiceTierPolicy,
    pub(super) ownership: ContinuationOwnership,
    pub(super) prompt_affinity_key: Option<String>,
    pub(super) client_identity: ClientRequestIdentity,
    pub(super) background_kind: Option<CodexBackgroundTask>,
    pub(super) websocket_authorization: Option<WebsocketAuthorization>,
}

impl ClientRequest {
    pub(super) fn admission_route<'a>(
        &'a self,
        key: &'a AuthenticatedKey,
        tried: &'a HashSet<String>,
    ) -> AdmissionRoute<'a> {
        AdmissionRoute::text(
            key,
            &self.resolved_model,
            WEBSOCKET_PROTOCOLS,
            tried,
            self.ownership.affinity_key.as_deref(),
        )
    }

    pub(super) fn key_snapshot(
        &self,
        key: &crate::runtime::AuthenticatedKey,
    ) -> crate::runtime::AuthenticatedKey {
        let mut key = key.clone();
        key.upstream_protocol = self.upstream_protocol;
        key
    }

    pub(super) fn websocket_reauth(
        &self,
        candidate_id: &str,
        prepared: &crate::runtime::PreparedAuthorization,
    ) -> bool {
        self.websocket_authorization
            .as_ref()
            .is_some_and(|previous| {
                previous.candidate_id == candidate_id
                    && (previous.credential_fingerprint != prepared.credential_fingerprint()
                        || previous.incarnation != prepared.incarnation())
            })
    }

    pub(super) fn observe_websocket_authorization(
        &mut self,
        candidate_id: &str,
        prepared: &crate::runtime::PreparedAuthorization,
    ) {
        self.websocket_authorization = Some(WebsocketAuthorization {
            candidate_id: candidate_id.to_owned(),
            credential_fingerprint: prepared.credential_fingerprint(),
            incarnation: prepared.incarnation(),
        });
    }

    pub(super) fn account_retained_input(&mut self) {
        crate::gateway::request_body::account_for_work(&mut self.budget, &self.request_body);
    }

    pub(super) fn apply_service_tier(&mut self) {
        self.service_tier_policy.prepare_for_candidate(
            &mut self.request_body,
            self.service_tier_policy.selected_tier(),
            WireApi::Responses,
        );
    }

    pub(super) fn service_tier(&self) -> DefaultServiceTier {
        self.service_tier_policy.effective_tier(
            &self.request_body,
            self.service_tier_policy.selected_tier(),
            WireApi::Responses,
        )
    }

    pub(super) fn service_tier_exclusions(
        &self,
        runtime: &GatewayRuntime,
        key: &crate::runtime::AuthenticatedKey,
    ) -> Result<HashSet<String>, GatewayFailure> {
        self.compatible_routes(runtime, key)
            .map(|(excluded, _)| excluded)
    }

    pub(super) fn compatible_routes(
        &self,
        runtime: &GatewayRuntime,
        key: &crate::runtime::AuthenticatedKey,
    ) -> Result<(HashSet<String>, BTreeMap<String, ExecutorRoute>), GatewayFailure> {
        use crate::gateway::execution::compatibility::{
            RouteCompatibility, compatible_request_routes,
        };
        let key = self.key_snapshot(key);
        let (excluded, admitted, error) = compatible_request_routes(
            RouteCompatibility {
                runtime,
                key: &key,
                model: &self.resolved_model,
                client: WireApi::Responses,
                request: &self.request_body,
                dialog: self
                    .client_identity
                    .context_id
                    .as_deref()
                    .filter(|_| self.client_identity.explicit_dialog),
                message_thread: None,
                stream: true,
                tier_policy: &self.service_tier_policy,
                now_ms: crate::unix_time_ms(),
            },
            &self.budget,
        );
        if admitted.is_empty()
            && let Some(error) = error.filter(|error| {
                !(self.has_previous_response_id()
                    && error.code() == error_codes::ADAPTER_CONTINUATION_MISMATCH)
            })
        {
            return Err(self.reject_adapter_request(runtime, error));
        }
        Ok((excluded, admitted))
    }

    fn reject_adapter_request(
        &self,
        runtime: &GatewayRuntime,
        error: crate::AdapterError,
    ) -> GatewayFailure {
        let started = self
            .budget
            .websocket_ingress()
            .map_or_else(Instant::now, |received| received.into_std());
        RejectedRequest {
            request_id: &self.request_id,
            attempt: 0,
            local_key_id: &self.local_key_id,
            requested_model: &self.requested_model,
            resolved_model: Some(&self.resolved_model),
            client_context_id: self.client_identity.context_id.as_deref(),
            wire_api: WireApi::Responses,
            transport: crate::UsageTransport::Websocket,
            service_tier: self.service_tier(),
        }
        .record_adapter(runtime, &error, started);
        GatewayFailure::adapter(error)
    }

    #[cfg(test)]
    pub(super) fn payload_for(&self, route: &ExecutorRoute) -> Result<String, GatewayFailure> {
        let (routed_request, _) = self.routed_value_for(route)?;
        serde_json::to_string(&routed_request)
            .map_err(|_| GatewayFailure::invalid_request("request could not be serialized"))
    }

    pub(super) fn observed_payload_for(
        &self,
        runtime: &GatewayRuntime,
        route: &mut ExecutorRoute,
        client_headers: &HeaderMap,
        prepared: &crate::runtime::PreparedAuthorization,
    ) -> Result<PreparedPayload, GatewayFailure> {
        runtime
            .validate_continuation_route(
                route,
                &self.local_key_id,
                &self.request_body,
                crate::unix_time_ms(),
            )
            // No in-flight usage event exists until response.create is sent.
            // Record this final guard failure here, like admission rejection.
            .map_err(|error| self.reject_adapter_request(runtime, error))?;
        if !GatewayRuntime::route_supports_service_tier(route, self.service_tier()) {
            return Err(GatewayFailure::unsupported_service_tier());
        }
        let (mut routed_request, mut tool_use) = self.routed_value_for(route)?;
        runtime.apply_request_timezone(&route.candidate_id, &mut routed_request);
        let turn_scope = request_scope(
            &self.local_key_id,
            client_headers,
            route.account_id.as_deref(),
            &route.source_model,
            route.upstream_url.as_str(),
        );
        runtime.guard_codex_payload(&mut routed_request, turn_scope.as_ref(), prepared);
        let reasoning_effort = ReasoningEffortDiagnostics::from_bodies(
            &self.request_body,
            &routed_request,
            WireApi::Responses,
            WireApi::Responses,
        );
        self.tool_policy
            .observe_cache_context(runtime, route, &mut routed_request);
        let payload = serde_json::to_string(&routed_request)
            .map_err(|_| GatewayFailure::invalid_request("request could not be serialized"))?;
        route.observe_websocket_payload(&payload);
        tool_use.capture_upstream_context(&routed_request);
        Ok(PreparedPayload {
            payload,
            reasoning_effort,
            tool_use,
            native_search_declared: native_search_declared(route, &routed_request),
        })
    }

    pub(super) fn native_search_declared_for(&self, route: &ExecutorRoute) -> Option<bool> {
        native_search_declared(route, &self.request_body)
    }

    fn routed_value_for(
        &self,
        route: &ExecutorRoute,
    ) -> Result<(Value, ToolUseDiagnostics), GatewayFailure> {
        if route.account_id.is_some()
            && route.account_transport == crate::runtime::AccountTransport::NativeResponses
            && self.responses_lite
        {
            crate::gateway::request::validate_responses_lite_parallel_tool_calls(
                self.request_body.get("parallel_tool_calls"),
                true,
            )
            .map_err(GatewayFailure::invalid_request)?;
        }
        let routed_request = self.request_for_route(route);
        let adjusted = route.profile_request(&routed_request).map_err(|_| {
            GatewayFailure::invalid_request(
                "Model rule does not support the requested tool or reasoning mode",
            )
        })?;
        let filtered = crate::gateway::request::profile::filtered_count(&routed_request, &adjusted);
        let routed_request = match adjusted {
            std::borrow::Cow::Owned(value) => value,
            std::borrow::Cow::Borrowed(_) => routed_request,
        };
        let mut policy = self.tool_policy.clone();
        policy.capture_forwarded_catalog(&routed_request);
        policy.diagnostics.filtered_tool_count = filtered;
        Ok((routed_request, policy.diagnostics))
    }

    pub(super) fn take_http_body(&mut self) -> Map<String, Value> {
        let Value::Object(mut request_object) = self.request_body.take() else {
            unreachable!("request object was validated before routing");
        };
        request_object.insert("stream".to_string(), Value::Bool(true));
        request_object
    }

    pub(super) fn reasoning_effort_for(&self, route: &ExecutorRoute) -> ReasoningEffortDiagnostics {
        ReasoningEffortDiagnostics::from_bodies(
            &self.request_body,
            &self.request_for_route(route),
            WireApi::Responses,
            WireApi::Responses,
        )
    }

    fn request_for_route(&self, route: &ExecutorRoute) -> Value {
        let mut routed_request = self.request_body.clone();
        let routed_object = routed_request
            .as_object_mut()
            .expect("request object was validated before routing");
        routed_object.insert(
            "type".to_string(),
            Value::String("response.create".to_string()),
        );
        if let Some(stream_id) = &self.stream_id {
            routed_object.insert("stream_id".to_string(), Value::String(stream_id.clone()));
        }
        routed_object.insert(
            "model".to_string(),
            Value::String(route.source_model.clone()),
        );
        let responses_lite = self.responses_lite;
        if route.account_id.is_some()
            && route.account_transport == crate::runtime::AccountTransport::NativeResponses
        {
            crate::gateway::request::normalize_account_request(routed_object, responses_lite);
            crate::gateway::request::apply_account_prompt_cache_key(
                routed_object,
                &self.local_key_id,
                &self.resolved_model,
                self.client_identity.context_id.as_deref(),
            );
        }
        routed_request
    }

    pub(super) fn tool_use_for(&self, route: &ExecutorRoute) -> ToolUseDiagnostics {
        self.routed_value_for(route)
            .map(|(_, diagnostics)| diagnostics)
            .unwrap_or_else(|_| self.tool_policy.diagnostics.clone())
    }
}

fn native_search_declared(route: &ExecutorRoute, request: &Value) -> Option<bool> {
    (route.account_id.is_some()
        && route.account_transport == crate::runtime::AccountTransport::NativeResponses)
        .then(|| declares_hosted_search(request))
}

fn declares_hosted_search(request: &Value) -> bool {
    let tools_declare_search = |tools: &Value| {
        tools.as_array().is_some_and(|tools| {
            tools.iter().any(|tool| {
                tool.get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|kind| {
                        kind == "web_search" || kind.starts_with("web_search_preview")
                    })
            })
        })
    };
    if let Some(tools) = request.get("tools").filter(|tools| !tools.is_null()) {
        return tools_declare_search(tools);
    }
    request
        .get("input")
        .and_then(Value::as_array)
        .is_some_and(|input| {
            input.iter().any(|item| {
                matches!(
                    item.get("type").and_then(Value::as_str),
                    Some("additional_tools" | "tool_search_output")
                ) && item.get("tools").is_some_and(tools_declare_search)
            })
        })
}

#[cfg(test)]
mod search_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hosted_search_uses_current_declarations_including_native_discovery() {
        for request in [
            json!({"tools":[{"type":"web_search"}]}),
            json!({"tools":[{"type":"web_search_preview"}]}),
            json!({"tools":[{"type":"web_search_preview_2025_03_11"}]}),
            json!({"input":[{"type":"additional_tools","tools":[{"type":"web_search"}]}]}),
            json!({"input":[{"type":"tool_search_output","tools":[{"type":"web_search"}]}]}),
        ] {
            assert!(declares_hosted_search(&request), "{request}");
        }
        for request in [
            json!({}),
            json!({"tools":[{"type":"function","name":"web_search"}]}),
            json!({"tools":[{"type":"tool_search"}]}),
            json!({"input":[{"type":"web_search_call"}]}),
            json!({"input":[{"role":"assistant","content":"web_search"}]}),
            json!({"tools":[],"input":[{"type":"additional_tools","tools":[{"type":"web_search"}]}]}),
            json!({"tools":[{"type":"function","name":"lookup"}],"input":[{"type":"tool_search_output","tools":[{"type":"web_search"}]}]}),
        ] {
            assert!(!declares_hosted_search(&request), "{request}");
        }
    }
}
