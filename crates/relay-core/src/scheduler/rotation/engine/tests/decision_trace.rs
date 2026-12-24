use super::*;

const NOW: u64 = 1_000;
const DAY: u64 = 86_400_000;

#[test]
fn quota_evidence_survives_cooldown_and_authorization_failure_without_granting_spend() {
    use RotationExecutionStatus as Exec;
    use RotationQuotaStatus as Quota;
    let mut included = candidate("included", 0, 1);
    included.provider_budget.quota = serde_json::from_value(serde_json::json!({
        "observedAtMs":NOW,
        "windows":[{"model":"gpt-6","unit":"basis_points","limit":10000,"remaining":7600,
            "attribution":{"origin":"provider_counter","funding":"included"}}]
    }))
    .unwrap();
    let mut engine = engine_with([included, candidate("unknown", 0, 1)]);
    engine.set_quota_stale_after_ms(100);
    let check = |engine: &RotationEngine, id: &str, at, quota, execution, remaining| {
        let trace = engine.decision_trace(&request(1), at);
        let row = trace
            .candidates
            .iter()
            .find(|c| c.candidate_id == id)
            .unwrap();
        assert_eq!(row.quota_status, quota);
        assert_eq!(row.execution_status, execution);
        assert_eq!(row.quota_remaining_basis_points, remaining);
        assert_eq!(row.fallback_rank.is_some(), execution == Exec::Ready);
    };
    check(&engine, "unknown", NOW, Quota::Unknown, Exec::Ready, None);
    let limited = RateState::Limited {
        not_before_ms: NOW + 50,
    };
    engine.set_rate("unknown", limited);
    engine.set_rate("included", limited);
    check(
        &engine,
        "unknown",
        NOW,
        Quota::Unknown,
        Exec::RateLimited,
        None,
    );
    check(
        &engine,
        "included",
        NOW,
        Quota::VerifiedAvailable,
        Exec::RateLimited,
        Some(7600),
    );
    assert!(engine.select(&request(1), NOW).is_none());
    check(
        &engine,
        "included",
        NOW + 50,
        Quota::VerifiedAvailable,
        Exec::Ready,
        Some(7600),
    );
    engine.set_auth("included", AuthState::Blocked);
    check(
        &engine,
        "included",
        NOW + 50,
        Quota::VerifiedAvailable,
        Exec::AuthorizationRequired,
        Some(7600),
    );
    engine.set_auth("included", AuthState::Ready);
    check(
        &engine,
        "included",
        NOW + 101,
        Quota::Stale,
        Exec::Ready,
        None,
    );
    engine.set_enabled("included", false);
    check(
        &engine,
        "included",
        NOW + 101,
        Quota::Stale,
        Exec::Unavailable,
        None,
    );
}

#[test]
fn quota_zero_is_not_proof_of_exhaustion_when_it_is_only_rounded() {
    for confirmed in [false, true] {
        let mut member = candidate("included", 0, 1);
        member.provider_budget.quota = serde_json::from_value(serde_json::json!({
            "observedAtMs":NOW,
            "windows":[{"unit":"basis_points","limit":10000,"remaining":0,
                "attribution":{"origin":"provider_counter","funding":"included",
                    "confirmedExhaustion":confirmed}}]
        }))
        .unwrap();
        let trace = engine_with([member]).decision_trace(&request(1), NOW);
        let row = &trace.candidates[0];
        assert_eq!(row.execution_status, RotationExecutionStatus::Unavailable);
        assert_eq!(
            row.quota_origin,
            Some(crate::quota::QuotaOrigin::ProviderCounter)
        );
        assert_eq!(
            row.quota_status,
            if confirmed {
                RotationQuotaStatus::VerifiedExhausted
            } else {
                RotationQuotaStatus::Unknown
            }
        );
    }
}

fn expiring(id: &str, days: u64, resets: u32) -> RotationCandidate {
    let mut value = candidate(id, 0, 1);
    value.quota = QuotaState::Available;
    value.quota_remaining_basis_points = Some(9_000);
    value.quota_observed_at_ms = Some(NOW);
    value.spend_deadline = Some(crate::quota::QuotaSpendDeadline {
        expires_at_ms: NOW + days * DAY,
        observed_at_ms: NOW,
        valid_until_ms: NOW + DAY,
        reset_credits: Some(crate::quota::QuotaSpendResets {
            count: resets,
            observed_at_ms: NOW,
            valid_until_ms: NOW + DAY,
        }),
    });
    value
}

