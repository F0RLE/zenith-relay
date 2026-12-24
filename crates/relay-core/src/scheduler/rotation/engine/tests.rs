use super::*;

mod cache_diagnostics;
mod decision_trace;
mod expiry_spending;
mod internal_close;
mod latency_diagnostics;
mod pacing;
mod priced;
mod quota_affinity;
mod scenarios;
mod weighted_credit;

#[test]
fn exhausted_wire_budget_does_not_start_an_http_lease() {
    let mut engine = engine_with([candidate("a", 0, 1)]);
    let lease = engine.reserve(&request(1), 100).unwrap();
    let mut budget = RequestBudget::with_limits(lease.request_id, 2, 1).unwrap();
    assert_eq!(budget.start_wire_attempt(), Some(1));
    assert_eq!(
        engine.begin_transport_dispatch(
            lease.lease_id,
            &mut budget,
            100,
            DispatchCharge::GenerationAndWire,
        ),
        Err(DispatchStartError::BudgetExhausted)
    );
    assert_eq!(budget.dispatches(), 0);
    assert_eq!(engine.leases[&lease.lease_id].attempt_id, None);
    assert_eq!(
        engine.begin_transport_dispatch(
            lease.lease_id,
            &mut budget,
            100,
            DispatchCharge::GenerationOnly,
        ),
        Ok(AttemptId(1))
    );
    assert_eq!(budget.wire_attempts(), 1);
}

#[test]
fn behavior_profile_rpm_and_concurrency_limit_dispatch() {
    let mut member = candidate("limited", 0, 1);
    member.max_concurrency = 1;
    member.requests_per_minute = 1;
    let mut engine = engine_with([member]);
    let lease = engine.reserve(&request(1), 100).unwrap();
    let mut budget = RequestBudget::default_for(lease.request_id);
    engine
        .begin_dispatch_at(lease.lease_id, &mut budget, 100)
        .unwrap();
    engine.cancel(lease.lease_id, &budget, 100).unwrap();
    assert!(engine.select(&request(2), 100).is_none());
    assert!(engine.select(&request(2), 60_100).is_some());
}

#[test]
fn one_physical_minute_survives_alias_and_limit_edits_and_only_spends_at_dispatch() {
    let mut primary = candidate("primary", 0, 1).with_capacity("physical", 3);
    primary.requests_per_minute = 2;
    let alias = candidate("alias", 0, 1).with_capacity("physical", 3);
    let mut engine = engine_with([primary.clone(), alias]);
    let a = engine.reserve(&preferred_request(1, "alias"), 100).unwrap();
    assert_eq!(a.candidate_id, "alias");
    let b = engine.reserve(&request(2), 100).unwrap();
    let mut first = RequestBudget::default_for(a.request_id);
    let mut second = RequestBudget::default_for(b.request_id);
    engine
        .begin_dispatch_at(a.lease_id, &mut first, 101)
        .unwrap();
    primary.requests_per_minute = 1;
    engine.upsert(primary).unwrap();
    assert_eq!(
        engine.begin_dispatch_at(b.lease_id, &mut second, 102),
        Err(DispatchStartError::CandidateChanged)
    );
    engine.cancel(b.lease_id, &second, 102).unwrap();
    engine.cancel(a.lease_id, &first, 102).unwrap();
    for id in ["alias", "primary"] {
        assert!(engine.minute_limited(id, 60_100));
        assert!(!engine.minute_limited(id, 60_101));
    }
}

fn candidate(id: &str, priority: i32, weight: u32) -> RotationCandidate {
    let mut candidate = RotationCandidate::new(id, "responses:gpt", "gpt-6");
    candidate.priority = priority;
    candidate.weight = weight;
    candidate
}

fn engine_with(candidates: impl IntoIterator<Item = RotationCandidate>) -> RotationEngine {
    let mut engine = RotationEngine::default();
    for candidate in candidates {
        engine.upsert(candidate).unwrap();
    }
    engine
}

fn request(id: u64) -> RotationRequest {
    RotationRequest::new(RequestId(id), "responses:gpt", "gpt-6")
}

fn preferred_request(id: u64, candidate_id: &str) -> RotationRequest {
    let mut request = request(id);
    request.preferred = Some(candidate_id.to_owned());
    request
}

fn record_ready_latency(
    engine: &mut RotationEngine,
    candidate_id: &str,
    latency_ms: u64,
    now_ms: u64,
) {
    let minimum = LatencyWindow::default().snapshot(now_ms).minimum_samples;
    for _ in 0..minimum {
        engine.observe_first_output_latency(
            candidate_id,
            "responses:gpt",
            None,
            Some(latency_ms),
            now_ms,
        );
    }
}

#[test]
fn warm_fallbacks_only_break_automatic_ties_and_never_bypass_capacity() {
    for mode in [
        RotationMode::Automatic,
        RotationMode::RoundRobin,
        RotationMode::Failover,
    ] {
        let cold = candidate("a-cold", 10, 100);
        let mut warm = candidate("z-warm", 0, 1);
        warm.max_concurrency = 1;
        let mut engine = engine_with([cold, warm]);
        engine.mode = mode;
        let mut request = request(1);
        request.warm_fallbacks = vec!["z-warm".to_string()];
        assert_eq!(
            engine.select(&request, 100).unwrap().candidate_id,
            if mode == RotationMode::Automatic {
                "z-warm"
            } else {
                "a-cold"
            }
        );
        let busy = engine
            .reserve(&request.clone().with_owner("z-warm"), 100)
            .unwrap();
        assert_eq!(engine.select(&request, 100).unwrap().candidate_id, "a-cold");
        assert!(engine.release_unstarted(busy.lease_id));
    }
}

#[test]
fn cache_affinity_keeps_a_ready_member_with_one_extra_in_flight_request() {
    let mut warm = candidate("warm", 0, 1);
    warm.max_concurrency = 4;
    let mut idle = candidate("idle", 0, 1);
    idle.max_concurrency = 4;
    let mut engine = engine_with([warm, idle]);
    let busy = engine.reserve(&request(1).with_owner("warm"), 100).unwrap();

    let selected = engine.select(&preferred_request(2, "warm"), 100).unwrap();
    assert_eq!(selected.candidate_id, "warm");
    assert_eq!(selected.reason, RotationSelectionReason::WeightedRotation);
    assert!(engine.release_unstarted(busy.lease_id));
}

