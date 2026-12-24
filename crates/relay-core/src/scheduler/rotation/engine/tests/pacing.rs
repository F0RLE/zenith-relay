use super::*;
use crate::quota::{
    AccountQuotaEvidence, AccountQuotaWindow, QuotaSnapshot, QuotaSpendDeadline, QuotaWindow,
    QuotaWindowInput, QuotaWindowKind, ResetTime,
};

const HOUR: u64 = 3_600_000;

#[test]
fn one_family_reserve_cannot_be_spent_by_two_models_on_the_same_read() {
    use crate::quota::{ProviderQuotaUnit, ProviderWindow, WindowAttribution};
    let mut member = candidate("plan", 0, 1).with_capacity("card", 4);
    member.add_route("sibling", "variant", RotationOperation::Text);
    member.add_route("unrelated", "other", RotationOperation::Text);
    let counter = |model: &str, group: &str| ProviderWindow {
        model: Some(model.into()),
        attribution: WindowAttribution {
            group: Some(group.into()),
            ..Default::default()
        },
        period_seconds: Some(60),
        limit: 100,
        remaining: 6,
        unit: ProviderQuotaUnit::Credits,
        reset_at_ms: Some(HOUR),
        retained_at_ms: None,
    };
    member.provider_budget.reserve_basis_points = 500;
    member.provider_budget.quota.observed_at_ms = 1;
    member.provider_budget.quota.windows = vec![
        counter("GPT-6", "family"),
        counter("variant", "family"),
        counter("other", "separate"),
    ];
    let mut engine = engine_with([member.clone()]);
    let sibling = RotationRequest::new(RequestId(2), "sibling", "variant");
    let other = RotationRequest::new(RequestId(3), "unrelated", "other");
    let lease = engine.reserve(&request(1), 2).unwrap();
    assert!(engine.select(&sibling, 2).is_none());
    assert!(engine.select(&other, 2).is_some());
    assert!(engine.release_unstarted(lease.lease_id));
    let lease = engine.reserve(&sibling, 3).unwrap();
    let mut budget = RequestBudget::default_for(lease.request_id);
    engine
        .begin_dispatch_at(lease.lease_id, &mut budget, 4)
        .unwrap();
    engine.cancel(lease.lease_id, &budget, 5).unwrap();
    assert!(engine.select(&request(4), 5).is_none());
    assert!(engine.select(&other, 5).is_some());
    member.provider_budget.quota.observed_at_ms = 6;
    engine.upsert(member).unwrap();
    assert!(engine.select(&request(5), 6).is_some());
}

#[test]
fn provider_model_reserve_is_serialized_without_stalling_its_sibling() {
    use crate::quota::{ProviderQuotaUnit, ProviderWindow};
    let mut member = candidate("plan", 0, 1).with_capacity("card", 4);
    member.add_route("other", "other", RotationOperation::Text);
    member.provider_budget.reserve_basis_points = 500;
    member.provider_budget.quota.observed_at_ms = 1;
    let shared = ProviderWindow {
        model: None,
        period_seconds: None,
        limit: 100,
        remaining: 90,
        unit: ProviderQuotaUnit::Credits,
        reset_at_ms: Some(HOUR),
        attribution: Default::default(),
        retained_at_ms: None,
    };
    member.provider_budget.quota.windows = vec![
        ProviderWindow {
            model: Some("GPT-6".into()),
            remaining: 6,
            ..shared.clone()
        },
        shared,
    ];
    let mut engine = engine_with([member.clone()]);
    let sibling = RotationRequest::new(RequestId(3), "other", "other");
    let lease = engine.reserve(&request(1), 2).unwrap();
    assert!(engine.select(&request(2), 2).is_none());
    let other = engine.reserve(&sibling, 2).unwrap();
    let mut budget = RequestBudget::default_for(lease.request_id);
    engine
        .begin_dispatch_at(lease.lease_id, &mut budget, 3)
        .unwrap();
    engine.cancel(lease.lease_id, &budget, 4).unwrap();
    assert!(engine.release_unstarted(other.lease_id));
    assert!(engine.select(&request(4), 5).is_none());
    assert!(engine.select(&sibling, 5).is_some());
    member.provider_budget.quota.observed_at_ms = 6;
    engine.upsert(member).unwrap();
    assert!(engine.select(&request(5), 6).is_some());
}

