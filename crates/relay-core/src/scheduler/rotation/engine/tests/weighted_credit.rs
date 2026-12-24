use super::*;

mod parallel;

#[test]
fn preview_rechecks_credits_when_the_remaining_round_tightens_the_clamp() {
    for mode in [RotationMode::Automatic, RotationMode::WeightedRoundRobin] {
        let mut engine = engine_with([
            candidate("a", 0, 1),
            candidate("b", 0, 1),
            candidate("c", 0, 1),
        ]);
        engine.set_mode(mode);
        let mut req = request(1);
        req.allowed_candidates = Some(["a", "b", "c"].map(String::from).into());
        let ledger = engine
            .rotation_credit
            .entry(req.route_key.clone())
            .or_default();
        for (id, balance) in [("a", 95), ("b", 70), ("c", 90)] {
            ledger.insert(
                id.into(),
                Credit {
                    balance,
                    ..Default::default()
                },
            );
        }
        // C leads B initially, but both clip to 64 once A is removed.
        let mut preview = engine.preview_route(req.clone(), 100);
        for expected in ["a", "b", "c"] {
            assert_eq!(engine.select(&req, 100).unwrap().candidate_id, expected);
            assert_eq!(preview.next(&engine).as_deref(), Some(expected));
            req.allowed_candidates.as_mut().unwrap().remove(expected);
        }
        assert_eq!(preview.next(&engine), None);
    }
}

#[test]
fn unrelated_route_edits_do_not_restart_weighted_rotation() {
    for edit in 0..4 {
        let mut unrelated = if edit == 3 {
            candidate("a", 0, 1)
        } else {
            RotationCandidate::new("other", "other-route", "other-model")
        };
        let mut engine = engine_with([
            candidate("a", 0, 1),
            candidate("b", 0, 3),
            unrelated.clone(),
        ]);
        engine.set_mode(RotationMode::WeightedRoundRobin);
        let mut selected_a = 0;
        for id in 1..=40 {
            match edit {
                0 => unrelated.weight = 1 + (id % 2) as u32,
                1 | 3 => unrelated.add_route(
                    "other-route",
                    if id % 2 == 0 {
                        "other-model"
                    } else {
                        "replacement-model"
                    },
                    RotationOperation::Text,
                ),
                _ => {
                    engine.remove("other").unwrap();
                }
            }
            engine.upsert(unrelated.clone()).unwrap();
            selected_a += usize::from(reserve_and_release(&mut engine, &request(id)) == "a");
        }
        assert_eq!(
            selected_a, 10,
            "unrelated edit {edit} must preserve the 1:3 request shares"
        );
    }
}

fn reserve_and_release(engine: &mut RotationEngine, request: &RotationRequest) -> String {
    let lease = engine.reserve(request, 100).unwrap();
    assert!(engine.finish_external_reservation(lease.lease_id, ExternalOutcome::Unscored, 100));
    lease.candidate_id
}

#[test]
fn pre_dispatch_loss_returns_only_the_rejected_turn() {
    for mode in [
        RotationMode::RoundRobin,
        RotationMode::WeightedRoundRobin,
        RotationMode::Automatic,
    ] {
        let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 0, 1)]);
        engine.set_mode(mode);
        let first = engine.reserve(&request(1), 100).unwrap();
        assert_eq!(first.candidate_id, "a");
        assert!(engine.release_unstarted(first.lease_id));
        assert!(!engine.release_unstarted(first.lease_id));
        let a = engine.reserve(&request(2), 100).unwrap();
        let b = engine.reserve(&request(3), 100).unwrap();
        assert_eq!((&*a.candidate_id, &*b.candidate_id), ("a", "b"));
        let mut budget = RequestBudget::default_for(b.request_id);
        engine
            .begin_dispatch_at(b.lease_id, &mut budget, 100)
            .unwrap();
        assert!(!engine.release_unstarted(b.lease_id));
        engine.cancel(b.lease_id, &budget, 100).unwrap();
        engine
            .cancel(a.lease_id, &RequestBudget::default_for(a.request_id), 100)
            .unwrap();
        assert_eq!(engine.active_leases(), 0);
        assert_eq!(reserve_and_release(&mut engine, &request(4)), "a");
        // After repaying B's early turn, a weighted tie can start again at A.
        let turns: Vec<_> = (5..=24)
            .map(|id| reserve_and_release(&mut engine, &request(id)))
            .collect();
        assert_eq!(turns.iter().filter(|id| *id == "a").count(), 10);
        if mode == RotationMode::RoundRobin {
            assert_eq!(turns[0], "b");
        }
    }
}

