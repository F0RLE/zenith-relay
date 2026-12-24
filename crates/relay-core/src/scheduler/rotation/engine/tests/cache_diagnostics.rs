use super::*;

fn quota(engine: &mut RotationEngine, id: &str, remaining: u64, observed: u64) {
    assert!(engine.sync_candidate_state(
        id,
        true,
        false,
        AuthState::Ready,
        QuotaState::Available,
        RateState::Ready
    ));
    assert!(engine.set_quota_remaining(id, Some(remaining), Some(observed)));
}

fn inspect(engine: &RotationEngine, request: &RotationRequest) -> CacheAffinityDiagnostics {
    let before = engine.select(request, 100).unwrap();
    let diagnostics = engine
        .cache_affinity_diagnostics(
            request,
            request.preferred.as_deref(),
            &before.candidate_id,
            100,
        )
        .unwrap();
    assert_eq!(
        engine.select(request, 100),
        Some(before),
        "diagnostics must not advance rotation"
    );
    diagnostics
}

#[test]
fn cache_affinity_diagnostics_report_exact_quota_boundary_without_mutating_selection() {
    for (other, expected) in [
        (1_499, CacheAffinityReason::Retained),
        (1_500, CacheAffinityReason::Retained),
        (1_999, CacheAffinityReason::Retained),
        (2_000, CacheAffinityReason::QuotaHeadroom),
    ] {
        let mut engine = engine_with([
            candidate("private-owner", 0, 1),
            candidate("private-other", 0, 1),
        ]);
        quota(&mut engine, "private-owner", 1_000, 100);
        quota(&mut engine, "private-other", other, 100);
        let diagnostics = inspect(&engine, &preferred_request(1, "private-owner"));
        assert_eq!(diagnostics.reason, expected);
        assert_eq!(
            diagnostics
                .preferred
                .as_ref()
                .unwrap()
                .quota_remaining_basis_points,
            Some(1_000)
        );
        assert_eq!(diagnostics.quota_low_water_basis_points, Some(1_000));
        assert_eq!(diagnostics.quota_switch_margin_basis_points, 1_000);
        if expected == CacheAffinityReason::QuotaHeadroom {
            assert_eq!(diagnostics.best_quota_remaining_basis_points, Some(2_000));
            assert_eq!(
                diagnostics.selected.quota_remaining_basis_points,
                Some(2_000)
            );
        }
        let encoded = serde_json::to_string(&diagnostics).unwrap();
        assert!(!encoded.contains("private-owner"));
        assert!(!encoded.contains("private-other"));
        assert_eq!(
            serde_json::from_str::<CacheAffinityDiagnostics>(&encoded).unwrap(),
            diagnostics
        );
    }
}

#[test]
fn cache_affinity_diagnostics_do_not_explain_a_retained_owner_as_quota_rejection() {
    let mut engine = engine_with([candidate("owner", 0, 1), candidate("low", 0, 1)]);
    quota(&mut engine, "owner", 8_000, 100);
    quota(&mut engine, "low", 1_000, 100);
    let request = preferred_request(1, "owner");
    assert_eq!(
        engine.select(&request, 100).unwrap().reason,
        RotationSelectionReason::QuotaHeadroom
    );
    assert_eq!(
        inspect(&engine, &request).reason,
        CacheAffinityReason::Retained
    );
}

#[test]
fn cache_affinity_diagnostics_keep_unknown_or_future_quota_as_null() {
    let mut engine = engine_with([candidate("owner", 0, 1), candidate("other", 0, 1)]);
    quota(&mut engine, "owner", 9_000, 101);
    quota(&mut engine, "other", 4_000, 100);
    let diagnostics = inspect(&engine, &preferred_request(1, "owner"));
    assert_eq!(diagnostics.reason, CacheAffinityReason::Retained);
    assert_eq!(
        diagnostics.preferred.unwrap().quota_remaining_basis_points,
        None
    );
    assert_eq!(diagnostics.selected.quota_remaining_basis_points, None);
    assert_eq!(engine.fresh_quota_observation("other", 100), Some(4_000));
}

#[test]
fn cache_affinity_diagnostics_explain_response_ownership_without_a_prompt_binding() {
    let mut engine = engine_with([candidate("owner", 0, 1), candidate("other", 0, 1)]);
    quota(&mut engine, "owner", 400, 100);
    quota(&mut engine, "other", 7_700, 100);
    for preferred in [None, Some("owner"), Some("other")] {
        let mut request = request(1).with_owner("owner");
        request.preferred = preferred.map(str::to_owned);
        let diagnostics = inspect(&engine, &request);
        assert_eq!(diagnostics.reason, CacheAffinityReason::ResponseOwner);
        assert_eq!(diagnostics.quota_low_water_basis_points, None);
        assert_eq!(diagnostics.selected.quota_remaining_basis_points, Some(400));
        assert_eq!(engine.select(&request, 100).unwrap().candidate_id, "owner");
    }
}

