//! Synthetic lifecycle regressions and opt-in local scheduling measurements.

use super::*;
use std::time::Instant;

fn member(id: &str) -> RotationCandidate {
    let mut member = RotationCandidate::new(id, "text", "text-model").with_capacity(id, 4);
    member.add_route("image", "image-model", RotationOperation::Image);
    member.add_route("compact", "text-model", RotationOperation::Compaction);
    member
}

#[test]
fn provisional_turns_never_erase_newer_confirmed_claims() {
    for mode in [RotationMode::WeightedRoundRobin, RotationMode::RoundRobin] {
        let mut engine = RotationEngine::default();
        engine.set_mode(mode);
        for id in ["a", "b", "c"] {
            engine.upsert(member(id)).unwrap();
        }
        let reserve = |e: &mut RotationEngine, id| {
            e.reserve(
                &RotationRequest::new(RequestId(id), "text", "text-model"),
                0,
            )
            .unwrap()
        };
        let first = reserve(&mut engine, 1);
        let second = reserve(&mut engine, 2);
        let third = reserve(&mut engine, 3);
        assert_eq!(
            [
                first.candidate_id.as_str(),
                second.candidate_id.as_str(),
                third.candidate_id.as_str()
            ],
            ["a", "b", "c"]
        );
        for lease in [&third, &first] {
            engine.confirm_external_claim(lease.lease_id);
            assert!(!engine.release_unstarted(lease.lease_id));
            assert_eq!(
                engine.begin_dispatch_at(
                    lease.lease_id,
                    &mut RequestBudget::default_for(lease.request_id),
                    0
                ),
                Err(DispatchStartError::AlreadyStarted)
            );
        }
        assert!(engine.release_unstarted(second.lease_id));
        for id in [first.lease_id, third.lease_id] {
            assert!(engine.finish_external_reservation(id, ExternalOutcome::Unscored, 1));
        }
        let next = reserve(&mut engine, 4);
        let expected = if mode == RotationMode::RoundRobin {
            "a"
        } else {
            "b"
        };
        assert_eq!(next.candidate_id, expected);
        assert!(engine.release_unstarted(next.lease_id));
        assert!(
            engine
                .round_robin_cursor
                .values()
                .all(|r| r.pending.is_empty())
        );
        assert!(engine.credits().all(|c| c.pending == 0));
        assert_eq!(engine.active_leases(), 0);
    }
}

#[test]
#[ignore = "synthetic claim churn; no provider or storage I/O"]
fn weighted_dispatches_under_asymmetric_claim_loss() {
    let mut engine = RotationEngine::default();
    engine.set_mode(RotationMode::WeightedRoundRobin);
    for (id, weight) in [("a", 1), ("b", 3)] {
        let mut route = member(id);
        route.weight = weight;
        engine.upsert(route).unwrap();
    }
    let mut dispatched = [0; 2];
    let mut refused = 0;
    for id in 1..=100_000 {
        let request = RotationRequest::new(RequestId(id), "text", "text-model");
        let lease = engine.reserve(&request, id).unwrap();
        let b = lease.candidate_id == "b";
        if !b && id % 3 != 0 {
            assert!(engine.release_unstarted(lease.lease_id));
            refused += 1;
        } else {
            engine.confirm_external_claim(lease.lease_id);
            dispatched[usize::from(b)] += 1_i32;
            assert!(engine.finish_external_reservation(
                lease.lease_id,
                ExternalOutcome::Unscored,
                id
            ));
        }
    }
    assert!(refused > 0);
    assert!((dispatched[0] * 3 - dispatched[1]).abs() <= 2);
    assert_eq!(engine.active_leases(), 0);
    eprintln!("dispatched={dispatched:?} pre_claim_refused={refused}");
}

