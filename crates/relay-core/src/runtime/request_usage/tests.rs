use super::*;
use std::sync::Mutex;

fn usage_runtime() -> (Arc<GatewayRuntime>, Arc<Mutex<Vec<UsageEvent>>>) {
    usage_runtime_with_diagnostics(|| false)
}

fn usage_runtime_with_diagnostics(
    diagnostics_enabled: fn() -> bool,
) -> (Arc<GatewayRuntime>, Arc<Mutex<Vec<UsageEvent>>>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let runtime = GatewayRuntime::from_pool(
        vec![crate::RuntimeSource::unrestricted(crate::ProviderSource {
            id: "synthetic".into(),
            name: "synthetic".into(),
            base_url: "https://example.test/v1".into(),
            api_key: "synthetic-key".into(),
            proxy_url: None,
            wire_api: crate::WireApi::Responses,
            models: vec!["synthetic-model".into()],
        })],
        vec![crate::RuntimeLocalKey::unrestricted(
            crate::LocalGatewayKey {
                id: "synthetic-local".into(),
                secret: "synthetic-secret".into(),
            },
        )],
        crate::GatewayRuntimeOptions {
            diagnostics_enabled,
            ..Default::default()
        },
        Arc::new(move |event| sink.lock().unwrap().push(event)),
    )
    .unwrap();
    (Arc::new(runtime), events)
}

fn pending_event() -> UsageEvent {
    let mut event = crate::gateway::test_support::test_usage_event();
    event.success = false;
    event.input_tokens = None;
    event.output_tokens = None;
    event.routing = Some(
        serde_json::from_value(serde_json::json!({
            "reason":"only_eligible", "eligibleCandidates":1,
            "quotaRemainingBasisPoints":null, "inFlightBefore":0, "dispatchesBefore":0
        }))
        .unwrap(),
    );
    event
}

#[test]
fn only_consecutive_physical_sends_prove_a_retry_or_discovery_followup() {
    use AttemptOutcome::*;
    use AttemptTransition::*;
    for (outcome, candidate, attempt, transition) in [
        (RetrySelection, Some("b"), 2, Some(RouteSwitch)),
        (RetrySelection, Some("a"), 2, Some(SameRouteRetry)),
        (RetryAuthorization, Some("a"), 2, Some(SameRouteRetry)),
        (RetryRepair, Some("a"), 2, Some(SameRouteRetry)),
        (ToolDiscovery, Some("a"), 2, Some(DiscoveryFollowup)),
        (RetrySelection, None, 2, None),
        (RetrySelection, Some("b"), 3, None),
    ] {
        let (runtime, _) = usage_runtime();
        let mut first = pending_event();
        let _scope = runtime.track_request_usage(
            &first.request_id,
            &SharedRequestBudget::for_incoming_request(3),
        );
        first.candidate_id = Some("a".into());
        first.attempt = 1;
        first.routing.as_mut().unwrap().attempt_outcome = Some(outcome);
        runtime.observe_request_usage(&mut first);
        assert_eq!(first.routing.unwrap().attempt_transition, None);
        let mut next = pending_event();
        next.attempt = attempt;
        next.candidate_id = candidate.map(str::to_owned);
        next.routing.as_mut().unwrap().attempt_outcome = Some(Completed);
        runtime.track_dispatch_usage(next.clone(), std::time::Instant::now());
        runtime.observe_request_usage(&mut next);
        assert_eq!(next.routing.unwrap().attempt_transition, transition);
    }
}

#[test]
fn cancellation_before_dispatch_does_not_invent_a_send() {
    let (runtime, events) = usage_runtime();
    let scope =
        runtime.track_request_usage("not-sent", &SharedRequestBudget::for_incoming_request(3));
    drop(scope);
    assert!(events.lock().unwrap().is_empty());
    assert!(
        crate::poison::mutex(&runtime.control.request_usage)
            .0
            .is_empty()
    );
}

