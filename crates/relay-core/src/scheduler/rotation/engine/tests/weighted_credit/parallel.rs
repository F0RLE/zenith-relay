use super::*;

// Keep the full wave in flight. These tests exercise fairness under reordered
// confirmations, independently of the automatic window's warm-up.
fn wave_member(id: &str, weight: u32) -> RotationCandidate {
    candidate(id, 0, weight).with_capacity(id, 1024)
}

fn claim(engine: &mut RotationEngine, lease: RotationLease, external: bool) {
    if external {
        engine.confirm_external_claim(lease.lease_id);
        assert!(engine.finish_external_reservation(lease.lease_id, ExternalOutcome::Unscored, 100));
    } else {
        let mut budget = RequestBudget::default_for(lease.request_id);
        engine
            .begin_dispatch_at(lease.lease_id, &mut budget, 100)
            .unwrap();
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
    }
}

fn distribution(mode: RotationMode, weight: u32, batch: u64, period: u64, external: bool) {
    for first in ["a", "b"] {
        let mut engine = engine_with([wave_member("a", weight), wave_member("b", 1)]);
        engine.set_mode(mode);
        let mut leases: Vec<_> = (1..=batch)
            .map(|id| engine.reserve(&request(id), 100).unwrap())
            .collect();
        let a = leases.iter().filter(|l| l.candidate_id == "a").count();
        assert_eq!(
            a as u64,
            batch / (u64::from(weight) + 1) * u64::from(weight)
        );
        leases.sort_by_key(|l| l.candidate_id != first);
        for lease in leases {
            claim(&mut engine, lease, external);
        }
        let count = (1..=period)
            .filter(|id| reserve_and_release(&mut engine, &request(batch + id)) == "a")
            .count();
        assert_eq!(
            count as u64,
            period / (u64::from(weight) + 1) * u64::from(weight),
            "{mode:?} weight={weight}:1 batch={batch} first={first} external={external}"
        );
        assert_eq!(engine.active_leases(), 0);
        assert!(engine.credits().all(|c| c.pending == 0));
    }
}

#[test]
fn external_claim_order_does_not_change_future_shares() {
    for (weight, batch, period) in [(1, 256, 64), (3, 512, 64), (10, 990, 110)] {
        distribution(
            RotationMode::WeightedRoundRobin,
            weight,
            batch,
            period,
            true,
        );
    }
}

#[test]
fn local_dispatch_order_does_not_change_future_shares() {
    for mode in [RotationMode::Automatic, RotationMode::WeightedRoundRobin] {
        distribution(mode, 1, 1024, 64, false);
    }
}

#[test]
#[ignore = "one million synthetic reservations; no network or storage"]
fn million_weighted_dispatches_in_reordered_waves() {
    // Whole weight periods, deliberately misaligned with the wave boundaries.
    let mut total = 0;
    for (weight, count) in [(1, 333_328), (3, 333_328), (10, 333_344)] {
        let mut engine = engine_with([wave_member("a", 1), wave_member("b", weight)]);
        engine.set_mode(RotationMode::WeightedRoundRobin);
        let mut a = 0;
        let mut issued = 0;
        let mut reverse = false;
        let start = std::time::Instant::now();
        while issued < count {
            let end = (issued + 1024).min(count);
            let mut wave: Vec<_> = (issued..end)
                .map(|id| engine.reserve(&request(id + 1), 100).unwrap())
                .collect();
            wave.sort_unstable_by_key(|l| (l.candidate_id == "a") ^ reverse);
            for lease in wave {
                a += u64::from(lease.candidate_id == "a");
                claim(&mut engine, lease, true);
            }
            issued = end;
            reverse = !reverse;
            let period = u64::from(weight) + 1;
            assert!((a * period).abs_diff(issued) <= period / 2);
            assert_eq!(engine.active_leases(), 0);
            assert_eq!(engine.credits().count(), 2);
            assert!(engine.credits().all(|c| c.pending == 0));
        }
        assert_eq!(count - a, a * u64::from(weight));
        total += count;
        eprintln!("1:{weight}: {a}:{} in {:?}", count - a, start.elapsed());
    }
    assert_eq!(total, 1_000_000);
}

