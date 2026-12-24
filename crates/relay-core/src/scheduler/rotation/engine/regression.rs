use super::*;

#[test]
fn account_health_failures_remain_isolated_by_model_and_protocol_route() {
    let mut candidate = member("a");
    candidate.add_route("messages:text", "text-model", RotationOperation::Text);
    candidate.add_route("responses:other", "other-model", RotationOperation::Text);
    let mut engine = engine(&["b"]);
    engine.upsert(candidate).unwrap();
    fail(&mut engine, "a", 1, 0);
    assert!(engine.health.get("a", "responses:text").is_some());
    for (id, route, model) in [
        ("a", "messages:text", "text-model"),
        ("a", "responses:other", "other-model"),
        ("b", "responses:text", "text-model"),
    ] {
        assert!(engine.health.get(id, route).is_none());
        let request = RotationRequest::new(RequestId(2), route, model).with_owner(id);
        assert!(matches!(
            engine.candidate_availability(&request, id, 0),
            CandidateAvailability::Ready { .. }
        ));
    }
}

#[test]
fn cancelling_one_dispatched_lease_never_releases_or_penalizes_a_live_peer() {
    let mut engine = engine(&[]);
    engine
        .upsert(member("a").with_capacity("shared", 2))
        .unwrap();
    let first = engine.reserve(&request(1), 0).unwrap();
    let second = engine.reserve(&request(2), 0).unwrap();
    let mut first_budget = RequestBudget::default_for(first.request_id);
    let mut second_budget = RequestBudget::default_for(second.request_id);
    engine
        .begin_dispatch(first.lease_id, &mut first_budget)
        .unwrap();
    engine
        .begin_dispatch(second.lease_id, &mut second_budget)
        .unwrap();
    assert_eq!(engine.active_leases(), 2);
    engine.cancel(first.lease_id, &first_budget, 1).unwrap();
    assert_eq!(engine.active_leases(), 1);
    assert!(engine.cancel(first.lease_id, &first_budget, 2).is_err());
    assert_eq!(engine.active_leases(), 1);
    assert!(engine.health.is_empty());
    engine
        .settle(
            second.lease_id,
            AttemptObservation {
                execution: ExecutionObservation::accepted(),
                health: HealthObservation::Success,
            },
            &second_budget,
            3,
        )
        .unwrap();
    assert_eq!(engine.active_leases(), 0);
    assert_eq!(
        engine
            .health
            .get("a", "responses:text")
            .unwrap()
            .failure_score_milli,
        0
    );
}

fn request(id: u64) -> RotationRequest {
    RotationRequest::new(RequestId(id), "responses:text", "text-model")
}

fn member(id: &str) -> RotationCandidate {
    RotationCandidate::new(id, "responses:text", "text-model")
}

fn engine(ids: &[&str]) -> RotationEngine {
    let mut engine = RotationEngine::default();
    for id in ids {
        engine.upsert(member(id)).unwrap();
    }
    engine
}

fn outcome(
    engine: &mut RotationEngine,
    lease: RotationLease,
    health: HealthObservation,
    now: u64,
) -> RotationSettlement {
    let mut budget = RequestBudget::default_for(lease.request_id);
    engine.begin_dispatch(lease.lease_id, &mut budget).unwrap();
    engine
        .settle(
            lease.lease_id,
            AttemptObservation {
                execution: ExecutionObservation::not_sent(),
                health,
            },
            &budget,
            now,
        )
        .unwrap()
}

fn fail(engine: &mut RotationEngine, member: &str, id: u64, now: u64) {
    let lease = engine
        .reserve(&request(id).with_owner(member), now)
        .unwrap();
    outcome(
        engine,
        lease,
        HealthObservation::CountableTransient {
            provider_not_before_ms: None,
        },
        now,
    );
}