#[test]
fn refused_claims_do_not_spend_weight_or_undo_a_new_policy() {
    let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 0, 3)]);
    engine.set_mode(RotationMode::WeightedRoundRobin);
    let old = engine.reserve(&request(1), 100).unwrap();
    engine.upsert(candidate("b", 0, 2)).unwrap();
    let current = engine.reserve(&request(2), 100).unwrap();
    let after_edit = engine.rotation_credit.clone();
    assert!(engine.release_unstarted(old.lease_id));
    assert_eq!(engine.rotation_credit, after_edit);
    assert!(engine.release_unstarted(current.lease_id));
    engine.upsert(candidate("b", 0, 3)).unwrap();
    let mut sent_a = 0;
    for n in 1..=400 {
        let speculative = engine.reserve(&request(n * 2 + 1), 100).unwrap();
        if speculative.candidate_id == "a" {
            assert!(engine.release_unstarted(speculative.lease_id));
            assert_eq!(reserve_and_release(&mut engine, &request(n * 2 + 2)), "a");
            sent_a += 1;
        } else {
            assert!(engine.finish_external_reservation(
                speculative.lease_id,
                ExternalOutcome::Unscored,
                100
            ));
        }
    }
    assert_eq!(sent_a, 100);
}

#[test]
fn scoped_requests_keep_their_shares_across_interleaved_owned_work() {
    for mode in [RotationMode::Automatic, RotationMode::WeightedRoundRobin] {
        for (weight, expected_a) in [(1, 20), (3, 10)] {
            let mut engine = engine_with([
                candidate("a", 0, 1),
                candidate("b", 0, weight),
                candidate("c", 0, 1),
            ]);
            engine.set_mode(mode);
            let scope = BTreeSet::from(["a".into(), "b".into()]);
            let mut selected_a = 0;
            for id in 1..=40 {
                let scoped = request(id * 2).with_allowed_candidates(scope.clone());
                selected_a += usize::from(reserve_and_release(&mut engine, &scoped) == "a");
                let owned = request(id * 2 + 1).with_owner("c");
                assert_eq!(reserve_and_release(&mut engine, &owned), "c");
            }
            assert_eq!(selected_a, expected_a, "{mode:?}, weight {weight}");
        }
    }
}

#[test]
fn a_forced_turn_does_not_clip_existing_weighted_credit() {
    let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 0, 1)]);
    for id in 1..=60 {
        reserve_and_release(&mut engine, &preferred_request(id, "a"));
    }
    let before = engine.rotation_credit.clone();
    assert_eq!(
        reserve_and_release(&mut engine, &request(61).with_owner("a")),
        "a"
    );
    assert_eq!(engine.rotation_credit, before);
}

#[test]
fn round_robin_resumes_each_disjoint_scope_in_saved_order() {
    let mut engine = engine_with(["a", "b", "c", "d"].map(|id| candidate(id, 0, 1)));
    engine.set_mode(RotationMode::RoundRobin);
    for i in 0..10 {
        for (scope, expected) in [
            (["a", "b"], if i % 2 == 0 { "a" } else { "b" }),
            (["c", "d"], if i % 2 == 0 { "c" } else { "d" }),
        ] {
            let request = request(2 * i + u64::from(scope[0] == "c"))
                .with_allowed_candidates(BTreeSet::from(scope.map(String::from)));
            assert_eq!(engine.select(&request, 100).unwrap().candidate_id, expected);
            assert_eq!(reserve_and_release(&mut engine, &request), expected);
        }
    }
}