#[test]
fn cache_affinity_load_margin_never_overrides_capacity_or_a_larger_load_gap() {
    for (capacity, in_flight) in [(1, 1), (4, 2), (4, 3)] {
        let mut warm = candidate("warm", 0, 1);
        warm.max_concurrency = capacity;
        let mut engine = engine_with([warm, candidate("idle", 0, 1)]);
        let leases = (1..=in_flight)
            .map(|id| {
                engine
                    .reserve(&request(id).with_owner("warm"), 100)
                    .unwrap()
            })
            .collect::<Vec<_>>();

        let selected = engine.select(&preferred_request(20, "warm"), 100).unwrap();
        assert_eq!(selected.candidate_id, "idle");
        for lease in leases {
            assert!(engine.release_unstarted(lease.lease_id));
        }
    }
}

#[test]
fn cache_affinity_load_margin_preserves_quota_and_independent_load_balancing() {
    let mut warm = candidate("warm", 0, 1);
    warm.max_concurrency = 4;
    let mut idle = candidate("idle", 0, 1);
    idle.max_concurrency = 4;
    let mut engine = engine_with([warm, idle]);
    for (id, remaining) in [("warm", 8_000), ("idle", 8_100)] {
        assert!(engine.sync_candidate_state(
            id,
            true,
            false,
            AuthState::Ready,
            QuotaState::Available,
            RateState::Ready,
        ));
        assert!(engine.set_quota_remaining(id, Some(remaining), Some(100)));
    }
    let busy = engine.reserve(&request(1).with_owner("warm"), 100).unwrap();
    assert_eq!(
        engine.select(&request(2), 100).unwrap().candidate_id,
        "idle"
    );
    assert_eq!(
        engine
            .select(&preferred_request(3, "warm"), 100)
            .unwrap()
            .candidate_id,
        "warm"
    );

    assert!(engine.set_quota_remaining("idle", Some(9_000), Some(100)));
    let selected = engine.select(&preferred_request(4, "warm"), 100).unwrap();
    assert_eq!(selected.candidate_id, "warm");
    assert!(engine.set_quota_remaining("warm", Some(1_000), Some(100)));
    let selected = engine.select(&preferred_request(5, "warm"), 100).unwrap();
    assert_eq!(selected.candidate_id, "idle");
    assert_eq!(selected.reason, RotationSelectionReason::QuotaHeadroom);
    assert!(engine.release_unstarted(busy.lease_id));
}

#[test]
fn cache_affinity_load_margin_compares_normalized_physical_capacity() {
    for (warm_capacity, other_capacity, warm_load, other_load, expected) in
        [(4, 8, 2, 1, "other"), (8, 4, 3, 1, "warm")]
    {
        let mut warm = candidate("warm", 0, 1);
        warm.max_concurrency = warm_capacity;
        let mut other = candidate("other", 0, 1);
        other.max_concurrency = other_capacity;
        let mut engine = engine_with([warm, other]);
        let mut leases = Vec::new();
        for id in 1..=warm_load {
            leases.push(
                engine
                    .reserve(&request(id).with_owner("warm"), 100)
                    .unwrap(),
            );
        }
        for id in 100..100 + other_load {
            leases.push(
                engine
                    .reserve(&request(id).with_owner("other"), 100)
                    .unwrap(),
            );
        }
        assert_eq!(
            engine
                .select(&preferred_request(200, "warm"), 100)
                .unwrap()
                .candidate_id,
            expected
        );
        for lease in leases {
            assert!(engine.release_unstarted(lease.lease_id));
        }
    }
}

#[test]
fn cache_affinity_load_margin_does_not_override_health_or_latency() {
    for use_latency in [false, true] {
        let mut warm = candidate("warm", 0, 1);
        warm.max_concurrency = 4;
        let mut engine = engine_with([warm, candidate("idle", 0, 1)]);
        if use_latency {
            record_ready_latency(&mut engine, "warm", 1_000, 100);
            record_ready_latency(&mut engine, "idle", 100, 100);
        } else {
            *engine.health.ensure("warm", "responses:gpt") = HealthRuntime {
                failure_score_milli: HEALTH_FAILURE_SWITCH_MARGIN_MILLI,
                observed_at_ms: Some(100),
                ..HealthRuntime::default()
            };
        }
        let busy = engine.reserve(&request(1).with_owner("warm"), 100).unwrap();
        assert_eq!(
            engine
                .select(&preferred_request(2, "warm"), 100)
                .unwrap()
                .candidate_id,
            "idle"
        );
        assert!(engine.release_unstarted(busy.lease_id));
    }
}

#[test]
fn cache_affinity_load_margin_preserves_material_provider_credit_leads() {
    let mut warm = candidate("warm", 0, 1);
    warm.max_concurrency = 4;
    let mut engine = engine_with([warm, candidate("idle", 0, 1)]);
    assert!(engine.set_provider_credits("warm", Some(500_000_000), false, Some(100)));
    assert!(engine.set_provider_credits("idle", Some(501_000_000), false, Some(100)));
    let busy = engine.reserve(&request(1).with_owner("warm"), 100).unwrap();
    assert_eq!(
        engine
            .select(&preferred_request(2, "warm"), 100)
            .unwrap()
            .candidate_id,
        "warm"
    );

    assert!(engine.set_provider_credits("idle", Some(515_000_000), false, Some(100)));
    let selected = engine.select(&preferred_request(3, "warm"), 100).unwrap();
    assert_eq!(selected.candidate_id, "idle");
    assert_eq!(selected.reason, RotationSelectionReason::ProviderCredits);
    assert!(engine.release_unstarted(busy.lease_id));
}

