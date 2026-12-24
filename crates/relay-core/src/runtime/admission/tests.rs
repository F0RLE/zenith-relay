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
        attempted_members: BTreeSet::new(),
        response_affinity: None,
        prompt_affinity: None,
        operation: RotationOperation::Text,
        budget: SharedRequestBudget::for_incoming_request(3),
        retry: None,
    }
}

fn queued(runtime: &GatewayRuntime) -> (usize, usize) {
    let queue = runtime.admission.lock().unwrap();
    (queue.waiters.len(), queue.retained_bytes)
}

#[tokio::test(start_paused = true)]
async fn measured_cache_grace_yields_to_other_keys_and_never_spends_a_send() {
    for released in [true, false] {
        let runtime = runtime_with_shared_model(Some("shared"));
        let now = crate::unix_time_ms();
        let mut held = Some(
            runtime
                .admit(&request(&runtime, 0, "model-a"), now)
                .await
                .unwrap(),
        );
        let mut warm = request(&runtime, 1, "shared");
        warm.prompt_affinity = Some("chat".into());
        warm.budget.work = crate::scheduler::rotation::WorkEstimate::new(512 * 1_024, 0);
        assert!(
            runtime
                .lock_scheduler()
                .bind_prompt_affinity("chat", "a", now)
        );
        // A session label alone is not evidence and never delays a spare.
        let start = Instant::now();
        assert_eq!(runtime.admit(&warm, now).await.unwrap().0.candidate_id, "b");
        assert_eq!(start.elapsed(), Duration::ZERO);
        runtime
            .lock_scheduler()
            .observe_prompt_read("chat", "a", now, 3);
        let mut waiting = Box::pin(runtime.admit(&warm, now));
        assert!(poll!(&mut waiting).is_pending());
        assert_eq!(queued(&runtime).0, 1);
        assert_eq!(runtime.queued_requests(), Some(1));
        {
            let _busy = runtime.admission.lock().unwrap();
            assert_eq!(runtime.queued_requests(), None);
        }
        let unrelated = request(&runtime, 2, "model-b");
        let (_, other) = runtime.admit(&unrelated, now).await.unwrap();
        assert_eq!(start.elapsed(), Duration::ZERO);
        if released {
            drop(held.take());
            assert_eq!(waiting.await.unwrap().0.candidate_id, "a");
            assert_eq!(start.elapsed(), Duration::ZERO);
        } else {
            // No early release: a single bounded wait, then regular admission.
            advance(Duration::from_millis(25)).await;
            drop(other);
            assert_eq!(waiting.await.unwrap().0.candidate_id, "b");
            assert_eq!(start.elapsed(), Duration::from_millis(25));
        }
        assert_eq!(queued(&runtime), (0, 0));
        assert_eq!(runtime.queued_requests(), Some(0));
        assert_eq!(warm.budget.dispatches(), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn spillover_cache_read_requires_the_admitted_binding_revision() {
    for replaced in [false, true] {
        let runtime = runtime_with_shared_model(Some("shared"));
        let now = crate::unix_time_ms();
        let _held = runtime
            .admit(&request(&runtime, 0, "model-a"), now)
            .await
            .unwrap();
        let bind = || {
            runtime
                .lock_scheduler()
                .bind_prompt_affinity("chat", "a", now)
        };
        assert!(bind());
        let turn = || {
            let mut next = request(&runtime, 1, "shared");
            next.prompt_affinity = Some("chat".into());
            next
        };
        let (selected, lease) = runtime.admit(&turn(), now).await.unwrap();
        assert_eq!(selected.candidate_id, "b");
        lease.begin_rotation_dispatch().unwrap();
        if replaced {
            assert!(bind());
        }
        let binding = || {
            runtime
                .lock_scheduler()
                .prompt_affinity_binding("chat", now)
        };
        let owner = binding();
        lease.settle_rotation_success_with_usage(now, None, Some((100_000, 96_000)));
        runtime.bind_prompt_affinity_for_lease(Some("chat"), &lease, now);
        drop(lease);
        assert_eq!(binding(), owner);
        let (next, _) = runtime.admit(&turn(), now).await.unwrap();
        assert_eq!(next.rotation_request.preferred.as_deref(), Some("a"));
        assert_eq!(next.rotation_request.warm_fallbacks, ["b"]);
        if replaced {
            assert!(next.rotation_request.measured_fallbacks.is_empty());
        } else {
            assert_eq!(next.rotation_request.measured_fallbacks, ["b"]);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn cache_grace_cancellation_and_memory_pressure_leave_the_spare_usable() {
    let runtime = runtime_with_shared_model(Some("shared"));
    let now = crate::unix_time_ms();
    // Exercise the real settlement and binding path, not a synthetic hint.
    let mut seed = request(&runtime, 1, "shared");
    seed.prompt_affinity = Some("chat".into());
    let (selected, lease) = runtime.admit(&seed, now).await.unwrap();
    assert_eq!(selected.candidate_id, "a");
    lease.begin_rotation_dispatch().unwrap();
    lease.settle_rotation_success_with_usage(now, None, Some((100_000, 96_000)));
    runtime.bind_prompt_affinity_for_lease(Some("chat"), &lease, now);
    drop(lease);
    let _held = runtime
        .admit(&request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let mut warm = request(&runtime, 1, "shared");
    warm.prompt_affinity = Some("chat".into());
    warm.budget.work = crate::scheduler::rotation::WorkEstimate::new(512 * 1_024, 0);
    let start = Instant::now();
    let mut waiting = Box::pin(runtime.admit(&warm, now));
    assert!(poll!(&mut waiting).is_pending());
    drop(waiting);
    assert_eq!(queued(&runtime), (0, 0));
    warm.budget.retain_input_bytes(129 * 1_024 * 1_024);
    assert_eq!(runtime.admit(&warm, now).await.unwrap().0.candidate_id, "b");
    assert_eq!(start.elapsed(), Duration::ZERO);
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
        assert_eq!(
            runtime.recovery_retry_at(route, now, &request.budget),
            deadline
        );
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

#[test]
fn retry_availability_uses_only_the_exact_candidate() {
    let runtime = runtime_with_shared_model(Some("shared"));
    let now = crate::unix_time_ms();
    let mut request = request(&runtime, 0, "shared");
    request.tried.insert("a".into());
    let member = crate::scheduler::source_member_key("a");
    request.attempted_members.insert(member);
    let revision = runtime.lock_scheduler().candidate_permission_revision("a");
    request
        .budget
        .prefer_retry_candidate("a", "shared", revision, None, true, 30_000);
    request.retry = request.budget.retry_candidate();
    runtime
        .lock_scheduler()
        .set_cooldown("a", "shared", now + 2_000);

    assert_eq!(
        runtime.recovery_retry_at(request.route(), now, &request.budget),
        Some(now)
    );
    for lookup in [
        PoolScheduler::recovery_retry_at_for,
        PoolScheduler::earliest_retry_at_for,
    ] {
        assert_eq!(
            runtime.inspect_admission(&request, now, lookup),
            Some(now + 2_000)
        );
    }
    assert!(!runtime.admission_ready(&request, now));
    runtime.lock_scheduler().clear_cooldown("a", "shared");
    assert!(runtime.admission_ready(&request, now));
}

#[tokio::test(start_paused = true)]
async fn due_route_waits_for_the_recovery_permit_held_on_another_model() {
    let runtime = runtime();
    for model in ["model-a", "model-b"] {
        let (_, lease) = runtime
            .admit(&request(&runtime, 0, model), 100)
            .await
            .unwrap();
        lease.begin_rotation_dispatch().unwrap();
        lease.settle_rotation_transient(None, 100);
    }
    let (first, held) = runtime
        .admit(&request(&runtime, 0, "model-a"), 350)
        .await
        .unwrap();
    assert!(first.half_open_probe);
    held.begin_rotation_dispatch().unwrap();
    let pending = request(&runtime, 1, "model-b");
    let mut waiting = Box::pin(runtime.admit(&pending, 350));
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
        ("model-a", RotationOperation::Metadata),
    ] {
        let runtime = runtime();
        let now = crate::unix_time_ms();
        let mut initial = request(&runtime, 0, model);
        initial.operation = operation;
        let (_, held) = runtime.admit(&initial, now).await.unwrap();
        held.begin_rotation_dispatch().unwrap();
        // Pause between engine settlement and the physical reservation release.
        held.rotation_budget
            .with_budget(|budget| {
                runtime.lock_scheduler().settle_rotation(
                    held.reservation_id,
                    AttemptObservation {
                        execution: ExecutionObservation::committed(),
                        health: HealthObservation::Success,
                    },
                    budget,
                    now,
                )
            })
            .unwrap();
        held.rotation_settled.store(true, Ordering::Release);

        let mut pending = request(&runtime, 1, model);
        pending.operation = operation;
        let retry_at =
            || runtime.inspect_admission(&pending, now, PoolScheduler::recovery_retry_at_for);
        let snapshot = runtime.lock_scheduler().runtime_order(now);
        let member = snapshot.iter().find(|c| c.candidate_id == "a").unwrap();
        assert!(!member.available && member.capacity_wait);
        assert_eq!(
            retry_at(),
            None,
            "only physical release, not an immediate retry, can admit {operation:?}"
        );
        let mut waiting = Box::pin(runtime.admit(&pending, now));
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
        .admit(&request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let pending = request(&runtime, 0, "model-a");
    let mut waiting = Box::pin(runtime.admit(&pending, now));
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
        .admit(&request(&runtime, 0, "model-a"), now)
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
        .wait_for_recovery_event(request.route(), &request.budget, persistent)
        .await
}

#[tokio::test(start_paused = true)]
async fn principal_round_robin_is_independent_of_future_poll_order() {
    let runtime = runtime();
    let now = crate::unix_time_ms();
    let (_, held) = runtime
        .admit(&request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let a = request(&runtime, 0, "model-a");
    let a2 = request(&runtime, 0, "model-a");
    let b = request(&runtime, 1, "model-a");
    let c = request(&runtime, 2, "model-a");
    let mut fa = Box::pin(runtime.admit(&a, now));
    let mut fa2 = Box::pin(runtime.admit(&a2, now));
    let mut fb = Box::pin(runtime.admit(&b, now));
    let mut fc = Box::pin(runtime.admit(&c, now));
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
        .admit(&request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let (_, b) = runtime
        .admit(&request(&runtime, 0, "model-b"), now)
        .await
        .unwrap();
    let requests = [
        request(&runtime, 1, "model-a"),
        request(&runtime, 2, "model-b"),
    ];
    let mut waiting: FuturesUnordered<_> = requests
        .iter()
        .map(|request| runtime.admit(request, now))
        .collect();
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
        .admit(&request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let (_, b) = runtime
        .admit(&request(&runtime, 0, "model-b"), now)
        .await
        .unwrap();
    let cancelled = request(&runtime, 1, "model-a");
    let mut first = Box::pin(runtime.admit(&cancelled, now));
    assert!(poll!(&mut first).is_pending());
    let requests = [
        request(&runtime, 2, "model-a"),
        request(&runtime, 2, "model-b"),
    ];
    let mut others: FuturesUnordered<_> = requests
        .iter()
        .map(|request| runtime.admit(request, now))
        .collect();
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
        .admit(&request(&runtime, 0, "model-a"), now)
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
    let peer = request(&runtime, 1, "model-a");
    let mut waiting = FuturesUnordered::new();
    waiting.push(runtime.admit(&peer, now));
    waiting.push(runtime.admit(&owned, now));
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
            .admit(&request(&runtime, 1, "model-b"), now)
            .await
            .unwrap()
            .1
            .candidate_id(),
        "b"
    );

    let resumed = now + 2_000;
    let (_, lease) = runtime
        .admit(&request(&runtime, 0, "model-a"), resumed)
        .await
        .unwrap();
    let mut owner_wait = Box::pin(runtime.admit(&owned, resumed));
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
    let (_, lease) = runtime.admit(&reserved, now).await.unwrap();
    assert_eq!(lease.candidate_id(), "a");
    let queued_request = continuation(1);
    let mut waiting = Box::pin(runtime.admit(&queued_request, now));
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
        .admit(&request(&runtime, 2, "shared-model"), now)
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
        .admit(&request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let blocked_request = request(&runtime, 0, "model-a");
    let mut blocked = Box::pin(runtime.admit(&blocked_request, now));
    assert!(poll!(&mut blocked).is_pending());
    assert_eq!(queued(&runtime).0, 1);
    // No queue count/byte debit at all when independent capacity is free.
    let huge = request(&runtime, 1, "model-b");
    huge.budget.retain_input_bytes(usize::MAX);
    let (_, free) = runtime.admit(&huge, now).await.unwrap();
    assert_eq!(free.candidate_id(), "b");
    let overflow = request(&runtime, 1, "model-a");
    assert!(runtime.admit(&overflow, now).await.is_none());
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
async fn capacity_wait_can_use_a_route_whose_cooldown_elapses_without_a_release() {
    let runtime = runtime_with_shared_model(Some("shared"));
    let now = crate::unix_time_ms();
    let (_, held) = runtime
        .admit(&request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    assert!(runtime.set_cooldown_with_reason_for_model_at(
        "b",
        CooldownRequest {
            scope: "shared",
            retry_at_ms: now + 2_000,
            reason: crate::scheduler::CooldownReason::RateLimit,
            provider_clock: None,
        }
    ));

    let queued_request = request(&runtime, 1, "shared");
    let started = Instant::now();
    let mut waiting = Box::pin(runtime.admit(&queued_request, now));
    assert!(poll!(&mut waiting).is_pending());
    assert_eq!(queued(&runtime).0, 1);
    advance(Duration::from_millis(1_999)).await;
    assert!(poll!(&mut waiting).is_pending());
    advance(Duration::from_millis(1)).await;
    let (_, lease) = waiting.await.unwrap();
    assert_eq!(lease.candidate_id(), "b");
    assert_eq!(Instant::now() - started, Duration::from_secs(2));
    assert_eq!(queued(&runtime), (0, 0));
    drop((held, lease));
}

#[tokio::test(start_paused = true)]
async fn fully_reserved_pool_rejects_an_unsupported_route_without_queuing() {
    let runtime = runtime();
    let now = crate::unix_time_ms();
    let (_, a) = runtime
        .admit(&request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let (_, b) = runtime
        .admit(&request(&runtime, 1, "model-b"), now)
        .await
        .unwrap();
    assert!(runtime.lock_scheduler().all_capacity_reserved(now));
    let supported = request(&runtime, 2, "model-a");
    let mut waiting = Box::pin(runtime.admit(&supported, now));
    assert!(poll!(&mut waiting).is_pending());
    let unsupported = request(&runtime, 2, "model-missing");
    assert!(runtime.admit(&unsupported, now).await.is_none());
    assert_eq!(unsupported.budget.admission_stop_reason(), None);
    assert_eq!(queued(&runtime).0, 1);
    drop((waiting, a, b));
    assert_eq!(queued(&runtime), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn principal_limits_and_retained_bytes_are_released_synchronously_on_cancel() {
    let runtime = runtime();
    runtime.admission.lock().unwrap().limits.principal_requests = 1;
    let now = crate::unix_time_ms();
    let (_, held) = runtime
        .admit(&request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let one = request(&runtime, 0, "model-a");
    one.budget.retain_input_bytes(100);
    let charge = one.wait_charge().retained_bytes();
    let mut first = Box::pin(runtime.admit(&one, now));
    assert!(poll!(&mut first).is_pending());
    assert_eq!(queued(&runtime), (1, charge));
    assert!(
        runtime
            .admit(&request(&runtime, 0, "model-a"), now)
            .await
            .is_none()
    );
    let other_request = request(&runtime, 1, "model-a");
    let mut other = Box::pin(runtime.admit(&other_request, now));
    assert!(poll!(&mut other).is_pending());
    drop(first);
    assert_eq!(queued(&runtime).0, 1);
    let replacement_request = request(&runtime, 0, "model-a");
    let mut replacement = Box::pin(runtime.admit(&replacement_request, now));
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
        .admit(&request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let one = request(&runtime, 0, "model-a");
    one.budget.retain_input_bytes(200);
    let charge = one.wait_charge().retained_bytes();
    {
        let mut queue = runtime.admission.lock().unwrap();
        queue.limits.bytes = charge * 2;
        queue.limits.principal_bytes = charge;
    }
    let mut waiting = Box::pin(runtime.admit(&one, now));
    assert!(poll!(&mut waiting).is_pending());
    for principal in [0, 1] {
        let large = request(&runtime, principal, "model-a");
        large.budget.retain_input_bytes(usize::MAX);
        assert!(runtime.admit(&large, now).await.is_none());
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
        .admit(&request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let request = request(&runtime, 0, "model-a");
    let mut first = Box::pin(runtime.admit(&request, now));
    assert!(poll!(&mut first).is_pending());
    advance(Duration::from_secs(20)).await;
    drop(held);
    let (_, lease) = first.await.unwrap();
    // Keep that lease busy, and carry the logical request across a new pass.
    let mut second = Box::pin(runtime.admit(&request, now + 20_000));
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
async fn recovery_wait_counts_against_capacity_queue_limit() {
    let runtime = runtime();
    runtime.admission.lock().unwrap().limits.requests = 1;
    let now = crate::unix_time_ms();
    let (_, _held) = runtime
        .admit(&request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let request = request(&runtime, 0, "model-missing");
    let mut waiting = Box::pin(recovery(&runtime, &request, true));
    assert!(poll!(&mut waiting).is_pending());
    let other = super::tests::request(&runtime, 1, "model-a");
    assert!(runtime.admit(&other, now).await.is_none());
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
async fn provider_retry_limit_ends_both_waits_without_a_queue_timeout() {
    let runtime = runtime();
    let now = crate::unix_time_ms();
    let (_, _held) = runtime
        .admit(&request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let capacity = request(&runtime, 0, "model-a");
    let event_only = request(&runtime, 1, "model-missing");
    for request in [&capacity, &event_only] {
        request.budget.limit_rate_limit_recovery(4_000);
    }
    let mut capacity_wait = Box::pin(runtime.admit(&capacity, now));
    let mut event_wait = Box::pin(recovery(&runtime, &event_only, true));
    assert!(poll!(&mut capacity_wait).is_pending());
    assert!(poll!(&mut event_wait).is_pending());
    assert_eq!(queued(&runtime).0, 2);

    advance(Duration::from_secs(4)).await;
    assert!(capacity_wait.await.is_none());
    assert!(!event_wait.await);
    for request in [capacity, event_only] {
        assert_eq!(request.budget.admission_stop_reason(), None);
        assert!(!request.budget.can_dispatch());
        assert_eq!(request.budget.dispatches(), 0);
        assert_eq!(request.budget.wait_diagnostics().unwrap().total_ms, 4_000);
    }
    assert_eq!(queued(&runtime), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn a_route_without_a_due_time_does_not_start_the_bounded_retry_clock() {
    let runtime = runtime();
    runtime.set_route_recovery_window_ms(1_000);
    let request = request(&runtime, 0, "model-a");
    request.budget.configure_retry_window(1_000, false);
    let fence = runtime.fence_execution("a").unwrap();

    assert!(!recovery(&runtime, &request, false).await);
    assert!(request.budget.wait_diagnostics().is_none());
    advance(Duration::from_secs(1)).await;
    assert!(request.budget.can_dispatch());

    drop(fence);
    assert!(recovery(&runtime, &request, false).await);
    advance(Duration::from_secs(1)).await;
    assert!(!request.budget.can_dispatch());
    assert_eq!(request.budget.admission_stop_reason(), None);
}

#[tokio::test(start_paused = true)]
async fn persistent_siwc_quota_wait_survives_handoff_until_opt_out() {
    let runtime = runtime();
    runtime.set_route_recovery_enabled(true);
    let request = request(&runtime, 0, "model-a");
    let budget = &request.budget;
    budget.configure_retry_window(600_000, true);
    budget.limit_siwc_quota_recovery(600_000);
    let handoff = budget.clone();
    advance(Duration::from_secs(29)).await;
    handoff.configure_retry_window(600_000, true);
    handoff.limit_siwc_quota_recovery(600_000);
    assert!(handoff.can_dispatch());
    let _fence = runtime.fence_execution("a").unwrap();
    let mut waiting = Box::pin(recovery(&runtime, &request, true));
    assert!(poll!(&mut waiting).is_pending());
    advance(Duration::from_secs(90)).await;
    assert!(poll!(&mut waiting).is_pending());
    assert!(handoff.can_dispatch());
    runtime.set_route_recovery_enabled(false);
    assert!(!waiting.await);
    handoff.configure_retry_window(600_000, false);
    assert!(!handoff.can_dispatch());
    assert!(handoff.start_wire_attempt().is_none());
    assert_eq!(queued(&runtime), (0, 0));
    let diagnostics = budget.wait_diagnostics().unwrap();
    assert_eq!(diagnostics.pool_event.unwrap().duration_ms, 90_000);
    assert_eq!(
        diagnostics.stop_reason,
        Some(AdmissionStopReason::WaitExpired)
    );
}

#[tokio::test(start_paused = true)]
async fn siwc_quota_recovery_allows_early_availability_but_not_the_deadline() {
    let runtime = runtime();
    runtime.set_route_recovery_enabled(true);
    let request = request(&runtime, 0, "model-a");
    request.budget.configure_retry_window(1_000, true);
    request.budget.limit_siwc_quota_recovery(1_000);
    let fence = runtime.fence_execution("a").unwrap();
    let mut waiting = Box::pin(recovery(&runtime, &request, true));
    assert!(poll!(&mut waiting).is_pending());
    advance(Duration::from_millis(250)).await;
    drop(fence);
    assert!(waiting.await);
    let now = Instant::now();
    assert!(request.budget.can_dispatch());
    let due = now + Duration::from_millis(750);
    assert!(!request.budget.skip_unreachable_quota_wait(now, due));
    request.budget.configure_retry_window(1_000, false);
    assert!(request.budget.skip_unreachable_quota_wait(now, due));
    assert_eq!(request.budget.wait_diagnostics().unwrap().total_ms, 250);
}

#[tokio::test(start_paused = true)]
async fn websocket_quota_recovery_charges_the_whole_turn_across_handoffs() {
    for early in [true, false] {
        let runtime = runtime();
        runtime.set_route_recovery_enabled(true);
        let request = request(&runtime, 0, "model-a");
        let budget = &request.budget;
        let ingress = Instant::now();
        budget.mark_websocket_ingress(ingress);
        budget.configure_retry_window(30_000, true);
        advance(Duration::from_secs(24)).await;
        budget.limit_siwc_quota_recovery(30_000);
        let send_deadline = Instant::now() + Duration::from_secs(30);
        let handoff = budget.clone();
        advance(Duration::from_secs(2)).await;
        handoff.mark_websocket_ingress(Instant::now());
        handoff.limit_siwc_quota_recovery(600_000);
        assert_eq!(handoff.websocket_ingress(), Some(ingress));
        assert!(handoff.can_dispatch());
        let fence = runtime.fence_execution("a").unwrap();
        let mut waiting = Box::pin(recovery(&runtime, &request, true));
        assert!(poll!(&mut waiting).is_pending());
        advance(Duration::from_secs(if early { 3 } else { 4 })).await;
        if !early {
            assert_eq!(poll!(&mut waiting), std::task::Poll::Ready(false));
        }
        drop(fence);
        if early {
            assert!(waiting.await);
        }
        assert_eq!(
            handoff
                .wait_deadlines(true)
                .recovery_open_at(Instant::now()),
            early
        );
        assert_eq!(budget.admission_stop_reason(), None);
        assert_eq!(queued(&runtime), (0, 0));
        assert_eq!(
            budget.wait_diagnostics().unwrap().total_ms,
            if early { 3_000 } else { 4_000 }
        );
        // The separate send limit starts at the first rejection, not the
        // repeated refusal or a later handoff.
        advance(send_deadline - Instant::now()).await;
        assert!(!handoff.can_dispatch());
        assert!(handoff.start_wire_attempt().is_none());
    }
}

#[tokio::test(start_paused = true)]
async fn late_websocket_quota_refusal_can_take_a_ready_route_but_never_queues() {
    for persistent in [true, false] {
        let runtime = runtime();
        runtime.set_route_recovery_enabled(persistent);
        let now = crate::unix_time_ms();
        let (_, held) = runtime
            .admit(&request(&runtime, 0, "model-a"), now)
            .await
            .unwrap();
        let pending = request(&runtime, 1, "model-a");
        let budget = &pending.budget;
        budget.mark_websocket_ingress(Instant::now());
        budget.configure_retry_window(30_000, persistent);
        assert!(budget.start_dispatch().is_some());
        advance(Duration::from_secs(31)).await;
        budget.observe_rejection();
        budget.limit_siwc_quota_recovery(30_000);
        let refusal = Instant::now();
        assert!(runtime.admit(&pending, now).await.is_none());
        assert!(!recovery(&runtime, &pending, persistent).await);
        drop(held);
        // No new recovery pass, even when a pool event raced the timeout.
        assert!(!recovery(&runtime, &pending, persistent).await);
        let (_, _lease) = runtime.admit(&pending, now).await.unwrap();
        assert!(budget.start_wire_attempt().is_some());
        assert!(budget.start_dispatch().is_some());
        assert_eq!(Instant::now(), refusal);
        assert!(budget.wait_diagnostics().is_none());
        assert_eq!(queued(&runtime), (0, 0));
    }
}

#[tokio::test(start_paused = true)]
async fn websocket_without_a_siwc_refusal_does_not_acquire_a_turn_timeout() {
    let budget = SharedRequestBudget::for_incoming_request(2);
    budget.mark_websocket_ingress(Instant::now());
    budget.configure_retry_window(30_000, true);
    budget.limit_rate_limit_recovery(30_000);
    advance(Duration::from_secs(301)).await;
    assert!(budget.can_dispatch());
    assert!(budget.wait_deadlines(true).deadline().is_none());
    assert!(!budget.skip_unreachable_quota_wait(Instant::now(), Instant::now()));
}

#[tokio::test(start_paused = true)]
async fn a_due_time_beyond_the_bounded_window_does_not_enter_the_queue() {
    let runtime = runtime();
    runtime.set_route_recovery_window_ms(1_000);
    let request = request(&runtime, 0, "model-a");
    assert!(runtime.set_cooldown_with_reason_for_model_at(
        "a",
        CooldownRequest {
            scope: "model-a",
            retry_at_ms: crate::unix_time_ms() + 10_000,
            reason: crate::scheduler::CooldownReason::RateLimit,
            provider_clock: None,
        }
    ));
    let started = Instant::now();
    assert!(!recovery(&runtime, &request, false).await);
    assert_eq!(Instant::now(), started);
    assert!(request.budget.wait_diagnostics().is_none());
    assert_eq!(request.budget.admission_stop_reason(), None);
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
    let delay = request
        .budget
        .wait_diagnostics()
        .unwrap()
        .last_recovery_delay_ms
        .unwrap();
    assert!((1..=2_000).contains(&delay));
    let early = Duration::from_millis(delay / 2);
    advance(early).await;
    assert!(poll!(&mut waiting).is_pending());
    advance(Duration::from_secs(2) - early).await;
    assert!(waiting.await);
    assert_eq!(queued(&runtime), (0, 0));
    assert_eq!(request.budget.dispatches(), 0);
    let diagnostics = request.budget.wait_diagnostics().unwrap();
    assert_eq!(diagnostics.total_ms, 2_000);
    assert_eq!(diagnostics.recovery.as_ref().unwrap().count, 1);
    assert_eq!(diagnostics.recovery.as_ref().unwrap().duration_ms, 2_000);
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