#[test]
fn exact_route_binding_does_not_cross_product_model_or_operation() {
    let mut candidate = member("a");
    candidate.add_route("images:image", "image-model", RotationOperation::Image);
    let mut engine = engine(&[]);
    engine.upsert(candidate).unwrap();
    let invalid = RotationRequest::new(RequestId(1), "responses:text", "image-model")
        .with_operation(RotationOperation::Image);
    assert_eq!(engine.select(&invalid, 0), None);
    assert!(
        engine
            .select(
                &RotationRequest::new(RequestId(2), "images:image", "image-model")
                    .with_operation(RotationOperation::Image),
                0
            )
            .is_some()
    );
    assert_eq!(
        engine.select(&request(3).with_operation(RotationOperation::Metadata), 0),
        None
    );
}

#[test]
fn runtime_capacity_is_finite_and_shrink_preserves_every_live_lease() {
    let mut engine = engine(&["a", "b"]);
    engine.set_max_in_flight(2).unwrap();
    let a = engine.reserve(&request(1), 0).unwrap();
    let b = engine.reserve(&request(2), 0).unwrap();
    assert_eq!(engine.active_leases(), 2);
    engine.set_max_in_flight(1).unwrap();
    assert_eq!(engine.select(&request(3), 0), None);
    engine
        .cancel(a.lease_id, &RequestBudget::default_for(a.request_id), 0)
        .unwrap();
    assert_eq!(engine.select(&request(3), 0), None);
    engine
        .cancel(b.lease_id, &RequestBudget::default_for(b.request_id), 0)
        .unwrap();
    assert!(engine.select(&request(3), 0).is_some());
}

#[test]
fn old_identity_release_does_not_decrement_new_identity_load() {
    let mut engine = engine(&["a"]);
    let previous_lease = engine.reserve(&request(1), 0).unwrap();
    engine.remove("a").unwrap();
    engine
        .upsert(member("a").with_capacity("new-resource", 1))
        .unwrap();
    let replacement_lease = engine.reserve(&request(2), 0).unwrap();
    engine
        .cancel(
            previous_lease.lease_id,
            &RequestBudget::default_for(previous_lease.request_id),
            0,
        )
        .unwrap();
    assert_eq!(engine.in_flight("a"), 1);
    assert_eq!(engine.capacity_in_flight("new-resource"), 1);
    assert!(engine.reserve(&request(3), 0).is_err());
    engine
        .cancel(
            replacement_lease.lease_id,
            &RequestBudget::default_for(replacement_lease.request_id),
            0,
        )
        .unwrap();
    assert_eq!(engine.active_leases(), 0);
}

#[test]
fn moving_alias_recomputes_the_previous_physical_limit() {
    let mut engine = engine(&[]);
    engine
        .upsert(member("a").with_capacity("shared", 1))
        .unwrap();
    engine
        .upsert(member("b").with_capacity("shared", 2))
        .unwrap();
    engine
        .upsert(member("a").with_capacity("other", 1))
        .unwrap();
    assert!(engine.reserve(&request(1).with_owner("b"), 0).is_ok());
    assert!(engine.reserve(&request(2).with_owner("b"), 0).is_ok());
}