fn measured(now: u64, reset: u64, short: f64, week: Option<f64>) -> RotationCandidate {
    let mut member = candidate("measured", 0, 1);
    member.quota = QuotaState::Available;
    member.quota_remaining_basis_points = Some((short * 100.0) as u64);
    member.quota_observed_at_ms = Some(now);
    let window = |kind, available, minutes, end| {
        QuotaWindow::normalize(
            QuotaWindowInput {
                kind,
                available_percent: Some(available),
                explicitly_full: None,
                reset: Some(ResetTime::AbsoluteUnixMilliseconds(end)),
                window_minutes: Some(minutes),
                provider_cycle_id: None,
                observed_at_ms: now,
            },
            None,
        )
        .unwrap()
    };
    member.quota_limit_evidence = AccountQuotaEvidence::from_snapshot(&QuotaSnapshot {
        primary: Some(window(QuotaWindowKind::Primary, short, 300, reset)),
        secondary: week.map(|v| window(QuotaWindowKind::Secondary, v, 10_080, now + 160 * HOUR)),
        updated_at_ms: Some(now),
        ..Default::default()
    });
    member
}

#[test]
fn cold_reserve_uses_the_tightest_window_even_just_before_reset() {
    let now = HOUR;
    for (short, week) in [(1.0, 90.0), (90.0, 1.0)] {
        let mut peer = candidate("peer", 0, 1);
        peer.quota = QuotaState::Available;
        peer.quota_remaining_basis_points = Some(300);
        peer.quota_observed_at_ms = Some(now);
        let mut engine = engine_with([measured(now, now + 1_000, short, Some(week)), peer]);
        let mut req = request(1);
        req.set_shared_load([("peer".into(), 1)]);
        let mut preview = engine.preview_route(req.clone(), now);
        assert_eq!(preview.next(&engine).as_deref(), Some("peer"));
        assert_eq!(preview.next(&engine).as_deref(), Some("measured"));
        assert_eq!(engine.select(&req, now).unwrap().candidate_id, "peer");
        // Registry upserts preserve the live balance; refresh both observations.
        engine
            .upsert(measured(now + 1, now + HOUR, 3.0, Some(3.0)))
            .unwrap();
        assert!(engine.set_quota_remaining("measured", Some(300), Some(now + 1)));
        assert_eq!(
            engine.select(&req, now + 1).unwrap().candidate_id,
            "measured"
        );
    }
}

#[test]
fn preview_rechecks_the_quota_band_and_retained_work_as_peers_leave() {
    let now = HOUR;
    let plain = |id, remaining| {
        let mut member = candidate(id, 0, 1);
        member.quota = QuotaState::Available;
        member.quota_remaining_basis_points = Some(remaining);
        member.quota_observed_at_ms = Some(now);
        member
    };
    let mut engine = engine_with([
        measured(now, now + HOUR, 90.0, None),
        plain("a-low", 3_000),
        plain("b-high", 8_000),
        candidate("c-unknown", 0, 1),
    ]);
    engine.set_mode(RotationMode::Automatic);
    for work in [0, 8, 24] {
        let mut req = request(1);
        req.set_shared_affinity_work([("measured".into(), work)]);
        req.allowed_candidates = Some(engine.candidates.keys().cloned().collect());
        let mut preview = engine.preview_route(req.clone(), now);
        let mut order = Vec::new();
        while let Some(pick) = engine.select(&req, now) {
            assert_eq!(preview.next(&engine), Some(pick.candidate_id.clone()));
            assert!(
                req.allowed_candidates
                    .as_mut()
                    .unwrap()
                    .remove(&pick.candidate_id)
            );
            order.push(pick.candidate_id);
        }
        // The only paced member is gone. A-low now falls outside B's band,
        // but the unreported member still receives its ordinary turn.
        assert_eq!(order, ["measured", "b-high", "a-low", "c-unknown"]);
        assert_eq!(preview.next(&engine), None);
    }
}