#[test]
#[ignore = "Synthetic admission probe; no provider calls or billed cache measurements."]
fn measure_cache_affinity_under_parallel_load() {
    use std::time::Instant;

    const WARMUPS: u64 = 20;
    const TRIALS: usize = 9;
    const ITERATIONS: u64 = 1_000;
    let mut warm = candidate("warm", 0, 1);
    warm.max_concurrency = 4;
    let mut idle = candidate("idle", 0, 1);
    idle.max_concurrency = 4;
    let mut engine = engine_with([warm, idle]);
    let busy = engine.reserve(&request(1).with_owner("warm"), 100).unwrap();
    for id in 2..WARMUPS + 2 {
        let lease = engine.reserve(&preferred_request(id, "warm"), 100).unwrap();
        assert!(engine.release_unstarted(lease.lease_id));
    }

    let mut durations = Vec::with_capacity(TRIALS);
    let mut warm_selections = 0_u64;
    for trial in 0..TRIALS {
        let start = Instant::now();
        for iteration in 0..ITERATIONS {
            let id = WARMUPS + 2 + trial as u64 * ITERATIONS + iteration;
            let lease = engine.reserve(&preferred_request(id, "warm"), 100).unwrap();
            warm_selections += u64::from(lease.candidate_id == "warm");
            assert!(engine.release_unstarted(lease.lease_id));
        }
        durations.push(start.elapsed().as_nanos() / u128::from(ITERATIONS));
    }
    durations.sort_unstable();
    println!(
        "cache-affinity admission: warm selections {warm_selections}/{}, ns/reserve+release median={} min={} max={}",
        TRIALS as u64 * ITERATIONS,
        durations[TRIALS / 2],
        durations[0],
        durations[TRIALS - 1],
    );
    assert!(engine.release_unstarted(busy.lease_id));
}

#[test]
fn balanced_quota_preserves_affinity_until_the_warm_member_is_low() {
    let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 0, 1)]);
    for (id, remaining) in [("a", 8_100), ("b", 8_000)] {
        assert!(engine.sync_candidate_state(
            id,
            true,
            false,
            AuthState::Ready,
            QuotaState::Available,
            RateState::Ready
        ));
        assert!(engine.set_quota_remaining(id, Some(remaining), Some(100)));
    }
    let selected = engine.select(&preferred_request(1, "b"), 100).unwrap();
    assert_eq!(selected.candidate_id, "b");
    assert_eq!(selected.reason, RotationSelectionReason::WeightedRotation);
    assert!(engine.set_quota_remaining("a", Some(9_000), Some(100)));
    assert_eq!(
        engine
            .select(&preferred_request(2, "b"), 100)
            .unwrap()
            .candidate_id,
        "b"
    );
    assert!(engine.set_quota_remaining("b", Some(1_000), Some(100)));
    assert_eq!(
        engine
            .select(&preferred_request(3, "b"), 100)
            .unwrap()
            .candidate_id,
        "a"
    );
}

#[test]
fn cache_owner_rebalance_uses_fresh_quota_margins_not_completion_order() {
    for (remaining, owner_remaining, expected) in [
        (Some(8_000), Some(8_100), false),
        (Some(8_100), Some(8_000), false),
        (Some(8_499), Some(8_000), false),
        (Some(8_500), Some(8_000), false),
        (Some(8_999), Some(8_000), false),
        (Some(9_000), Some(8_000), false),
        (Some(10_000), Some(1_001), false),
        (Some(1_999), Some(1_000), false),
        (Some(2_000), Some(1_000), true),
        (Some(1_001), Some(1), true),
        (Some(9_000), None, false),
        (None, Some(8_000), false),
        (None, None, false),
    ] {
        let mut engine = engine_with([candidate("owner", 0, 1), candidate("next", 0, 1)]);
        for (id, quota) in [("owner", owner_remaining), ("next", remaining)] {
            assert!(engine.sync_candidate_state(
                id,
                true,
                false,
                AuthState::Ready,
                if quota.is_some() {
                    QuotaState::Available
                } else {
                    QuotaState::Unknown
                },
                RateState::Ready,
            ));
            assert!(engine.set_quota_remaining(id, quota, Some(100)));
        }
        assert_eq!(
            engine.has_material_resource_lead("next", "owner", 100),
            expected
        );
        assert!(!engine.has_material_resource_lead("next", "owner", 99));
        assert!(!engine.has_material_resource_lead(
            "next",
            "owner",
            101 + engine.quota_stale_after_ms
        ));
        engine.set_mode(RotationMode::RoundRobin);
        assert!(!engine.has_material_resource_lead("next", "owner", 100));
    }
}

#[test]
fn cache_owner_rebalance_uses_credit_margin_without_overriding_known_quota() {
    for (next_credits, owner_credits, expected) in [
        (Some(500_000_000), Some(499_000_000), false),
        (Some(500_000_000), Some(485_000_001), false),
        (Some(500_000_000), Some(485_000_000), true),
        (Some(500_000_000), None, false),
        (None, Some(500_000_000), false),
        (None, None, false),
    ] {
        let mut engine = engine_with([candidate("owner", 0, 1), candidate("next", 0, 1)]);
        for (id, credits) in [("owner", owner_credits), ("next", next_credits)] {
            assert!(engine.set_provider_credits(id, credits, false, Some(100)));
        }
        assert_eq!(
            engine.has_material_resource_lead("next", "owner", 100),
            expected
        );
        assert!(!engine.has_material_resource_lead("next", "owner", 99));
        assert!(!engine.has_material_resource_lead(
            "next",
            "owner",
            101 + engine.quota_stale_after_ms
        ));
        assert!(engine.sync_candidate_state(
            "owner",
            true,
            false,
            AuthState::Ready,
            QuotaState::Available,
            RateState::Ready,
        ));
        assert!(engine.set_quota_remaining("owner", Some(8_000), Some(100)));
        assert!(!engine.has_material_resource_lead("next", "owner", 100));
    }
}

#[test]
fn balanced_small_quota_differences_do_not_starve_equal_request_shares() {
    let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 0, 1)]);
    for (id, remaining) in [("a", 8_100), ("b", 8_000)] {
        assert!(engine.sync_candidate_state(
            id,
            true,
            false,
            AuthState::Ready,
            QuotaState::Available,
            RateState::Ready
        ));
        assert!(engine.set_quota_remaining(id, Some(remaining), Some(100)));
    }
    let mut counts = BTreeMap::new();
    for id in 1..=20 {
        let lease = engine.reserve(&request(id), 100).unwrap();
        *counts.entry(lease.candidate_id.clone()).or_insert(0) += 1;
        assert!(engine.finish_external_reservation(lease.lease_id, ExternalOutcome::Unscored, 100));
    }
    assert_eq!(counts.get("a"), Some(&10));
    assert_eq!(counts.get("b"), Some(&10));
}