#[test]
fn replacement_registration_does_not_inherit_the_previous_members_cooldown_or_lease() {
    let mut engine = engine(&[]);
    let original = member("route").with_capacity("physical-a", 3);
    engine.upsert(original.clone()).unwrap();
    let pending = engine.reserve(&request(1), 100).unwrap();
    let sent = engine.reserve(&request(2), 100).unwrap();
    let mut sent_budget = RequestBudget::default_for(sent.request_id);
    engine
        .begin_dispatch_at(sent.lease_id, &mut sent_budget, 100)
        .unwrap();
    fail(&mut engine, "route", 3, 100);
    assert!(engine.select(&request(4), 100).is_none());

    engine
        .upsert(member("route").with_capacity("physical-b", 1))
        .unwrap();
    let replacement = engine
        .reserve(&request(4), 100)
        .expect("distinct physical member");
    assert_eq!(engine.in_flight("route"), 1);
    assert!(engine.release_unstarted(replacement.lease_id));
    engine.upsert(original).unwrap();
    let mut pending_budget = RequestBudget::default_for(pending.request_id);
    assert_eq!(
        engine.begin_dispatch_at(pending.lease_id, &mut pending_budget, 100),
        Err(DispatchStartError::CandidateChanged)
    );
    assert_eq!(pending_budget.dispatches(), 0);
    assert!(engine.release_unstarted(pending.lease_id));
    let current = engine.reserve(&request(5), 100).unwrap();
    let late = engine.cancel(sent.lease_id, &sent_budget, 100).unwrap();
    assert!(!late.observation_current);
    assert_eq!(engine.in_flight("route"), 1);
    assert_eq!(engine.capacity_in_flight("physical-a"), 1);
    assert!(engine.release_unstarted(current.lease_id));
}

#[test]
fn begin_dispatch_rechecks_removed_disabled_and_replaced_routes() {
    for change in 0..3 {
        let mut engine = engine(&["a"]);
        let lease = engine.reserve(&request(1), 0).unwrap();
        match change {
            0 => {
                engine.set_enabled("a", false);
            }
            1 => {
                engine.remove("a");
            }
            _ => {
                engine
                    .upsert(member("a").with_operation(RotationOperation::Image))
                    .unwrap();
            }
        }
        let mut budget = RequestBudget::default_for(lease.request_id);
        assert_eq!(
            engine.begin_dispatch(lease.lease_id, &mut budget),
            Err(DispatchStartError::CandidateChanged)
        );
        assert_eq!(budget.dispatches(), 0);
        engine.cancel(lease.lease_id, &budget, 0).unwrap();
        assert_eq!(engine.active_leases(), 0);
    }
}

#[test]
fn terminal_success_requires_a_real_dispatch() {
    let mut engine = engine(&["a"]);
    let lease = engine.reserve(&request(1), 0).unwrap();
    let budget = RequestBudget::default_for(lease.request_id);
    assert_eq!(
        engine.settle(
            lease.lease_id,
            AttemptObservation {
                execution: ExecutionObservation::accepted(),
                health: HealthObservation::Success,
            },
            &budget,
            0
        ),
        Err(SettlementError::NotDispatched)
    );
    assert_eq!(engine.active_leases(), 1);
    engine.cancel(lease.lease_id, &budget, 0).unwrap();
}

#[test]
fn begin_dispatch_rechecks_new_quota_rate_auth_and_circuit_blocks() {
    for change in 0..5 {
        let mut engine = engine(&["a"]);
        let lease = engine.reserve(&request(1), 0).unwrap();
        match change {
            0 => {
                engine.set_quota("a", QuotaState::Exhausted { reset_at_ms: None });
            }
            1 => {
                engine.set_rate(
                    "a",
                    RateState::Limited {
                        not_before_ms: 1_000,
                    },
                );
            }
            2 => {
                engine.sync_candidate_route_rate(
                    "a",
                    &lease.route_key,
                    RateState::Limited {
                        not_before_ms: 1_000,
                    },
                );
            }
            3 => {
                engine.set_auth("a", AuthState::Blocked);
            }
            _ => {
                fail(&mut engine, "a", 2, 1);
            }
        }
        let mut budget = RequestBudget::default_for(lease.request_id);
        assert_eq!(
            engine.begin_dispatch(lease.lease_id, &mut budget),
            Err(DispatchStartError::CandidateChanged)
        );
        assert_eq!(budget.dispatches(), 0);
        assert!(engine.release_unstarted(lease.lease_id));
        assert_eq!(engine.active_leases(), 0);
    }
}