#[test]
fn operator_reserve_serializes_across_physical_aliases_and_rechecks_before_send() {
    let now = HOUR;
    let limited = |percent| {
        let mut m = measured(now, now + HOUR, percent, None).with_capacity("card", 4);
        m.quota_limits
            .set_basis_points(AccountQuotaWindow::FiveHours, 8_000)
            .unwrap();
        m
    };
    for (percent, slots) in [(20.0, 0), (20.1, 1), (21.0, 1), (21.1, 4)] {
        let mut engine = engine_with([limited(percent)]);
        if slots > 0 {
            assert_eq!(engine.dispatch_slots("card", now), slots as u32);
        }
        let leases: Vec<_> = (1..=4)
            .filter_map(|id| engine.reserve(&request(id), now).ok())
            .collect();
        assert_eq!(leases.len(), slots, "remaining: {percent}");
        for lease in leases {
            assert!(engine.release_unstarted(lease.lease_id));
        }
        assert_eq!(engine.select(&request(5), now).is_some(), slots > 0);
    }
    let mut engine = engine_with([
        limited(30.0),
        candidate("alias", 0, 1).with_capacity("card", 4),
    ]);
    let first = engine
        .reserve(&request(1).with_owner("measured"), now)
        .unwrap();
    let other = engine
        .reserve(&request(2).with_owner("alias"), now)
        .unwrap();
    engine.upsert(limited(20.1)).unwrap();
    let mut budget = RequestBudget::default_for(first.request_id);
    assert_eq!(
        engine.begin_dispatch_at(first.lease_id, &mut budget, now),
        Err(DispatchStartError::CandidateChanged)
    );
    assert_eq!(budget.dispatches(), 0);
    assert!(engine.release_unstarted(other.lease_id));
    assert!(
        engine
            .reserve(&request(3).with_owner("alias"), now)
            .is_err()
    );
    assert!(engine.release_unstarted(first.lease_id));
    let mut remote = request(4);
    remote.set_shared_load([("card".into(), 1)]);
    assert!(engine.select(&remote, now).is_none());
    assert!(engine.select(&request(5), now).is_some());
}

#[test]
fn refreshed_physical_reading_releases_the_guard_on_idle_model_aliases() {
    let mut engine = engine_with([
        candidate("a", 0, 1).with_capacity("card", 4),
        candidate("b", 0, 1).with_capacity("card", 4),
    ]);
    let refresh = |engine: &mut RotationEngine, id: &str, at| {
        let mut sample = measured(at, HOUR, 20.5, None);
        sample
            .quota_limits
            .set_basis_points(AccountQuotaWindow::FiveHours, 8_000)
            .unwrap();
        engine.sync_account_windows(
            id,
            sample.quota_limits,
            sample.quota_limit_evidence,
            None,
            None,
        );
    };
    refresh(&mut engine, "a", 1);
    refresh(&mut engine, "b", 1);
    let lease = engine.reserve(&request(1).with_owner("a"), 2).unwrap();
    let mut budget = RequestBudget::default_for(lease.request_id);
    engine
        .begin_dispatch_at(lease.lease_id, &mut budget, 3)
        .unwrap();
    engine.cancel(lease.lease_id, &budget, 4).unwrap();
    // A dispatch with uncertain execution must not reuse its measurement.
    assert!(engine.select(&request(2), 5).is_none());
    refresh(&mut engine, "b", 3);
    assert!(engine.select(&request(3), 5).is_none());
    refresh(&mut engine, "b", 5);
    assert!(engine.select(&request(4).with_owner("a"), 5).is_some());
    assert_eq!(engine.dispatch_slots("card", 5), 1);
}

#[test]
fn last_margin_requires_a_new_reading_after_execution_but_not_a_proven_non_send() {
    let now = HOUR;
    let limited = |at, percent| {
        let mut member = measured(at, now + HOUR, 80.0, Some(percent));
        member
            .quota_limits
            .set_basis_points(AccountQuotaWindow::Week, 8_000)
            .unwrap();
        member
    };
    let mut engine = engine_with([limited(now, 20.1)]);
    for (id, execution, health) in [
        (
            1,
            ExecutionObservation::not_sent(),
            HealthObservation::LocalError,
        ),
        (
            2,
            ExecutionObservation::committed(),
            HealthObservation::Success,
        ),
    ] {
        let lease = engine.reserve(&request(id), now).unwrap();
        let mut budget = RequestBudget::default_for(lease.request_id);
        engine
            .begin_dispatch_at(lease.lease_id, &mut budget, now)
            .unwrap();
        engine
            .settle(
                lease.lease_id,
                AttemptObservation { execution, health },
                &budget,
                now,
            )
            .unwrap();
    }
    assert_eq!(engine.active_leases(), 0);
    assert!(engine.select(&request(3), now + 1).is_none());
    engine.upsert(limited(now, 20.1)).unwrap();
    assert!(engine.select(&request(4), now + 2).is_none());
    engine.upsert(limited(now + 3, 20.1)).unwrap();
    let next = engine.reserve(&request(5), now + 3).unwrap();
    engine.confirm_external_claim(next.lease_id);
    assert!(engine.finish_external_reservation(
        next.lease_id,
        ExternalOutcome::Completed {
            first_output_ms: None
        },
        now + 4,
    ));
    assert!(engine.select(&request(6), now + 5).is_none());
    engine.upsert(limited(now + 6, 20.0)).unwrap();
    assert!(engine.select(&request(7), now + 6).is_none());
    engine
        .upsert(measured(now + 7, now + HOUR, 80.0, Some(20.0)))
        .unwrap();
    assert!(engine.select(&request(8), now + 7).is_some());
}

