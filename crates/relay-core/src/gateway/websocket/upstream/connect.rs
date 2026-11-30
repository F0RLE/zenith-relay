use super::super::*;
use super::drive::{DriveCandidateInput, DrivenConnect, drive_selected_candidate};
use super::selection_gap::{GapAction, SelectionGap, recover_without_candidate};
use super::{ConnectPhase, ConnectRecovery, ConnectedTransport};
use crate::runtime::AdmissionRoute;

pub(super) async fn connect_upstream(
    runtime: &GatewayRuntime,
    key: &AuthenticatedKey,
    client_headers: &HeaderMap,
    mut request: ClientRequest,
    allow_previous_response_reset: bool,
    attempt_offset: u16,
    recovery: Option<ConnectRecovery>,
) -> Result<ConnectedTransport, GatewayFailure> {
    let key = request.key_snapshot(key);
    let key = &key;
    let mut recovery =
        recovery.unwrap_or_else(|| ConnectRecovery::new(allow_previous_response_reset));
    let mut attempt = attempt_offset;
    let mut retry_window_expired = false;

    loop {
        if recovery.phase == ConnectPhase::Finish {
            break;
        }
        request.account_retained_input();
        request.budget.configure_retry_window(
            runtime.route_recovery_window_ms(),
            runtime.route_recovery_enabled(),
        );
        if !request.budget.can_dispatch() {
            break;
        }
        // Read the live setting on every retry cycle so disabling it wakes
        // an active persistent wait through the configuration event.
        let wait_for_candidate_availability = runtime.route_recovery_enabled();
        if !recovery.repairs.quota_yield {
            recovery.repairs.quota_yield = true;
            if let Some(affinity_key) = request.response_affinity_key.clone()
                && runtime.automatic_response_owner_should_yield(
                    key,
                    &affinity_key,
                    &request.resolved_model,
                    WEBSOCKET_PROTOCOLS,
                    &recovery.tried,
                    now_ms(),
                )
            {
                request.yield_response_owner(runtime, &key.id);
            }
        }
        let (incompatible, mut admitted) = request.compatible_routes(runtime, key)?;
        let mut selection_exclusions = recovery.tried.clone();
        selection_exclusions.extend(incompatible.iter().cloned());
        let selected = runtime
            .select_and_reserve_with_budget(
                key,
                &request.resolved_model,
                WEBSOCKET_PROTOCOLS,
                &selection_exclusions,
                (
                    request.response_affinity_key.as_deref(),
                    request.prompt_affinity_key.as_deref(),
                ),
                now_ms(),
                &request.budget,
            )
            .await;
        let Some((selected, lease)) = selected else {
            let mut gap = SelectionGap {
                runtime,
                key,
                client_request: &mut request,
                incompatible: &incompatible,
                recovery: &mut recovery,
                retry_window_expired: &mut retry_window_expired,
                wait_for_candidate_availability,
            };
            match recover_without_candidate(&mut gap).await {
                GapAction::Continue => continue,
                GapAction::Break => break,
                GapAction::Fail(failure) => return Err(failure),
            }
        };
        let route = admitted
            .remove(&selected.candidate_id)
            .ok_or_else(GatewayFailure::unavailable)?;
        match drive_selected_candidate(DriveCandidateInput {
            selected,
            route,
            lease,
            request,
            runtime,
            key,
            client_headers,
            attempt: &mut attempt,
            recovery: &mut recovery,
        })
        .await?
        {
            DrivenConnect::Continue(returned) => {
                request = returned;
            }
            DrivenConnect::Break(returned) => {
                request = returned;
                break;
            }
            DrivenConnect::Ready(mut connected) => {
                recovery.phase = ConnectPhase::Select;
                connected.recovery = recovery;
                return Ok(ConnectedTransport::Websocket(Box::new(connected)));
            }
            DrivenConnect::Http(mut fallback) => {
                fallback.retain_recovery(recovery);
                return Ok(ConnectedTransport::Http(fallback));
            }
        }
    }

    if recovery.allow_previous_response_reset
        && request.has_previous_response_id()
        && recovery.confirmed_response_missing
    {
        let mut reset_request = request;
        if reset_request.drop_previous_response_id(runtime, &key.id) {
            recovery.tried.clear();
            recovery.confirmed_response_missing = false;
            recovery.allow_previous_response_reset = false;
            recovery.phase = ConnectPhase::Select;
            return Box::pin(connect_upstream(
                runtime,
                key,
                client_headers,
                reset_request,
                false,
                attempt,
                Some(recovery),
            ))
            .await;
        }
        return Err(GatewayFailure::continuation_unavailable());
    }

    if let Some(reason) = request.budget.admission_stop_reason() {
        return Err(GatewayFailure::admission(reason));
    }
    if retry_window_expired {
        return Err(GatewayFailure::classified(
            StatusCode::SERVICE_UNAVAILABLE,
            error_codes::UPSTREAM_UNAVAILABLE,
            ErrorOrigin::Relay,
        ));
    }
    if let Some(origin) = recovery.http_fallback_origin {
        let mut fallback = super::HttpFallback::new(
            request,
            crate::usage::TransportFallbackReason::WebsocketUnavailable,
        );
        fallback.origin = origin;
        fallback.retain_recovery(recovery);
        return Ok(ConnectedTransport::Http(Box::new(fallback)));
    }
    let incompatible = request.service_tier_exclusions(runtime, key)?;
    if let Some(retry_at_ms) = runtime.earliest_retry_at(
        AdmissionRoute {
            key,
            model: &request.resolved_model,
            protocols: WEBSOCKET_PROTOCOLS,
            tried: &incompatible,
            response_affinity: request.response_affinity_key.as_deref(),
            operation: crate::scheduler::rotation::RotationOperation::Text,
        },
        now_ms(),
    ) {
        return Err(GatewayFailure::cooldown(retry_at_ms));
    }
    Err(recovery
        .last_failure
        .unwrap_or_else(GatewayFailure::unavailable))
}

pub(super) fn upstream_headers(
    client_headers: &HeaderMap,
    prepared: &crate::runtime::PreparedAuthorization,
    responses_lite: bool,
    request_id: &str,
) -> HeaderMap {
    let mut headers = forwarded_codex_headers(client_headers, request_id);
    headers.insert(prepared.header_name.clone(), prepared.authorization.clone());
    if let Some(identity) = prepared.identity.as_ref() {
        let identity = codex_client_version(client_headers)
            .and_then(|version| identity.with_client_version(version).ok())
            .unwrap_or_else(|| identity.clone());
        identity.insert(&mut headers);
    }
    if responses_lite {
        headers.insert(
            HeaderName::from_static(CODEX_RESPONSES_LITE_HEADER),
            HeaderValue::from_static("true"),
        );
    }
    ensure_websocket_beta(&mut headers);
    headers
}

fn ensure_websocket_beta(headers: &mut HeaderMap) {
    let header_name = HeaderName::from_static("openai-beta");
    let present = headers
        .get_all(&header_name)
        .iter()
        .filter_map(|header_value| header_value.to_str().ok())
        .any(|header_value| header_value.contains("responses_websockets="));
    if !present {
        headers.append(
            header_name,
            HeaderValue::from_static(RESPONSES_WEBSOCKET_BETA),
        );
    }
}
