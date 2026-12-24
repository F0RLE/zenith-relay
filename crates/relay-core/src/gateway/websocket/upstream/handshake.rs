use std::time::Instant;

use super::super::transport::{UpgradeResponse, upgrade};

use super::super::*;
use super::ConnectTrace;
use super::telemetry::settle_and_record_connect_failure;
use crate::runtime::PreparedAuthorization;

#[cfg(test)]
mod tests;

#[allow(clippy::large_enum_variant)]
pub(super) enum AuthorizationUpgrade {
    ContinueCandidate,
    BudgetExhausted,
    FastPathMissed,
    Upgraded(UpgradeResponse),
}

pub(super) fn can_use_optional_fast_path(route: &ExecutorRoute, request: &ClientRequest) -> bool {
    !request.has_previous_response_id()
        && request.ownership.affinity_key.is_none()
        && !route.attempt.half_open_probe
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn upgrade_with_authorization_refresh(
    runtime: &GatewayRuntime,
    client_headers: &HeaderMap,
    key: &AuthenticatedKey,
    route: &mut ExecutorRoute,
    request: &ClientRequest,
    lease: &CandidateLease,
    attempt: u16,
    started: Instant,
    source_error_origin: ErrorOrigin,
    prepared: &mut PreparedAuthorization,
    last_failure: &mut Option<GatewayFailure>,
) -> AuthorizationUpgrade {
    let mut refresh_fence = None;
    // Optional transport optimization only: never move an opaque continuation
    // or an active health probe to another transport on a short deadline.
    let fast_path = can_use_optional_fast_path(route, request);
    let fast_deadline = started + Duration::from_secs(2);
    loop {
        // Every upgrade, including an authorization retry, spends the shared
        // wire budget. A handshake never spends a generation dispatch.
        if request.budget.start_wire_attempt().is_none() {
            return AuthorizationUpgrade::BudgetExhausted;
        }
        let mut headers = upstream_headers(
            client_headers,
            &route.upstream_headers,
            prepared,
            route.account_id.is_some() && request.responses_lite,
            &request.request_id,
        );
        apply_codex_routing_hint(&mut headers, &route.source_model, route.service_tier);
        let turn_scope = request_scope(
            &key.id,
            client_headers,
            route.account_id.as_deref(),
            &route.source_model,
            route.upstream_url.as_str(),
        );
        runtime.guard_turn_state(&mut headers, turn_scope.as_ref(), prepared);
        let cookies = runtime.routing_cookies(&route.candidate_id, prepared);
        if let Some(cookies) = &cookies {
            cookies.apply(&route.upstream_url, &mut headers);
        }
        let upgrade_request = runtime
            .websocket_client(&route.candidate_id)
            .get(route.upstream_url.clone())
            .headers(headers);
        let handshake_started = Instant::now();
        let reauth = request.websocket_reauth(&route.candidate_id, prepared);
        route.observe_websocket_dispatch(None);
        let connect_budget = if fast_path {
            fast_deadline.saturating_duration_since(Instant::now())
        } else {
            UPSTREAM_CONNECT_TIMEOUT
        };
        let upgrade = timeout(connect_budget, upgrade(upgrade_request)).await;
        let elapsed_ms = handshake_started.elapsed().as_millis() as u64;
        if fast_path && upgrade.is_err() {
            // Only GET/Upgrade was attempted, never response.create. Dropping
            // the handshake cancels it; do not penalize the account/circuit or
            // mark the endpoint permanently HTTP-only for being slow once.
            route.observe_websocket_handshake(elapsed_ms, false, reauth);
            runtime.observe_slow_websocket_handshake(
                &GatewayRuntime::websocket_capability_scope(route, prepared),
                &request.resolved_model,
                &prepared.incarnation(),
                now_ms(),
            );
            return AuthorizationUpgrade::FastPathMissed;
        }
        let Ok(Ok(upgrade)) = upgrade else {
            route.observe_websocket_handshake(elapsed_ms, false, reauth);
            return continue_candidate(
                runtime,
                lease,
                key,
                route,
                request,
                attempt,
                started,
                GatewayFailure::transport(source_error_origin),
                last_failure,
            );
        };
        route.observe_websocket_handshake(
            elapsed_ms,
            upgrade.status() == StatusCode::SWITCHING_PROTOCOLS,
            reauth,
        );
        if let Some(cookies) = cookies {
            cookies.observe(&route.upstream_url, upgrade.headers());
        }
        let response_scope = request_scope(
            &key.id,
            client_headers,
            route.account_id.as_deref(),
            &route.source_model,
            route.upstream_url.as_str(),
        );
        runtime.observe_turn_state(upgrade.headers(), response_scope.as_ref(), prepared);
        if upgrade.status() != StatusCode::UNAUTHORIZED
            || prepared.token_generation.is_none()
            || refresh_fence.is_some()
        {
            return AuthorizationUpgrade::Upgraded(upgrade);
        }
        drop(upgrade);
        refresh_fence = runtime.fence_execution(&route.candidate_id);
        match runtime
            .refresh_authorization_after_unauthorized(&route.candidate_id, prepared, now_ms())
            .await
        {
            Ok(refreshed) => *prepared = refreshed,
            Err(error) => {
                return continue_candidate(
                    runtime,
                    lease,
                    key,
                    route,
                    request,
                    attempt,
                    started,
                    GatewayFailure::prepare(error, source_error_origin),
                    last_failure,
                );
            }
        }
    }
}

fn upstream_headers(
    client_headers: &HeaderMap,
    route_headers: &HeaderMap,
    prepared: &PreparedAuthorization,
    responses_lite: bool,
    request_id: &str,
) -> HeaderMap {
    let mut headers = forwarded_codex_headers(client_headers, request_id);
    headers.insert(prepared.header_name.clone(), prepared.authorization.clone());
    if responses_lite {
        headers.insert(
            HeaderName::from_static(CODEX_RESPONSES_LITE_HEADER),
            HeaderValue::from_static("true"),
        );
    }
    ensure_websocket_beta(&mut headers);
    for (name, value) in route_headers {
        if name != prepared.header_name {
            headers.insert(name.clone(), value.clone());
        }
    }
    if let Some(identity) = prepared.identity.as_ref() {
        let client_identity = codex_client_version(client_headers)
            .and_then(|version| identity.with_client_version(version).ok());
        client_identity
            .as_ref()
            .unwrap_or(identity)
            .insert(&mut headers);
    }
    headers
}

fn ensure_websocket_beta(headers: &mut HeaderMap) {
    let name = HeaderName::from_static("openai-beta");
    let present = headers
        .get_all(&name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| value.contains("responses_websockets="));
    if !present {
        headers.append(name, HeaderValue::from_static(RESPONSES_WEBSOCKET_BETA));
    }
}

#[allow(clippy::too_many_arguments)]
fn continue_candidate(
    runtime: &GatewayRuntime,
    lease: &CandidateLease,
    key: &AuthenticatedKey,
    route: &ExecutorRoute,
    request: &ClientRequest,
    attempt: u16,
    started: Instant,
    failure: GatewayFailure,
    last_failure: &mut Option<GatewayFailure>,
) -> AuthorizationUpgrade {
    settle_and_record_connect_failure(
        &ConnectTrace {
            event: None,
            runtime,
            lease,
            key,
            route,
            request,
            attempt,
            started,
        },
        &failure,
        None,
    );
    *last_failure = Some(failure);
    AuthorizationUpgrade::ContinueCandidate
}