#[test]
fn gzip_refusal_survives_a_failed_or_cancelled_plain_send_once() {
    for cancel in [false, true] {
        let (runtime, events) = usage_runtime_with_diagnostics(|| true);
        let mut event = pending_event();
        event.attempt = 1;
        let scope = runtime.track_request_usage(
            &event.request_id,
            &SharedRequestBudget::for_incoming_request(2),
        );
        event.routing.as_mut().unwrap().transport = Some(
            serde_json::from_value(serde_json::json!({
                "mode":"native","upstream":"http","requestPayload":{
                    "mode":"full","jsonBytes":8000,"bodyBytes":400,"contentEncoding":"gzip"
                }
            }))
            .unwrap(),
        );
        runtime.track_dispatch_usage(event.clone(), std::time::Instant::now());
        runtime.observe_pending_dispatch(&event.request_id, 1, |e| {
            let transport = e.routing.as_mut().unwrap().transport.as_mut().unwrap();
            transport
                .request_payload
                .as_mut()
                .unwrap()
                .plain_retry_bytes = Some(8000);
        });
        if !cancel {
            let route = event.routing.as_mut().unwrap();
            route.attempt_outcome = Some(AttemptOutcome::ExecutionUncertain);
            route.transport.as_mut().unwrap().request_payload = None;
            runtime.observe_request_usage(&mut event);
            (runtime.usage)(event);
        }
        drop(scope);
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 1);
        let route = events[0].routing.as_ref().unwrap();
        let body = route
            .transport
            .as_ref()
            .unwrap()
            .request_payload
            .as_ref()
            .unwrap();
        assert_eq!((body.body_bytes, body.plain_retry_bytes), (400, Some(8000)));
    }
}

#[test]
fn cancellation_settles_only_the_current_pending_send() {
    for second_send in [false, true] {
        let (runtime, events) = usage_runtime();
        let mut rejected = pending_event();
        rejected.attempt = 1;
        rejected.candidate_id = Some("first".into());
        rejected.input_tokens = Some(5);
        rejected.output_tokens = Some(0);
        rejected.error_category = Some(crate::error_codes::UPSTREAM_RATE_LIMITED.into());
        rejected.http_status = 429;
        rejected.routing.as_mut().unwrap().attempt_outcome = Some(AttemptOutcome::RetrySelection);
        rejected.routing.as_mut().unwrap().transport = Some(
            serde_json::from_value(serde_json::json!({
                "upstream":"http", "mode":"native", "failureKind":"upstream"
            }))
            .unwrap(),
        );
        let scope = runtime.track_request_usage(
            &rejected.request_id,
            &SharedRequestBudget::for_incoming_request(3),
        );
        runtime.track_dispatch_usage(rejected.clone(), std::time::Instant::now());
        runtime.observe_request_usage(&mut rejected);
        (runtime.usage)(rejected.clone());
        if second_send {
            let mut next = pending_event();
            next.attempt = 2;
            next.candidate_id = Some("second".into());
            runtime.track_dispatch_usage(next, std::time::Instant::now());
        }
        drop(scope);
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert!(!events[0].is_request_completion());
        assert_eq!(events[0].error_category, rejected.error_category);
        assert_eq!(events[0].http_status, 429);
        assert_eq!(events[0].error_origin(), Some(crate::ErrorOrigin::Provider));
        assert_eq!(events[0].input_tokens, Some(5));
        assert_eq!(events[1].is_request_completion(), !second_send);
        assert_eq!(events[1].attempt, if second_send { 2 } else { 1 });
        assert_eq!(
            events[1].routing.as_ref().unwrap().attempt_transition,
            second_send.then_some(AttemptTransition::RouteSwitch)
        );
        assert_eq!(events[1].input_tokens, (!second_send).then_some(5));
        assert_eq!(events[1].output_tokens, (!second_send).then_some(0));
        assert_eq!(events[1].http_status, 499);
        assert_eq!(events[1].error_origin(), Some(crate::ErrorOrigin::Relay));
        let failure_kind =
            |event: &UsageEvent| event.routing.as_ref()?.transport.as_ref()?.failure_kind;
        assert_eq!(
            failure_kind(&events[0]),
            Some(crate::usage::TransportFailureKind::Upstream)
        );
        assert_eq!(failure_kind(&events[1]), None);
        let cancellation_phase = |event: &UsageEvent| {
            event
                .routing
                .as_ref()?
                .transport
                .as_ref()?
                .client_cancellation_phase
        };
        assert_eq!(cancellation_phase(&events[0]), None);
        assert_eq!(
            cancellation_phase(&events[1]),
            (!second_send).then_some(ClientCancellationPhase::BeforeResponseHandoff)
        );
        assert_eq!(
            events[1].error_category.as_deref(),
            Some("client_cancelled")
        );
        assert_eq!(
            events[1].routing.as_ref().unwrap().attempt_outcome,
            Some(AttemptOutcome::ClientDisconnected)
        );
        assert!(
            crate::poison::mutex(&runtime.control.request_usage)
                .0
                .is_empty()
        );
    }
}

