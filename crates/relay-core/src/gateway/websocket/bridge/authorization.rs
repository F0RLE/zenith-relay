use super::super::upstream::{ConnectRecovery, ConnectTrace, settle_and_record_connect_failure};
use super::super::*;
use super::{BridgeState, LiveBridge, RetryHandoff};

pub(super) struct PendingAdmission {
    pub(super) request: ClientRequest,
    pub(super) route: ExecutorRoute,
    pub(super) lease: CandidateLease,
    pub(super) response_affinity_hit: bool,
    pub(super) started: Instant,
}

pub(super) struct ReadyAdmission {
    pub(super) pending: PendingAdmission,
    pub(super) authorization: crate::runtime::PreparedAuthorization,
}

pub(super) enum Preparation {
    Ready(Box<ReadyAdmission>),
    Rejected,
    Closed,
}

pub(super) fn defer(state: &mut BridgeState, request: ClientRequest) {
    state.pending_retries.push_back((
        RetryHandoff {
            request_id: Some(request.request_id.clone()),
            attempt_offset: 0,
            recovery: ConnectRecovery::new(true),
        },
        request,
    ));
}

pub(super) fn route_matches(
    state: &BridgeState,
    route: &ExecutorRoute,
    request: &ClientRequest,
) -> bool {
    route.candidate_id == state.upstream_candidate_id
        && route.binding_key() == state.upstream_route.binding_key()
        && (route.account_id.is_some() && request.responses_lite) == state.upstream_responses_lite
        && route.source_model == state.upstream_route.source_model
        && route.upstream_url == state.upstream_route.upstream_url
        && route.upstream_headers == state.upstream_route.upstream_headers
}

/// Authorization renewal owns durable account state, not the client socket.
/// A disconnected client drops its reservation while a started rotation can
/// finish persistence. The background task never owns a generation lease.
pub(super) async fn prepare(bridge: &mut LiveBridge<'_>, pending: PendingAdmission) -> Preparation {
    let PendingAdmission {
        request,
        route,
        lease,
        response_affinity_hit,
        started,
    } = pending;
    let runtime = bridge.runtime.clone();
    let origin = route_error_origin(&route);
    let task_route = route.clone();
    let task = tokio::spawn(async move {
        runtime
            .prepare_route_authorization(&task_route, now_ms())
            .await
    });
    let mut reservation = Some(lease);
    use super::preparation::Preparation as Step;
    let result = match bridge
        .while_preparing(
            Some(&request.request_id),
            request.stream_id.as_deref(),
            &mut reservation,
            task,
        )
        .await
    {
        Step::Ready(result) => result,
        Step::Rotating => return Preparation::Rejected,
        Step::Closed | Step::RetryFirst => return Preparation::Closed,
    };
    let lease = reservation.expect("completed authorization retains its reservation");
    let prepared = match result {
        Ok(result) => result.map_err(|error| GatewayFailure::prepare(error, origin)),
        Err(_) => Err(GatewayFailure::prepare(
            ExecutorPrepareError::Transient,
            ErrorOrigin::Relay,
        )),
    };
    match prepared {
        Ok(authorization) => Preparation::Ready(Box::new(ReadyAdmission {
            pending: PendingAdmission {
                request,
                route,
                lease,
                response_affinity_hit,
                started,
            },
            authorization,
        })),
        Err(failure) => {
            settle_and_record_connect_failure(
                &ConnectTrace {
                    event: None,
                    runtime: bridge.runtime,
                    lease: &lease,
                    key: bridge.key,
                    route: &route,
                    request: &request,
                    attempt: 0,
                    started,
                },
                &failure,
                None,
            );
            drop(lease);
            if super::super::failure::send_request_error(
                bridge.downstream,
                &failure,
                Some(&request.request_id),
                request.stream_id.as_deref(),
            )
            .await
            .is_err()
            {
                super::terminal::finish_incomplete(
                    bridge.runtime,
                    bridge.bridge_state,
                    error_codes::CLIENT_CANCELLED,
                );
                return Preparation::Closed;
            }
            Preparation::Rejected
        }
    }
}