#[test]
fn pace_respects_both_windows_operator_reserve_staleness_and_a_real_reset() {
    let now = HOUR;
    let mut engine = engine_with([measured(now, now + HOUR, 80.0, None)]);
    let view = |engine: &RotationEngine, at| engine.resources(&engine.candidates["measured"], at);
    assert_eq!(view(&engine, now).share(), 8);
    assert_eq!(view(&engine, now - 1).window_share, None);
    assert_eq!(view(&engine, now + HOUR).window_share, None);
    let mut tight = measured(now, now + HOUR, 80.0, Some(15.0));
    tight.spend_deadline = Some(QuotaSpendDeadline {
        expires_at_ms: now + HOUR,
        observed_at_ms: now,
        valid_until_ms: now + HOUR,
        reset_credits: None,
    });
    engine.upsert(tight).unwrap();
    assert_eq!(view(&engine, now).remaining, Some(1_500));
    assert_eq!(view(&engine, now).share(), 1);
    let mut limited = measured(now, now + HOUR, 80.0, None);
    limited
        .quota_limits
        .set_basis_points(AccountQuotaWindow::FiveHours, 5_000)
        .unwrap();
    engine.upsert(limited).unwrap();
    assert_eq!(view(&engine, now).remaining, Some(3_000));
    assert_eq!(view(&engine, now).share(), 3);
    engine.set_quota_stale_after_ms(100);
    assert_eq!(view(&engine, now + 101).window_share, None);
}

#[test]
fn rapid_refreshes_accumulate_one_minute_of_burn_without_crossing_a_reset() {
    let now = HOUR;
    let mut engine = engine_with([measured(now, 2 * HOUR, 90.0, None)]);
    for step in 1..=5 {
        let at = now + step * 20_000;
        let end = if step == 5 { 3 * HOUR } else { 2 * HOUR };
        let remaining = 90 - 5 * step;
        engine
            .upsert(measured(at, end, remaining as f64, None))
            .unwrap();
        engine.set_quota_remaining("measured", Some(remaining * 100), Some(at));
        let share = engine.resources(&engine.candidates["measured"], at).share();
        assert_eq!(share == 1, matches!(step, 3 | 4), "step {step}");
    }
}

#[test]
fn quoted_occupancy_is_request_scoped_and_counts_local_work_once() {
    let mut engine = engine_with([
        candidate("a", 0, 1).with_capacity("physical", 4),
        candidate("b", 0, 1).with_capacity("other", 4),
    ]);
    let mut req = request(1);
    req.set_shared_load([("physical".into(), 2), ("physical".into(), 1)]);
    assert_eq!(engine.select(&req, 0).unwrap().candidate_id, "b");
    assert_eq!(engine.select(&request(2), 0).unwrap().candidate_id, "a");
    let mut heavy = request(3).with_owner("a");
    heavy.set_work_estimate(256 * 1024, 0);
    let local = engine.reserve(&heavy, 0).unwrap();
    assert_eq!(engine.active_work(&req, "physical"), 4);
    req.set_shared_load([("physical".into(), u32::MAX)]);
    assert_eq!(engine.active_work(&req, "physical"), 6);
    req.owner = Some("a".into());
    assert_eq!(engine.select(&req, 0).unwrap().candidate_id, "a");
    req.set_shared_load([]);
    assert_eq!(engine.active_work(&req, "physical"), 3);
    assert!(engine.release_unstarted(local.lease_id));
    assert_eq!(engine.active_work(&req, "physical"), 0);
}

