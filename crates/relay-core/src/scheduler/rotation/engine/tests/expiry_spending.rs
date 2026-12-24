use super::*;
use crate::quota::QuotaSpendDeadline;

fn spending_candidate(id: &str, remaining: u64, expires_in_ms: Option<u64>) -> RotationCandidate {
    let mut member = candidate(id, 0, 1);
    member.quota = QuotaState::Available;
    member.quota_remaining_basis_points = Some(remaining);
    member.quota_observed_at_ms = Some(100);
    member.spend_deadline = expires_in_ms.map(|remaining_ms| QuotaSpendDeadline {
        expires_at_ms: 100 + remaining_ms,
        observed_at_ms: 100,
        valid_until_ms: 1_000,
        reset_credits: None,
    });
    member
}

fn complete(engine: &mut RotationEngine, id: u64) -> String {
    let request = request(id);
    let lease = engine.reserve(&request, 100).unwrap();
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
            100,
        )
        .unwrap();
    lease.candidate_id
}

#[test]
fn subscription_expiry_orders_exact_deadlines_instead_of_proportional_shares() {
    let day = 24 * 60 * 60 * 1_000;
    let mut engine = engine_with([
        spending_candidate("later", 10_000, Some(2 * day)),
        spending_candidate("earlier", 6_000, Some(day)),
    ]);
    assert_eq!(
        engine.expiry_priority_key("earlier", 100),
        Some(u64::MAX - 5)
    );
    assert_eq!(engine.expiry_priority_key("later", 100), Some(u64::MAX - 4));
    engine.set_mode(RotationMode::SubscriptionExpiry);
    assert!(engine.expiry_priority_key("earlier", 100) < engine.expiry_priority_key("later", 100));
    for id in 1..=40 {
        assert_eq!(complete(&mut engine, id), "earlier");
    }
    assert_eq!(engine.active_leases(), 0);
}

#[test]
fn subscription_expiry_requires_fresh_dates_and_available_quota() {
    let mut stale = spending_candidate("stale", 900, Some(1_000));
    stale.spend_deadline.as_mut().unwrap().valid_until_ms = 99;
    let mut exhausted = spending_candidate("exhausted", 0, Some(500));
    exhausted.quota = QuotaState::Exhausted { reset_at_ms: None };
    let mut engine = engine_with([
        stale,
        exhausted,
        spending_candidate("eligible", 7_000, Some(60_000)),
        spending_candidate("undated", 10_000, None),
    ]);
    engine.set_mode(RotationMode::SubscriptionExpiry);
    assert_eq!(complete(&mut engine, 1), "eligible");
    assert_eq!(engine.expiry_priority_key("stale", 100), None);
    assert_eq!(engine.expiry_priority_key("exhausted", 100), None);
}

#[test]
fn subscription_expiry_preserves_warm_and_hard_owners() {
    let mut engine = engine_with([
        spending_candidate("expiring", 10_000, Some(60_000)),
        spending_candidate("warm", 4_600, Some(600_000)),
    ]);
    engine.set_mode(RotationMode::SubscriptionExpiry);
    assert_eq!(
        engine
            .select(&preferred_request(1, "warm"), 100)
            .unwrap()
            .candidate_id,
        "warm"
    );
    assert_eq!(
        engine
            .select(&request(2).with_owner("warm"), 100)
            .unwrap()
            .candidate_id,
        "warm"
    );
    assert!(!engine.has_material_resource_lead("expiring", "warm", 100));
    let diagnostics = engine
        .cache_affinity_diagnostics(&preferred_request(3, "warm"), Some("warm"), "warm", 100)
        .unwrap();
    assert_eq!(diagnostics.quota_low_water_basis_points, Some(1_000));
}

#[test]
fn subscription_expiry_keeps_low_quota_rebalancing_and_undated_fallback() {
    let mut engine = engine_with([
        spending_candidate("expiring", 1_000, Some(60_000)),
        spending_candidate("alternative", 5_000, None),
    ]);
    engine.set_mode(RotationMode::SubscriptionExpiry);
    assert_eq!(
        engine
            .select(&preferred_request(1, "expiring"), 100)
            .unwrap()
            .candidate_id,
        "alternative"
    );
    assert!(engine.has_material_resource_lead("alternative", "expiring", 100));
    let mut fallback = engine_with([
        spending_candidate("lower", 2_000, None),
        spending_candidate("higher", 8_000, None),
    ]);
    fallback.set_mode(RotationMode::SubscriptionExpiry);
    assert_eq!(complete(&mut fallback, 2), "higher");
}