#[test]
fn dispatch_rechecks_unchanged_rate_deadlines_at_the_current_time() {
    let not_before_ms = 1_000;
    for route_only in [false, true] {
        let mut engine = engine(&["a"]);
        let request = request(1);
        let limited = RateState::Limited { not_before_ms };
        if route_only {
            engine.sync_candidate_route_rate("a", &request.route_key, limited);
        } else {
            engine.set_rate("a", limited);
        }
        let lease = engine.reserve(&request, not_before_ms).unwrap();
        let mut budget = RequestBudget::default_for(lease.request_id);

        let earlier = not_before_ms - 1;
        assert_eq!(
            engine.candidate_availability(&request, "a", earlier),
            CandidateAvailability::WaitUntil {
                at_ms: not_before_ms,
                reason: CandidateBlockReason::RateLimited,
            }
        );
        assert_eq!(
            engine.begin_dispatch_at(lease.lease_id, &mut budget, earlier),
            Err(DispatchStartError::CandidateChanged)
        );
        assert_eq!(budget.dispatches(), 0);
        assert_eq!(
            engine.begin_dispatch_at(lease.lease_id, &mut budget, not_before_ms),
            Ok(AttemptId(1))
        );
        engine
            .cancel(lease.lease_id, &budget, not_before_ms)
            .unwrap();
    }
}

#[test]
fn model_replacement_clears_only_the_replaced_routes_rate_limit() {
    let mut member = RotationCandidate::new("a", "changed-route", "old-model");
    member.add_route("steady-route", "steady-model", RotationOperation::Text);
    let mut engine = RotationEngine::default();
    engine.upsert(member.clone()).unwrap();
    for (route, deadline) in [("changed-route", 1_000), ("steady-route", 2_000)] {
        engine.sync_candidate_route_rate(
            "a",
            route,
            RateState::Limited {
                not_before_ms: deadline,
            },
        );
    }
    member.add_route("changed-route", "new-model", RotationOperation::Text);
    engine.upsert(member).unwrap();
    let changed = RotationRequest::new(RequestId(1), "changed-route", "new-model");
    let steady = RotationRequest::new(RequestId(2), "steady-route", "steady-model");
    assert_eq!(
        engine.candidate_availability(&changed, "a", 100),
        CandidateAvailability::Ready { recovery: false }
    );
    assert_eq!(
        engine.candidate_availability(&steady, "a", 100),
        CandidateAvailability::WaitUntil {
            at_ms: 2_000,
            reason: CandidateBlockReason::RateLimited,
        }
    );
    engine.set_rate(
        "a",
        RateState::Limited {
            not_before_ms: 3_000,
        },
    );
    assert_eq!(
        engine.candidate_availability(&changed, "a", 100),
        CandidateAvailability::WaitUntil {
            at_ms: 3_000,
            reason: CandidateBlockReason::RateLimited,
        }
    );
}

#[test]
fn another_routes_rate_change_does_not_revoke_a_reserved_operation() {
    let mut engine = engine(&["a"]);
    let lease = engine.reserve(&request(1), 0).unwrap();
    engine.sync_candidate_route_rate(
        "a",
        "other-route",
        RateState::Limited {
            not_before_ms: 1_000,
        },
    );
    let mut budget = RequestBudget::default_for(lease.request_id);
    assert!(engine.begin_dispatch(lease.lease_id, &mut budget).is_ok());
    engine.cancel(lease.lease_id, &budget, 0).unwrap();
}

#[test]
fn all_mandatory_deadlines_use_maximum_and_alternatives_use_minimum() {
    let mut engine = engine(&["a", "b", "denied"]);
    engine.set_quota(
        "a",
        QuotaState::Exhausted {
            reset_at_ms: Some(100),
        },
    );
    engine.set_rate("a", RateState::Limited { not_before_ms: 300 });
    engine.set_rate("b", RateState::Limited { not_before_ms: 200 });
    engine.set_rate("denied", RateState::Limited { not_before_ms: 1 });
    let request = request(1).with_allowed_candidates(BTreeSet::from(["a".into(), "b".into()]));
    assert_eq!(
        engine.candidate_availability(&request, "a", 0),
        CandidateAvailability::WaitUntil {
            at_ms: 300,
            reason: CandidateBlockReason::RateLimited,
        }
    );
    assert_eq!(engine.next_wakeup(&request, 0), Some(200));
}

