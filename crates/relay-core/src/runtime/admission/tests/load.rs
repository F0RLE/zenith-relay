//! Synthetic contention through the real reservation queue, without provider I/O.

use super::*;
use futures_util::{StreamExt, poll, stream::FuturesUnordered};
use std::collections::HashMap;

const MEMBERS: usize = 100;
const REQUESTS: usize = 1_000;
const MODEL: &str = "shared-model";

fn large_runtime(principals: usize) -> GatewayRuntime {
    let ids: Vec<_> = (0..MEMBERS).map(|n| format!("upstream-{n:03}")).collect();
    let mut policy = crate::PoolRoutingPolicy {
        mode: crate::PoolRoutingMode::RoundRobin,
        ..Default::default()
    };
    policy.members = ids
        .iter()
        .map(|id| crate::PoolRoutingMember {
            kind: crate::PoolMemberKind::Source,
            id: id.clone(),
            weight: 1,
            max_concurrency: 1,
            requests_per_minute: 0,
        })
        .collect();
    GatewayRuntime::from_pool(
        ids.iter()
            .map(|id| {
                RuntimeSource::unrestricted(ProviderSource {
                    id: id.clone(),
                    name: id.clone(),
                    base_url: "https://example.test/v1".into(),
                    api_key: "synthetic".into(),
                    wire_api: WireApi::Responses,
                    models: vec![MODEL.into()],
                    proxy_url: None,
                })
            })
            .collect(),
        (0..principals)
            .map(|n| {
                RuntimeLocalKey::unrestricted(LocalGatewayKey {
                    id: format!("key-{n}"),
                    secret: format!("synthetic-{n}"),
                })
            })
            .collect(),
        GatewayRuntimeOptions {
            pool_routing: Some(policy),
            ..Default::default()
        },
        Arc::new(|_| {}),
    )
    .unwrap()
}