#[test]
fn expiry_replacement_without_a_material_quota_lead_keeps_the_warm_owner() {
    let day = 86_400_000;
    for mode in [RotationMode::Automatic, RotationMode::SubscriptionExpiry] {
        let mut engine = engine_with([
            spending_candidate("warm", 1_000, Some(day / 2)),
            spending_candidate("lower", 900, Some(day)),
            spending_candidate("slightly-higher", 1_300, Some(day)),
            spending_candidate("distant-best", 1_999, Some(12 * day)),
        ]);
        engine.set_mode(mode);
        for id in 1..=40 {
            let request = preferred_request(id, "warm");
            let selected = engine.select(&request, 100).unwrap();
            assert_eq!(selected.candidate_id, "warm", "mode {mode:?}");
            assert_ne!(selected.reason, RotationSelectionReason::SubscriptionExpiry);
            let trace = engine.decision_trace(&request, 100);
            assert_eq!(trace.selected_candidate_id.as_deref(), Some("warm"));
            assert_eq!(
                trace
                    .candidates
                    .iter()
                    .find(|candidate| candidate.candidate_id == "warm")
                    .unwrap()
                    .eliminated_at,
                None
            );
            assert_eq!(
                engine
                    .cache_affinity_diagnostics(&request, Some("warm"), "warm", 100)
                    .unwrap()
                    .reason,
                CacheAffinityReason::Retained
            );
            let lease = engine.reserve(&request, 100).unwrap();
            assert_eq!(lease.candidate_id, "warm");
            assert!(engine.release_unstarted(lease.lease_id));
        }
    }
}

#[test]
fn expiry_replacement_requires_each_selected_member_to_offer_the_quota_margin() {
    let day = 86_400_000;
    for mode in [RotationMode::Automatic, RotationMode::SubscriptionExpiry] {
        let mut weak = spending_candidate("weak", 1_600, Some(day));
        weak.weight = 100;
        let mut engine = engine_with([
            spending_candidate("warm", 1_000, Some(day / 2)),
            spending_candidate("lower", 900, Some(day)),
            spending_candidate("better", 2_000, Some(day)),
            weak,
            spending_candidate("distant-best", 5_300, Some(12 * day)),
        ]);
        engine.set_mode(mode);
        let mut better_turns = 0;
        for id in 1..=60 {
            let request = preferred_request(id, "warm");
            let selected = engine.select(&request, 100).unwrap();
            assert!(matches!(
                selected.candidate_id.as_str(),
                "better" | "distant-best"
            ));
            better_turns += usize::from(selected.candidate_id == "better");
            assert_eq!(selected.reason, RotationSelectionReason::SubscriptionExpiry);
            assert!(engine.has_material_resource_lead(&selected.candidate_id, "warm", 100));
            let diagnostics = engine
                .cache_affinity_diagnostics(&request, Some("warm"), &selected.candidate_id, 100)
                .unwrap();
            assert_eq!(diagnostics.reason, CacheAffinityReason::QuotaHeadroom);
            assert_eq!(diagnostics.best_quota_remaining_basis_points, Some(5_300));
            let trace = engine.decision_trace(&request, 100);
            assert_eq!(
                trace
                    .candidates
                    .iter()
                    .find(|candidate| candidate.candidate_id == "warm")
                    .unwrap()
                    .eliminated_at,
                Some(RotationDecisionStageKind::ResourceHeadroom)
            );
            let lease = engine.reserve(&request, 100).unwrap();
            assert_eq!(lease.candidate_id, selected.candidate_id);
            assert!(engine.finish_external_reservation(
                lease.lease_id,
                ExternalOutcome::Unscored,
                100
            ));
        }
        assert_eq!(
            better_turns,
            if mode == RotationMode::Automatic {
                40
            } else {
                60
            }
        );
    }
}

