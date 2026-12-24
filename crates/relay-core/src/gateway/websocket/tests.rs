use super::events::websocket_retry_headers;
use super::{
    ClientRequest, GatewayFailure, RELAY_ERROR_ORIGIN_HEADER, RELAY_UPSTREAM_ORIGIN_HEADER,
    TerminalOutcome, WEBSOCKET_PROTOCOLS, fallback_event_message, fallback_response_origin,
    incomplete_requires_cooldown, visible_output_payload,
};
use crate::{
    ErrorOrigin, GatewayRuntime, GatewayRuntimeOptions, LocalGatewayKey, ProviderSource,
    RuntimeLocalKey, RuntimeSource, WireApi,
};
use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode};
use serde_json::Value;
use std::sync::Arc;

mod agent_messages;
mod client_requests;
mod frame_contract;
mod initial_request;
mod upstream_protocol;

#[test]
fn degraded_route_policy_projects_the_same_error_for_http_and_websocket() {
    use crate::error_codes::{UPSTREAM_MODEL_NOT_FOUND, UPSTREAM_ROUTE_DEGRADED};
    use crate::gateway::errors::{AttemptFailure, apply_degraded_route_policy};

    let runtime = runtime();
    for blocked in [true, false] {
        runtime.set_block_degraded_routes_enabled(blocked);
        let mut http = AttemptFailure::classified_with_hint(
            StatusCode::NOT_FOUND,
            UPSTREAM_ROUTE_DEGRADED,
            Default::default(),
        );
        http.message = "synthetic upstream detail";
        let execution = http.execution;
        apply_degraded_route_policy(&runtime, &mut http);

        let mut socket = GatewayFailure::classified(
            StatusCode::NOT_FOUND,
            UPSTREAM_ROUTE_DEGRADED,
            ErrorOrigin::Account,
        );
        socket.message = "synthetic upstream detail";
        let socket = socket.apply_degraded_route_policy(&runtime);
        assert_eq!(
            (socket.status, socket.category, socket.message),
            (http.status, http.category, http.message)
        );
        assert_eq!(
            (http.status, http.category, http.message),
            if blocked {
                (
                    StatusCode::NOT_FOUND,
                    UPSTREAM_ROUTE_DEGRADED,
                    "synthetic upstream detail",
                )
            } else {
                (
                    StatusCode::NOT_FOUND,
                    UPSTREAM_MODEL_NOT_FOUND,
                    "The model is unavailable. Check its ID and access in the source catalog.",
                )
            }
        );
        assert_eq!(http.execution, execution);
        assert_eq!(socket.origin, ErrorOrigin::Account);
    }
}

fn runtime() -> GatewayRuntime {
    runtime_with_events(Arc::new(|_| {}))
}

fn runtime_with_events(events: Arc<dyn Fn(crate::UsageEvent) + Send + Sync>) -> GatewayRuntime {
    runtime_with_source("https://example.test/v1", events)
}

pub(super) fn runtime_with_source(
    base_url: &str,
    events: Arc<dyn Fn(crate::UsageEvent) + Send + Sync>,
) -> GatewayRuntime {
    GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(ProviderSource {
            id: "source".into(),
            name: "source".into(),
            base_url: base_url.into(),
            api_key: "upstream-secret".into(),
            wire_api: WireApi::Responses,
            models: vec!["upstream-model".into()],
            proxy_url: None,
        })],
        vec![RuntimeLocalKey {
            key: LocalGatewayKey {
                id: "key".into(),
                secret: "local-secret".into(),
            },
            enabled: true,
            source_ids: None,
            allowed_models: Vec::new(),
            excluded_models: Vec::new(),
            model_prefix: Some("relay".into()),
        }],
        GatewayRuntimeOptions {
            diagnostics_enabled: || true,
            ..Default::default()
        },
        events,
    )
    .unwrap()
}