#[test]
fn scoped_turn_history_follows_the_physical_member_and_prunes_retired_keys() {
    let alias = |name: &str, key: &str| candidate(name, 0, 1).with_capacity(key, 1);
    let mut engine = engine_with([
        alias("a", "shared"),
        alias("alias", "shared"),
        candidate("b", 0, 1),
    ]);
    engine.set_mode(RotationMode::RoundRobin);
    for (i, id) in ["a", "alias", "b"].into_iter().enumerate() {
        let scoped = request(i as u64).with_allowed_candidates(BTreeSet::from([id.to_owned()]));
        assert_eq!(reserve_and_release(&mut engine, &scoped), id);
    }
    assert_eq!(
        engine.round_robin_cursor["responses:gpt"].last_turn.len(),
        2
    );
    engine.remove("a").unwrap();
    assert!(
        engine.round_robin_cursor["responses:gpt"]
            .last_turn
            .contains_key("shared")
    );
    engine.upsert(alias("alias", "replacement")).unwrap();
    let turns = &engine.round_robin_cursor["responses:gpt"].last_turn;
    assert_eq!(turns.len(), 1);
    assert!(turns.contains_key("b"));
}

#[test]
fn confirmed_sticky_load_shifts_only_new_turns_with_bounded_decay() {
    let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 0, 1)]);
    let mut new_a = 0;
    for id in 1..=500 {
        let req = match id % 5 {
            0 => request(id),
            1 | 2 => preferred_request(id, "a"),
            _ => request(id).with_owner("a"),
        };
        let lease = engine.reserve(&req, id).unwrap();
        if id % 5 == 0 {
            new_a += usize::from(lease.candidate_id == "a");
        } else {
            assert_eq!(lease.candidate_id, "a");
        }
        engine.confirm_external_claim(lease.lease_id);
        assert!(engine.finish_external_reservation(
            lease.lease_id,
            ExternalOutcome::Completed {
                first_output_ms: None
            },
            id,
        ));
    }
    assert!(
        (24..=27).contains(&new_a),
        "independent turns on A: {new_a}"
    );
    assert_eq!(engine.active_leases(), 0);
    let trace = engine.decision_trace(&request(501), 501);
    let row = |id| {
        trace
            .candidates
            .iter()
            .find(|c| c.candidate_id == id)
            .unwrap()
    };
    let (a, b) = (row("a"), row("b"));
    assert_eq!((a.affinity_work, b.affinity_work), (400, 0));
    assert_eq!((a.effective_weight, b.effective_weight), (Some(1), Some(3)));
    let lost = engine.reserve(&request(502), 502).unwrap();
    assert!(engine.release_unstarted(lost.lease_id));
    assert_eq!(
        engine.select(&request(503), 503).unwrap().candidate_id,
        lost.candidate_id
    );
    let late = engine.decision_trace(&request(504), 600_000);
    assert!(
        late.candidates
            .iter()
            .all(|c| c.affinity_work == 0 && c.effective_weight == Some(1))
    );
    engine.set_mode(RotationMode::WeightedRoundRobin);
    let manual = engine.decision_trace(&request(505), 505);
    assert!(
        manual
            .candidates
            .iter()
            .all(|c| c.effective_weight == Some(1))
    );
}

#[test]
fn affinity_pressure_decays_by_elapsed_time_across_a_clock_boundary() {
    let mut engine = engine_with([candidate("a", 0, 1)]);
    for id in 1..=8 {
        let at = 59_998 + id;
        let lease = engine.reserve(&preferred_request(id, "a"), at).unwrap();
        engine.confirm_external_claim(lease.lease_id);
        assert!(engine.finish_external_reservation(
            lease.lease_id,
            ExternalOutcome::Completed {
                first_output_ms: None
            },
            at,
        ));
    }
    assert_eq!(engine.recent_affinity_work("a", 119_998), 8);
    assert_eq!(engine.recent_affinity_work("a", 119_999), 4);
    assert_eq!(engine.recent_affinity_work("a", 179_999), 2);
}

