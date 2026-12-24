use super::*;
use crate::protocol::SourceAdapter;
use crate::{
    GatewayRuntime, GatewayRuntimeOptions, LocalGatewayKey, ProviderSource, RuntimeLocalKey,
    RuntimeSource, WireApi,
};
use axum::http::header::CONTENT_TYPE;
use serde_json::json;
use std::sync::Arc;

fn route() -> ExecutorRoute {
    let runtime = GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(ProviderSource {
            id: "synthetic-source".into(),
            name: "Synthetic".into(),
            base_url: "https://provider.invalid/v1".into(),
            api_key: "synthetic-secret".into(),
            wire_api: WireApi::Responses,
            models: vec!["synthetic-model".into()],
            proxy_url: None,
        })],
        vec![RuntimeLocalKey::unrestricted(LocalGatewayKey {
            id: "synthetic-key".into(),
            secret: "synthetic-local".into(),
        })],
        GatewayRuntimeOptions {
            diagnostics_enabled: || true,
            ..Default::default()
        },
        Arc::new(|_| {}),
    )
    .unwrap();
    let key = runtime
        .authenticate(Some(&axum::http::HeaderValue::from_static(
            "Bearer synthetic-local",
        )))
        .unwrap();
    let mut route = runtime
        .executor_route(
            "synthetic-source",
            "synthetic-model",
            &key.scope_snapshot(),
            &WireApi::ALL,
            false,
        )
        .unwrap();
    route.attempt.routing = Some(
        serde_json::from_value(json!({
            "reason":"only_eligible","eligibleCandidates":1,"quotaRemainingBasisPoints":null,
            "inFlightBefore":0,"dispatchesBefore":0
        }))
        .unwrap(),
    );
    route
}

fn observed_transport(route: &ExecutorRoute) -> &TransportDiagnostics {
    route.attempt.transport().expect("observed dispatch")
}

#[test]
fn http_rate_headers_are_only_diagnostics_for_direct_api_attempts() {
    let mut route = route();
    route.upstream_url = "https://api.openai.com/v1/responses".parse().unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-ratelimit-limit-tokens", "100".parse().unwrap());
    headers.insert("x-ratelimit-remaining-tokens", "0".parse().unwrap());
    for (account, status, observed) in [
        (false, 200, true),
        (false, 429, true),
        (false, 403, false),
        (true, 200, false),
    ] {
        route.account_id = account.then(|| "synthetic".to_owned());
        route.observe_http_dispatch(None);
        route.attempt.transport_mut().unwrap().upstream_http_status = Some(status);
        route.observe_http_response(&headers, 1);
        let limits = observed_transport(&route).response_rate_limits.as_ref();
        assert_eq!(limits.map(|v| v.reports_zero()), observed.then_some(true));
        let routing = route.attempt.routing.as_ref().unwrap();
        assert!(routing.quota_origin.is_none() && routing.quota_remaining_basis_points.is_none());
    }
    route.account_id = None;
    route.observe_websocket_dispatch(None);
    route.observe_http_response(&headers, 1);
    assert!(observed_transport(&route).response_rate_limits.is_none());
}