#[test]
fn cache_affinity_diagnostics_explain_normalized_load_without_ignoring_capacity() {
    let mut owner = candidate("owner", 0, 1);
    owner.capacity_limit = 4;
    let mut other = candidate("other", 0, 1);
    other.capacity_limit = 4;
    let mut engine = engine_with([owner, other]);
    quota(&mut engine, "owner", 3_000, 100);
    quota(&mut engine, "other", 3_500, 100);
    let first = engine
        .reserve(&request(1).with_owner("owner"), 100)
        .unwrap();
    let second = engine
        .reserve(&request(2).with_owner("owner"), 100)
        .unwrap();
    let diagnostics = inspect(&engine, &preferred_request(3, "owner"));
    assert_eq!(diagnostics.reason, CacheAffinityReason::ParallelLoad);
    assert_eq!(diagnostics.preferred.as_ref().unwrap().in_flight, 2);
    assert_eq!(diagnostics.preferred.unwrap().effective_capacity, 4);
    assert_eq!(diagnostics.selected.in_flight, 0);
    assert_eq!(diagnostics.load_allowance_requests, 1);
    assert!(engine.release_unstarted(first.lease_id));
    assert!(engine.release_unstarted(second.lease_id));
}

#[test]
fn cache_affinity_diagnostics_distinguish_busy_owner_and_warm_alternative() {
    let mut owner = candidate("owner", 0, 1);
    owner.capacity_limit = 1;
    let mut engine = engine_with([owner, candidate("a-cold", 0, 1), candidate("z-warm", 0, 1)]);
    quota(&mut engine, "owner", 3_000, 100);
    quota(&mut engine, "a-cold", 3_500, 100);
    quota(&mut engine, "z-warm", 3_500, 100);
    let lease = engine
        .reserve(&request(1).with_owner("owner"), 100)
        .unwrap();
    let mut request = preferred_request(2, "owner");
    request.warm_fallbacks = vec!["z-warm".into()];
    let diagnostics = inspect(&engine, &request);
    assert_eq!(diagnostics.warm_alternatives, Some(1));
    assert_eq!(diagnostics.ready_warm_alternatives, Some(1));
    assert_eq!(
        diagnostics.selection,
        CacheAffinitySelection::WarmAlternative
    );
    assert_eq!(diagnostics.reason, CacheAffinityReason::OwnerUnavailable);
    assert_eq!(
        diagnostics.owner_block_reason,
        Some(CandidateBlockReason::CapacityBusy)
    );
    request.allowed_candidates = Some(BTreeSet::from(["a-cold".into()]));
    let excluded = inspect(&engine, &request);
    assert_eq!(excluded.warm_alternatives, Some(1));
    assert_eq!(excluded.ready_warm_alternatives, Some(0));
    assert_eq!(excluded.selection, CacheAffinitySelection::Other);
    assert!(engine.release_unstarted(lease.lease_id));
}

#[test]
fn cache_affinity_diagnostics_preserve_scope_and_manual_policy() {
    let mut engine = engine_with([candidate("owner", 0, 1), candidate("other", 10, 1)]);
    let mut scoped = preferred_request(1, "owner");
    scoped.allowed_candidates = Some(BTreeSet::from(["other".into()]));
    let diagnostics = inspect(&engine, &scoped);
    assert_eq!(
        diagnostics.owner_block_reason,
        Some(CandidateBlockReason::NotAllowed)
    );
    engine.set_mode(RotationMode::Failover);
    assert_eq!(
        inspect(&engine, &preferred_request(2, "owner")).quota_low_water_basis_points,
        None
    );
    assert_eq!(
        inspect(&engine, &preferred_request(2, "owner")).reason,
        CacheAffinityReason::RoutingPolicy
    );
    assert_eq!(
        inspect(&engine, &request(3)).reason,
        CacheAffinityReason::NoBinding
    );
}