#[test]
#[ignore = "local comparison; fixed synthetic traffic, no provider I/O"]
fn automatic_pool_comparison() {
    for size in [10, 100, 500, 1_000, 10_000] {
        if !crate::scheduler::measurement_size(size as usize) {
            continue;
        }
        let mut engine = RotationEngine::default();
        for index in 0..size {
            let mut candidate = member(&format!("member-{index:04}"));
            candidate.quota = QuotaState::Available;
            candidate.quota_remaining_basis_points = Some(8_000 + index % 400);
            candidate.quota_observed_at_ms = Some(0);
            engine.upsert(candidate).unwrap();
        }
        let mut warm = 0;
        let mut pending = std::collections::VecDeque::new();
        let mut samples = Vec::new();
        let mut members = BTreeSet::new();
        for turn in 0..600 {
            let mut request = RotationRequest::new(RequestId(turn), "text", "text-model");
            if turn % 3 != 0 {
                request.preferred = Some(format!("member-{:04}", (turn / 3) % size));
            }
            let start = Instant::now();
            let expected = engine.select(&request, turn).unwrap();
            let lease = engine.reserve(&request, turn).unwrap();
            samples.push(start.elapsed().as_micros());
            assert_eq!(expected.candidate_id, lease.candidate_id);
            warm += usize::from(request.preferred.as_ref() == Some(&lease.candidate_id));
            members.insert(lease.candidate_id);
            pending.push_back(lease.lease_id);
            if pending.len() > 12 {
                assert!(engine.release_unstarted(pending.pop_front().unwrap()));
            }
        }
        for id in pending {
            assert!(engine.release_unstarted(id));
        }
        assert_eq!(engine.active_leases(), 0);
        samples.sort_unstable();
        eprintln!(
            "members={size} warm={warm}/400 used={} preview+reserve p50={}us p95={}us",
            members.len(),
            samples[300],
            samples[570]
        );
    }
}

#[test]
fn mixed_operations_and_lifecycle_churn_release_all_state() {
    let mut engine = RotationEngine::default();
    let ids = ["a", "b", "c", "d"];
    for id in ids {
        engine.upsert(member(id)).unwrap();
    }
    let mut pending = Vec::<(u64, RotationLease, RequestBudget)>::new();
    let mut served = BTreeMap::<String, usize>::new();
    for step in 0..4_000u64 {
        let now = 1_000 + step * 10;
        let mut index = 0;
        while index < pending.len() {
            if pending[index].0 > now {
                index += 1;
                continue;
            }
            let (_, lease, budget) = pending.swap_remove(index);
            let unknown = lease.request_id.0.is_multiple_of(13);
            let settlement = engine
                .settle(
                    lease.lease_id,
                    AttemptObservation {
                        execution: if unknown {
                            ExecutionObservation::unknown()
                        } else {
                            ExecutionObservation::committed()
                        },
                        health: if unknown {
                            HealthObservation::Unknown
                        } else {
                            HealthObservation::Success
                        },
                    },
                    &budget,
                    now,
                )
                .unwrap();
            assert!(matches!(settlement.retry, RetryDecision::Stop(_)));
        }
        if step.is_multiple_of(97) {
            engine.set_enabled("b", step.is_multiple_of(194));
        }
        if step.is_multiple_of(211) {
            let draining = !step.is_multiple_of(422);
            engine.sync_candidate_state(
                "c",
                true,
                draining,
                AuthState::Ready,
                QuotaState::Unknown,
                RateState::Ready,
            );
        }
        if step.is_multiple_of(257) {
            engine.set_quota(
                "d",
                QuotaState::Exhausted {
                    reset_at_ms: Some(now + 50),
                },
            );
        } else if step % 257 == 8 {
            engine.set_quota("d", QuotaState::Available);
            engine.set_quota_remaining("d", Some(8_000), Some(now));
        }
        if step.is_multiple_of(401) {
            engine.remove("b").unwrap();
            engine.upsert(member("b")).unwrap();
        }
        if step.is_multiple_of(503) {
            engine.set_mode(if step.is_multiple_of(1_006) {
                RotationMode::Automatic
            } else {
                RotationMode::RoundRobin
            });
        }
        let (route, model, operation) = match step % 3 {
            0 => ("text", "text-model", RotationOperation::Text),
            1 => ("image", "image-model", RotationOperation::Image),
            _ => ("compact", "text-model", RotationOperation::Compaction),
        };
        let request =
            RotationRequest::new(RequestId(step + 1), route, model).with_operation(operation);
        if let Ok(lease) = engine.reserve(&request, now) {
            *served.entry(lease.candidate_id.clone()).or_default() += 1;
            let mut budget = RequestBudget::default_for(request.request_id);
            engine.begin_dispatch(lease.lease_id, &mut budget).unwrap();
            if step.is_multiple_of(11) {
                engine.cancel(lease.lease_id, &budget, now).unwrap();
            } else {
                pending.push((now + 10 + (step % 9) * 20, lease, budget));
            }
        }
        assert_eq!(engine.active_leases(), pending.len());
        for id in ids {
            assert!(engine.capacity_in_flight(id) <= 4);
        }
        assert!(engine.circuits.len() <= 12);
        assert!(engine.health.len() <= 12);
        assert!(engine.credits().count() <= 12);
        assert!(engine.round_robin_cursor.len() <= 3);
    }
    for (_, lease, budget) in pending {
        engine.cancel(lease.lease_id, &budget, 50_000).unwrap();
    }
    assert_eq!(engine.active_leases(), 0);
    assert!(engine.capacity_in_flight.is_empty());
    for id in ids {
        assert!(
            served[id] > 50,
            "member {id} did not receive useful traffic"
        );
        assert_eq!(engine.in_flight(id), 0);
        engine.remove(id).unwrap();
    }
    assert!(engine.circuits.is_empty());
    assert!(engine.health.is_empty());
    assert!(engine.rotation_credit.is_empty());
    assert!(engine.physical.is_empty());
    assert!(engine.round_robin_cursor.is_empty());
}