#[test]
fn explains_expiry_weighting_and_every_fallback_without_mutating_selection() {
    let engine = engine_with([
        expiring("near-more-resets", 2, 2),
        expiring("near", 2, 0),
        expiring("later", 5, 1),
    ]);
    let request = request(1);
    let before = format!("{engine:?}");
    let trace = engine.decision_trace(&request, NOW);
    assert_eq!(
        trace.selected_candidate_id.as_deref(),
        Some("near-more-resets")
    );
    assert_eq!(
        trace.selected_candidate_id,
        engine.select(&request, NOW).map(|s| s.candidate_id)
    );
    assert_eq!(
        trace
            .candidates
            .iter()
            .map(|c| c.candidate_id.as_str())
            .collect::<Vec<_>>(),
        ["near-more-resets", "near", "later"]
    );
    assert_eq!(trace.candidates[0].effective_weight, Some(8));
    assert_eq!(trace.candidates[0].rotation_score, Some(8));
    assert_eq!(trace.candidates[1].effective_weight, Some(4));
    assert_eq!(trace.candidates[2].eliminated_at, None);
    assert!(trace.stages.iter().any(|stage| {
        stage.kind == RotationDecisionStageKind::ResourcePace && stage.remaining == 3
    }));
    assert_eq!(trace.candidates[2].fallback_rank, Some(3));
    assert_eq!(trace.candidates[2].effective_weight, Some(3));
    assert_eq!(format!("{engine:?}"), before);
    assert_eq!(engine.decision_trace(&request, NOW), trace);
    let encoded = serde_json::to_string(&trace).unwrap();
    assert_eq!(
        serde_json::from_str::<RotationDecisionTrace>(&encoded).unwrap(),
        trace
    );
}

#[test]
fn empty_selection_keeps_each_admission_failure_and_unknown_evidence() {
    let mut disabled = candidate("disabled", 0, 1);
    disabled.enabled = false;
    let mut waiting = candidate("waiting", 0, 1);
    waiting.quota = QuotaState::Exhausted {
        reset_at_ms: Some(NOW + DAY),
    };
    let engine = engine_with([disabled, waiting]);
    let trace = engine.decision_trace(&request(1), NOW);
    assert_eq!(trace.selected_candidate_id, None);
    assert_eq!(trace.candidates.len(), 2);
    let disabled = &trace.candidates[0];
    assert_eq!(disabled.block_reason, Some(CandidateBlockReason::Disabled));
    assert_eq!(disabled.quota_remaining_basis_points, None);
    assert_eq!(disabled.expiry, None);
    let waiting = &trace.candidates[1];
    assert_eq!(waiting.availability, RotationDecisionAvailability::Waiting);
    assert_eq!(waiting.retry_at_ms, Some(NOW + DAY));
    assert_eq!(
        waiting.block_reason,
        Some(CandidateBlockReason::QuotaExhausted)
    );
    assert!(trace.candidates.iter().all(|c| c.fallback_rank.is_none()));
}

#[test]
fn preserves_hard_ownership_and_soft_affinity_in_the_trace() {
    let engine = engine_with([expiring("near", 2, 2), expiring("warm", 12, 0)]);
    let owner = engine.decision_trace(&request(1).with_owner("warm"), NOW);
    assert_eq!(owner.selected_candidate_id.as_deref(), Some("warm"));
    assert_eq!(
        owner
            .candidates
            .iter()
            .filter(|c| c.fallback_rank.is_some())
            .count(),
        1
    );
    assert_eq!(
        owner.candidates[1].block_reason,
        Some(CandidateBlockReason::OwnerMismatch)
    );
    let warm = engine.decision_trace(&preferred_request(2, "warm"), NOW);
    assert_eq!(warm.selected_candidate_id.as_deref(), Some("warm"));
    assert!(
        !warm
            .stages
            .iter()
            .any(|s| s.kind == RotationDecisionStageKind::SubscriptionExpiry)
    );
}

#[test]
fn physical_aliases_never_get_an_extra_fallback_vote() {
    let mut alias = candidate("alias", 0, 1);
    alias.capacity_key = "same".into();
    let mut native = candidate("native", 0, 1);
    native.capacity_key = "same".into();
    let engine = engine_with([alias, native]);
    let trace = engine.decision_trace(&request(1), NOW);
    assert_eq!(
        trace
            .candidates
            .iter()
            .filter(|c| c.fallback_rank.is_some())
            .count(),
        1
    );
    assert_eq!(
        trace.candidates[1].eliminated_at,
        Some(RotationDecisionStageKind::PhysicalMember)
    );
}