#[test]
fn heavy_request_prefers_more_headroom_only_under_pressure() {
    let mut engine = engine_with([
        candidate("small", 0, 1).with_capacity("small", 2),
        candidate("wide", 0, 1).with_capacity("wide", 8),
    ]);
    let mut heavy = request(1);
    heavy.set_work_estimate(512 * 1_024, 0);
    assert_eq!(engine.select(&heavy, 0).unwrap().candidate_id, "small");
    let held = engine.reserve(&request(2).with_owner("wide"), 0).unwrap();
    assert_eq!(engine.select(&request(3), 1).unwrap().candidate_id, "small");
    assert_eq!(engine.select(&heavy, 1).unwrap().candidate_id, "wide");
    assert!(engine.release_unstarted(held.lease_id));
}

#[test]
fn spend_trend_requires_a_fresh_same_cycle_pair_and_never_opens_a_gate() {
    let now = HOUR;
    let reset = 2 * HOUR;
    let mut engine = engine_with([measured(now, reset, 90.0, None)]);
    engine.set_quota_stale_after_ms(HOUR);
    for (time, end, expected) in [(now + 60_000, reset, 1), (now + 120_000, reset + HOUR, 4)] {
        engine.upsert(measured(time, end, 70.0, None)).unwrap();
        engine.set_quota_remaining("measured", Some(7_000), Some(time));
        assert_eq!(
            engine
                .resources(&engine.candidates["measured"], time)
                .share(),
            expected
        );
    }
    engine.set_auth("measured", AuthState::Blocked);
    assert!(engine.select(&request(1), now + 120_000).is_none());
}

#[test]
fn burn_baseline_expires_with_its_own_source_even_if_a_new_read_is_fresh() {
    let next = HOUR + 60_000;
    for (expires, expected) in [(next, 8), (next + 1, 1)] {
        let mut member = measured(HOUR, 2 * HOUR, 90.0, None);
        member.quota_limit_evidence = member.quota_limit_evidence.with_source_expiry(expires);
        let mut engine = engine_with([member]);
        engine.set_quota_stale_after_ms(HOUR);
        engine.upsert(measured(next, 2 * HOUR, 70.0, None)).unwrap();
        engine.set_quota_remaining("measured", Some(7_000), Some(next));
        assert_eq!(
            engine
                .resources(&engine.candidates["measured"], next)
                .window_share,
            Some(expected)
        );
    }
}

#[test]
fn linked_pace_never_combines_readers_or_carries_burn_across_a_rebind() {
    let now = HOUR;
    let linked = |reader: &str, at, remaining| {
        let mut member = candidate("linked", 0, 1);
        member.quota_reference = Some(crate::CandidateQuotaReference {
            source_account_id: reader.into(),
            remaining_basis_points: remaining,
            observed_at_ms: at,
            valid_until_ms: Some(now + 180_000),
            block_when_exhausted: false,
            expected_reset_at_ms: None,
        });
        let reading = |id: &str, percent, end| crate::quota::LinkedAccountQuotaEvidence {
            source_account_id: id.into(),
            windows: measured(at, end, percent, None).quota_limit_evidence,
            authoritative: false,
        };
        member.linked_quota_limit_readers = vec![
            reading("other", 5.0, 4 * HOUR),
            reading(reader, remaining as f64 / 100.0, 2 * HOUR),
        ];
        member
    };
    let mut engine = engine_with([linked("first", now, 9_000)]);
    engine.set_quota_stale_after_ms(HOUR);
    let view = |engine: &RotationEngine, at| engine.resources(&engine.candidates["linked"], at);
    assert_eq!(view(&engine, now).window_share, Some(8));
    engine.upsert(linked("first", now + 60_000, 7_000)).unwrap();
    assert_eq!(view(&engine, now + 60_000).window_share, Some(1));
    engine
        .upsert(linked("second", now + 120_000, 6_000))
        .unwrap();
    assert_eq!(view(&engine, now + 120_000).window_share, Some(7));
    assert_eq!(view(&engine, now + 180_001).window_share, None);
    let mut missing = linked("second", now + 120_000, 6_000);
    missing.linked_quota_limit_readers.pop();
    engine.upsert(missing).unwrap();
    assert_eq!(view(&engine, now + 120_000).window_share, None);
}

