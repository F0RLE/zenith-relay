use super::*;
use SiwcInternalCloseState as State;

const PAUSE: u64 = 300_000;

fn internal_close(engine: &mut RotationEngine, id: u64, now: u64) -> u64 {
    let lease = engine.reserve(&request(id).with_owner("a"), now).unwrap();
    let budget = dispatch(engine, &lease);
    let result = engine
        .settle(
            lease.lease_id,
            AttemptObservation {
                execution: ExecutionObservation::unknown(),
                health: HealthObservation::SiwcInternalClose,
            },
            &budget,
            now,
        )
        .unwrap();
    assert_eq!(
        result.retry,
        RetryDecision::Stop(RetryStopReason::RemoteOutcomeUnknown)
    );
    result.circuit.not_before_ms.unwrap()
}

fn row(engine: &RotationEngine, turn: &RotationRequest, now: u64) -> RotationCandidateDecision {
    engine
        .decision_trace(turn, now)
        .candidates
        .into_iter()
        .find(|c| c.candidate_id == "a")
        .unwrap()
}

fn evidence(engine: &RotationEngine, now: u64) -> Option<SiwcInternalCloseEvidence> {
    row(engine, &request(99), now).siwc_internal_close
}

#[test]
fn only_distinct_recent_internal_closes_open_quarantine() {
    let mut engine = engine_with([candidate("a", 0, 1)]);
    assert_eq!(internal_close(&mut engine, 1, 0), FIRST_TRANSIENT_PACING_MS);
    internal_close(&mut engine, 1, 1_000);
    let observed = evidence(&engine, 2_000).unwrap();
    assert_eq!((observed.state, observed.failures), (State::Observed, 1));
    let later = 30 * 60_000 + 1;
    assert!(evidence(&engine, later).is_none());
    assert_eq!(
        internal_close(&mut engine, 2, later),
        later + FIRST_TRANSIENT_PACING_MS
    );
    settle_owner(&mut engine, "a", 3, later + 500, HealthObservation::Success);
    assert!(evidence(&engine, later + 600).is_none());
    assert_eq!(
        internal_close(&mut engine, 4, later + 700),
        later + 700 + FIRST_TRANSIENT_PACING_MS
    );
}

#[test]
fn sparse_spare_closes_outlive_the_generic_failure_streak_but_not_success() {
    let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 0, 1)]);
    internal_close(&mut engine, 1, 0);
    let later = 15 * 60_000;
    internal_close(&mut engine, 1, later);
    let observed = evidence(&engine, later).unwrap();
    assert_eq!((observed.failures, observed.observed_at_ms), (1, 0));
    let due = internal_close(&mut engine, 2, later + 4_000);
    assert_eq!(due, later + 4_000 + PAUSE);
    let mut retry = request(3);
    retry.retry_wave = true;
    assert_eq!(engine.select(&retry, due).unwrap().candidate_id, "b");

    let mut engine = engine_with([candidate("a", 0, 1)]);
    internal_close(&mut engine, 1, 0);
    settle_owner(&mut engine, "a", 2, later, HealthObservation::Success);
    assert_eq!(
        internal_close(&mut engine, 3, later + 4_000),
        later + 4_000 + FIRST_TRANSIENT_PACING_MS
    );
}

#[test]
fn one_internal_close_defers_a_spare_while_a_healthy_peer_exists() {
    let mut engine = engine_with([
        candidate("a", 0, 1),
        candidate("b", 0, 1),
        candidate("c", 0, 1),
    ]);
    internal_close(&mut engine, 1, 0);
    let now = 15 * 60_000;
    let warm = preferred_request(2, "b");
    assert_eq!(row(&engine, &warm, now).fallback_rank, Some(3));
    let mut retry = request(3);
    retry.tried.insert("b".into());
    assert_eq!(engine.select(&retry, now).unwrap().candidate_id, "c");
    retry.tried.insert("c".into());
    assert_eq!(engine.select(&retry, now).unwrap().candidate_id, "a");
    assert!(!engine.select(&request(4), now).unwrap().recovery);
    let after_window = engine.select(&request(5), 30 * 60_000 + 1).unwrap();
    assert!(after_window.recovery);
}