#[test]
fn trace_and_reserve_share_physical_capacity_and_weighted_credit() {
    let mut engine = engine_with([
        candidate("a", 0, 3).with_capacity("shared", 2),
        candidate("a-alias", 0, 3).with_capacity("shared", 1),
        candidate("b", 0, 2),
    ]);
    engine.set_mode(RotationMode::WeightedRoundRobin);
    let first = engine.reserve(&request(1), NOW).unwrap();
    assert_eq!(first.candidate_id, "a");

    let next = request(2);
    let busy = engine.decision_trace(&next, NOW);
    assert_eq!(busy.selected_candidate_id.as_deref(), Some("b"));
    assert_eq!(busy.candidates.len(), 3);
    for row in &busy.candidates[1..] {
        assert_eq!(row.block_reason, Some(CandidateBlockReason::CapacityBusy));
        assert_eq!(row.in_flight, 1);
        assert_eq!(row.effective_capacity, 1);
    }
    let second = engine.reserve(&next, NOW).unwrap();
    assert_eq!(Some(second.candidate_id), busy.selected_candidate_id);
    assert!(engine.finish_external_reservation(first.lease_id, ExternalOutcome::Unscored, NOW));
    assert!(engine.release_unstarted(second.lease_id));

    let next = request(3);
    let trace = engine.decision_trace(&next, NOW);
    assert_eq!(engine.active_leases(), 0);
    assert_eq!(trace.selected_candidate_id.as_deref(), Some("b"));
    assert_eq!(
        trace
            .candidates
            .iter()
            .map(|row| (row.candidate_id.as_str(), row.rotation_score))
            .collect::<Vec<_>>(),
        [("b", Some(4)), ("a", Some(1)), ("a-alias", None)]
    );
    assert_eq!(
        trace.candidates[2].eliminated_at,
        Some(RotationDecisionStageKind::PhysicalMember)
    );
    assert_eq!(
        engine.select(&next, NOW).map(|result| result.candidate_id),
        trace.selected_candidate_id
    );
    let lease = engine.reserve(&next, NOW).unwrap();
    assert_eq!(Some(lease.candidate_id), trace.selected_candidate_id);
    assert!(engine.release_unstarted(lease.lease_id));
}

#[test]
fn manual_modes_report_their_real_order_and_do_not_apply_expiry_weights() {
    for mode in [
        RotationMode::Failover,
        RotationMode::RoundRobin,
        RotationMode::WeightedRoundRobin,
    ] {
        let mut preferred = expiring("manual", 12, 0);
        preferred.priority = 10;
        preferred.weight = 5;
        let mut engine = engine_with([preferred, expiring("urgent", 2, 3)]);
        engine.mode = mode;
        let before = format!("{engine:?}");
        let trace = engine.decision_trace(&request(1), NOW);
        assert_eq!(trace.selected_candidate_id.as_deref(), Some("manual"));
        assert_eq!(trace.mode, mode);
        assert!(
            !trace
                .stages
                .iter()
                .any(|s| s.kind == RotationDecisionStageKind::SubscriptionExpiry)
        );
        assert_eq!(trace.candidates[0].configured_weight, 5);
        assert_eq!(
            trace.candidates[0].effective_weight,
            Some(if mode == RotationMode::RoundRobin {
                1
            } else {
                5
            })
        );
        assert_eq!(format!("{engine:?}"), before);
    }
}

#[test]
fn expiry_trace_and_rotation_weight_use_the_same_reset_observation() {
    for (observed_at_ms, valid_until_ms, count, weight) in [
        (NOW - 1, NOW - 1, None, 4),
        (NOW + 1, NOW + DAY, None, 4),
        (NOW, NOW, Some(14), 8),
    ] {
        let mut member = expiring("near", 2, 14);
        let resets = member
            .spend_deadline
            .as_mut()
            .unwrap()
            .reset_credits
            .as_mut()
            .unwrap();
        resets.observed_at_ms = observed_at_ms;
        resets.valid_until_ms = valid_until_ms;

        let trace = engine_with([member]).decision_trace(&request(1), NOW);
        let decision = &trace.candidates[0];
        let expiry = decision.expiry.as_ref().unwrap();
        assert_eq!(expiry.reset_credits, count);
        assert_eq!(expiry.urgency_multiplier, weight);
        assert_eq!(decision.effective_weight, Some(weight));
    }
}

#[test]
fn large_pools_keep_all_rows_and_report_a_bounded_fallback_walk() {
    let engine = engine_with((0..257).map(|index| candidate(&format!("member-{index:03}"), 0, 1)));
    let trace = engine.decision_trace(&request(1), NOW);
    assert_eq!(trace.candidates.len(), 257);
    assert_eq!(
        trace
            .candidates
            .iter()
            .filter(|candidate| candidate.fallback_rank.is_some())
            .count(),
        256
    );
    assert!(!trace.fallback_order_complete);
    assert_eq!(
        trace.candidates[0].candidate_id,
        trace.selected_candidate_id.unwrap()
    );
}