#[test]
fn an_expiring_plan_breaks_a_saturated_reset_tie_without_monopolizing_it() {
    let now = HOUR;
    let mut near = measured(now, 2 * HOUR, 80.0, None);
    near.spend_deadline = Some(QuotaSpendDeadline {
        expires_at_ms: now + 24 * HOUR,
        observed_at_ms: now,
        valid_until_ms: now + HOUR,
        reset_credits: None,
    });
    let mut far = near.clone();
    far.id = "a".into();
    far.capacity_key = "a".into();
    far.spend_deadline.as_mut().unwrap().expires_at_ms = now + 15 * 24 * HOUR;
    let mut engine = engine_with([far, near]);
    for id in 1..=20 {
        let lease = engine.reserve(&request(id), now).unwrap();
        assert_eq!(
            lease.candidate_id,
            if id % 2 == 1 { "measured" } else { "a" }
        );
        assert!(engine.finish_external_reservation(lease.lease_id, ExternalOutcome::Unscored, now));
    }
}

#[test]
fn work_and_measured_reads_are_per_physical_lease_and_cannot_lower_a_hard_limit() {
    let mut engine = engine_with([
        candidate("a", 0, 1).with_capacity("account", 2),
        candidate("alias", 0, 1).with_capacity("account", 2),
        candidate("b", 0, 1),
    ]);
    let mut big = preferred_request(1, "a");
    big.set_work_estimate(usize::MAX, u32::MAX);
    big.reasoning = Some(crate::usage::ReasoningLevel::Max);
    big.cache_read_units = 7;
    assert_eq!(big.work_units("a"), 10);
    assert_eq!(big.work_units("b"), 17);
    let first = engine.reserve(&big, 0).unwrap();
    assert_eq!(engine.workload["account"].units, 10);
    let other = engine.reserve(&request(2).with_owner("b"), 0).unwrap();
    assert_eq!(engine.select(&big, 0).unwrap().candidate_id, "b");
    let full = engine.reserve(&request(3).with_owner("alias"), 0).unwrap();
    assert!(engine.reserve(&request(4).with_owner("a"), 0).is_err());
    assert!(engine.release_unstarted(first.lease_id));
    assert!(!engine.release_unstarted(first.lease_id));
    assert_eq!(engine.workload["account"].units, 1);
    assert!(engine.release_unstarted(full.lease_id));
    assert!(engine.release_unstarted(other.lease_id));
    assert_eq!(engine.workload["account"].units, 0);
}

#[test]
fn shadow_comparison_of_read_evidence_is_side_effect_free_and_matches_one_reservation() {
    let mut engine = engine_with([
        candidate("warm", 0, 1).with_capacity("warm", 4),
        candidate("cold", 0, 1).with_capacity("cold", 4),
    ]);
    let first = engine.reserve(&request(1).with_owner("warm"), 0).unwrap();
    let second = engine.reserve(&request(2).with_owner("warm"), 0).unwrap();
    let mut chat = preferred_request(3, "warm");
    chat.set_work_estimate(512 * 1_024, 0);
    let before = format!("{engine:?}");
    let unmeasured = engine.select(&chat, 1).unwrap();
    assert_eq!(unmeasured.candidate_id, "cold");
    chat.cache_read_units = 3;
    let trace = engine.decision_trace(&chat, 1);
    let winner = &trace.candidates[0];
    assert_eq!(winner.candidate_id, "warm");
    assert_eq!(winner.active_work, 2);
    assert_eq!(winner.requested_work, 2);
    assert_eq!(winner.load_target, 4);
    assert_eq!(trace.candidates[1].requested_work, 5);
    assert_eq!(format!("{engine:?}"), before);
    let only = engine.reserve(&chat, 1).unwrap();
    assert_eq!(only.candidate_id, winner.candidate_id);
    assert_eq!(engine.active_leases(), 3);
    for lease in [first, second, only] {
        assert!(engine.release_unstarted(lease.lease_id));
    }
    assert_eq!(engine.active_leases(), 0);
}

#[test]
fn auto_admission_shares_the_physical_window_and_drains_after_a_reduction() {
    let mut engine = engine_with([
        candidate("a", 0, 1).with_capacity("card", 0),
        candidate("b", 0, 1).with_capacity("card", 0),
    ]);
    let slots = engine.dispatch_slots("card", 0);
    assert_eq!(slots, 4);
    let mut held: Vec<_> = (1..=u64::from(slots))
        .map(|id| engine.reserve(&request(id).with_owner("a"), 0).unwrap())
        .collect();
    let next = request(10).with_owner("b");
    assert!(engine.all_capacity_reserved(1));
    assert!(engine.reserve(&next, 1).is_err());
    engine.sync_physical_limit("card", 2);
    while held.len() >= 2 {
        assert!(engine.reserve(&next, 2).is_err());
        assert!(engine.release_unstarted(held.pop().unwrap().lease_id));
    }
    assert_eq!(engine.dispatch_slots("card", 3), 2);
    assert!(!engine.all_capacity_reserved(3));
    let last = engine.reserve(&next, 3).unwrap();
    assert!(engine.release_unstarted(last.lease_id));
    assert!(engine.release_unstarted(held[0].lease_id));
}