#[test]
fn quarantine_blocks_fallback_and_preserves_owners_and_warm_routes() {
    let mut engine = engine_with([candidate("a", 0, 1), candidate("b", 0, 1)]);
    internal_close(&mut engine, 1, 0);
    let due = internal_close(&mut engine, 2, 2_000);
    assert_eq!(due, 2_000 + PAUSE);
    let pinned = request(3).with_owner("a");
    let blocked = row(&engine, &pinned, due - 1);
    assert_eq!(
        blocked.block_reason,
        Some(CandidateBlockReason::CircuitOpen)
    );
    assert_eq!(blocked.retry_at_ms, Some(due));
    assert_eq!(
        blocked.siwc_internal_close.unwrap().state,
        State::Quarantined
    );
    assert!(engine.select(&pinned, due - 1).is_none());
    let cold = engine.select(&preferred_request(4, "a"), due - 1).unwrap();
    assert_eq!(cold.candidate_id, "b");

    // Even after the deadline the 429 fallback cannot spend a probe.
    let mut fallback = request(5);
    fallback.tried.insert("rejected".into());
    assert_eq!(engine.select(&fallback, due).unwrap().candidate_id, "b");
    assert_eq!(row(&engine, &fallback, due).fallback_rank, None);
    let warm = preferred_request(6, "b");
    assert_eq!(engine.select(&warm, due).unwrap().candidate_id, "b");
    let ready = row(&engine, &warm, due);
    assert_eq!(ready.siwc_internal_close.unwrap().state, State::ProbeDue);
    assert_eq!(ready.fallback_rank, None);

    let fresh = request(7);
    assert_eq!(engine.select(&fresh, due).unwrap().candidate_id, "b");
    assert_eq!(row(&engine, &fresh, due).fallback_rank, None);
    assert!(engine.select(&pinned, due).unwrap().recovery);
    let wake = fresh.with_allowed_candidates(BTreeSet::from(["a".into()]));
    assert!(engine.select(&wake, due - 1).is_none());
    let probe = engine.reserve(&wake, due).unwrap();
    assert_eq!(probe.candidate_id, "a");
    assert!(probe.recovery);
    assert!(engine.select(&pinned, due).is_none());
    assert_eq!(evidence(&engine, due).unwrap().state, State::Probing);
    let budget = dispatch(&mut engine, &probe);
    engine
        .settle(
            probe.lease_id,
            AttemptObservation {
                execution: ExecutionObservation::committed(),
                health: HealthObservation::Success,
            },
            &budget,
            due + 100,
        )
        .unwrap();
    let recovered = row(&engine, &fallback, due + 101);
    assert_eq!(
        recovered.siwc_internal_close.unwrap().state,
        State::Recovered
    );
    assert_eq!(recovered.availability, RotationDecisionAvailability::Ready);
    assert!(!engine.select(&pinned, due + 101).unwrap().recovery);
    assert_eq!(
        internal_close(&mut engine, 8, due + 200),
        due + 200 + FIRST_TRANSIENT_PACING_MS
    );
}

#[test]
fn failed_probes_back_off_across_long_gaps_and_cancellation_is_not_a_vote() {
    let mut engine = engine_with([candidate("a", 0, 1)]);
    internal_close(&mut engine, 1, 0);
    let mut due = internal_close(&mut engine, 2, 500);
    let probe = engine.reserve(&request(3), due).unwrap();
    let budget = dispatch(&mut engine, &probe);
    let cancelled = engine.cancel(probe.lease_id, &budget, due).unwrap();
    due = cancelled.circuit.not_before_ms.unwrap();
    let info = evidence(&engine, due).unwrap();
    assert_eq!((info.state, info.failures), (State::ProbeDue, 2));
    for (id, minutes) in [(4, 10), (5, 20), (6, 30), (7, 30)] {
        let next = internal_close(&mut engine, id, due);
        assert_eq!(next, due + minutes * 60_000);
        due = next;
    }
    engine.remove("a");
    engine.upsert(candidate("a", 0, 1)).unwrap();
    assert!(evidence(&engine, due - 1).is_none());
    assert!(!engine.select(&request(8), due - 1).unwrap().recovery);
}