#[tokio::test(start_paused = true)]
#[ignore = "run explicitly to measure a burst on a large pool"]
async fn thousand_request_burst_on_hundred_members() {
    let runtime = large_runtime(REQUESTS);
    let now = crate::unix_time_ms();
    let polls = std::cell::Cell::new(0usize);
    let started = std::time::Instant::now();
    let mut pending = FuturesUnordered::new();
    for principal in 0..REQUESTS {
        let runtime = &runtime;
        let request = request(runtime, principal, MODEL);
        let polls = &polls;
        pending.push(async move {
            let result = {
                let mut admission = std::pin::pin!(runtime.admit(&request, now));
                std::future::poll_fn(|cx| {
                    polls.set(polls.get() + 1);
                    admission.as_mut().poll(cx)
                })
                .await
            };
            (request.budget, result, started.elapsed())
        });
    }
    let mut in_flight = VecDeque::new();
    let mut per_member = HashMap::new();
    let mut wait_us = Vec::new();
    let mut admitted = |(budget, result, elapsed): (
        SharedRequestBudget,
        Option<(Selection, CandidateLease)>,
        Duration,
    )| {
        wait_us.push(elapsed.as_micros());
        let (selection, lease) = result.expect("compatible healthy supply");
        *per_member.entry(selection.candidate_id).or_insert(0) += 1;
        lease.begin_rotation_http_dispatch().unwrap();
        assert_eq!(budget.dispatches(), 1);
        lease
    };
    for _ in 0..MEMBERS {
        in_flight.push_back(admitted(pending.next().await.unwrap()));
    }
    assert!(poll!(pending.next()).is_pending());
    assert_eq!(queued(&runtime).0, REQUESTS - MEMBERS);
    let enqueue = started.elapsed();
    // Keep occupancy constant so each completion opens only one physical slot.
    while !pending.is_empty() {
        let held = in_flight.pop_front().unwrap();
        held.settle_rotation_success(now);
        in_flight.push_back(admitted(pending.next().await.unwrap()));
    }
    drop(in_flight);
    wait_us.sort_unstable();
    eprintln!(
        "{MEMBERS} members, {REQUESTS} requests: enqueue_us={}, drain_us={}, \
         admission_p95_us={}, admission_p99_us={}, polls={}",
        enqueue.as_micros(),
        started.elapsed().saturating_sub(enqueue).as_micros(),
        wait_us[REQUESTS * 95 / 100],
        wait_us[REQUESTS * 99 / 100],
        polls.get()
    );
    assert_eq!(queued(&runtime), (0, 0));
    assert_eq!(per_member.len(), MEMBERS);
    assert!(per_member.values().all(|used| *used == REQUESTS / MEMBERS));
    assert!(
        runtime
            .candidate_runtime_order()
            .iter()
            .all(|candidate| candidate.active_request_count == 0)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "run explicitly to stress concurrent admission and release"]
async fn a_thousand_waiters_drain_after_parallel_releases() {
    let runtime = Arc::new(large_runtime(MEMBERS));
    let now = crate::unix_time_ms();
    let mut held = Vec::with_capacity(MEMBERS);
    for principal in 0..MEMBERS {
        let (_, lease) = runtime
            .admit(&request(&runtime, principal, MODEL), now)
            .await
            .unwrap();
        lease.begin_rotation_http_dispatch().unwrap();
        held.push(lease);
    }
    tokio::time::timeout(Duration::from_secs(20), async {
        let (parked, mut arrivals) = tokio::sync::mpsc::channel(REQUESTS);
        let mut jobs = tokio::task::JoinSet::new();
        for n in 0..REQUESTS {
            let (runtime, parked) = (runtime.clone(), parked.clone());
            jobs.spawn(async move {
                let request = request(&runtime, n % MEMBERS, MODEL);
                let budget = request.budget.clone();
                let mut admission = std::pin::pin!(runtime.admit(&request, now));
                assert!(poll!(admission.as_mut()).is_pending());
                parked.try_send(()).unwrap();
                let (_, lease) = admission.await.expect("healthy slot");
                lease.begin_rotation_http_dispatch().unwrap();
                tokio::task::yield_now().await;
                lease.settle_rotation_success(crate::unix_time_ms());
                assert_eq!(budget.dispatches(), 1);
                assert_eq!(budget.with_budget(|b| b.wire_attempts()), 1);
            });
        }
        drop(parked);
        for _ in 0..REQUESTS {
            assert!(arrivals.recv().await.is_some());
        }
        assert_eq!(queued(&runtime).0, REQUESTS);

        let mut releases = tokio::task::JoinSet::new();
        for lease in held {
            releases.spawn(async move {
                lease.settle_rotation_success(crate::unix_time_ms());
            });
        }
        while let Some(released) = releases.join_next().await {
            released.unwrap();
        }
        while let Some(completed) = jobs.join_next().await {
            completed.unwrap();
        }
    })
    .await
    .expect("parallel releases must not leave a waiter asleep");
    assert_eq!(queued(&runtime), (0, 0));
    assert!(
        runtime
            .candidate_runtime_order()
            .iter()
            .all(|candidate| candidate.active_request_count == 0)
    );
}

#[tokio::test(start_paused = true)]
async fn mixed_text_and_image_waiters_remain_bounded_and_principal_fair() {
    run_mixed_waiters(64).await;
}

/// An opt-in, reproducible high-contention check near the per-principal cap.
/// It is intentionally excluded from the ordinary suite's execution time.
#[tokio::test(start_paused = true)]
#[ignore = "run explicitly to measure high-contention admission"]
async fn large_mixed_queue_reaches_per_principal_limit_without_starvation() {
    run_mixed_waiters(256).await;
}

async fn run_mixed_waiters(per_principal: usize) {
    let runtime = runtime();
    let now = crate::unix_time_ms();
    let (_, held_a) = runtime
        .admit(&request(&runtime, 0, "model-a"), now)
        .await
        .unwrap();
    let (_, held_b) = runtime
        .admit(&request(&runtime, 1, "model-b"), now)
        .await
        .unwrap();

    let mut pending = FuturesUnordered::new();
    let mut expected_retained = 0usize;
    let started = std::time::Instant::now();
    for sequence in 0..per_principal {
        for principal in 0..3 {
            let (model, operation) = match sequence % 3 {
                0 => ("model-a", RotationOperation::Text),
                1 => ("model-b", RotationOperation::Text),
                _ => ("gpt-image-2", RotationOperation::Image),
            };
            let waiter = AdmissionRequest {
                operation,
                ..request(&runtime, principal, model)
            };
            waiter.budget.retain_input_bytes(8 * 1024);
            expected_retained += waiter.wait_charge().retained_bytes();
            let runtime = &runtime;
            let enqueued_at = std::time::Instant::now();
            pending.push(async move {
                let budget = waiter.budget.clone();
                let admitted = runtime.admit(&waiter, now).await;
                (principal, budget, admitted, enqueued_at.elapsed())
            });
        }
    }
    assert!(poll!(pending.next()).is_pending());
    let enqueue_elapsed = started.elapsed();
    assert_eq!(queued(&runtime), (3 * per_principal, expected_retained));
    assert!(expected_retained < AdmissionLimits::default().bytes);
    drop((held_a, held_b));

    let started = std::time::Instant::now();
    let mut served = [0usize; 3];
    let mut queue_wait_ns = Vec::new();
    while let Some((principal, budget, admitted, waited)) = pending.next().await {
        queue_wait_ns.push(waited.as_nanos());
        let (_, lease) = admitted.expect("a queued, compatible route remains available");
        served[principal] += 1;
        // Each principal had waiters from the start. The queue may select the
        // other free physical route, but cannot starve any one principal.
        if served.iter().sum::<usize>() >= 12 {
            let range = served.iter().max().unwrap() - served.iter().min().unwrap();
            assert!(
                range <= 3,
                "principal service skew exceeded three: {served:?}"
            );
        }
        lease.begin_rotation_http_dispatch().unwrap();
        lease.settle_rotation_success(now);
        assert_eq!(budget.dispatches(), 1);
        assert_eq!(budget.with_budget(|budget| budget.wire_attempts()), 1);
    }
    eprintln!(
        "served {} queued requests, peak retained {} bytes, enqueue {:?}, drain {:?}",
        3 * per_principal,
        expected_retained,
        enqueue_elapsed,
        started.elapsed()
    );
    queue_wait_ns.sort_unstable();
    eprintln!(
        "admission_wait_ns p50={} p95={} p99={}",
        queue_wait_ns[queue_wait_ns.len() / 2],
        queue_wait_ns[queue_wait_ns.len() * 95 / 100],
        queue_wait_ns[queue_wait_ns.len() * 99 / 100],
    );
    assert_eq!(served, [per_principal; 3]);
    assert_eq!(queued(&runtime), (0, 0));
    assert!(
        runtime
            .candidate_runtime_order()
            .iter()
            .all(|candidate| candidate.active_request_count == 0)
    );
}