#[test]
fn clearing_a_manual_ceiling_uses_observations_not_the_saved_value() {
    for ceiling in [1, 80] {
        let mut engine = engine_with([candidate("a", 0, 1).with_capacity("card", ceiling)]);
        let mut held: Vec<_> = (1..=u64::from(ceiling))
            .map(|id| engine.reserve(&request(id), 0).unwrap())
            .collect();
        let success = ExternalOutcome::Completed {
            first_output_ms: None,
        };
        assert!(engine.finish_external_reservation(held.pop().unwrap().lease_id, success, 1));
        assert_eq!(engine.dispatch_slots("card", 1), ceiling);
        engine.sync_physical_limit("card", 0);
        assert_eq!(engine.dispatch_slots("card", 2), 4);
        assert_eq!(engine.capacity_in_flight("card"), ceiling - 1);
        for lease in held {
            assert!(engine.release_unstarted(lease.lease_id));
        }
    }
}

#[test]
fn only_confirmed_concurrent_pressure_reduces_a_target_and_success_recovers_it() {
    let mut engine = engine_with([candidate("a", 0, 1)]);
    let held = engine.reserve(&request(1), 0).unwrap();
    let key = engine.candidate("a").unwrap().capacity_key.clone();
    let success = ExternalOutcome::Completed {
        first_output_ms: None,
    };
    let failure = ExternalOutcome::TransientFailure;
    let finish = |engine: &mut RotationEngine, id, outcome| {
        let lease = engine.reserve(&request(id), id).unwrap();
        assert!(engine.finish_external_reservation(lease.lease_id, outcome, id));
        engine.load_target(&key, id)
    };
    assert_eq!(finish(&mut engine, 2, failure), 4);
    assert_eq!(engine.dispatch_slots(&key, 2), 4);
    assert_eq!(finish(&mut engine, 3, failure), 1);
    assert_eq!(engine.dispatch_slots(&key, 3), 1);
    assert!(engine.all_capacity_reserved(3));
    assert!(!engine.all_capacity_reserved(3 + HOUR));
    assert!(engine.reserve(&request(101), 3).is_err());
    assert!(engine.finish_external_reservation(held.lease_id, success, 4));
    for id in 5..12 {
        assert_eq!(finish(&mut engine, id, success), 1);
    }
    assert_eq!(finish(&mut engine, 12, success), 2);
    assert_eq!(engine.dispatch_slots(&key, 12), 2);
    assert_eq!(engine.load_target(&key, 12 + HOUR), 4);
    engine.sync_physical_limit(&key, 6);
    assert_eq!(engine.dispatch_slots(&key, 13), 6);
    engine.sync_physical_limit(&key, 0);
    assert_eq!(engine.dispatch_slots(&key, 14), 2);
    engine.remove("a");
    assert!(engine.workload.is_empty());
}