fn dispatch(engine: &mut RotationEngine, lease: &RotationLease) -> RequestBudget {
    let mut budget = RequestBudget::default_for(lease.request_id);
    engine.begin_dispatch(lease.lease_id, &mut budget).unwrap();
    budget
}

fn settle_owner(
    engine: &mut RotationEngine,
    candidate_id: &str,
    request_id: u64,
    now_ms: u64,
    health: HealthObservation,
) {
    let request = request(request_id).with_owner(candidate_id);
    let lease = engine.reserve(&request, now_ms).unwrap();
    let budget = dispatch(engine, &lease);
    engine
        .settle(
            lease.lease_id,
            AttemptObservation {
                execution: if matches!(health, HealthObservation::Success) {
                    ExecutionObservation::accepted()
                } else {
                    ExecutionObservation::not_sent()
                },
                health,
            },
            &budget,
            now_ms,
        )
        .unwrap();
}

#[test]
fn automatic_selection_softly_prefers_the_candidate_with_fewer_recent_failures() {
    let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 0, 1)]);
    settle_owner(
        &mut engine,
        "a",
        1,
        0,
        HealthObservation::CountableTransient {
            provider_not_before_ms: None,
        },
    );

    assert_eq!(engine.select(&request(2), 0).unwrap().candidate_id, "b");
    // Due recovery trials retain their existing permit and priority.
    assert_eq!(
        engine
            .select(&request(3), FIRST_TRANSIENT_PACING_MS)
            .unwrap()
            .candidate_id,
        "a"
    );
}

#[test]
fn successful_traffic_reduces_the_soft_failure_score() {
    let mut engine = engine_with([candidate("a", 0, 1)]);
    settle_owner(
        &mut engine,
        "a",
        1,
        0,
        HealthObservation::CountableTransient {
            provider_not_before_ms: None,
        },
    );
    let failed_score = engine
        .health
        .get("a", "responses:gpt")
        .unwrap()
        .failure_score_milli;

    settle_owner(
        &mut engine,
        "a",
        2,
        FIRST_TRANSIENT_PACING_MS,
        HealthObservation::Success,
    );
    let recovered_score = engine
        .health
        .get("a", "responses:gpt")
        .unwrap()
        .failure_score_milli;

    assert_eq!(failed_score, 250);
    assert_eq!(recovered_score, 187);
}

#[test]
fn soft_failure_score_decays_after_its_half_life() {
    let mut engine = engine_with([candidate("a", 0, 1)]);
    engine.observe_health(
        "a",
        "responses:gpt",
        HealthObservation::CountableTransient {
            provider_not_before_ms: None,
        },
        0,
    );
    let health = engine.health.get("a", "responses:gpt").cloned().unwrap();

    assert_eq!(health.failure_score_milli, 250);
    assert_eq!(
        engine.decayed_failure_score(&health, HEALTH_HALF_LIFE_MS),
        125
    );
}

#[test]
fn latency_is_only_used_as_a_soft_tie_breaker_in_automatic_mode() {
    let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 0, 1)]);
    for request_id in 1..=40 {
        let (candidate_id, latency_ms) = if request_id % 2 == 1 {
            ("a", 100)
        } else {
            ("b", 1_000)
        };
        let lease = engine
            .reserve(&request(request_id).with_owner(candidate_id), 0)
            .unwrap();
        let budget = dispatch(&mut engine, &lease);
        engine
            .settle_with_latency(
                lease.lease_id,
                AttemptObservation {
                    execution: ExecutionObservation::committed(),
                    health: HealthObservation::Success,
                },
                &budget,
                0,
                Some(latency_ms),
                true,
            )
            .unwrap();
    }

    assert_eq!(
        engine
            .select(&preferred_request(41, "b"), 0)
            .unwrap()
            .candidate_id,
        "a"
    );
    assert_eq!(
        engine
            .select(&request(42).with_owner("b"), 0)
            .unwrap()
            .candidate_id,
        "b"
    );
    engine.set_mode(RotationMode::RoundRobin);
    let selected = (43..=46)
        .map(|id| {
            let lease = engine.reserve(&request(id), 0).unwrap();
            assert!(engine.finish_external_reservation(
                lease.lease_id,
                ExternalOutcome::Unscored,
                0
            ));
            lease.candidate_id
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(selected, BTreeSet::from(["a".to_owned(), "b".to_owned()]));
}

#[test]
fn soft_health_uses_a_common_baseline_before_affinity_and_weights() {
    let mut engine = engine_with([
        candidate("a", 0, 1),
        candidate("b", 0, 1),
        candidate("c", 0, 100),
    ]);
    for (id, failure_score) in [("a", 0), ("b", 180), ("c", 360)] {
        *engine.health.ensure(id, "responses:gpt") = HealthRuntime {
            failure_score_milli: failure_score,
            observed_at_ms: Some(0),
            ..Default::default()
        };
    }
    assert_eq!(
        engine
            .select(&preferred_request(1, "c"), 0)
            .unwrap()
            .candidate_id,
        "a"
    );
    // Near-equivalent feedback preserves the session's existing member.
    assert_eq!(
        engine
            .select(&preferred_request(2, "b"), 0)
            .unwrap()
            .candidate_id,
        "b"
    );
    let ready = engine.ready_candidates(&request(3), 0);
    let expected = engine.selection_group(&ready, &request(3), 0);
    let reversed = ready.into_iter().rev().collect::<Vec<_>>();
    let actual = engine.selection_group(&reversed, &request(3), 0);
    assert_eq!(
        expected
            .iter()
            .map(|candidate| &candidate.keys.id)
            .collect::<BTreeSet<_>>(),
        actual
            .iter()
            .map(|candidate| &candidate.keys.id)
            .collect::<BTreeSet<_>>()
    );
}

#[test]
fn missing_and_stale_latency_do_not_block_ordinary_rotation() {
    let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 0, 1)]);
    record_ready_latency(&mut engine, "a", 100, 0);
    assert_eq!(
        engine
            .select(&preferred_request(1, "b"), 0)
            .unwrap()
            .candidate_id,
        "b"
    );
    record_ready_latency(&mut engine, "b", 1_000, 0);
    assert_eq!(
        engine
            .select(&preferred_request(2, "b"), 0)
            .unwrap()
            .candidate_id,
        "a"
    );
    assert_eq!(
        engine
            .select(&preferred_request(3, "b"), HEALTH_HALF_LIFE_MS + 1)
            .unwrap()
            .candidate_id,
        "b"
    );
}