#[test]
fn native_converted_and_bps_paths_keep_ingress_and_missing_measurements_separate() {
    let mut route = route();
    assert!(route.attempt.transport().is_none());
    for client in [UsageTransport::Http, UsageTransport::Websocket] {
        route.attempt.client_transport = client;
        for (account, adapter, mode, fallback) in [
            (
                AccountTransport::NativeResponses,
                SourceAdapter::Native,
                TransportMode::Native,
                TransportFallbackReason::WebsocketUnavailable,
            ),
            (
                AccountTransport::NativeResponses,
                SourceAdapter::ResponsesToMessages,
                TransportMode::ProtocolConversion,
                TransportFallbackReason::ProtocolConversion,
            ),
            (
                AccountTransport::ExcelBasisPoints,
                SourceAdapter::Native,
                TransportMode::BasisPoints,
                TransportFallbackReason::BasisPointsHttp,
            ),
        ] {
            route.account_transport = account;
            route.adapter = adapter;
            route.observe_http_dispatch(Some(TransportFallbackReason::WebsocketUnavailable));
            let actual = observed_transport(&route);
            assert_eq!(actual.upstream, UsageTransport::Http);
            assert_eq!(actual.mode, mode);
            assert_eq!(
                actual.fallback_reason,
                (client == UsageTransport::Websocket).then_some(fallback)
            );
            assert_eq!(actual.handshake_ms, None);
            assert_eq!(actual.response_format, None);
            assert_eq!(route.attempt.client_transport, client);
        }
    }
    route.observe_websocket_handshake(12, true, false);
    let actual = observed_transport(&route);
    assert_eq!(actual.handshake_ms, Some(12));
    assert_eq!(actual.connection_reused, Some(false));
    assert_eq!(actual.reauth, Some(false));
    route.observe_websocket_handshake(15, false, true);
    let failed = observed_transport(&route);
    assert_eq!(failed.reauth, Some(true));
    assert_eq!(failed.handshake_ms, Some(15));
    assert_eq!(failed.response_format, None);
    route.observe_websocket_handshake(16, true, true);
    let actual = observed_transport(&route);
    assert_eq!(
        actual.response_format,
        Some(TransportResponseFormat::WebsocketFrames)
    );
    route.observe_websocket_reuse();
    let reused = observed_transport(&route);
    assert_eq!(reused.reauth, None);
    assert_eq!(reused.connection_reused, Some(true));
    assert_eq!(reused.handshake_ms, None);
    route.observe_http_dispatch(None);
    let actual = observed_transport(&route);
    assert_eq!(actual.response_format, None);
    assert_eq!(actual.handshake_ms, None);
    assert_eq!(actual.connection_reused, None);
    assert_eq!(actual.reauth, None);
}

#[test]
fn websocket_timing_does_not_leak_across_reused_or_unknown_connections() {
    let mut route = route();
    let mut timing = json!({"type":"responsesapi.websocket_timing",
            "timing_metrics":{"engine_service_total_ms":42}});
    route.observe_websocket_handshake(12, true, false);
    let transport = route.attempt.transport_mut().unwrap();
    transport.observe_codex_server_timing(&timing, Some("first"));
    assert!(transport.codex_server_timing.is_some());

    // This is the same reset used by the bridge before its second dispatch.
    route.observe_websocket_reuse();
    let transport = route.attempt.transport_mut().unwrap();
    assert!(transport.codex_server_timing.is_none());
    transport.observe_codex_server_timing(&timing, Some("second"));
    assert!(transport.codex_server_timing.is_none());
    timing["response_id"] = json!("first");
    transport.observe_codex_server_timing(&timing, Some("second"));
    assert!(transport.codex_server_timing.is_none());
    timing["response_id"] = json!("second");
    transport.observe_codex_server_timing(&timing, Some("second"));
    assert!(transport.codex_server_timing.is_some());

    transport.codex_server_timing = None;
    transport.connection_reused = None;
    timing.as_object_mut().unwrap().remove("response_id");
    transport.observe_codex_server_timing(&timing, Some("third"));
    assert!(transport.codex_server_timing.is_none());
}

#[test]
fn response_format_uses_actual_media_type_not_client_stream_flag() {
    let mut headers = HeaderMap::new();
    for (content_type, expected) in [
        (
            "Text/Event-Stream; charset=utf-8",
            Some(TransportResponseFormat::Sse),
        ),
        (
            "application/problem+json",
            Some(TransportResponseFormat::Json),
        ),
        (
            "application/json; charset=utf-8",
            Some(TransportResponseFormat::Json),
        ),
        ("text/event-stream-foo", None),
        ("text/html", None),
    ] {
        headers.insert(CONTENT_TYPE, content_type.parse().unwrap());
        assert_eq!(response_format(&headers), expected);
    }
}

#[test]
fn http_header_timing_keeps_first_observation_and_resets_on_new_dispatch() {
    let mut route = route();
    route.observe_http_dispatch(None);
    let headers = HeaderMap::new();
    route.observe_http_response(&headers, 0);
    route.observe_http_response(&headers, 55);
    let transport = observed_transport(&route);
    assert_eq!(transport.response_headers_ms, Some(0));
    route.observe_http_dispatch(None);
    let transport = observed_transport(&route);
    assert_eq!(transport.response_headers_ms, None);
    route.observe_websocket_dispatch(None);
    let transport = observed_transport(&route);
    assert_eq!(transport.response_headers_ms, None);
}