#[test]
fn round_robin_discards_cursors_only_after_the_last_route_is_removed() {
    let mut engine = RotationEngine::default();
    engine.set_mode(RotationMode::RoundRobin);
    for revision in 0..100 {
        let route = format!("route-{revision}");
        for id in ["a", "b"] {
            engine
                .upsert(RotationCandidate::new(id, &route, "model"))
                .unwrap();
        }
        let request = RotationRequest::new(RequestId(revision), &route, "model");
        let lease = engine.reserve(&request, 0).unwrap();
        assert!(engine.release_unstarted(lease.lease_id));
        assert_eq!(engine.round_robin_cursor.len(), 1);
    }
    engine.remove("a").unwrap();
    assert_eq!(engine.round_robin_cursor.len(), 1);
    engine.remove("b").unwrap();
    assert!(engine.round_robin_cursor.is_empty());
}

#[test]
#[ignore = "local timing probe; no provider I/O or machine-dependent timing assertions"]
fn scheduling_latency_under_contention() {
    for members in [2, 16, 64] {
        let mut engine = RotationEngine::default();
        for id in 0..members {
            engine.upsert(member(&format!("member-{id}"))).unwrap();
        }
        let engine = Mutex::new(engine);
        let barrier = std::sync::Barrier::new(4);
        let samples = std::thread::scope(|scope| {
            let workers = (0..4)
                .map(|worker| {
                    let engine = &engine;
                    let barrier = &barrier;
                    scope.spawn(move || {
                        let mut samples = Vec::new();
                        barrier.wait();
                        for sequence in 0..1_000 {
                            let request = RotationRequest::new(
                                RequestId(worker * 1_000 + sequence),
                                "text",
                                "text-model",
                            );
                            let waiting = Instant::now();
                            let mut engine = engine.lock().unwrap();
                            let lock_wait = waiting.elapsed();
                            let selecting = Instant::now();
                            let lease = engine.reserve(&request, 0).unwrap();
                            let selection = selecting.elapsed();
                            assert!(engine.release_unstarted(lease.lease_id));
                            drop(engine);
                            samples.push((lock_wait.as_nanos(), selection.as_nanos()));
                        }
                        samples
                    })
                })
                .collect::<Vec<_>>();
            workers
                .into_iter()
                .flat_map(|worker| worker.join().unwrap())
                .collect::<Vec<_>>()
        });
        for (name, mut times) in [
            (
                "lock_wait",
                samples.iter().map(|sample| sample.0).collect::<Vec<_>>(),
            ),
            (
                "reserve",
                samples.iter().map(|sample| sample.1).collect::<Vec<_>>(),
            ),
        ] {
            times.sort_unstable();
            eprintln!(
                "members={members} {name}_ns p50={} p95={} p99={}",
                times[times.len() / 2],
                times[times.len() * 95 / 100],
                times[times.len() * 99 / 100],
            );
        }
        assert_eq!(engine.lock().unwrap().active_leases(), 0);
    }
}