#[test]
fn filtered_warm_routes_do_not_suppress_expiry_priority_for_their_replacement() {
    let day = 24 * 60 * 60 * 1_000;
    for mode in [RotationMode::Automatic, RotationMode::SubscriptionExpiry] {
        let mut engine = engine_with([
            spending_candidate("warm", 500, Some(day / 2)),
            spending_candidate("expiring", 3_000, Some(day)),
            spending_candidate("later", 9_000, Some(12 * day)),
        ]);
        engine.set_mode(mode);
        for alternative in [false, true] {
            let mut request = request(1);
            if alternative {
                request.warm_fallbacks = vec!["warm".into()];
            } else {
                request.preferred = Some("warm".into());
            }
            let selected = engine.select(&request, 100).unwrap();
            assert_eq!(selected.candidate_id, "expiring");
            assert_eq!(selected.reason, RotationSelectionReason::SubscriptionExpiry);
            let trace = engine.decision_trace(&request, 100);
            assert_eq!(trace.selected_candidate_id.as_deref(), Some("expiring"));
            assert_eq!(
                trace
                    .candidates
                    .iter()
                    .find(|candidate| candidate.candidate_id == "warm")
                    .unwrap()
                    .eliminated_at,
                Some(RotationDecisionStageKind::ResourceHeadroom)
            );
            let lease = engine.reserve(&request, 100).unwrap();
            assert_eq!(lease.candidate_id, "expiring");
            assert!(engine.release_unstarted(lease.lease_id));
        }
    }
}

#[test]
fn expiry_replacement_preserves_load_and_health_exclusions_for_warm_routes() {
    let day = 24 * 60 * 60 * 1_000;
    for (mode, remaining) in [RotationMode::Automatic, RotationMode::SubscriptionExpiry]
        .into_iter()
        .flat_map(|mode| [1_000, 9_000].map(|remaining| (mode, remaining)))
    {
        for unhealthy in [false, true] {
            let mut engine = engine_with([
                spending_candidate("warm", remaining, Some(day / 2)),
                spending_candidate("expiring", 900, Some(day)),
                spending_candidate("later", 9_000, Some(12 * day)),
            ]);
            engine.set_mode(mode);
            let mut leases = Vec::new();
            if unhealthy {
                record_ready_latency(&mut engine, "warm", 5_000, 100);
                record_ready_latency(&mut engine, "expiring", 100, 100);
                record_ready_latency(&mut engine, "later", 100, 100);
            } else {
                for id in 10..12 {
                    leases.push(
                        engine
                            .reserve(&request(id).with_owner("warm"), 100)
                            .unwrap(),
                    );
                }
            }
            let request = preferred_request(1, "warm");
            let selected = engine.select(&request, 100).unwrap();
            let expected = if mode == RotationMode::Automatic {
                "later"
            } else {
                "expiring"
            };
            assert_eq!(selected.candidate_id, expected);
            assert_eq!(
                engine
                    .cache_affinity_diagnostics(&request, Some("warm"), expected, 100)
                    .unwrap()
                    .reason,
                if unhealthy {
                    CacheAffinityReason::Health
                } else {
                    CacheAffinityReason::ParallelLoad
                }
            );
            let trace = engine.decision_trace(&request, 100);
            assert_eq!(trace.selected_candidate_id.as_deref(), Some(expected));
            assert_eq!(
                trace
                    .candidates
                    .iter()
                    .find(|candidate| candidate.candidate_id == "warm")
                    .unwrap()
                    .eliminated_at,
                Some(if unhealthy {
                    RotationDecisionStageKind::Health
                } else {
                    RotationDecisionStageKind::ParallelLoad
                })
            );
            for lease in leases {
                assert!(engine.release_unstarted(lease.lease_id));
            }
        }
    }
}

#[test]
fn automatic_favours_an_at_risk_subscription_without_starving_the_pool() {
    let day = 24 * 60 * 60 * 1_000;
    let mut engine = engine_with([
        spending_candidate("expiring", 6_000, Some(day)),
        spending_candidate("ordinary", 10_000, None),
    ]);
    assert_eq!(
        engine.select(&request(1), 100).unwrap().reason,
        RotationSelectionReason::SubscriptionExpiry
    );
    let served = (1..=60)
        .filter(|id| complete(&mut engine, *id) == "expiring")
        .count();
    assert_eq!(served, 50);
    engine.set_mode(RotationMode::SubscriptionExpiry);
    assert!((61..=120).all(|id| complete(&mut engine, id) == "expiring"));
    assert_eq!(engine.active_leases(), 0);
}

