use super::*;
use std::time::Instant;

fn register(engine: &mut RotationEngine, index: u64) -> String {
    let id = format!("member-{index:04}");
    let mut candidate = RotationCandidate::new(&id, "text", "text-model").with_capacity(&id, 4);
    candidate.add_route("image", "image-model", RotationOperation::Image);
    candidate.add_route("compact", "text-model", RotationOperation::Compaction);
    candidate.quota = QuotaState::Available;
    candidate.quota_remaining_basis_points = Some(8_000 + index % 400);
    candidate.quota_observed_at_ms = Some(0);
    engine.upsert(candidate).unwrap();
    id
}

fn record_success(engine: &mut RotationEngine, id: &str, sequence: u64) {
    let request = RotationRequest::new(RequestId(sequence), "text", "text-model").with_owner(id);
    let lease = engine.reserve(&request, 0).unwrap();
    let mut budget = RequestBudget::default_for(request.request_id);
    engine.begin_dispatch(lease.lease_id, &mut budget).unwrap();
    engine
        .settle(
            lease.lease_id,
            AttemptObservation {
                execution: ExecutionObservation::committed(),
                health: HealthObservation::Success,
            },
            &budget,
            1,
        )
        .unwrap();
}

// Reference the point queries, not the optimized scoped iterator. A quote
// narrows access; only automatic mode can prefer a cheaper physical alias.
fn check_wave(
    engine: &RotationEngine,
    request: &RotationRequest,
    now: u64,
    prices: Option<&Prices>,
) {
    let mut expected = Vec::new();
    for (id, runtime) in &engine.candidates {
        if prices.is_some_and(|p| !p.contains_key(id)) {
            continue;
        }
        let CandidateAvailability::Ready { recovery } =
            engine.candidate_availability(request, id, now)
        else {
            continue;
        };
        let price = prices
            .filter(|_| engine.mode == RotationMode::Automatic)
            .map(|p| p[id]);
        expected.push((&runtime.candidate.capacity_key, price, id, recovery));
    }
    if engine.physical.len() != engine.candidates.len() {
        expected.sort_unstable();
        expected.dedup_by_key(|row| row.0);
    }
    let ready = engine.admit_wave(request, now, prices);
    assert_eq!(ready.len(), expected.len());
    for (member, (key, _, id, recovery)) in ready.iter().zip(expected) {
        assert_eq!(&member.keys.id, id);
        assert_eq!(member.recovery, recovery);
        assert_eq!(member.active_work, engine.active_work(request, key));
        assert_eq!(member.effective_capacity, engine.load_target(key, now));
        let candidate = engine.candidate(id).unwrap();
        assert_eq!(engine.member_limit(candidate), engine.manual_capacity(key));
        assert_eq!(
            member.resources.remaining,
            engine.member_quota(candidate, &request.model, now)
        );
        assert_eq!(
            member.resources.credits,
            engine.fresh_provider_credits(id, now)
        );
        assert_eq!(
            member.affinity_work,
            engine.recent_affinity_work(key, now).max(
                request
                    .shared_affinity_work
                    .get(key)
                    .copied()
                    .unwrap_or_default()
            )
        );
    }
    if prices.is_none() {
        let trace = engine.decision_trace(request, now);
        assert_eq!(
            trace.selected_candidate_id,
            engine.select(request, now).map(|s| s.candidate_id)
        );
    }
}