#[test]
fn stage_timings_preserve_missing_zero_and_reset_between_attempts() {
    let legacy = json!({"upstream":"http", "mode":"basis_points"});
    let decoded: TransportDiagnostics = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(decoded).unwrap(),
        json!({"upstream":"http", "mode":"bps"})
    );
    let mut route = route();
    route.observe_http_dispatch(None);
    let preparation = RequestPreparationDiagnostics {
        conversion: None,
        native_replay: None,
        siwc_output_limit_omitted: None,
        siwc_summary: None,
        body_ms: Some(0),
        schema_validation_ms: Some(0),
        catalog_ms: Some(0),
        cache_context_ms: Some(0),
        serialization_ms: Some(0),
        attachments_ms: Some(0),
        attachments: None,
        context_accounting_ms: None,
    };
    route.observe_request_preparation(0, preparation.clone());
    route.observe_request_preparation(42, RequestPreparationDiagnostics::default());
    let transport = route.attempt.transport_mut().unwrap();
    assert_eq!(transport.request_preparation_ms, Some(0));
    assert_eq!(transport.request_preparation.as_ref(), Some(&preparation));
    transport.upstream_response_ms = Some(0);
    transport.client_first_output_ms = Some(0);
    transport.client_response_ready_ms = Some(0);
    transport.stream_settlement_ms = Some(0);
    let encoded = serde_json::to_value(&*transport).unwrap();
    for field in [
        "requestPreparationMs",
        "upstreamResponseMs",
        "clientFirstOutputMs",
        "clientResponseReadyMs",
        "streamSettlementMs",
    ] {
        assert_eq!(encoded[field], 0);
    }
    assert_eq!(
        encoded["requestPreparation"],
        json!({
            "bodyMs":0, "schemaValidationMs":0, "catalogMs":0, "cacheContextMs":0,
            "serializationMs":0, "attachmentsMs":0
        })
    );
    assert_eq!(
        serde_json::from_value::<TransportDiagnostics>(encoded).unwrap(),
        *transport
    );
    route.observe_http_dispatch(None);
    let transport = observed_transport(&route);
    assert_eq!(transport.request_preparation_ms, None);
    assert_eq!(transport.request_preparation, None);
    assert_eq!(transport.upstream_response_ms, None);
    assert_eq!(transport.client_first_output_ms, None);
    assert_eq!(transport.client_response_ready_ms, None);
    assert_eq!(transport.stream_settlement_ms, None);
    let partial: RequestPreparationDiagnostics =
        serde_json::from_value(json!({"bodyMs": 0})).unwrap();
    assert_eq!(serde_json::to_value(partial).unwrap(), json!({"bodyMs": 0}));
}

#[test]
fn session_contention_diagnostics_preserve_historical_records() {
    for reason in [
        "session_unavailable",
        "session_wait_timeout",
        "parallel_extraction",
        "session_capacity_exceeded",
    ] {
        let value = json!({
            "upstream":"websocket", "mode":"native",
            "connectionResetReason":reason
        });
        let decoded: TransportDiagnostics = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(decoded.session_wait_ms, None);
        assert_eq!(serde_json::to_value(decoded).unwrap(), value);
    }
}

