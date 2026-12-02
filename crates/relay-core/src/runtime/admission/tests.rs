use super::*;
use futures_util::{StreamExt, poll, stream::FuturesUnordered};
use tokio::time::{Instant, advance};

mod gateway;
mod load;

fn runtime() -> GatewayRuntime {
    runtime_with_shared_model(None)
}

fn runtime_with_shared_model(shared_model: Option<&str>) -> GatewayRuntime {
    let mut policy = crate::resolve_pool_routing(
        Some(&crate::PoolRoutingPolicy::default()),
        ["a", "b"]
            .map(|id| (crate::PoolMemberKind::Source, id.into(), 0, 1))
            .into(),
    );
    for member in &mut policy.members {
        member.max_concurrency = 1;
    }
    GatewayRuntime::from_pool(
        ["a", "b"]
            .map(|id| {
                RuntimeSource::unrestricted(ProviderSource {
                    id: id.into(),
                    name: id.into(),
                    base_url: "https://example.test/v1".into(),
                    api_key: "synthetic".into(),
                    wire_api: WireApi::Responses,
                    models: std::iter::once(format!("model-{id}"))
                        .chain((id == "a").then(|| "gpt-image-2".into()))
                        .chain(shared_model.map(str::to_owned))
                        .collect(),
                    proxy_url: None,
                })
            })
            .into(),
        ["one", "two", "three"]
            .map(|id| {
                RuntimeLocalKey::unrestricted(LocalGatewayKey {
                    id: id.into(),
                    secret: format!("synthetic-{id}"),
                })
            })
            .into(),
        GatewayRuntimeOptions {
            pool_routing: Some(policy),
            ..Default::default()
        },
        Arc::new(|_| {}),
    )
    .unwrap()
}

fn request(runtime: &GatewayRuntime, principal: usize, model: &str) -> AdmissionRequest {
    AdmissionRequest {
        key: runtime.authenticated_key(&runtime.keys[principal]),
        model: model.into(),
        protocols: vec![WireApi::Responses],
        tried: HashSet::new(),
        response_affinity: None,
        prompt_affinity: None,
        operation: RotationOperation::Text,
        budget: SharedRequestBudget::for_incoming_request(3),
    }
}

fn queued(runtime: &GatewayRuntime) -> (usize, usize) {
    let queue = runtime.admission.lock().unwrap();
    (queue.waiters.len(), queue.retained_bytes)
}

#[test]
fn availability_projections_respect_owner_scope_and_exclusions() {
    use crate::scheduler::CooldownReason;

    let runtime = runtime_with_shared_model(Some("shared"));
    let request = request(&runtime, 0, "shared");
    let now = crate::unix_time_ms();
    for (candidate, delay) in [("a", 10_000), ("b", 5_000)] {
        assert!(runtime.set_cooldown_with_reason_for_model_at(
            candidate,
            CooldownRequest {
                scope: "shared",
                retry_at_ms: now + delay,
                reason: CooldownReason::RateLimit,
                provider_clock: None,
            }
        ));
    }
    assert!(
        runtime
            .lock_scheduler()
            .bind_response_affinity("owner", "a", now)
    );

    let unbound = request.route();
    let owned = AdmissionRoute {
        response_affinity: Some("owner"),
        ..unbound
    };
    let tried = HashSet::from(["a".into()]);
    let excluded = AdmissionRoute {
        tried: &tried,
        ..owned
    };
    let check = |route, deadline: Option<u64>| {
        assert_eq!(runtime.earliest_retry_at(route, now), deadline);
        assert_eq!(runtime.recovery_retry_at(route, now), deadline);
        assert_eq!(
            runtime.all_applicable_cooldown(route, now),
            deadline.map(|at| (at, CooldownReason::RateLimit))
        );
    };
    check(unbound, Some(now + 5_000));
    check(owned, Some(now + 10_000));
    check(excluded, None);
    assert!(runtime.update_key_scope(
        &request.key.id,
        CandidateScope {
            source_ids: Some(BTreeSet::from(["b".into()])),
            ..CandidateScope::default()
        }
    ));
    check(owned, None);
    check(unbound, Some(now + 5_000));
}