#[test]
fn settled_send_has_no_second_cancellation_owner() {
    let (runtime, events) = usage_runtime();
    let mut event = pending_event();
    let scope = runtime.track_request_usage(
        &event.request_id,
        &SharedRequestBudget::for_incoming_request(3),
    );
    runtime.track_dispatch_usage(event.clone(), std::time::Instant::now());
    event.routing.as_mut().unwrap().attempt_outcome = Some(AttemptOutcome::ReturnedFailure);
    runtime.observe_request_usage(&mut event);
    (runtime.usage)(event);
    drop(scope);
    assert_eq!(events.lock().unwrap().len(), 1);
    assert!(
        crate::poison::mutex(&runtime.control.request_usage)
            .0
            .is_empty()
    );
}

#[test]
fn logical_timing_includes_waits_without_changing_physical_measurements() {
    let mut event = crate::gateway::test_support::test_usage_event();
    event.routing = Some(
        serde_json::from_value(serde_json::json!({
            "reason":"only_eligible", "eligibleCandidates":1,
            "quotaRemainingBasisPoints":null, "inFlightBefore":0, "dispatchesBefore":0
        }))
        .unwrap(),
    );
    event.latency_ms = 6_000;
    event.ttft_ms = Some(1_000);
    event.generation_ms = Some(5_000);
    apply_timing(&mut event, 14_000, false, None, None);
    let timing = event
        .routing
        .as_ref()
        .unwrap()
        .request_timing
        .as_ref()
        .unwrap();
    assert_eq!((timing.duration_ms, timing.ttft_ms), (14_000, Some(9_000)));
    assert_eq!((event.latency_ms, event.ttft_ms), (6_000, Some(1_000)));
    apply_timing(&mut event, 30_000, true, None, None);
    let timing = event
        .routing
        .as_ref()
        .unwrap()
        .request_timing
        .as_ref()
        .unwrap();
    assert_eq!((timing.duration_ms, timing.ttft_ms), (30_000, Some(9_000)));
    assert_eq!(event.generation_ms, Some(5_000));
    assert!(event.is_request_completion());
}