#[test]
fn scoped_waves_match_point_lookups_across_edits_owners_and_prices() {
    let mut engine = RotationEngine::default();
    let ids: Vec<_> = (0..12).map(|i| register(&mut engine, i)).collect();
    let prices: Prices = ids
        .iter()
        .enumerate()
        .skip(1)
        .map(|(i, id)| (id.clone(), (12 - i) as u64))
        .collect();
    record_success(&mut engine, &ids[6], 1);
    let request = RotationRequest::new(RequestId(2), "text", "text-model");
    let busy = engine
        .reserve(&request.clone().with_owner(&ids[0]), 2)
        .unwrap();
    let replacement = engine.remove(&ids[0]).unwrap().with_capacity(&ids[0], 1);
    engine.upsert(replacement).unwrap();
    assert_eq!(
        engine.candidate_availability(&request, &ids[0], 3),
        CandidateAvailability::Busy(CandidateBlockReason::CapacityBusy)
    );
    engine.set_auth(&ids[1], AuthState::NeedsRefresh);
    engine.set_quota(&ids[2], QuotaState::Stale);
    engine.set_quota(
        &ids[3],
        QuotaState::CreditFallback {
            reset_at_ms: Some(40),
        },
    );
    engine.set_provider_credits(&ids[3], Some(33), false, Some(3));
    engine.set_rate(&ids[4], RateState::Limited { not_before_ms: 20 });
    let mut linked = engine.remove(&ids[5]).unwrap();
    linked.quota = QuotaState::Unknown;
    linked.quota_reference = Some(crate::CandidateQuotaReference {
        source_account_id: "verified-reader".into(),
        remaining_basis_points: 3_500,
        observed_at_ms: 3,
        valid_until_ms: Some(35),
        block_when_exhausted: true,
        expected_reset_at_ms: None,
    });
    engine.upsert(linked).unwrap();
    let mut metered = engine.remove(&ids[7]).unwrap();
    metered.provider_budget.quota = serde_json::from_value(serde_json::json!({
        "observedAtMs": 3, "windows": [
            {"model": "text-model", "periodSeconds": 60, "unit": "credits",
             "limit": 100, "remaining": 50, "resetAtMs": 31},
            {"model": "image-model", "periodSeconds": 60, "unit": "credits",
             "limit": 100, "remaining": 0, "resetAtMs": 31}
        ]
    }))
    .unwrap();
    engine.upsert(metered).unwrap();
    let mut limited = request
        .clone()
        .with_allowed_candidates(ids[2..].iter().cloned().collect());
    limited.preferred = Some(ids[5].clone());
    limited.tried.insert(ids[9].clone());
    limited.set_shared_load([(ids[6].clone(), 3)]);
    limited.set_shared_affinity_work([(ids[7].clone(), 30)]);
    for aliases in [false, true] {
        if aliases {
            let alias = engine.remove(&ids[11]).unwrap().with_capacity(&ids[10], 2);
            engine.upsert(alias).unwrap();
        }
        for mode in [
            RotationMode::Automatic,
            RotationMode::WeightedRoundRobin,
            RotationMode::RoundRobin,
            RotationMode::SubscriptionExpiry,
            RotationMode::Failover,
        ] {
            engine.set_mode(mode);
            for req in [
                request.clone(),
                limited.clone(),
                request.clone().with_owner(&ids[0]),
                limited.clone().with_owner(&ids[9]),
                limited.clone().with_owner(&ids[11]),
                RotationRequest::new(RequestId(3), "image", "image-model")
                    .with_operation(RotationOperation::Image),
            ] {
                for now in [5, 31, 36, 1_000_000] {
                    check_wave(&engine, &req, now, None);
                    check_wave(&engine, &req, now, Some(&prices));
                }
            }
        }
    }
    assert!(engine.release_unstarted(busy.lease_id));
    check_wave(&engine, &request, 1_000_001, None);
}

#[test]
#[ignore = "local phase timings; synthetic registrations and outcomes only"]
fn admission_phase_comparison() {
    for size in [1_000, 10_000] {
        if !crate::scheduler::measurement_size(size as usize) {
            continue;
        }
        for observed in [false, true] {
            let mut engine = RotationEngine::default();
            for index in 0..size {
                let id = register(&mut engine, index);
                if observed {
                    record_success(&mut engine, &id, index);
                }
            }
            let mut pending = std::collections::VecDeque::new();
            let mut samples = [vec![], vec![], vec![]];
            for turn in 0..300 {
                let now = turn + 2;
                let mut request =
                    RotationRequest::new(RequestId(size + turn), "text", "text-model");
                if turn % 3 != 0 {
                    request.preferred = Some(format!("member-{:04}", turn / 3));
                }
                let start = Instant::now();
                let ready = engine.ready_candidates(&request, now);
                let ranked = Instant::now();
                let plan = engine.rank_wave(ready, &request, now, None);
                let reserving = Instant::now();
                let lease = engine.reserve_ranked(&request, plan).unwrap();
                let end = Instant::now();
                samples[0].push((ranked - start).as_micros());
                samples[1].push((reserving - ranked).as_micros());
                samples[2].push((end - reserving).as_micros());
                pending.push_back(lease.lease_id);
                if pending.len() > 12 {
                    assert!(engine.release_unstarted(pending.pop_front().unwrap()));
                }
            }
            for lease in pending {
                assert!(engine.release_unstarted(lease));
            }
            assert_eq!(engine.active_leases(), 0);
            for (phase, mut times) in ["eligibility", "rank", "reserve"].into_iter().zip(samples) {
                times.sort_unstable();
                eprintln!(
                    "members={size} observed={observed} {phase}_us p50={} p95={}",
                    times[150], times[285]
                );
            }
        }
    }
}