#[test]
fn duration_learning_is_scoped_bounded_and_only_affects_live_load() {
    let mut engine = engine_with([
        candidate("a", 0, 1).with_capacity("shared", 4),
        candidate("b", 0, 1).with_capacity("other", 4),
    ]);
    let outcome = ExternalOutcome::Completed {
        first_output_ms: None,
    };
    let learn = |engine: &mut RotationEngine, n: u64, ms| {
        // Isolate duration learning from the compensation for sticky turns.
        let scoped = request(n).with_allowed_candidates(BTreeSet::from(["a".into()]));
        let lease = engine.reserve(&scoped, n).unwrap();
        engine.confirm_external_claim(lease.lease_id);
        assert!(engine.finish_timed_external_reservation(lease.lease_id, outcome, n, ms));
    };
    for n in 1..=7 {
        learn(&mut engine, n, Some(60_000));
    }
    learn(&mut engine, 8, None);
    assert_eq!(engine.predicted_work(&request(9), "a", 9), 1);
    learn(&mut engine, 9, Some(100));
    assert_eq!(engine.predicted_work(&request(10), "a", 10), 3);
    assert_eq!(engine.recent_affinity_work("shared", 10), 0);
    assert_eq!(engine.predicted_work(&request(10), "b", 10), 1);
    assert_eq!(engine.predicted_work(&request(10), "a", HOUR), 1);
    let mut different = request(11);
    different.reasoning = Some(crate::usage::ReasoningLevel::High);
    assert_eq!(engine.predicted_work(&different, "a", 11), 3);
    different.reasoning = None;
    different.set_work_estimate(512 * 1024, 0);
    assert_eq!(engine.predicted_work(&different, "a", 11), 5);

    // Idle members still earn shares. When both are busy the old tie on
    // a/b is broken by estimated work, not by issuing another reservation.
    assert_eq!(engine.select(&request(12), 12).unwrap().candidate_id, "a");
    let a = engine.reserve(&request(13).with_owner("a"), 13).unwrap();
    let b = engine.reserve(&request(14).with_owner("b"), 14).unwrap();
    engine.next_lease_id = 128;
    let before = engine.rotation_comparison();
    assert_eq!(engine.select(&request(15), 15).unwrap().candidate_id, "b");
    assert_eq!(engine.rotation_comparison(), before);
    let selected = engine.reserve(&request(15), 15).unwrap();
    assert_eq!(selected.candidate_id, "b");
    assert_eq!(
        engine.rotation_comparison(),
        RotationComparison {
            sampled: 1,
            changed: 1
        }
    );
    assert_eq!(engine.active_leases(), 3);
    let owner = request(16).with_owner("a");
    assert_eq!(engine.select(&owner, 16).unwrap().candidate_id, "a");
    for lease in [selected, b, a] {
        assert!(engine.release_unstarted(lease.lease_id));
    }
    assert_eq!(engine.active_work(&request(17), "shared"), 0);
    for n in 18..=25 {
        learn(&mut engine, n, Some(100));
    }
    assert_eq!(engine.predicted_work(&request(26), "a", 26), 1);
}

#[test]
fn physical_index_fast_path_matches_alias_projection_in_every_mode() {
    for mode in [
        RotationMode::Automatic,
        RotationMode::SubscriptionExpiry,
        RotationMode::RoundRobin,
        RotationMode::WeightedRoundRobin,
        RotationMode::Failover,
    ] {
        let run = |aliases: bool| {
            // Lexical order of physical keys is the reverse of candidate order.
            let mut engine = engine_with([
                candidate("a", 0, 1).with_capacity("third", 4),
                candidate("b", 0, 2).with_capacity("second", 4),
                candidate("c", 0, 2).with_capacity("first", 4),
            ]);
            if aliases {
                let mut alias = candidate("sibling", 0, 1).with_capacity("third", 4);
                alias.enabled = false;
                engine.upsert(alias).unwrap();
            }
            engine.set_mode(mode);
            let mut turns = Vec::new();
            for n in 1..=32 {
                let mut req = request(n);
                if n % 4 == 0 {
                    req.allowed_candidates = Some(["a".into(), "c".into()].into());
                }
                let preview = engine.select(&req, n).unwrap();
                let lease = engine.reserve(&req, n).unwrap();
                assert_eq!(preview.candidate_id, lease.candidate_id);
                turns.push(lease.candidate_id);
                if n % 5 == 0 {
                    assert!(engine.release_unstarted(lease.lease_id));
                } else {
                    engine.confirm_external_claim(lease.lease_id);
                    assert!(engine.finish_external_reservation(
                        lease.lease_id,
                        ExternalOutcome::Unscored,
                        n
                    ));
                }
            }
            turns
        };
        assert_eq!(run(false), run(true), "{mode:?}");
    }
}

#[test]
fn metered_aliases_only_receive_one_vote_and_never_escape_the_quote_set() {
    let mut engine = engine_with([
        candidate("a", 0, 1).with_capacity("one", 1),
        candidate("z", 0, 1).with_capacity("one", 1),
        candidate("free", 0, 1),
    ]);
    let costs = BTreeMap::from([("a".into(), u64::MAX), ("z".into(), 7)]);
    let lease = engine
        .reserve_priced(&preferred_request(1, "a"), &costs, 0)
        .unwrap();
    assert_eq!(lease.candidate_id, "z");
    assert!(engine.reserve_priced(&request(2), &costs, 1).is_err());
    assert!(engine.release_unstarted(lease.lease_id));
    assert!(
        engine
            .reserve_priced(&request(3).with_owner("free"), &costs, 1)
            .is_err()
    );
    assert!(
        engine
            .reserve_priced(&request(4), &BTreeMap::new(), 1)
            .is_err()
    );
}