#[test]
fn siwc_socket_diagnostics_do_not_report_synthetic_http_headers() {
    let mut route = route();
    route.observe_http_dispatch(None);
    route.observe_request_preparation(9, RequestPreparationDiagnostics::default());
    let mut response: reqwest::Response = axum::http::Response::builder()
        .status(200)
        .header(CONTENT_TYPE, "text/event-stream")
        .body("")
        .unwrap()
        .into();
    response
        .extensions_mut()
        .insert(crate::runtime::siwc_socket::SocketDiagnostics {
            reused: true,
            handshake_ms: None,
            session_wait_ms: Some(75),
            reset_reason: None,
            timing: Some(Arc::new(
                SocketTiming {
                    terminal_ms: 12,
                    reads: WebsocketReadDiagnostics {
                        event_count: 2,
                        ..Default::default()
                    },
                }
                .into(),
            )),
        });
    route.account_token_generation = Some(9);
    let mut upstream = AuthorizedResponse {
        response,
        account_token_generation: None,
        authorization_incarnation: crate::runtime::AuthorizationIncarnation::Source,
    };
    route.observe_authorized_response(&upstream, 15);
    assert_eq!(route.account_token_generation, None);
    let transport = observed_transport(&route);
    assert_eq!(transport.upstream, UsageTransport::Websocket);
    assert_eq!(
        transport.response_format,
        Some(TransportResponseFormat::WebsocketFrames)
    );
    assert_eq!(transport.connection_reused, Some(true));
    assert_eq!(transport.session_wait_ms, Some(75));
    assert_eq!(transport.websocket_send_to_terminal_ms, Some(12));
    let encoded = serde_json::to_value(transport).unwrap();
    assert_eq!(encoded["websocketReads"]["eventCount"], 2);
    assert!(encoded["websocketReads"].get("firstTextMs").is_none());
    let decoded: TransportDiagnostics = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded.websocket_reads, transport.websocket_reads);
    assert_eq!(transport.http_version, None);
    assert_eq!(transport.upstream_http_status, None);
    assert_eq!(transport.response_headers_ms, None);
    assert_eq!(transport.request_preparation_ms, Some(9));
    upstream
        .response
        .extensions_mut()
        .remove::<crate::runtime::siwc_socket::SocketDiagnostics>();
    route.observe_authorized_response(&upstream, 20);
    let transport = observed_transport(&route);
    assert_eq!(transport.upstream, UsageTransport::Http);
    assert_eq!(transport.connection_reused, None);
    assert_eq!(transport.websocket_send_to_terminal_ms, None);
    assert_eq!(transport.websocket_reads, None);
    assert!(
        serde_json::to_value(transport)
            .unwrap()
            .get("websocketReads")
            .is_none()
    );
    assert_eq!(transport.response_headers_ms, Some(20));
    assert_eq!(transport.session_wait_ms, None);
}

#[test]
fn upstream_http_version_is_observed_and_never_carried_between_attempts() {
    fn version(route: &ExecutorRoute) -> Option<&str> {
        observed_transport(route).http_version.as_deref()
    }
    let mut route = route();
    for (http_version, label) in [
        (axum::http::Version::HTTP_11, "HTTP/1.1"),
        (axum::http::Version::HTTP_2, "HTTP/2.0"),
    ] {
        route.observe_http_dispatch(None);
        let response = reqwest::Response::from(
            axum::http::Response::builder()
                .status(429)
                .version(http_version)
                .body(String::new())
                .unwrap(),
        );
        route.observe_http_payload(&response);
        assert_eq!(version(&route), Some(label));
        assert_eq!(observed_transport(&route).upstream_http_status, Some(429));
        route.observe_websocket_dispatch(None);
        assert_eq!(version(&route), None);
        assert_eq!(observed_transport(&route).upstream_http_status, None);
    }
    route.observe_http_dispatch(None);
    assert_eq!(version(&route), None);
}

#[tokio::test]
async fn connection_and_local_failures_do_not_invent_an_http_response() {
    let mut route = route();
    route.observe_http_dispatch(None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let error = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("http://{address}"))
        .send()
        .await
        .unwrap_err();
    assert!(error.is_connect());
    route.observe_authorized_dispatch_failure(&crate::runtime::AuthorizedRequestError::Transport(
        error,
    ));
    let transport = observed_transport(&route);
    assert_eq!(
        transport.failure_kind,
        Some(TransportFailureKind::Connection)
    );
    assert_eq!(transport.upstream_http_status, None);
    assert_eq!(transport.downstream_http_status, None);
    route.observe_http_dispatch(None);
    route.observe_authorized_dispatch_failure(
        &crate::runtime::AuthorizedRequestError::NotReplayable,
    );
    assert_eq!(
        observed_transport(&route).failure_kind,
        Some(TransportFailureKind::Local)
    );
    route.observe_http_dispatch(None);
    route.observe_authorized_dispatch_failure(
        &crate::runtime::AuthorizedRequestError::HeadersTimeout,
    );
    assert_eq!(observed_transport(&route).failure_kind, None);
}