#[test]
fn future_latency_observations_do_not_override_fresh_owner_preference() {
    let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 0, 1)]);
    record_ready_latency(&mut engine, "a", 1, 101);
    record_ready_latency(&mut engine, "b", 1_000, 100);
    assert_eq!(
        engine
            .select(&preferred_request(1, "b"), 100)
            .unwrap()
            .candidate_id,
        "b"
    );
    assert_eq!(
        engine
            .select(&preferred_request(2, "b"), 101)
            .unwrap()
            .candidate_id,
        "a"
    );
}

#[test]
fn ignored_health_observations_do_not_mutate_the_failure_score() {
    let mut engine = engine_with([candidate("a", 0, 1)]);
    engine.observe_health(
        "a",
        "responses:gpt",
        HealthObservation::CountableTransient {
            provider_not_before_ms: None,
        },
        0,
    );
    let before = engine.health.get("a", "responses:gpt").unwrap().clone();
    for observation in [
        HealthObservation::Cancelled,
        HealthObservation::Unknown,
        HealthObservation::LocalError,
        HealthObservation::MonitoringFailure,
    ] {
        engine.observe_health("a", "responses:gpt", observation, HEALTH_HALF_LIFE_MS * 2);
    }
    let after = engine.health.get("a", "responses:gpt").unwrap();
    assert_eq!(after.failure_score_milli, before.failure_score_milli);
    assert_eq!(after.observed_at_ms, before.observed_at_ms);
}

#[test]
fn success_latency_uses_the_lease_route_and_does_not_update_sibling_operations() {
    let mut member = candidate("a", 0, 1);
    member.add_route("image:gpt", "gpt-6", RotationOperation::Image);
    let mut engine = engine_with([member]);
    let lease = engine
        .reserve(
            &RotationRequest::new(RequestId(1), "image:gpt", "gpt-6")
                .with_operation(RotationOperation::Image),
            0,
        )
        .unwrap();
    let budget = dispatch(&mut engine, &lease);
    let observation = AttemptObservation {
        execution: ExecutionObservation::committed(),
        health: HealthObservation::Success,
    };
    engine
        .settle_with_latency(lease.lease_id, observation, &budget, 10, Some(100), true)
        .unwrap();

    assert_eq!(
        engine.health.get("a", "image:gpt").unwrap().latency[&None].first_output_latency_ms,
        Some(100)
    );
    assert!(engine.health.get("a", "responses:gpt").is_none());
    assert_eq!(
        engine.settle_with_latency(lease.lease_id, observation, &budget, 20, Some(500), true),
        Err(SettlementError::UnknownLease)
    );
    assert_eq!(
        engine.health.get("a", "image:gpt").unwrap().latency[&None].first_output_latency_ms,
        Some(100)
    );
}

#[test]
fn late_success_latency_cannot_update_a_readded_candidate() {
    let mut engine = engine_with([candidate("a", 0, 1)]);
    let lease = engine.reserve(&request(1), 0).unwrap();
    let budget = dispatch(&mut engine, &lease);
    engine.remove("a").unwrap();
    engine.upsert(candidate("a", 0, 1)).unwrap();
    let settlement = engine
        .settle_with_latency(
            lease.lease_id,
            AttemptObservation {
                execution: ExecutionObservation::committed(),
                health: HealthObservation::Success,
            },
            &budget,
            10,
            Some(100),
            true,
        )
        .unwrap();

    assert!(!settlement.observation_current);
    assert!(engine.health.is_empty());
}

#[test]
fn round_robin_and_failover_ignore_soft_health_signals() {
    for mode in [RotationMode::RoundRobin, RotationMode::Failover] {
        let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 0, 1)]);
        engine.set_mode(mode);
        let before = engine.select(&request(1), 0).unwrap().candidate_id;
        settle_owner(
            &mut engine,
            &before,
            2,
            0,
            HealthObservation::CountableTransient {
                provider_not_before_ms: None,
            },
        );

        assert_eq!(
            engine
                .select(&request(3), FIRST_TRANSIENT_PACING_MS)
                .unwrap()
                .candidate_id,
            before
        );
    }
}

#[test]
fn removed_candidates_do_not_transfer_soft_health_to_readded_ids() {
    let mut engine = engine_with([candidate("a", 0, 1)]);
    engine.observe_health(
        "a",
        "responses:gpt",
        HealthObservation::CountableTransient {
            provider_not_before_ms: None,
        },
        0,
    );
    assert!(engine.remove("a").is_some());
    engine.upsert(candidate("a", 0, 1)).unwrap();

    assert!(engine.health.get("a", "responses:gpt").is_none());
}

#[test]
fn allowed_healthy_reserve_is_not_blocked_by_primary_priority() {
    let mut primary = candidate("primary", 100, 1);
    primary.auth = AuthState::Ready;
    let reserve = candidate("reserve", 0, 1);
    let mut engine = engine_with([primary, reserve]);
    engine.set_mode(RotationMode::Failover);
    let first_request = request(1);
    let lease = engine.reserve(&first_request, 0).unwrap();
    let budget = dispatch(&mut engine, &lease);
    engine
        .settle(
            lease.lease_id,
            AttemptObservation {
                execution: ExecutionObservation::not_sent(),
                health: HealthObservation::CountableTransient {
                    provider_not_before_ms: None,
                },
            },
            &budget,
            0,
        )
        .unwrap();
    assert_eq!(
        engine.circuit("primary", "responses:gpt").state,
        CircuitState::Degraded
    );
    assert!(
        engine
            .select(&request(2), 251)
            .is_some_and(|selected| { selected.candidate_id == "primary" })
    );
    assert_eq!(
        engine.select(&request(3), 0).unwrap().candidate_id,
        "reserve"
    );
    assert_eq!(
        engine.select(
            &request(4).with_allowed_candidates(BTreeSet::from(["primary".into()])),
            0
        ),
        None
    );
}