#[test]
fn cache_affinity_diagnostics_report_fresh_credit_margin_and_unlimited_safely() {
    let mut engine = engine_with([candidate("owner", 0, 1), candidate("other", 0, 1)]);
    assert!(engine.set_provider_credits("owner", Some(20_000_000), false, Some(100)));
    assert!(engine.set_provider_credits("other", Some(35_000_000), false, Some(100)));
    let diagnostics = inspect(&engine, &preferred_request(1, "owner"));
    assert_eq!(diagnostics.reason, CacheAffinityReason::ProviderCredits);
    assert_eq!(
        diagnostics.provider_credit_switch_margin_micro_units,
        15_000_000
    );
    assert_eq!(
        diagnostics.best_provider_credits_micro_units,
        Some(35_000_000)
    );
    assert!(engine.set_provider_credits("other", None, true, Some(100)));
    let diagnostics = inspect(&engine, &preferred_request(2, "owner"));
    assert!(diagnostics.selected.provider_credits_unlimited);
    assert_eq!(diagnostics.selected.provider_credits_micro_units, None);
    assert_eq!(diagnostics.best_provider_credits_micro_units, None);
}

#[test]
fn cache_affinity_diagnostics_preserve_health_filtering() {
    let mut engine = engine_with([candidate("owner", 0, 1), candidate("other", 0, 1)]);
    quota(&mut engine, "owner", 3_000, 100);
    quota(&mut engine, "other", 3_500, 100);
    *engine.health.ensure("owner", "responses:gpt") = HealthRuntime {
        failure_score_milli: HEALTH_FAILURE_SWITCH_MARGIN_MILLI,
        observed_at_ms: Some(100),
        ..HealthRuntime::default()
    };
    record_ready_latency(&mut engine, "other", 100, 100);
    let diagnostics = inspect(&engine, &preferred_request(1, "owner"));
    assert_eq!(diagnostics.reason, CacheAffinityReason::Health);
    assert_eq!(
        diagnostics.health_filter,
        Some(CacheAffinityHealthFilter::FailureScore)
    );
}

#[test]
fn only_displaced_preferred_members_report_the_latency_filter() {
    let mut engine = engine_with([candidate("owner", 0, 1), candidate("other", 0, 1)]);
    record_ready_latency(&mut engine, "owner", 125, 100);
    record_ready_latency(&mut engine, "other", 100, 100);
    let slow = inspect(&engine, &preferred_request(1, "owner"));
    assert_eq!(slow.reason, CacheAffinityReason::Health);
    let mut encoded = serde_json::to_value(&slow).unwrap();
    assert_eq!(encoded["healthFilter"], "first_output_latency");
    encoded.as_object_mut().unwrap().remove("healthFilter");
    let old: CacheAffinityDiagnostics = serde_json::from_value(encoded).unwrap();
    assert_eq!(old.health_filter, None);
    let fast = inspect(&engine, &preferred_request(2, "other"));
    assert_eq!(fast.reason, CacheAffinityReason::Retained);
    assert_eq!(fast.health_filter, None);
    assert!(
        serde_json::to_value(fast)
            .unwrap()
            .get("healthFilter")
            .is_none()
    );
}

#[test]
fn a_measured_chat_keeps_its_route_across_first_output_latency_gaps() {
    // Reproduce the latency comparisons, not the original provider requests.
    for (preferred, best, units, remaining) in [
        (8_236, 4_714, 3, 6_500),
        (5_912, 3_910, 4, 6_300),
        (5_167, 3_520, 6, 5_000),
        (7_556, 4_950, 7, 4_900),
        (6_902, 4_408, 7, 4_100),
        (6_902, 3_362, 7, 4_100),
        (6_793, 4_356, 4, 2_000),
        (8_976, 4_965, 3, 3_500),
    ] {
        let mut engine = engine_with([candidate("chat", 0, 1), candidate("cold", 0, 1)]);
        quota(&mut engine, "chat", remaining, 100);
        quota(&mut engine, "cold", 9_000, 100);
        record_ready_latency(&mut engine, "chat", preferred, 100);
        record_ready_latency(&mut engine, "cold", best, 100);
        let mut turn = preferred_request(1, "chat");
        assert_eq!(engine.select(&turn, 100).unwrap().candidate_id, "cold");
        let cached = units * 32_768;
        turn.set_cached_input(cached, cached);
        assert_eq!(
            inspect(&engine, &turn).reason,
            CacheAffinityReason::Retained
        );
        let lease = engine.reserve(&turn, 100).unwrap();
        assert_eq!(lease.candidate_id, "chat");
        assert!(engine.release_unstarted(lease.lease_id));
    }
}