#[tokio::test(start_paused = true)]
async fn due_route_waits_for_the_recovery_permit_held_on_another_model() {
    let runtime = runtime();
    for model in ["model-a", "model-b"] {
        let (_, lease) = runtime
            .admit(request(&runtime, 0, model), 100)
            .await
            .unwrap();
        lease.begin_rotation_dispatch().unwrap();
        lease.settle_rotation_transient(None, 100);
    }
    let (first, held) = runtime
        .admit(request(&runtime, 0, "model-a"), 350)
        .await
        .unwrap();
    assert!(first.half_open_probe);
    held.begin_rotation_dispatch().unwrap();
    let pending = request(&runtime, 1, "model-b");
    let mut waiting = Box::pin(runtime.admit(pending.clone(), 350));
    assert!(
        poll!(&mut waiting).is_pending(),
        "a busy recovery permit is not a missing route"
    );
    assert_eq!(queued(&runtime).0, 1);
    assert_eq!(pending.budget.dispatches(), 0);
    let b = runtime
        .lock_scheduler()
        .runtime_order(350)
        .into_iter()
        .find(|c| c.candidate_id == "b")
        .unwrap();
    assert!(!b.available && b.capacity_wait);
    assert_eq!(b.next_retry_at_ms, None);

    let released_at = Instant::now();
    held.settle_rotation_success(350);
    let (second, lease) = waiting.await.unwrap();
    assert_eq!(Instant::now(), released_at);
    assert_eq!(second.candidate_id, "b");
    assert!(second.half_open_probe);
    lease.begin_rotation_dispatch().unwrap();
    lease.settle_rotation_success(350);
    assert_eq!(pending.budget.dispatches(), 1);
    assert_eq!(queued(&runtime), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn settled_attempt_waits_for_physical_reservation_release() {
    use crate::scheduler::rotation::{AttemptObservation, ExecutionObservation, HealthObservation};

    for (model, operation) in [
        ("model-a", RotationOperation::Text),
        ("gpt-image-2", RotationOperation::Image),
    ] {
        let runtime = runtime();
        let now = crate::unix_time_ms();
        let mut initial = request(&runtime, 0, model);
        initial.operation = operation;
        let (_, held) = runtime.admit(initial, now).await.unwrap();
        held.begin_rotation_dispatch().unwrap();
        // Pause between engine settlement and the physical reservation release.
        held.rotation_budget
            .with_budget(|budget| {
                runtime.lock_scheduler().settle_rotation_with_latency(
                    held.reservation_id,
                    AttemptObservation {
                        execution: ExecutionObservation::committed(),
                        health: HealthObservation::Success,
                    },
                    budget,
                    now,
                    None,
                    true,
                )
            })
            .unwrap();
        held.rotation_settled.store(true, Ordering::Release);

        let mut pending = request(&runtime, 1, model);
        pending.operation = operation;
        let scope = pending.key.scope_snapshot();
        let retry_at = || {
            runtime
                .lock_scheduler()
                .recovery_retry_at_for(pending.selection(&scope, now), operation)
        };
        let snapshot = runtime.lock_scheduler().runtime_order(now);
        let member = snapshot.iter().find(|c| c.candidate_id == "a").unwrap();
        assert!(!member.available && member.capacity_wait);
        assert_eq!(
            retry_at(),
            None,
            "only physical release, not an immediate retry, can admit {operation:?}"
        );
        let mut waiting = Box::pin(runtime.admit(pending.clone(), now));
        assert!(
            poll!(&mut waiting).is_pending(),
            "{operation:?} must wait for the retained reservation"
        );
        assert_eq!(queued(&runtime).0, 1);
        assert_eq!(pending.budget.dispatches(), 0);
        drop(held);
        assert_eq!(retry_at(), Some(now));
        drop(waiting.await.expect("the released member remains eligible"));
        assert_eq!(queued(&runtime), (0, 0));
    }
}

#[tokio::test(start_paused = true)]
async fn retiring_a_runtime_wakes_queued_admissions_without_spending_dispatch() {
    let runtime = runtime();
    let now = crate::unix_time_ms();
    let (_, held) = runtime
        .admit(request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let pending = request(&runtime, 0, "model-a");
    let mut waiting = Box::pin(runtime.admit(pending.clone(), now));
    assert!(poll!(&mut waiting).is_pending());
    assert_eq!(queued(&runtime).0, 1);
    runtime.retire_for_replacement();
    assert!(waiting.await.is_none());
    assert_eq!(queued(&runtime), (0, 0));
    assert_eq!(pending.budget.dispatches(), 0);
    drop(held);
}

#[tokio::test(start_paused = true)]
async fn retiring_a_runtime_stops_persistent_recovery_waits() {
    let runtime = runtime();
    let now = crate::unix_time_ms();
    let (_, held) = runtime
        .admit(request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let pending = request(&runtime, 0, "model-a");
    let mut waiting = Box::pin(recovery(&runtime, &pending, true));
    assert!(poll!(&mut waiting).is_pending());
    assert_eq!(queued(&runtime).0, 1);
    runtime.retire_for_replacement();
    assert!(!waiting.await);
    assert_eq!(queued(&runtime), (0, 0));
    assert_eq!(pending.budget.dispatches(), 0);
    drop(held);
}

async fn recovery(runtime: &GatewayRuntime, request: &AdmissionRequest, persistent: bool) -> bool {
    runtime
        .wait_for_recovery_event(request.route(), &request.budget, None, persistent)
        .await
}

#[tokio::test(start_paused = true)]
async fn principal_round_robin_is_independent_of_future_poll_order() {
    let runtime = runtime();
    let now = crate::unix_time_ms();
    let (_, held) = runtime
        .admit(request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let a = request(&runtime, 0, "model-a");
    let a2 = request(&runtime, 0, "model-a");
    let b = request(&runtime, 1, "model-a");
    let c = request(&runtime, 2, "model-a");
    let mut fa = Box::pin(runtime.admit(a.clone(), now));
    let mut fa2 = Box::pin(runtime.admit(a2, now));
    let mut fb = Box::pin(runtime.admit(b, now));
    let mut fc = Box::pin(runtime.admit(c, now));
    for future in [&mut fa, &mut fa2, &mut fb, &mut fc] {
        assert!(poll!(future).is_pending());
    }
    assert_eq!(queued(&runtime).0, 4);
    assert_eq!(a.budget.dispatches(), 0);
    drop(held);
    assert!(poll!(&mut fc).is_pending());
    assert!(poll!(&mut fb).is_pending());
    assert!(poll!(&mut fa2).is_pending());
    let (_, first) = fa.await.unwrap();
    drop(first);
    assert!(poll!(&mut fa2).is_pending());
    assert!(poll!(&mut fc).is_pending());
    let (_, second) = fb.await.unwrap();
    drop(second);
    assert!(poll!(&mut fa2).is_pending());
    let (_, third) = fc.await.unwrap();
    drop(third);
    drop(fa2.await.unwrap());
    assert_eq!(queued(&runtime), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn a_release_wakes_the_ready_route_without_needing_the_coordinators_route() {
    let runtime = runtime();
    let now = crate::unix_time_ms();
    let (_, a) = runtime
        .admit(request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let (_, b) = runtime
        .admit(request(&runtime, 0, "model-b"), now)
        .await
        .unwrap();
    let mut waiting = FuturesUnordered::new();
    waiting.push(runtime.admit(request(&runtime, 1, "model-a"), now));
    waiting.push(runtime.admit(request(&runtime, 2, "model-b"), now));
    assert!(poll!(waiting.next()).is_pending());
    let released_at = Instant::now();
    drop(b);
    let (_, lease) = waiting.next().await.unwrap().unwrap();
    assert_eq!(Instant::now(), released_at);
    assert_eq!(lease.candidate_id(), "b");
    assert_eq!(queued(&runtime).0, 1);
    drop(a);
    let (_, other) = waiting.next().await.unwrap().unwrap();
    assert_eq!(Instant::now(), released_at);
    assert_eq!(other.candidate_id(), "a");
    assert_eq!(queued(&runtime), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn cancelling_the_signalled_waiter_and_coalesced_releases_do_not_lose_capacity() {
    let runtime = runtime();
    let now = crate::unix_time_ms();
    let (_, a) = runtime
        .admit(request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let (_, b) = runtime
        .admit(request(&runtime, 0, "model-b"), now)
        .await
        .unwrap();
    let cancelled = request(&runtime, 1, "model-a");
    let mut first = Box::pin(runtime.admit(cancelled.clone(), now));
    assert!(poll!(&mut first).is_pending());
    let mut others = FuturesUnordered::new();
    others.push(runtime.admit(request(&runtime, 2, "model-a"), now));
    others.push(runtime.admit(request(&runtime, 2, "model-b"), now));
    assert!(poll!(others.next()).is_pending());

    let released_at = Instant::now();
    drop((a, b));
    drop(first);
    let (_, a) = others.next().await.unwrap().unwrap();
    let (_, b) = others.next().await.unwrap().unwrap();
    assert_ne!(a.candidate_id(), b.candidate_id());
    assert_eq!(Instant::now(), released_at);
    assert_eq!(cancelled.budget.dispatches(), 0);
    assert_eq!(queued(&runtime), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn a_new_cooldown_and_hidden_model_are_visible_to_all_waiters() {
    use crate::scheduler::rotation::{AttemptObservation, ExecutionObservation, HealthObservation};

    let runtime = runtime();
    let now = crate::unix_time_ms();
    let (_, held) = runtime
        .admit(request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    held.begin_rotation_http_dispatch().unwrap();
    assert!(
        runtime
            .lock_scheduler()
            .bind_response_affinity("owner", "a", now)
    );
    let mut owned = request(&runtime, 2, "model-a");
    owned.response_affinity = Some("owner".into());
    let mut waiting = FuturesUnordered::new();
    waiting.push(runtime.admit(request(&runtime, 1, "model-a"), now));
    waiting.push(runtime.admit(owned.clone(), now));
    assert!(poll!(waiting.next()).is_pending());
    let released_at = Instant::now();
    assert!(runtime.settle_rotation_failure(
        &held,
        AttemptObservation {
            execution: ExecutionObservation::not_sent(),
            health: HealthObservation::Busy,
        },
        Some(CooldownRequest {
            scope: "model-a",
            retry_at_ms: now + 2_000,
            reason: crate::scheduler::CooldownReason::RateLimit,
            provider_clock: None,
        }),
        None,
        now,
    ));
    for _ in 0..2 {
        assert!(waiting.next().await.unwrap().is_none());
    }
    assert_eq!(Instant::now(), released_at);
    assert_eq!(owned.budget.dispatches(), 0);
    assert_eq!(queued(&runtime), (0, 0));
    assert_eq!(
        runtime
            .admit(request(&runtime, 1, "model-b"), now)
            .await
            .unwrap()
            .1
            .candidate_id(),
        "b"
    );

    let resumed = now + 2_000;
    let (_, lease) = runtime
        .admit(request(&runtime, 0, "model-a"), resumed)
        .await
        .unwrap();
    let mut owner_wait = Box::pin(runtime.admit(owned.clone(), resumed));
    assert!(poll!(&mut owner_wait).is_pending());
    runtime.set_hidden_models(vec!["model-a".into()]);
    assert!(owner_wait.await.is_none());
    assert_eq!(Instant::now(), released_at);
    assert_eq!(owned.budget.dispatches(), 0);
    assert_eq!(queued(&runtime), (0, 0));
    drop(lease);
}

#[tokio::test(start_paused = true)]
async fn disabling_an_owner_fences_the_lease_and_wakes_its_continuation() {
    use crate::scheduler::rotation::DispatchStartError;

    let runtime = runtime_with_shared_model(Some("shared-model"));
    let now = crate::unix_time_ms();
    assert!(
        runtime
            .lock_scheduler()
            .bind_response_affinity("owner", "a", now)
    );
    let continuation = |principal| {
        let mut request = request(&runtime, principal, "shared-model");
        request.response_affinity = Some("owner".into());
        request
    };
    let reserved = continuation(0);
    let (_, lease) = runtime.admit(reserved.clone(), now).await.unwrap();
    assert_eq!(lease.candidate_id(), "a");
    let queued_request = continuation(1);
    let mut waiting = Box::pin(runtime.admit(queued_request.clone(), now));
    assert!(poll!(&mut waiting).is_pending());
    assert_eq!(queued(&runtime).0, 1);

    let disabled_at = Instant::now();
    assert!(runtime.update_candidate_availability(
        "a",
        false,
        crate::CandidateHealth::Healthy,
        crate::CandidateQuota::Unknown,
    ));
    assert!(waiting.await.is_none(), "continuation cannot move to b");
    assert_eq!(Instant::now(), disabled_at);
    assert_eq!(
        lease.begin_rotation_http_dispatch(),
        Err(DispatchStartError::CandidateChanged)
    );
    assert_eq!(reserved.budget.dispatches(), 0);
    assert_eq!(queued_request.budget.dispatches(), 0);
    assert_eq!(queued(&runtime), (0, 0));
    drop(lease);

    let (_, alternative) = runtime
        .admit(request(&runtime, 2, "shared-model"), now)
        .await
        .unwrap();
    assert_eq!(alternative.candidate_id(), "b");
}

#[tokio::test(start_paused = true)]
async fn incompatible_head_and_full_queue_do_not_block_free_independent_capacity() {
    let runtime = runtime();
    runtime.admission.lock().unwrap().limits.requests = 1;
    let now = crate::unix_time_ms();
    let (_, held) = runtime
        .admit(request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let mut blocked = Box::pin(runtime.admit(request(&runtime, 0, "model-a"), now));
    assert!(poll!(&mut blocked).is_pending());
    assert_eq!(queued(&runtime).0, 1);
    // No queue count/byte debit at all when independent capacity is free.
    let huge = request(&runtime, 1, "model-b");
    huge.budget.retain_input_bytes(usize::MAX);
    let (_, free) = runtime.admit(huge, now).await.unwrap();
    assert_eq!(free.candidate_id(), "b");
    let overflow = request(&runtime, 1, "model-a");
    assert!(runtime.admit(overflow.clone(), now).await.is_none());
    assert_eq!(
        overflow.budget.admission_stop_reason(),
        Some(AdmissionStopReason::QueueFull)
    );
    assert_eq!(overflow.budget.dispatches(), 0);
    drop(blocked);
    assert_eq!(queued(&runtime), (0, 0));
    drop((held, free));
    assert!(
        runtime
            .candidate_runtime_order()
            .iter()
            .all(|candidate| candidate.active_request_count == 0)
    );
}

#[tokio::test(start_paused = true)]
async fn fully_reserved_pool_rejects_an_unsupported_route_without_queuing() {
    let runtime = runtime();
    let now = crate::unix_time_ms();
    let (_, a) = runtime
        .admit(request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let (_, b) = runtime
        .admit(request(&runtime, 1, "model-b"), now)
        .await
        .unwrap();
    assert!(runtime.lock_scheduler().all_capacity_reserved());
    let unsupported = request(&runtime, 2, "model-missing");
    assert!(runtime.admit(unsupported.clone(), now).await.is_none());
    assert_eq!(unsupported.budget.admission_stop_reason(), None);
    assert_eq!(queued(&runtime), (0, 0));
    drop((a, b));
}

#[tokio::test(start_paused = true)]
async fn principal_limits_and_retained_bytes_are_released_synchronously_on_cancel() {
    let runtime = runtime();
    runtime.admission.lock().unwrap().limits.principal_requests = 1;
    let now = crate::unix_time_ms();
    let (_, held) = runtime
        .admit(request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let one = request(&runtime, 0, "model-a");
    one.budget.retain_input_bytes(100);
    let charge = one.retained_bytes();
    let mut first = Box::pin(runtime.admit(one.clone(), now));
    assert!(poll!(&mut first).is_pending());
    assert_eq!(queued(&runtime), (1, charge));
    assert!(
        runtime
            .admit(request(&runtime, 0, "model-a"), now)
            .await
            .is_none()
    );
    let mut other = Box::pin(runtime.admit(request(&runtime, 1, "model-a"), now));
    assert!(poll!(&mut other).is_pending());
    drop(first);
    assert_eq!(queued(&runtime).0, 1);
    let mut replacement = Box::pin(runtime.admit(request(&runtime, 0, "model-a"), now));
    assert!(poll!(&mut replacement).is_pending());
    drop((replacement, other, held));
    assert_eq!(queued(&runtime), (0, 0));
    assert_eq!(one.budget.dispatches(), 0);
}

#[tokio::test(start_paused = true)]
async fn runtime_and_principal_bytes_are_checked_without_overflow() {
    let runtime = runtime();
    let now = crate::unix_time_ms();
    let (_, held) = runtime
        .admit(request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let one = request(&runtime, 0, "model-a");
    one.budget.retain_input_bytes(200);
    let charge = one.retained_bytes();
    {
        let mut queue = runtime.admission.lock().unwrap();
        queue.limits.bytes = charge * 2;
        queue.limits.principal_bytes = charge;
    }
    let mut waiting = Box::pin(runtime.admit(one, now));
    assert!(poll!(&mut waiting).is_pending());
    for principal in [0, 1] {
        let large = request(&runtime, principal, "model-a");
        large.budget.retain_input_bytes(usize::MAX);
        assert!(runtime.admit(large.clone(), now).await.is_none());
        assert_eq!(
            large.budget.admission_stop_reason(),
            Some(AdmissionStopReason::QueueFull)
        );
    }
    drop((waiting, held));
    assert_eq!(queued(&runtime), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn accumulated_wait_survives_passes_and_budget_clones_without_new_thirty_seconds() {
    let runtime = runtime();
    let now = crate::unix_time_ms();
    let (_, held) = runtime
        .admit(request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let request = request(&runtime, 0, "model-a");
    let mut first = Box::pin(runtime.admit(request.clone(), now));
    assert!(poll!(&mut first).is_pending());
    advance(Duration::from_secs(20)).await;
    drop(held);
    let (_, lease) = first.await.unwrap();
    // Keep that lease busy, and carry the logical request across a new pass.
    let mut second = Box::pin(runtime.admit(request.clone(), now + 20_000));
    assert!(poll!(&mut second).is_pending());
    advance(Duration::from_secs(10)).await;
    assert!(second.await.is_none());
    assert_eq!(
        request.budget.admission_stop_reason(),
        Some(AdmissionStopReason::WaitExpired)
    );
    assert!(!request.budget.can_dispatch());
    assert_eq!(request.budget.dispatches(), 0);
    assert_eq!(queued(&runtime), (0, 0));
    let waiting = request.budget.wait_diagnostics().unwrap();
    assert_eq!(waiting.total_ms, 30_000);
    assert_eq!(waiting.capacity.as_ref().unwrap().count, 2);
    assert_eq!(waiting.capacity.as_ref().unwrap().duration_ms, 30_000);
    assert_eq!(waiting.stop_reason, Some(AdmissionStopReason::WaitExpired));
    drop(lease);
}

#[tokio::test(start_paused = true)]
async fn recovery_wait_is_bounded_and_an_unsupported_head_needs_events_not_polling() {
    let runtime = runtime();
    runtime.set_route_recovery_enabled(true);
    let request = request(&runtime, 0, "model-missing");
    request.budget.configure_retry_window(30_000, true);
    let mut waiting = Box::pin(recovery(&runtime, &request, true));
    assert!(poll!(&mut waiting).is_pending());
    assert_eq!(queued(&runtime).0, 1);
    advance(Duration::from_secs(120)).await;
    assert!(poll!(&mut waiting).is_pending());
    // An unrelated queue cancellation cannot manufacture a recovery event.
    runtime.candidate_availability.check_capacity();
    assert!(poll!(&mut waiting).is_pending());
    runtime.set_route_recovery_enabled(false);
    assert!(!waiting.await);
    assert_eq!(
        request.budget.admission_stop_reason(),
        Some(AdmissionStopReason::WaitExpired)
    );
    let waiting = request.budget.wait_diagnostics().unwrap();
    assert_eq!(waiting.pool_event.as_ref().unwrap().count, 1);
    assert_eq!(waiting.pool_event.as_ref().unwrap().duration_ms, 120_000);
    assert!(waiting.recovery.is_none());
    assert_eq!(waiting.stop_reason, Some(AdmissionStopReason::WaitExpired));
    assert_eq!(queued(&runtime), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn recovery_wait_and_capacity_share_limits_and_elapsed_time() {
    let runtime = runtime();
    runtime.admission.lock().unwrap().limits.requests = 1;
    let request = request(&runtime, 0, "model-missing");
    let mut waiting = Box::pin(recovery(&runtime, &request, true));
    assert!(poll!(&mut waiting).is_pending());
    let other = super::tests::request(&runtime, 1, "model-missing");
    assert!(!recovery(&runtime, &other, true).await);
    assert_eq!(
        other.budget.admission_stop_reason(),
        Some(AdmissionStopReason::QueueFull)
    );
    advance(Duration::from_secs(30)).await;
    assert!(!waiting.await);
    assert_eq!(
        request.budget.admission_stop_reason(),
        Some(AdmissionStopReason::WaitExpired)
    );
    assert_eq!(queued(&runtime), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn due_timer_and_release_before_await_are_not_lost() {
    let runtime = runtime();
    let request = request(&runtime, 0, "model-a");
    let now = crate::unix_time_ms();
    assert!(runtime.set_cooldown_with_reason_for_model_at(
        "a",
        CooldownRequest {
            scope: "model-a",
            retry_at_ms: now + 2_000,
            reason: crate::scheduler::CooldownReason::RateLimit,
            provider_clock: None,
        }
    ));
    let mut waiting = Box::pin(recovery(&runtime, &request, false));
    assert!(poll!(&mut waiting).is_pending());
    advance(Duration::from_secs(2)).await;
    assert!(waiting.await);
    assert_eq!(queued(&runtime), (0, 0));
    assert_eq!(request.budget.dispatches(), 0);
    let diagnostics = request.budget.wait_diagnostics().unwrap();
    assert_eq!(diagnostics.total_ms, 2_000);
    assert_eq!(diagnostics.recovery.as_ref().unwrap().count, 1);
    assert_eq!(diagnostics.recovery.as_ref().unwrap().duration_ms, 2_000);
    assert!(
        diagnostics
            .last_recovery_delay_ms
            .is_some_and(|delay| delay <= 2_000)
    );
    let started = Instant::now();
    // A due time already elapsed is a ready retry, never a new timeout.
    assert!(
        runtime
            .wait_for_recovery_event(
                AdmissionRoute {
                    model: "model-b",
                    ..request.route()
                },
                &request.budget,
                None,
                false
            )
            .await
    );
    assert_eq!(started, Instant::now());
}

#[tokio::test(start_paused = true)]
async fn auth_fence_release_and_capability_changes_wake_event_only_recovery() {
    let runtime = runtime();
    runtime.set_route_recovery_enabled(true);
    let request = request(&runtime, 0, "model-a");
    request.budget.configure_retry_window(30_000, true);
    let fence = runtime.fence_execution("a").unwrap();
    let mut waiting = Box::pin(recovery(&runtime, &request, true));
    assert!(poll!(&mut waiting).is_pending());
    drop(fence);
    assert!(waiting.await);
    assert!(runtime.block_candidate_capability("a", "model-a"));
    let mut waiting = Box::pin(recovery(&runtime, &request, true));
    assert!(poll!(&mut waiting).is_pending());
    assert!(runtime.clear_candidate_capability_blocks("a"));
    assert!(waiting.await);
    assert_eq!(queued(&runtime), (0, 0));
    assert_eq!(request.budget.dispatches(), 0);
}