#[test]
fn failover_does_not_send_healthy_primary_traffic_to_a_recovering_reserve() {
    let mut engine = engine_with([candidate("primary", 100, 1), candidate("reserve", 0, 1)]);
    engine.set_mode(RotationMode::Failover);
    settle_owner(
        &mut engine,
        "reserve",
        1,
        0,
        HealthObservation::CountableTransient {
            provider_not_before_ms: None,
        },
    );
    let selected = engine
        .select(&request(2), FIRST_TRANSIENT_PACING_MS)
        .unwrap();
    assert_eq!(selected.candidate_id, "primary");
    assert!(!selected.recovery);
}

#[test]
fn weighted_preview_is_side_effect_free_and_reservation_advances_state() {
    let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 0, 3)]);
    engine.set_mode(RotationMode::WeightedRoundRobin);
    let first_request = request(1);
    let preview = engine.select(&first_request, 0).unwrap();
    let second_preview = engine.select(&request(2), 0).unwrap();
    assert_eq!(preview.candidate_id, second_preview.candidate_id);
    let lease = engine.reserve(&first_request, 0).unwrap();
    assert_eq!(lease.candidate_id, preview.candidate_id);
    let different_candidate = engine.select(&request(3), 0).unwrap();
    assert_ne!(different_candidate.candidate_id, lease.candidate_id);
}

#[test]
fn hard_owner_never_falls_through_to_another_candidate() {
    let mut engine = engine_with([candidate("owner", 100, 1), candidate("other", 100, 1)]);
    let request = request(1).with_owner("owner");
    assert_eq!(engine.select(&request, 0).unwrap().candidate_id, "owner");
    engine.set_auth("owner", AuthState::NeedsRefresh);
    assert_eq!(engine.select(&request, 0), None);
    assert!(matches!(
        engine.candidate_availability(&request, "other", 0),
        CandidateAvailability::Blocked(CandidateBlockReason::OwnerMismatch)
    ));
}

#[test]
fn unknown_and_stale_quota_are_not_invented_as_exhaustion() {
    let mut engine = engine_with([candidate("member", 0, 1)]);
    let request = request(1);
    for quota in [
        QuotaState::Unknown,
        QuotaState::Stale,
        QuotaState::Available,
    ] {
        engine.set_quota("member", quota);
        assert!(matches!(
            engine.candidate_availability(&request, "member", 0),
            CandidateAvailability::Ready { recovery: false }
        ));
    }
    engine.set_quota(
        "member",
        QuotaState::Exhausted {
            reset_at_ms: Some(100),
        },
    );
    assert!(matches!(
        engine.candidate_availability(&request, "member", 0),
        CandidateAvailability::WaitUntil {
            at_ms: 100,
            reason: CandidateBlockReason::QuotaExhausted
        }
    ));
}

#[test]
fn three_distinct_transient_requests_open_one_member_route_only() {
    let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 0, 1)]);
    for (request_id, now_ms) in [(1, 0), (2, 5_000), (3, 10_000)] {
        let request = request(request_id).with_owner("a");
        let lease = engine.reserve(&request, now_ms).unwrap();
        let budget = dispatch(&mut engine, &lease);
        let snapshot = engine
            .settle(
                lease.lease_id,
                AttemptObservation {
                    execution: ExecutionObservation::not_sent(),
                    health: HealthObservation::CountableTransient {
                        provider_not_before_ms: None,
                    },
                },
                &budget,
                now_ms,
            )
            .unwrap()
            .circuit;
        if request_id == 3 {
            assert_eq!(snapshot.state, CircuitState::Open);
        }
    }
    assert_eq!(
        engine.circuit("a", "responses:gpt").state,
        CircuitState::Open
    );
    assert_eq!(
        engine.circuit("b", "responses:gpt").state,
        CircuitState::Closed
    );
}

#[test]
fn same_request_does_not_vote_twice_and_success_breaks_the_streak() {
    let mut engine = engine_with([candidate("a", 0, 1)]);
    for now_ms in [0, 5_000] {
        let request = request(1).with_owner("a");
        let lease = engine.reserve(&request, now_ms).unwrap();
        let budget = dispatch(&mut engine, &lease);
        engine
            .settle(
                lease.lease_id,
                AttemptObservation {
                    execution: ExecutionObservation::not_sent(),
                    health: HealthObservation::CountableTransient {
                        provider_not_before_ms: None,
                    },
                },
                &budget,
                now_ms,
            )
            .unwrap();
    }
    assert_eq!(engine.circuit("a", "responses:gpt").failure_streak, 1);
    assert_eq!(
        engine
            .health
            .get("a", "responses:gpt")
            .unwrap()
            .failure_score_milli,
        250
    );
    let request = request(2).with_owner("a");
    let lease = engine.reserve(&request, 10_000).unwrap();
    let budget = dispatch(&mut engine, &lease);
    engine
        .settle(
            lease.lease_id,
            AttemptObservation {
                execution: ExecutionObservation::not_sent(),
                health: HealthObservation::Success,
            },
            &budget,
            10_000,
        )
        .unwrap();
    assert_eq!(
        engine.circuit("a", "responses:gpt").state,
        CircuitState::Closed
    );
    assert_eq!(engine.circuit("a", "responses:gpt").failure_streak, 0);
}