#[test]
fn expiry_bias_preserves_primary_warm_alternatives_and_hard_owners() {
    let engine = engine_with([
        spending_candidate("expiring", 10_000, Some(60_000)),
        spending_candidate("ordinary", 10_000, None),
    ]);
    assert_eq!(
        engine
            .select(&preferred_request(1, "ordinary"), 100)
            .unwrap()
            .candidate_id,
        "ordinary"
    );
    assert_eq!(
        engine
            .select(&request(2).with_owner("ordinary"), 100)
            .unwrap()
            .candidate_id,
        "ordinary"
    );
    let mut warm = request(3);
    warm.warm_fallbacks = vec!["ordinary".into()];
    assert_eq!(engine.select(&warm, 100).unwrap().candidate_id, "ordinary");
    assert!(!engine.has_material_resource_lead("expiring", "ordinary", 100));
}

#[test]
fn expiry_priority_preserves_capacity_quota_auth_and_provider_waits() {
    for (mode, blocked) in [RotationMode::Automatic, RotationMode::SubscriptionExpiry]
        .into_iter()
        .flat_map(|mode| (0..7).map(move |blocked| (mode, blocked)))
    {
        let mut expiring = spending_candidate("expiring", 6_000, Some(60_000));
        match blocked {
            0 => expiring.enabled = false,
            1 => expiring.draining = true,
            2 => expiring.auth = AuthState::Blocked,
            3 => {
                expiring.quota = QuotaState::Exhausted {
                    reset_at_ms: Some(5_000),
                }
            }
            4 => {
                expiring.quota = QuotaState::CreditFallback {
                    reset_at_ms: Some(5_000),
                }
            }
            5 => {
                expiring.rate = RateState::Limited {
                    not_before_ms: 5_000,
                }
            }
            _ => expiring.max_concurrency = 1,
        }
        let mut engine = engine_with([expiring, spending_candidate("ordinary", 10_000, None)]);
        engine.set_mode(mode);
        let busy = (blocked == 6).then(|| {
            engine
                .reserve(&request(1).with_owner("expiring"), 100)
                .unwrap()
        });
        assert_eq!(
            engine.select(&request(2), 100).unwrap().candidate_id,
            "ordinary",
            "gate {blocked}"
        );
        if let Some(busy) = busy {
            assert!(engine.release_unstarted(busy.lease_id));
        }
    }
    let mut engine = engine_with([
        spending_candidate("expiring", 10_000, Some(60_000)),
        spending_candidate("ordinary", 10_000, None),
    ]);
    let busy = engine
        .reserve(&request(1).with_owner("expiring"), 100)
        .unwrap();
    assert_eq!(
        engine.select(&request(2), 100).unwrap().candidate_id,
        "ordinary"
    );
    engine.set_mode(RotationMode::SubscriptionExpiry);
    assert_eq!(
        engine.select(&request(2), 100).unwrap().candidate_id,
        "expiring",
        "a non-full urgent member stays ahead of a later idle group"
    );
    assert!(engine.release_unstarted(busy.lease_id));
}

#[test]
fn stale_missing_future_observed_and_expired_deadlines_keep_ordinary_quota_ranking() {
    for deadline in [
        None,
        Some(QuotaSpendDeadline {
            expires_at_ms: 5_000,
            observed_at_ms: 101,
            valid_until_ms: 1_000,
            reset_credits: None,
        }),
        Some(QuotaSpendDeadline {
            expires_at_ms: 5_000,
            observed_at_ms: 50,
            valid_until_ms: 99,
            reset_credits: None,
        }),
        Some(QuotaSpendDeadline {
            expires_at_ms: 100,
            observed_at_ms: 50,
            valid_until_ms: 1_000,
            reset_credits: None,
        }),
    ] {
        let mut expiring = spending_candidate("expiring", 6_000, None);
        expiring.spend_deadline = deadline;
        let engine = engine_with([expiring, spending_candidate("ordinary", 10_000, None)]);
        assert_eq!(
            engine.select(&request(1), 100).unwrap().candidate_id,
            "ordinary"
        );
    }
}