#[test]
fn request_clock_distinguishes_observed_upstream_ttft_from_unclassified_ttft() {
    for observed in [false, true] {
        let mut event = pending_event();
        event.ttft_ms = Some(2_500);
        event.latency_ms = 6_800;
        let routing = event.routing.as_mut().unwrap();
        routing.transport = Some(
            serde_json::from_value(serde_json::json!({
                "upstream":"websocket", "mode":"native",
                "upstreamResponseMs":6_800, "clientFirstOutputMs":6_810,
                "clientResponseReadyMs":6_830,
                "streamResponse":{"upstreamOutputFirstMs": observed.then_some(2_000)}
            }))
            .unwrap(),
        );
        apply_timing(
            &mut event,
            6_900,
            false,
            None,
            Some(RequestTimingPhases {
                pre_attempt_ms: 60,
                ..Default::default()
            }),
        );
        let timing = event
            .routing
            .as_ref()
            .unwrap()
            .request_timing
            .as_ref()
            .unwrap();
        let phases = timing.phases.as_ref().unwrap();
        assert_eq!(timing.ttft_ms, Some(2_560));
        assert_eq!(phases.upstream_ttft_ms, observed.then_some(2_060));
        assert_eq!(phases.client_first_output_ms, Some(6_870));
        assert_eq!(phases.post_attempt_ms, Some(40));
        assert_eq!(phases.after_client_ready_ms, Some(10));
        assert_eq!(
            phases.pre_attempt_ms + event.latency_ms + phases.post_attempt_ms.unwrap(),
            6_900
        );
    }
}

#[tokio::test(start_paused = true)]
async fn retry_timing_uses_first_preparation_and_latest_executor_clock() {
    use serde_json::json;
    use std::time::Duration;

    let (runtime, _) = usage_runtime();
    let mut event = pending_event();
    let request_started = Instant::now();
    let scope = runtime.track_request_usage_from(
        &event.request_id,
        &SharedRequestBudget::for_incoming_request(3),
        request_started,
        RequestIngressTiming {
            bps_access_refresh_ms: Some(790),
            ..Default::default()
        },
    );
    runtime.record_request_selection(&event.request_id, std::time::Instant::now(), None, None);
    let mut first_selection = None;
    let mut previous_end = 0;
    for (attempt, offset, latency, preparation) in [
        (1, 825, 5_195, 20),
        (2, 6_075, 5_293, 16),
        (3, 11_424, 59_060, 14),
    ] {
        event.attempt = attempt;
        event.latency_ms = latency;
        event.success = attempt == 3;
        event.http_status = if event.success { 200 } else { 429 };
        event.ttft_ms = event.success.then_some(7_847);
        let routing = event.routing.as_mut().unwrap();
        routing.attempt_outcome = Some(if event.success {
            AttemptOutcome::Completed
        } else {
            AttemptOutcome::RetrySelection
        });
        routing.transport = Some(
            serde_json::from_value(json!({
                "upstream":"websocket","mode":"native","requestPreparationMs":preparation,
                "clientFirstOutputMs":event.success.then_some(59_104),
                "clientResponseReadyMs":event.success.then_some(59_127),
                "streamResponse":{"upstreamOutputFirstMs":event.ttft_ms}
            }))
            .unwrap(),
        );
        let executor_started = request_started + Duration::from_millis(offset);
        if attempt > 1 {
            runtime.record_request_selection(
                &event.request_id,
                std::time::Instant::now() - Duration::from_secs(1),
                None,
                None,
            );
        }
        runtime.track_dispatch_usage(event.clone(), executor_started.into_std());
        let end = offset + latency + if event.success { 68 } else { 0 };
        tokio::time::advance(Duration::from_millis(end - previous_end)).await;
        previous_end = end;
        runtime.observe_request_usage(&mut event);
        let timing = event
            .routing
            .as_ref()
            .unwrap()
            .request_timing
            .as_ref()
            .unwrap();
        let phases = timing.phases.as_ref().unwrap();
        assert_eq!(phases.pre_attempt_ms, 825);
        assert_eq!(phases.prior_attempts_ms, Some(offset - 825));
        assert_eq!(phases.request_preparation_ms, Some(20));
        if attempt == 1 {
            first_selection = phases.candidate_selection_ms;
            assert!(first_selection.is_some());
        }
        assert_eq!(phases.candidate_selection_ms, first_selection);
        assert_eq!(phases.bps_access_refresh_ms, Some(790));
        assert_eq!(
            phases.pre_attempt_ms
                + phases.prior_attempts_ms.unwrap()
                + latency
                + phases.post_attempt_ms.unwrap(),
            timing.duration_ms
        );
        if event.success {
            assert_eq!(timing.duration_ms, 70_552);
            assert_eq!(timing.ttft_ms, Some(19_271));
            assert_eq!(phases.upstream_ttft_ms, Some(19_271));
            assert_eq!(phases.client_first_output_ms, Some(70_528));
            assert_eq!(phases.after_client_ready_ms, Some(1));
        }
    }
    drop(scope);
}

