use super::*;

fn costs(a: u64, b: u64) -> BTreeMap<String, u64> {
    [("a".into(), a), ("b".into(), b)].into()
}

fn pick(
    engine: &mut RotationEngine,
    request: &RotationRequest,
    bound: &BTreeMap<String, u64>,
    now: u64,
) -> String {
    let lease = engine.reserve_priced(request, bound, now).unwrap();
    assert!(engine.finish_external_reservation(lease.lease_id, ExternalOutcome::Unscored, now));
    lease.candidate_id
}

#[test]
fn whole_request_price_follows_both_cost_bands_and_existing_tie_breaks() {
    let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 0, 1)]);
    assert_eq!(pick(&mut engine, &request(1), &costs(2300, 1600), 1), "b");
    assert_eq!(pick(&mut engine, &request(2), &costs(3200, 6100), 2), "a");
    assert_eq!(
        pick(&mut engine, &preferred_request(3, "a"), &costs(2, 1), 3),
        "b"
    );
    assert_eq!(
        pick(&mut engine, &preferred_request(4, "a"), &costs(2, 2), 4),
        "a"
    );
}

#[test]
fn price_respects_hard_gates_and_precedes_latency_for_eligible_members() {
    let mut engine = engine_with([
        candidate("a", 0, 1),
        candidate("b", 1, 1).with_capacity("same-connection", 1),
        candidate("alias", 0, 1).with_capacity("same-connection", 1),
    ]);
    let prices = costs(2, 1);
    let scoped = request(1).with_allowed_candidates(["a".into()].into());
    assert_eq!(pick(&mut engine, &scoped, &prices, 10), "a");
    let pinned = request(2).with_owner("b");
    assert_eq!(pick(&mut engine, &pinned, &costs(1, 2), 10), "b");
    assert!(engine.sync_candidate_route_rate(
        "b",
        "responses:gpt",
        RateState::Limited { not_before_ms: 40 }
    ));
    assert_eq!(pick(&mut engine, &request(3), &prices, 20), "a");
    assert_eq!(
        engine.reserve_priced(&pinned, &prices, 20),
        Err(AdmissionError::NoEligibleCandidate)
    );

    let busy = engine.reserve(&request(4).with_owner("alias"), 40).unwrap();
    assert_eq!(pick(&mut engine, &request(5), &prices, 40), "a");
    assert!(engine.release_unstarted(busy.lease_id));
    assert_eq!(pick(&mut engine, &request(6), &prices, 41), "b");

    record_ready_latency(&mut engine, "a", 100, 50);
    record_ready_latency(&mut engine, "b", 1_000, 50);
    assert_eq!(pick(&mut engine, &request(7), &prices, 50), "b");
    assert_eq!(pick(&mut engine, &request(8), &costs(1, 1), 50), "a");
}

#[test]
fn explicit_modes_do_not_order_by_price() {
    let mut engine = engine_with([candidate("a", 1, 1), candidate("b", 0, 1)]);
    let prices = costs(2, 1);
    engine.set_mode(RotationMode::Failover);
    assert_eq!(pick(&mut engine, &request(1), &prices, 1), "a");
    engine.set_mode(RotationMode::RoundRobin);
    assert_eq!(pick(&mut engine, &request(2), &prices, 2), "a");
    assert_eq!(pick(&mut engine, &request(3), &prices, 3), "b");
}

#[test]
fn external_measurements_rank_only_comparable_turns_without_moving_owners() {
    use crate::usage::ReasoningLevel;
    let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 1, 1)]);
    let prices = costs(1, 1);
    let mut max = preferred_request(1, "a");
    max.reasoning = Some(ReasoningLevel::Max);
    for (id, latency) in [("a", 10_000), ("b", 100)] {
        for n in 0..20 {
            let mut pinned = max.clone().with_owner(id);
            pinned.request_id = RequestId(n + 10);
            let lease = engine.reserve_priced(&pinned, &prices, n).unwrap();
            let outcome = ExternalOutcome::Completed {
                first_output_ms: Some(latency),
            };
            assert!(engine.finish_external_reservation(lease.lease_id, outcome, n));
            assert!(!engine.finish_external_reservation(lease.lease_id, outcome, n));
            assert_eq!(engine.in_flight(id), 0);
            if n == 18 {
                assert_eq!(pick(&mut engine, &max, &prices, n), "a");
            }
        }
    }
    assert_eq!(pick(&mut engine, &max, &prices, 20), "b");
    assert_eq!(
        pick(&mut engine, &preferred_request(3, "a"), &prices, 20),
        "a"
    );
    let mut low = preferred_request(4, "a");
    low.reasoning = Some(ReasoningLevel::Low);
    assert_eq!(pick(&mut engine, &low, &prices, 20), "a");
    let owner = max.clone().with_owner("a");
    assert_eq!(pick(&mut engine, &owner, &prices, 20), "a");
    assert_eq!(
        pick(&mut engine, &max, &prices, HEALTH_HALF_LIFE_MS + 20),
        "a"
    );
}

#[test]
fn external_feedback_cannot_settle_a_local_send_or_a_replacement_member() {
    let mut engine = engine_with([candidate("a", 0, 1)]);
    let old = engine.reserve(&request(1), 1).unwrap();
    engine.remove("a");
    engine.upsert(candidate("a", 0, 1)).unwrap();
    let transient = ExternalOutcome::TransientFailure;
    assert!(!engine.finish_external_reservation(old.lease_id, transient, 2));
    assert!(engine.health.is_empty());
    let lease = engine.reserve(&request(2), 3).unwrap();
    let _budget = dispatch(&mut engine, &lease);
    assert!(!engine.finish_external_reservation(lease.lease_id, transient, 4));
    assert_eq!(engine.in_flight("a"), 1);
    assert!(engine.health.is_empty());
}

#[test]
fn external_overload_is_soft_evidence_not_a_new_circuit_or_a_replay() {
    let mut engine = engine_with([candidate("a", 1, 1), candidate("b", 0, 1)]);
    let prices = costs(1, 2);
    let lease = engine.reserve_priced(&request(1), &prices, 1).unwrap();
    let before = engine.circuit("a", "responses:gpt");
    assert!(engine.finish_external_reservation(
        lease.lease_id,
        ExternalOutcome::TransientFailure,
        2
    ));
    assert_eq!(engine.circuit("a", "responses:gpt"), before);
    assert_eq!(pick(&mut engine, &request(2), &prices, 2), "a");
    engine.set_mode(RotationMode::Failover);
    assert_eq!(pick(&mut engine, &request(3), &prices, 2), "a");
}