#[test]
fn nonurgent_dates_do_not_override_quota_unless_explicitly_requested() {
    use crate::quota::QuotaSpendResets;

    for reset_count in [None, Some(1)] {
        let mut earlier = spending_candidate("earlier", 1_100, Some(9 * 86_400_000));
        earlier.spend_deadline.as_mut().unwrap().reset_credits =
            reset_count.map(|count| QuotaSpendResets {
                count,
                observed_at_ms: 100,
                valid_until_ms: 1_000,
            });
        assert_eq!(
            earlier.spend_deadline.unwrap().rotation_weight(1_100, 100),
            1
        );
        let mut later = spending_candidate("later", 10_000, Some(17 * 86_400_000));
        later.spend_deadline.as_mut().unwrap().reset_credits = Some(QuotaSpendResets {
            count: 3,
            observed_at_ms: 100,
            valid_until_ms: 1_000,
        });
        let mut engine = engine_with([earlier, later]);
        assert_eq!(engine.expiry_priority_key("earlier", 100), None);
        assert_eq!(engine.expiry_priority_key("later", 100), Some(u64::MAX - 2));
        assert_eq!(
            engine.select(&request(1), 100).unwrap().candidate_id,
            "later"
        );
        engine.set_mode(RotationMode::SubscriptionExpiry);
        let selected = engine.select(&request(1), 100).unwrap();
        assert_eq!(selected.candidate_id, "earlier");
        assert_eq!(selected.reason, RotationSelectionReason::SubscriptionExpiry);
        for warm in [
            preferred_request(2, "later"),
            request(3).with_owner("later"),
        ] {
            assert_eq!(engine.select(&warm, 100).unwrap().candidate_id, "later");
        }
    }
}

#[test]
fn far_future_deadline_stays_behind_a_nearer_nonurgent_group() {
    let mut distant = spending_candidate("distant", 10_000, None);
    distant.spend_deadline = Some(QuotaSpendDeadline {
        expires_at_ms: u64::MAX,
        observed_at_ms: 50,
        valid_until_ms: 1_000,
        reset_credits: None,
    });
    let mut engine = engine_with([
        distant,
        spending_candidate("nearer", 1_100, Some(17 * 86_400_000)),
    ]);
    assert_eq!(
        engine.select(&request(1), 100).unwrap().candidate_id,
        "distant"
    );
    engine.set_mode(RotationMode::SubscriptionExpiry);
    assert_eq!(
        engine.select(&request(1), 100).unwrap().candidate_id,
        "nearer"
    );
}

#[test]
fn expiry_requires_fresh_positive_quota_and_leaves_manual_modes_unchanged() {
    for observed in [None, Some(101), Some(1)] {
        let mut expiring = spending_candidate("expiring", 6_000, Some(60_000));
        expiring.quota_observed_at_ms = observed;
        let mut engine = engine_with([expiring, spending_candidate("ordinary", 10_000, None)]);
        engine.set_quota_stale_after_ms(50);
        assert_eq!(engine.expiry_priority_key("expiring", 100), None);
        assert_eq!(engine.fresh_quota_remaining("expiring", 100), None);
        // An undated balance neither earns the deadline boost nor loses a turn.
        let turns = (1..=40).filter(|id| complete(&mut engine, *id) == "expiring");
        assert_eq!(turns.count(), 20);
    }
    for mode in [
        RotationMode::RoundRobin,
        RotationMode::WeightedRoundRobin,
        RotationMode::Failover,
    ] {
        let mut engine = engine_with([
            spending_candidate("a-ordinary", 10_000, None),
            spending_candidate("z-expiring", 10_000, Some(60_000)),
        ]);
        engine.set_mode(mode);
        assert_eq!(
            engine.select(&request(1), 100).unwrap().candidate_id,
            "a-ordinary"
        );
    }
}

#[test]
fn replacing_or_removing_deadline_evidence_immediately_removes_the_soft_bias() {
    let mut engine = engine_with([
        spending_candidate("expiring", 6_000, Some(60_000)),
        spending_candidate("ordinary", 10_000, None),
    ]);
    assert_eq!(
        engine.select(&request(1), 100).unwrap().candidate_id,
        "expiring"
    );
    engine
        .upsert(spending_candidate("expiring", 6_000, None))
        .unwrap();
    assert_eq!(
        engine.select(&request(2), 100).unwrap().candidate_id,
        "ordinary"
    );
}