#[test]
fn recovery_has_one_real_request_permit_and_cancel_does_not_count_as_failure() {
    let mut engine = engine_with([candidate("a", 0, 1)]);
    for (request_id, now_ms) in [(1, 0), (2, 5_000), (3, 10_000)] {
        let request = request(request_id).with_owner("a");
        let lease = engine.reserve(&request, now_ms).unwrap();
        let budget = dispatch(&mut engine, &lease);
        engine
            .settle(
                lease.lease_id,
                AttemptObservation {
                    execution: ExecutionObservation::not_sent(),
                    health: HealthObservation::CountableTransient {
                        provider_not_before_ms: None,
                    },
                },
                &budget,
                now_ms,
            )
            .unwrap();
    }
    let due = engine.circuit("a", "responses:gpt").not_before_ms.unwrap();
    let first_request = request(4).with_owner("a");
    let first = engine.reserve(&first_request, due).unwrap();
    assert!(first.recovery);
    assert_eq!(
        engine.reserve(&request(5).with_owner("a"), due),
        Err(AdmissionError::NoEligibleCandidate)
    );
    let budget = RequestBudget::default_for(first_request.request_id);
    engine.cancel(first.lease_id, &budget, due).unwrap();
    assert_eq!(engine.circuit("a", "responses:gpt").failure_streak, 3);
    assert!(engine.reserve(&request(6).with_owner("a"), due).is_err());
    let second = engine
        .reserve(&request(6).with_owner("a"), due + FIRST_TRANSIENT_PACING_MS)
        .unwrap();
    assert!(second.recovery);
}

#[test]
fn stale_lease_release_cannot_release_a_new_reservation() {
    let mut engine = engine_with([candidate("a", 0, 1)]);
    let first = engine.reserve(&request(1), 0).unwrap();
    let budget = RequestBudget::default_for(RequestId(1));
    engine.cancel(first.lease_id, &budget, 0).unwrap();
    let second = engine.reserve(&request(2), 0).unwrap();
    assert_eq!(engine.in_flight("a"), 1);
    assert_eq!(
        engine.settle(
            first.lease_id,
            AttemptObservation {
                execution: ExecutionObservation::unknown(),
                health: HealthObservation::Unknown,
            },
            &budget,
            0,
        ),
        Err(SettlementError::UnknownLease)
    );
    assert_eq!(engine.in_flight("a"), 1);
    let second_budget = RequestBudget::default_for(RequestId(2));
    engine.cancel(second.lease_id, &second_budget, 0).unwrap();
    assert_eq!(engine.in_flight("a"), 0);
}

#[test]
fn dispatch_budget_is_charged_at_start_and_not_refunded_by_cancel() {
    let mut engine = engine_with([candidate("a", 0, 1)]);
    let request = request(19);
    let mut budget = RequestBudget::new(request.request_id, 1).unwrap();
    let lease = engine.reserve(&request, 0).unwrap();
    let mut wrong = RequestBudget::default_for(RequestId(20));
    assert_eq!(
        engine.begin_dispatch(lease.lease_id, &mut wrong),
        Err(DispatchStartError::BudgetRequestMismatch)
    );
    assert_eq!(
        engine.begin_dispatch(lease.lease_id, &mut budget),
        Ok(AttemptId(1))
    );
    assert_eq!(
        engine.begin_dispatch(lease.lease_id, &mut budget),
        Err(DispatchStartError::AlreadyStarted)
    );
    assert_eq!(
        engine.cancel(lease.lease_id, &wrong, 1),
        Err(SettlementError::BudgetRequestMismatch)
    );
    assert_eq!(engine.in_flight("a"), 1);
    engine.cancel(lease.lease_id, &budget, 1).unwrap();
    assert_eq!(budget.remaining(), 0);
    assert_eq!(engine.in_flight("a"), 0);
}

#[test]
fn policy_upsert_does_not_erase_an_active_reservation() {
    let mut engine = engine_with([candidate("a", 0, 1)]);
    let first_request = request(1);
    let lease = engine.reserve(&first_request, 0).unwrap();
    let mut changed = candidate("a", 0, 3);
    changed.max_concurrency = 1;
    engine.upsert(changed).unwrap();
    assert_eq!(engine.in_flight("a"), 1);
    assert_eq!(engine.select(&request(2), 0), None);
    engine
        .cancel(
            lease.lease_id,
            &RequestBudget::default_for(first_request.request_id),
            0,
        )
        .unwrap();
    assert_eq!(engine.in_flight("a"), 0);
}

#[test]
fn late_success_does_not_clear_a_newer_failure() {
    let mut engine = engine_with([candidate("a", 0, 1)]);
    let first = request(1).with_owner("a");
    let second = request(2).with_owner("a");
    let previous_lease = engine.reserve(&first, 0).unwrap();
    let newer_lease = engine.reserve(&second, 0).unwrap();
    let previous_budget = dispatch(&mut engine, &previous_lease);
    let newer_budget = dispatch(&mut engine, &newer_lease);
    engine
        .settle(
            newer_lease.lease_id,
            AttemptObservation {
                execution: ExecutionObservation::not_sent(),
                health: HealthObservation::CountableTransient {
                    provider_not_before_ms: None,
                },
            },
            &newer_budget,
            1,
        )
        .unwrap();
    let before = engine.circuit("a", "responses:gpt");
    let health_before = engine.health.get("a", "responses:gpt").unwrap().clone();
    engine
        .settle_with_latency(
            previous_lease.lease_id,
            AttemptObservation {
                execution: ExecutionObservation::accepted(),
                health: HealthObservation::Success,
            },
            &previous_budget,
            2,
            Some(100),
            true,
        )
        .unwrap();
    assert_eq!(engine.circuit("a", "responses:gpt"), before);
    let health_after = engine.health.get("a", "responses:gpt").unwrap();
    assert_eq!(
        health_after.failure_score_milli,
        health_before.failure_score_milli
    );
    assert_eq!(health_after.observed_at_ms, health_before.observed_at_ms);
    assert!(health_after.latency.is_empty());
    assert_eq!(engine.in_flight("a"), 0);
}

#[test]
fn transient_pacing_is_short_and_open_recovery_backoff_is_bounded() {
    assert_eq!(failure_backoff_ms(1), 250);
    assert_eq!(failure_backoff_ms(2), 500);
    assert_eq!(failure_backoff_ms(3), 2_000);
    assert_eq!(failure_backoff_ms(4), 4_000);
    assert_eq!(failure_backoff_ms(20), 60_000);
}