#[test]
fn upsert_and_equal_or_older_quota_revision_cannot_clear_provider_blocks() {
    let mut engine = engine(&["a"]);
    engine.set_auth("a", AuthState::Blocked);
    engine.set_quota_if_newer("a", QuotaState::Exhausted { reset_at_ms: None }, 42);
    engine.set_rate("a", RateState::Limited { not_before_ms: 800 });
    let mut changed = member("a");
    changed.weight = 10;
    engine.upsert(changed).unwrap();
    assert!(!engine.set_quota_if_newer("a", QuotaState::Available, 42));
    assert!(!engine.set_quota_if_newer("a", QuotaState::Available, 41));
    let candidate = engine.candidate("a").unwrap();
    assert_eq!(candidate.auth, AuthState::Blocked);
    assert_eq!(candidate.quota, QuotaState::Exhausted { reset_at_ms: None });
    assert_eq!(candidate.rate, RateState::Limited { not_before_ms: 800 });
}

#[test]
fn automatic_uses_normalized_load_and_failover_skips_busy_members() {
    let mut engine = engine(&[]);
    engine.upsert(member("a").with_capacity("a", 1)).unwrap();
    engine.upsert(member("b").with_capacity("b", 4)).unwrap();
    engine.reserve(&request(1).with_owner("a"), 0).unwrap();
    engine.reserve(&request(2).with_owner("b"), 0).unwrap();
    assert_eq!(engine.select(&request(3), 0).unwrap().candidate_id, "b");
    engine.set_mode(RotationMode::Failover);
    assert_eq!(engine.select(&request(3), 0).unwrap().candidate_id, "b");
    assert_eq!(
        engine.select(
            &request(3).with_allowed_candidates(BTreeSet::from(["a".into()])),
            0
        ),
        None
    );
}

#[test]
fn aliases_neither_double_weight_nor_accumulate_absent_debt() {
    let mut engine = engine(&["a", "b"]);
    engine.set_mode(RotationMode::WeightedRoundRobin);
    engine
        .upsert(member("a-alias").with_capacity("a", 0))
        .unwrap();
    let mut counts = BTreeMap::new();
    for id in 1..=120 {
        let lease = engine.reserve(&request(id), 0).unwrap();
        *counts.entry(lease.candidate_id.clone()).or_insert(0) += 1;
        let mut budget = RequestBudget::default_for(lease.request_id);
        engine
            .begin_dispatch_at(lease.lease_id, &mut budget, 0)
            .unwrap();
        engine.cancel(lease.lease_id, &budget, 0).unwrap();
    }
    assert_eq!(
        counts,
        BTreeMap::from([("a".to_owned(), 60), ("b".to_owned(), 60)])
    );
    assert_eq!(engine.credits().count(), 2);
    engine.set_enabled("b", false);
    let lease = engine.reserve(&request(121), 0).unwrap();
    assert_eq!(engine.credits().count(), 1);
    engine
        .cancel(
            lease.lease_id,
            &RequestBudget::default_for(lease.request_id),
            0,
        )
        .unwrap();
    engine.remove("a");
    engine.remove("a-alias");
    engine.remove("b");
    assert!(engine.rotation_credit.is_empty());
    assert!(engine.candidate_generations.is_empty());
}

#[test]
fn saturated_recovery_permit_does_not_hide_healthy_alternative() {
    let mut engine = engine(&["a", "b", "healthy"]);
    fail(&mut engine, "a", 1, 0);
    fail(&mut engine, "b", 2, 0);
    let trial = engine.reserve(&request(3), 1_000).unwrap();
    assert!(trial.recovery);
    assert_eq!(
        engine.select(&request(4), 1_000).unwrap().candidate_id,
        "healthy"
    );
    let ordinary = engine.reserve(&request(4), 1_000).unwrap();
    assert!(!ordinary.recovery);
}