#[test]
fn five_near_accounts_get_twice_the_share_of_six_later_accounts() {
    let day = 86_400_000;
    let members = (0..11).map(|index| {
        spending_candidate(
            &format!("member-{index:02}"),
            10_000,
            Some(if index < 5 { 4 * day } else { 12 * day }),
        )
    });
    let mut engine = engine_with(members);
    let mut counts = std::collections::BTreeMap::new();
    for id in 1..=160 {
        *counts.entry(complete(&mut engine, id)).or_insert(0) += 1;
    }
    assert_eq!(counts.len(), 11);
    for index in 0..11 {
        assert_eq!(
            counts[&format!("member-{index:02}")],
            if index < 5 { 20 } else { 10 }
        );
    }
    assert_eq!(engine.active_leases(), 0);
}

#[test]
fn automatic_protects_a_nearly_empty_subscription_without_blocking_it() {
    let mut engine = engine_with([
        spending_candidate("urgent", 1, Some(2 * 86_400_000)),
        spending_candidate("later", 10_000, Some(12 * 86_400_000)),
    ]);
    assert_eq!(complete(&mut engine, 1), "later");
    engine.set_mode(RotationMode::SubscriptionExpiry);
    assert_eq!(
        engine.select(&request(1), 100).unwrap().candidate_id,
        "urgent"
    );
}

fn expiring_siwc(remaining: u64) -> RotationCandidate {
    linked_member("near", remaining, 1)
}

fn linked_member(id: &str, remaining: u64, days: u64) -> RotationCandidate {
    let mut member = spending_candidate(id, 0, Some(days * 86_400_000));
    member.quota = QuotaState::Unknown;
    member.quota_remaining_basis_points = None;
    member.quota_observed_at_ms = None;
    member.quota_reference = Some(crate::CandidateQuotaReference {
        block_when_exhausted: false,
        source_account_id: "linked".into(),
        remaining_basis_points: remaining,
        observed_at_ms: 100,
        valid_until_ms: Some(200),
        expected_reset_at_ms: None,
    });
    member
}

#[test]
fn cold_expiry_replacement_must_itself_offer_the_quota_lead() {
    for far_date in [Some(12 * 86_400_000), None] {
        for (remaining, expected) in [
            (300, "far"),
            (1_199, "far"),
            (1_200, "far"),
            (7_701, "middle"),
        ] {
            let mut engine = engine_with([
                expiring_siwc(100),
                linked_member("near-peer", 200, 2),
                linked_member("middle", remaining, 5),
                spending_candidate("far", 7_700, far_date),
            ]);
            let req = request(1);
            assert_eq!(engine.select(&req, 100).unwrap().candidate_id, expected);
            let trace = engine.decision_trace(&req, 100);
            assert_eq!(trace.selected_candidate_id.as_deref(), Some(expected));
            if expected == "far" {
                let middle = trace
                    .candidates
                    .iter()
                    .find(|c| c.candidate_id == "middle")
                    .unwrap();
                assert_eq!(
                    middle.eliminated_at,
                    Some(RotationDecisionStageKind::ResourceHeadroom)
                );
            }
            assert_eq!(complete(&mut engine, 1), expected);

            let mut retry = request(2);
            retry.tried.insert("far".into());
            let next = engine.select(&retry, 100).unwrap().candidate_id;
            assert_eq!(next, "middle");
        }
    }
}

#[test]
fn a_nearly_exhausted_measured_member_also_yields_in_automatic() {
    let mut engine = engine_with([
        expiring_siwc(100),
        spending_candidate("near-measured", 50, Some(2 * 86_400_000)),
        spending_candidate("far", 7_700, Some(12 * 86_400_000)),
    ]);
    assert_eq!(complete(&mut engine, 1), "far");
    engine.set_mode(RotationMode::SubscriptionExpiry);
    assert_eq!(complete(&mut engine, 2), "near");
}