#[test]
fn concurrent_failures_each_vote_but_a_late_success_does_not_close_them() {
    let mut engine = engine_with([candidate("a", 0, 1)]);
    let mut leases = Vec::new();
    for id in 1..=3 {
        leases.push(engine.reserve(&request(id).with_owner("a"), 0).unwrap());
    }
    let budgets: Vec<_> = leases
        .iter()
        .map(|lease| dispatch(&mut engine, lease))
        .collect();
    for (lease, budget) in leases.into_iter().zip(budgets) {
        engine
            .settle(
                lease.lease_id,
                AttemptObservation {
                    execution: ExecutionObservation::not_sent(),
                    health: HealthObservation::CountableTransient {
                        provider_not_before_ms: None,
                    },
                },
                &budget,
                0,
            )
            .unwrap();
    }
    assert_eq!(engine.circuit("a", "responses:gpt").failure_streak, 3);
    assert_eq!(
        engine.circuit("a", "responses:gpt").state,
        CircuitState::Open
    );
}

#[test]
fn physical_capacity_is_shared_by_verified_aliases() {
    let mut alias_a = candidate("alias-a", 0, 1);
    alias_a.max_concurrency = 1;
    alias_a.capacity_key = "physical-a".to_owned();
    let mut alias_b = candidate("alias-b", 0, 1);
    alias_b.max_concurrency = 1;
    alias_b.capacity_key = "physical-a".to_owned();
    let mut engine = engine_with([alias_a, alias_b]);
    let first = engine.reserve(&request(1), 0).unwrap();
    assert_eq!(engine.capacity_in_flight("physical-a"), 1);
    assert!(matches!(
        engine.candidate_availability(&request(2), "alias-b", 0),
        CandidateAvailability::Busy(CandidateBlockReason::CapacityBusy)
    ));
    engine
        .cancel(first.lease_id, &RequestBudget::default_for(RequestId(1)), 0)
        .unwrap();
    assert_eq!(engine.capacity_in_flight("physical-a"), 0);
    assert!(engine.reserve(&request(2), 0).is_ok());
}

#[test]
fn operation_and_recovery_policy_keep_healthy_traffic_bounded() {
    let mut failed = candidate("failed", 0, 1).with_operation(RotationOperation::Text);
    failed.max_concurrency = 1;
    let healthy = candidate("healthy", 0, 1).with_operation(RotationOperation::Text);
    let image = candidate("image", 0, 1).with_operation(RotationOperation::Image);
    let mut engine = engine_with([failed, healthy, image]);
    for id in 1..=3 {
        let lease = engine
            .reserve(&request(id).with_owner("failed"), id * 5_000)
            .unwrap();
        let budget = dispatch(&mut engine, &lease);
        engine
            .settle(
                lease.lease_id,
                AttemptObservation {
                    execution: ExecutionObservation::not_sent(),
                    health: HealthObservation::CountableTransient {
                        provider_not_before_ms: None,
                    },
                },
                &budget,
                id * 5_000,
            )
            .unwrap();
    }
    let due = engine
        .circuit("failed", "responses:gpt")
        .not_before_ms
        .unwrap();
    let recovery = engine.reserve(&request(10), due).unwrap();
    assert!(recovery.recovery);
    let budget = RequestBudget::default_for(RequestId(10));
    let mut dispatch_budget = budget;
    engine
        .begin_dispatch(recovery.lease_id, &mut dispatch_budget)
        .unwrap();
    assert_eq!(engine.recovery_credits(), 0);
    engine
        .settle(
            recovery.lease_id,
            AttemptObservation {
                execution: ExecutionObservation::not_sent(),
                health: HealthObservation::Success,
            },
            &dispatch_budget,
            due,
        )
        .unwrap();
    assert!(matches!(
        engine.candidate_availability(
            &request(11).with_operation(RotationOperation::Image),
            "healthy",
            due
        ),
        CandidateAvailability::Blocked(CandidateBlockReason::OperationUnavailable)
    ));
}

#[test]
fn remove_and_readd_fences_old_capacity_release() {
    let mut original = candidate("source", 0, 1).with_capacity("physical", 1);
    original.max_concurrency = 1;
    let mut engine = engine_with([original]);
    let previous_lease = engine.reserve(&request(1), 0).unwrap();
    let removed = engine.remove("source").unwrap();
    assert_eq!(removed.id, "source");
    let replacement = candidate("source", 0, 1).with_capacity("physical", 1);
    engine.upsert(replacement).unwrap();
    assert_eq!(engine.capacity_in_flight("physical"), 1);
    assert!(matches!(
        engine.candidate_availability(&request(2), "source", 0),
        CandidateAvailability::Busy(CandidateBlockReason::CapacityBusy)
    ));
    engine
        .cancel(
            previous_lease.lease_id,
            &RequestBudget::default_for(RequestId(1)),
            0,
        )
        .unwrap();
    assert_eq!(engine.capacity_in_flight("physical"), 0);
    assert!(engine.reserve(&request(2), 0).is_ok());
}

#[test]
fn stale_quota_observations_cannot_clear_a_newer_block() {
    let mut engine = engine_with([candidate("a", 0, 1)]);
    assert!(engine.set_quota_if_newer("a", QuotaState::Exhausted { reset_at_ms: None }, 2));
    assert!(!engine.set_quota_if_newer("a", QuotaState::Available, 1));
    assert_eq!(
        engine.candidate("a").map(|candidate| candidate.quota),
        Some(QuotaState::Exhausted { reset_at_ms: None })
    );
}

#[test]
fn reserving_a_recovery_does_not_spend_credit_until_dispatch() {
    let failed = candidate("failed", 0, 1);
    let healthy = candidate("healthy", 0, 1);
    let mut engine = engine_with([failed.clone(), healthy]);
    for id in 1..=3 {
        let lease = engine
            .reserve(&request(id).with_owner("failed"), id * 5_000)
            .unwrap();
        let budget = dispatch(&mut engine, &lease);
        engine
            .settle(
                lease.lease_id,
                AttemptObservation {
                    execution: ExecutionObservation::not_sent(),
                    health: HealthObservation::CountableTransient {
                        provider_not_before_ms: None,
                    },
                },
                &budget,
                id * 5_000,
            )
            .unwrap();
    }
    let due = engine
        .circuit("failed", "responses:gpt")
        .not_before_ms
        .unwrap();
    let recovery = engine.reserve(&request(4), due).unwrap();
    assert_eq!(engine.recovery_credits(), 1);
    engine
        .cancel(
            recovery.lease_id,
            &RequestBudget::default_for(RequestId(4)),
            due,
        )
        .unwrap();
    assert_eq!(engine.recovery_credits(), 1);
}