#[test]
fn only_qualifying_reads_override_an_actual_latency_cut() {
    for (owner, input, cached, protected, retained) in [
        (5_000, 4_095, 4_095, false, false),
        (5_000, 4_096, 4_096, true, true),
        (5_000, 4_096, 4_097, false, false),
        (9_000, 80_000, 59_999, false, false),
        (9_000, 80_000, 60_000, true, true),
        (40_000, 500_000, 500_000, true, true),
        (4_999, 250_000, 250_000, false, true),
    ] {
        let mut engine = engine_with([candidate("owner", 0, 1), candidate("other", 0, 1)]);
        record_ready_latency(&mut engine, "owner", owner, 100);
        record_ready_latency(&mut engine, "other", 4_000, 100);
        let mut turn = preferred_request(1, "owner");
        turn.set_cached_input(input, cached);
        let diagnostics = inspect(&engine, &turn);
        assert_eq!(
            diagnostics.reason == CacheAffinityReason::Retained,
            retained
        );
        assert!(diagnostics.latency_margin.is_none());
        assert_eq!(
            diagnostics.health_filter,
            (!retained).then_some(CacheAffinityHealthFilter::FirstOutputLatency)
        );
        assert_eq!(
            diagnostics.latency_override,
            protected.then_some(CacheLatencyOverride {
                read_units: turn.cache_read_units,
                best_ms: 4_000,
                preferred_ms: owner,
            })
        );
    }
}

#[test]
fn a_measured_spare_beats_a_newer_hint_but_never_a_ready_measured_primary() {
    for (primary, spare, expected) in [
        (false, false, "hint"),
        (false, true, "spare"),
        (true, false, "owner"),
        (true, true, "owner"),
    ] {
        let mut engine = engine_with([
            candidate("owner", 0, 1),
            candidate("spare", 0, 1),
            candidate("hint", 0, 1),
        ]);
        for (id, ms) in [("owner", 9_000), ("spare", 12_000), ("hint", 4_000)] {
            record_ready_latency(&mut engine, id, ms, 100);
        }
        let mut turn = preferred_request(1, "owner");
        if primary {
            turn.set_cached_input(260_000, 260_000);
        }
        turn.warm_fallbacks = vec!["hint".into(), "spare".into()];
        turn.measured_fallbacks.push("alias".into());
        if spare {
            turn.measured_fallbacks.push("spare".into());
        }
        assert_eq!(engine.select(&turn, 100).unwrap().candidate_id, expected);
        let diagnostics = inspect(&engine, &turn);
        let ranking = diagnostics.warm_ranking.unwrap();
        assert_eq!(ranking.measured, u8::from(spare));
        assert_eq!(ranking.latency_overrides, Some(u8::from(spare)));
        assert_eq!(ranking.removed_by_latency, u8::from(!spare));
        assert_eq!(diagnostics.latency_override.is_some(), primary);
    }
}

#[test]
fn a_busy_measured_primary_can_spill_to_a_slower_measured_spare() {
    let mut owner = candidate("owner", 0, 1);
    owner.capacity_limit = 4;
    let mut engine = engine_with([owner, candidate("spare", 0, 1), candidate("cold", 0, 1)]);
    for (id, ms) in [("owner", 8_000), ("spare", 9_000), ("cold", 2_000)] {
        record_ready_latency(&mut engine, id, ms, 100);
    }
    let mut chat = preferred_request(10, "owner");
    chat.set_cached_input(100_000, 98_000);
    chat.warm_fallbacks.push("spare".into());
    chat.measured_fallbacks.push("spare".into());
    let leases = [1, 2, 3].map(|id| {
        engine
            .reserve(&request(id).with_owner("owner"), 100)
            .unwrap()
    });
    let busy = inspect(&engine, &chat);
    assert_eq!(busy.reason, CacheAffinityReason::ParallelLoad);
    assert_eq!(busy.selection, CacheAffinitySelection::WarmAlternative);
    assert!(busy.latency_override.is_some());
    assert_eq!(busy.warm_ranking.unwrap().latency_overrides, Some(1));
    for lease in leases {
        assert!(engine.release_unstarted(lease.lease_id));
    }
    assert_eq!(engine.select(&chat, 100).unwrap().candidate_id, "owner");
}