#[test]
fn recovery_share_is_global_bounded_and_each_due_source_gets_a_turn() {
    let mut engine = engine(&["a", "b", "c", "healthy"]);
    engine.set_recovery_policy(RecoveryPolicy {
        initial_credits: 1,
        successful_requests_per_credit: 2,
        max_in_flight: 1,
    });
    for (index, member) in ["a", "b", "c"].into_iter().enumerate() {
        fail(&mut engine, member, index as u64 + 1, 0);
    }
    let mut trials = Vec::new();
    let mut completed = 0;
    for id in 10..19 {
        let lease = engine.reserve(&request(id), id * 1_000).unwrap();
        let health = if lease.recovery {
            trials.push(lease.candidate_id.clone());
            HealthObservation::CountableTransient {
                provider_not_before_ms: None,
            }
        } else {
            completed += 1;
            HealthObservation::Success
        };
        outcome(&mut engine, lease, health, id * 1_000);
        assert!(trials.len() <= 1 + completed / 2);
    }
    assert_eq!(&trials[..3], ["a", "b", "c"]);
}

#[test]
fn long_separated_failures_do_not_accumulate_forever() {
    let mut engine = engine(&["a"]);
    fail(&mut engine, "a", 1, 0);
    fail(&mut engine, "a", 2, FAILURE_WINDOW_MS + 1);
    assert_eq!(engine.circuit("a", "responses:text").failure_streak, 1);
}

#[test]
fn outcomes_from_a_closed_incident_cannot_join_a_later_incident() {
    let mut engine = engine(&["a"]);
    let previous_lease = engine.reserve(&request(1), 0).unwrap();
    let mut previous_budget = RequestBudget::default_for(previous_lease.request_id);
    engine
        .begin_dispatch(previous_lease.lease_id, &mut previous_budget)
        .unwrap();
    let success = engine.reserve(&request(2), 0).unwrap();
    outcome(&mut engine, success, HealthObservation::Success, 0);
    fail(&mut engine, "a", 3, 1);
    let before = engine.circuit("a", "responses:text");
    engine
        .settle(
            previous_lease.lease_id,
            AttemptObservation {
                execution: ExecutionObservation::not_sent(),
                health: HealthObservation::CountableTransient {
                    provider_not_before_ms: None,
                },
            },
            &previous_budget,
            2,
        )
        .unwrap();
    assert_eq!(engine.circuit("a", "responses:text"), before);
}

#[test]
fn fresh_authorization_and_other_route_success_do_not_reset_a_model_rate_deadline() {
    let mut engine = engine(&["a"]);
    let mut candidate = member("a");
    candidate.add_route("responses:other", "other-model", RotationOperation::Text);
    engine.upsert(candidate.clone()).unwrap();
    engine.sync_candidate_route_rate(
        "a",
        "responses:text",
        RateState::Limited { not_before_ms: 800 },
    );
    engine.set_auth("a", AuthState::NeedsRefresh);
    // A new bearer restores authorization, independently of the provider rate limit.
    engine.set_auth("a", AuthState::Ready);
    candidate.weight = 10;
    engine.upsert(candidate).unwrap();
    let other = RotationRequest::new(RequestId(10), "responses:other", "other-model");
    let lease = engine.reserve(&other, 1).unwrap();
    outcome(&mut engine, lease, HealthObservation::Success, 2);
    assert_eq!(
        engine.candidate_availability(&request(11), "a", 799),
        CandidateAvailability::WaitUntil {
            at_ms: 800,
            reason: CandidateBlockReason::RateLimited
        }
    );
    assert!(matches!(
        engine.candidate_availability(&request(12), "a", 800),
        CandidateAvailability::Ready { .. }
    ));
}