#[test]
fn automatic_does_not_restore_a_near_empty_siwc_by_expiry_on_a_new_request_or_retry() {
    for later_date in [None, Some(12 * 86_400_000)] {
        for (low, better, expected) in [
            (100, 7_700, "later"),
            (200, 1_200, "later"),
            (200, 1_199, "later"),
            (201, 7_700, "later"),
        ] {
            let mut engine = engine_with([
                expiring_siwc(low),
                spending_candidate("later", better, later_date),
                candidate("previous", 0, 1),
            ]);
            for retry in [false, true] {
                let mut request = request(1);
                if retry {
                    request.tried.insert("previous".into());
                    request.preferred = Some("previous".into());
                }
                let trace = engine.decision_trace(&request, 100);
                assert_eq!(trace.selected_candidate_id.as_deref(), Some(expected));
                let selection = engine.select(&request, 100).unwrap();
                assert_eq!(selection.candidate_id, expected);
                if expected == "later" {
                    let near = trace
                        .candidates
                        .iter()
                        .find(|c| c.candidate_id == "near")
                        .unwrap();
                    assert_eq!(
                        near.eliminated_at,
                        Some(if low == 100 {
                            RotationDecisionStageKind::ColdQuotaReserve
                        } else {
                            RotationDecisionStageKind::ResourceHeadroom
                        })
                    );
                    assert_eq!(near.fallback_rank, Some(2));
                    if retry || later_date.is_none() {
                        assert_eq!(selection.reason, RotationSelectionReason::QuotaHeadroom);
                    }
                }
                let lease = engine.reserve(&request, 100).unwrap();
                assert_eq!(lease.candidate_id, expected);
                assert!(engine.release_unstarted(lease.lease_id));
            }
        }
    }
}

#[test]
fn low_linked_quota_is_not_a_block_or_an_override_of_explicit_order() {
    let mut later = spending_candidate("later", 7_700, Some(12 * 86_400_000));
    later.max_concurrency = 1;
    let mut near = expiring_siwc(100);
    near.priority = 10;
    let mut engine = engine_with([near, later]);
    for mode in [
        RotationMode::SubscriptionExpiry,
        RotationMode::Failover,
        RotationMode::RoundRobin,
        RotationMode::WeightedRoundRobin,
    ] {
        engine.set_mode(mode);
        assert_eq!(
            engine.select(&request(1), 100).unwrap().candidate_id,
            "near"
        );
    }
    engine.set_mode(RotationMode::Automatic);
    assert_eq!(
        engine
            .select(&request(2).with_owner("near"), 100)
            .unwrap()
            .candidate_id,
        "near"
    );
    let busy = engine
        .reserve(&request(3).with_owner("later"), 100)
        .unwrap();
    assert_eq!(
        engine.select(&request(4), 100).unwrap().candidate_id,
        "near"
    );
    assert!(engine.release_unstarted(busy.lease_id));
    record_ready_latency(&mut engine, "later", 5_000, 100);
    record_ready_latency(&mut engine, "near", 100, 100);
    assert_eq!(
        engine.select(&request(5), 100).unwrap().candidate_id,
        "later"
    );
    let trace = engine.decision_trace(&request(5), 100);
    assert_eq!(trace.candidates[1].candidate_id, "near");
    assert_eq!(
        trace.candidates[1].eliminated_at,
        Some(RotationDecisionStageKind::ColdQuotaReserve)
    );
    *engine.health.ensure("later", "responses:gpt") = HealthRuntime {
        failure_score_milli: HEALTH_FAILURE_SWITCH_MARGIN_MILLI,
        observed_at_ms: Some(100),
        ..HealthRuntime::default()
    };
    assert_eq!(
        engine.select(&request(6), 100).unwrap().candidate_id,
        "near"
    );
}

#[test]
fn enabled_fresh_reset_budget_increases_the_independent_share() {
    use crate::quota::QuotaSpendResets;
    let mut first = spending_candidate("first", 5_000, Some(4 * 86_400_000));
    let mut second = spending_candidate("second", 5_000, Some(4 * 86_400_000));
    for (candidate, count) in [(&mut first, 2), (&mut second, 1)] {
        candidate.spend_deadline.as_mut().unwrap().reset_credits = Some(QuotaSpendResets {
            count,
            observed_at_ms: 100,
            valid_until_ms: 1_000,
        });
    }
    let mut engine = engine_with([first, second]);
    assert_eq!(
        (1..=80)
            .filter(|id| complete(&mut engine, *id) == "first")
            .count(),
        50
    );
}