#[tokio::test(start_paused = true)]
async fn cancelled_recovery_keeps_live_waits_without_inventing_an_attempt() {
    use crate::scheduler::rotation::RequestWaitKind;
    use std::time::Duration;

    let (runtime, events) = usage_runtime_with_diagnostics(|| true);
    let budget = SharedRequestBudget::for_incoming_request(3);
    let mut rejected = pending_event();
    rejected.routing.as_mut().unwrap().attempt_outcome = Some(AttemptOutcome::RetrySelection);
    let scope = runtime.track_request_usage(&rejected.request_id, &budget);
    runtime.observe_request_usage(&mut rejected);
    (runtime.usage)(rejected.clone());
    assert!(budget.begin_queue_wait(RequestWaitKind::PoolEvent));
    tokio::time::advance(Duration::from_millis(2_500)).await;
    // A nested repair scope cannot reset the original clock or own finalization.
    drop(runtime.track_request_usage(&rejected.request_id, &budget.clone()));
    assert_eq!(events.lock().unwrap().len(), 1);
    drop(scope);
    budget.finish_queue_wait();
    let events = events.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert!(events[1].is_request_completion());
    assert_eq!(events[1].attempt, rejected.attempt);
    let timing = events[1]
        .routing
        .as_ref()
        .unwrap()
        .request_timing
        .as_ref()
        .unwrap();
    let waiting = timing.waiting.as_ref().unwrap();
    assert_eq!(timing.duration_ms, 2_500);
    assert_eq!(waiting.total_ms, 2_500);
    assert_eq!(waiting.pool_event.as_ref().unwrap().count, 1);
    assert_eq!(waiting.pool_event.as_ref().unwrap().duration_ms, 2_500);
    assert!(waiting.recovery.is_none());
    assert_eq!(budget.dispatches(), 0);
}

#[tokio::test(start_paused = true)]
async fn successful_wait_snapshot_respects_diagnostic_opt_out_and_physical_timing() {
    use crate::scheduler::rotation::RequestWaitKind;
    use std::time::Duration;

    for enabled in [false, true] {
        let (runtime, events) =
            usage_runtime_with_diagnostics(if enabled { || true } else { || false });
        let budget = SharedRequestBudget::for_incoming_request(3);
        let mut event = pending_event();
        let scope = runtime.track_request_usage(&event.request_id, &budget);
        assert!(budget.begin_queue_wait(RequestWaitKind::Capacity));
        tokio::time::advance(Duration::from_millis(80)).await;
        budget.finish_queue_wait();
        tokio::time::advance(Duration::from_millis(42)).await;
        event.success = true;
        event.latency_ms = 42;
        event.ttft_ms = Some(10);
        runtime.observe_request_usage(&mut event);
        drop(scope);
        let timing = event
            .routing
            .as_ref()
            .unwrap()
            .request_timing
            .as_ref()
            .unwrap();
        assert_eq!(timing.duration_ms, 122);
        assert_eq!(timing.ttft_ms, Some(90));
        assert_eq!((event.latency_ms, event.ttft_ms), (42, Some(10)));
        assert_eq!(timing.waiting.is_some(), enabled);
        if let Some(waiting) = &timing.waiting {
            assert_eq!(waiting.total_ms, 80);
            assert_eq!(waiting.capacity.as_ref().unwrap().count, 1);
        }
        assert!(events.lock().unwrap().is_empty());
    }
}