#[test]
fn measured_spares_obey_failure_load_quota_ownership_price_and_retry_filters() {
    let mut spare = candidate("spare", 0, 1);
    spare.capacity_limit = 4;
    let mut engine = engine_with([candidate("cold", 0, 1), spare, candidate("owner", 0, 1)]);
    for (id, ms) in [("owner", 6_500), ("spare", 5_300), ("cold", 4_000)] {
        record_ready_latency(&mut engine, id, ms, 100);
    }
    let mut turn = preferred_request(2, "owner");
    turn.warm_fallbacks.push("spare".into());
    turn.measured_fallbacks.push("spare".into());
    let lease = engine
        .reserve(&request(1).with_owner("spare"), 100)
        .unwrap();
    let loaded = inspect(&engine, &turn);
    assert_eq!(loaded.selection, CacheAffinitySelection::Other);
    let ranking = loaded.warm_ranking.unwrap();
    assert_eq!(
        (ranking.latency_overrides, ranking.removed_by_load),
        (Some(1), 1)
    );
    assert!(engine.release_unstarted(lease.lease_id));
    assert_eq!(engine.select(&turn, 100).unwrap().candidate_id, "spare");
    turn.tried.insert("previous".into());
    assert_eq!(engine.select(&turn, 100).unwrap().candidate_id, "cold");
    turn.tried.clear();
    turn.allow_cache_priority = false;
    assert!(inspect(&engine, &turn).warm_ranking.is_none());
    turn.allow_cache_priority = true;
    let owned = turn.clone().with_owner("owner");
    assert_eq!(engine.select(&owned, 100).unwrap().candidate_id, "owner");
    let prices = [("spare".into(), 1), ("cold".into(), 1), ("owner".into(), 1)].into();
    let priced = engine.reserve_priced(&turn, &prices, 100).unwrap();
    assert_eq!(priced.candidate_id, "cold");
    assert!(engine.release_unstarted(priced.lease_id));
    engine.set_mode(RotationMode::SubscriptionExpiry);
    assert_eq!(engine.select(&turn, 100).unwrap().candidate_id, "cold");
    engine.set_mode(RotationMode::Automatic);
    quota(&mut engine, "spare", 100, 100);
    quota(&mut engine, "cold", 9_000, 100);
    let low = inspect(&engine, &turn);
    assert_eq!(low.selection, CacheAffinitySelection::Other);
    assert_eq!(low.warm_ranking.unwrap().removed_by_resources, 1);
    *engine.health.ensure("spare", "responses:gpt") = HealthRuntime {
        failure_score_milli: HEALTH_FAILURE_SWITCH_MARGIN_MILLI,
        observed_at_ms: Some(100),
        ..HealthRuntime::default()
    };
    let failed = inspect(&engine, &turn).warm_ranking.unwrap();
    assert_eq!(failed.removed_by_failure, 1);
    assert_eq!(failed.latency_overrides, Some(0));
    assert_eq!(failed.removed_by_resources, 0);
}

#[test]
fn cache_priority_does_not_override_retry_price_failure_or_quota_policy() {
    let mut engine = engine_with([candidate("owner", 0, 1), candidate("other", 0, 1)]);
    record_ready_latency(&mut engine, "owner", 9_100, 100);
    record_ready_latency(&mut engine, "other", 4_000, 100);
    let mut turn = preferred_request(1, "owner");
    turn.set_cached_input(200_000, 190_000);
    assert_eq!(
        inspect(&engine, &turn).reason,
        CacheAffinityReason::Retained
    );
    turn.tried.insert("previous".into());
    assert_eq!(inspect(&engine, &turn).reason, CacheAffinityReason::Health);
    turn.tried.clear();
    turn.allow_cache_priority = false;
    assert_eq!(inspect(&engine, &turn).reason, CacheAffinityReason::Health);
    turn.allow_cache_priority = true;
    let prices = [("owner".into(), 1), ("other".into(), 1)].into();
    let lease = engine.reserve_priced(&turn, &prices, 100).unwrap();
    assert_eq!(lease.candidate_id, "other");
    assert!(engine.release_unstarted(lease.lease_id));
    engine.set_mode(RotationMode::SubscriptionExpiry);
    assert_eq!(inspect(&engine, &turn).reason, CacheAffinityReason::Health);
    engine.set_mode(RotationMode::Automatic);
    quota(&mut engine, "owner", 500, 100);
    quota(&mut engine, "other", 5_000, 100);
    let low = inspect(&engine, &turn);
    assert!(low.latency_override.is_some());
    assert_eq!(low.reason, CacheAffinityReason::QuotaHeadroom);
    engine
        .health
        .ensure("owner", "responses:gpt")
        .failure_score_milli = HEALTH_FAILURE_SWITCH_MARGIN_MILLI;
    let failed = inspect(&engine, &turn);
    assert!(failed.latency_override.is_none());
    assert_eq!(
        failed.health_filter,
        Some(CacheAffinityHealthFilter::FailureScore)
    );
}