#[test]
fn sticky_traffic_keeps_affinity_without_accumulating_unbounded_rotation_debt() {
    let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 0, 1)]);
    for id in 1..=10_000 {
        assert_eq!(
            reserve_and_release(&mut engine, &preferred_request(id, "a")),
            "a"
        );
    }
    assert!(engine.rotation_credit.is_empty());
    let turns: Vec<_> = (10_001..=10_004)
        .map(|id| reserve_and_release(&mut engine, &request(id)))
        .collect();
    assert_eq!(turns, ["a", "b", "a", "b"]);
    assert_eq!(engine.active_leases(), 0);
}

#[test]
fn weighted_selection_clamps_old_credit_to_the_current_pool_weight() {
    let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 0, 3)]);
    engine.set_mode(RotationMode::WeightedRoundRobin);
    let ledger = engine
        .rotation_credit
        .entry("responses:gpt".into())
        .or_default();
    ledger.insert(
        "a".into(),
        Credit {
            balance: i128::from(i64::MAX),
            ..Default::default()
        },
    );
    ledger.insert(
        "b".into(),
        Credit {
            balance: i128::from(i64::MAX / 2),
            ..Default::default()
        },
    );
    assert_eq!(engine.select(&request(1), 100).unwrap().candidate_id, "b");
    let before = engine.rotation_credit.clone();
    let rejected = engine.reserve(&request(1), 100).unwrap();
    assert!(engine.release_unstarted(rejected.lease_id));
    assert_eq!(engine.rotation_credit, before);
    assert_eq!(reserve_and_release(&mut engine, &request(1)), "b");
    assert!(
        engine
            .credits()
            .all(|credit| credit.balance.abs() <= 128 && credit.pending == 0)
    );
}

#[test]
fn bounded_credit_preserves_normal_weights_and_physical_member_votes() {
    for aliases in [false, true] {
        let mut members = vec![candidate("a", 0, 1), candidate("b", 0, 3)];
        if aliases {
            members.push(candidate("b-alias", 0, 3).with_capacity("b", 1));
        }
        let mut engine = engine_with(members);
        engine.set_mode(RotationMode::WeightedRoundRobin);
        let count = (1..=400)
            .filter(|id| reserve_and_release(&mut engine, &request(*id)) == "b")
            .count();
        assert_eq!(count, 300);
        assert_eq!(engine.credits().count(), 2);
    }
}

#[test]
fn rotation_credit_does_not_override_round_robin_or_hard_ownership() {
    let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 0, 3)]);
    engine.set_mode(RotationMode::RoundRobin);
    for id in 1..=8 {
        assert_eq!(
            reserve_and_release(&mut engine, &request(id)),
            if id % 2 == 1 { "a" } else { "b" }
        );
    }
    assert!(engine.rotation_credit.is_empty());
    engine.set_mode(RotationMode::Automatic);
    assert_eq!(
        reserve_and_release(&mut engine, &request(9).with_owner("b")),
        "b"
    );
    engine.set_auth("b", AuthState::NeedsRefresh);
    assert!(engine.select(&request(10).with_owner("b"), 100).is_none());
}

#[test]
fn round_robin_tracks_the_physical_member_when_its_route_alias_changes() {
    let mut engine = engine_with([
        candidate("a-route", 0, 1).with_capacity("z-member", 1),
        candidate("z-route", 0, 1).with_capacity("z-member", 1),
        candidate("b-route", 0, 1).with_capacity("b-member", 1),
    ]);
    engine.set_mode(RotationMode::RoundRobin);
    let mut request = request(1);
    request.allowed_candidates = Some(BTreeSet::from(["b-route".into(), "z-route".into()]));
    assert_eq!(reserve_and_release(&mut engine, &request), "b-route");
    request.request_id = RequestId(2);
    assert_eq!(reserve_and_release(&mut engine, &request), "z-route");
    request.request_id = RequestId(3);
    request.allowed_candidates = Some(BTreeSet::from(["a-route".into(), "b-route".into()]));
    assert_eq!(reserve_and_release(&mut engine, &request), "b-route");
    request.request_id = RequestId(4);
    assert_eq!(reserve_and_release(&mut engine, &request), "a-route");
    request.request_id = RequestId(5);
    request.allowed_candidates = Some(BTreeSet::from(["b-route".into(), "z-route".into()]));
    assert_eq!(reserve_and_release(&mut engine, &request), "b-route");
}