#[test]
fn confirming_a_subset_preserves_live_scores_and_returns_only_refused_turns() {
    let mut engine = engine_with([wave_member("a", 3), wave_member("b", 1)]);
    engine.set_mode(RotationMode::WeightedRoundRobin);
    let (a, b): (Vec<_>, Vec<_>) = (1..=512)
        .map(|id| engine.reserve(&request(id), 100).unwrap())
        .partition(|l| l.candidate_id == "a");
    for lease in a {
        claim(&mut engine, lease, true);
    }
    let while_pending = (513..=576)
        .filter(|id| reserve_and_release(&mut engine, &request(*id)) == "a")
        .count();
    assert_eq!(while_pending, 48);
    for (i, lease) in b.into_iter().enumerate() {
        if i < 8 {
            assert!(engine.release_unstarted(lease.lease_id));
        } else {
            claim(&mut engine, lease, true);
        }
    }
    let repaid = (577..=584)
        .filter(|id| reserve_and_release(&mut engine, &request(*id)) == "b")
        .count();
    assert_eq!(repaid, 8);
    assert_eq!(engine.active_leases(), 0);
}

#[test]
fn latest_confirmed_scope_sets_the_bound_even_if_it_finishes_first() {
    for newest_wide in [true, false] {
        for reverse in [true, false] {
            let mut engine = engine_with(["a", "b", "c"].map(|id| candidate(id, 0, 1)));
            engine.set_mode(RotationMode::WeightedRoundRobin);
            let ledger = engine
                .rotation_credit
                .entry("responses:gpt".into())
                .or_default();
            ledger.insert(
                "a".into(),
                Credit {
                    balance: 1_000,
                    ..Default::default()
                },
            );
            let mut leases = [!newest_wide, newest_wide, !newest_wide]
                .into_iter()
                .enumerate()
                .map(|(i, wide)| {
                    let mut req = request(i as u64 + 1);
                    if !wide {
                        req = req.with_allowed_candidates(BTreeSet::from(["a".into(), "b".into()]));
                    }
                    engine.reserve(&req, 100).unwrap()
                })
                .collect::<Vec<_>>();
            if reverse {
                leases.reverse();
            }
            for lease in leases {
                if lease.request_id == RequestId(3) {
                    assert!(engine.release_unstarted(lease.lease_id));
                } else {
                    claim(&mut engine, lease, true);
                }
            }
            let credit = engine.rotation_credit["responses:gpt"]["a"];
            assert_eq!(credit.balance, if newest_wide { 96 } else { 64 });
            assert_eq!(credit.pending, 0);
            assert_eq!(credit.latest_claim, None);
        }
    }
}

#[test]
fn old_claims_cannot_change_a_reweighted_or_replaced_member() {
    for replace in [true, false] {
        let mut engine = engine_with([wave_member("a", 1), wave_member("b", 1)]);
        engine.set_mode(RotationMode::WeightedRoundRobin);
        let old: Vec<_> = (1..=256)
            .map(|id| engine.reserve(&request(id), 100).unwrap())
            .collect();
        if replace {
            engine.remove("b").unwrap();
        }
        engine.upsert(wave_member("b", 3)).unwrap();
        let live = engine.reserve(&request(257), 100).unwrap();
        let before = engine.rotation_credit.clone();
        for lease in old {
            if lease.candidate_id == "b" {
                engine.confirm_external_claim(lease.lease_id);
                // A replaced member releases capacity but cannot receive feedback.
                assert_eq!(
                    engine.finish_external_reservation(
                        lease.lease_id,
                        ExternalOutcome::Unscored,
                        100
                    ),
                    !replace
                );
            } else {
                assert!(engine.release_unstarted(lease.lease_id));
            }
        }
        assert_eq!(before, engine.rotation_credit);
        claim(&mut engine, live, true);
        assert_eq!(engine.active_leases(), 0);
    }
}
