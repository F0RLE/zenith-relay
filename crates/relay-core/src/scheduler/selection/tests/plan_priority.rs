use super::*;
use crate::PoolRoutingMode;

fn scheduler(mode: PoolRoutingMode) -> PoolScheduler {
    let mut scheduler = PoolScheduler::new();
    let mut dated = oauth_candidate("dated");
    dated.quota = CandidateQuota::Available(10_000);
    dated.quota_updated_at_ms = Some(100);
    scheduler.upsert(dated);
    scheduler.upsert(oauth_candidate("siwc"));
    scheduler.upsert(candidate("source"));
    let mut policy = scheduler.migrated_pool_routing();
    policy.mode = mode;
    policy
        .members
        .iter_mut()
        .find(|member| member.id == "siwc")
        .unwrap()
        .max_concurrency = 2;
    scheduler.set_pool_routing(policy).unwrap();
    scheduler.set_account_scheduling_resources(AccountSchedulingResources {
        spend_deadlines: BTreeMap::from([(
            "dated".into(),
            crate::quota::QuotaSpendDeadline {
                expires_at_ms: 5_000,
                observed_at_ms: 100,
                valid_until_ms: 1_000,
                reset_credits: None,
            },
        )]),
        ..Default::default()
    });
    scheduler
}

#[test]
fn missing_siwc_readings_get_base_turns_without_claiming_quota_or_expiry_priority() {
    let mut scheduler = scheduler(PoolRoutingMode::Automatic);
    let mut turns = 0;
    for _ in 0..90 {
        let order = scheduler.runtime_order(100);
        let siwc = order.iter().find(|m| m.candidate_id == "siwc").unwrap();
        let evidence = siwc.resource_headroom.as_ref().unwrap();
        assert_eq!(evidence.quota_remaining_basis_points, None);
        let next = policy::dispatch(&mut scheduler);
        assert_eq!(order[0].candidate_id, next);
        turns += usize::from(next == "siwc");
    }
    assert!((10..45).contains(&turns), "SIWC turns: {turns}");
}

#[test]
fn missing_plan_never_forces_an_independent_turn_in_preview_or_dispatch() {
    let mut scheduler = scheduler(PoolRoutingMode::Automatic);
    let order = scheduler.runtime_order(100);
    assert_eq!(order[0].candidate_id, "dated");
    assert!(order[0].next_for_new_request);

    let active = scheduler
        .reserve_request("siwc", "gpt-5", 100, false)
        .unwrap();
    let selection = select(&mut scheduler, &HashSet::new()).unwrap();
    assert_eq!(selection.diagnostics.reason, SelectionReason::ParallelLoad);
    assert_eq!(selection.diagnostics.eligible_candidates, 2);
    assert_eq!(policy::dispatch(&mut scheduler), "dated");

    let resources = scheduler.account_resources.clone();
    assert!(!scheduler.set_account_scheduling_resources(resources));
    assert_eq!(policy::dispatch(&mut scheduler), "dated");
    assert!(scheduler.release_reservation(active));
    assert_eq!(scheduler.runtime_order(100)[0].candidate_id, "dated");
}

#[test]
fn missing_plan_does_not_jump_the_backend_order_when_text_routes_disagree() {
    let mut scheduler = scheduler(PoolRoutingMode::Automatic);
    let mut source = candidate("source");
    source.models = BTreeSet::from(["other-model".into()]);
    scheduler.upsert(source);
    let order = scheduler.runtime_order(100);
    assert!(order.iter().all(|member| member.selection_rank.is_none()));
    assert_eq!(order[0].candidate_id, "dated");
    let mut policy = scheduler.migrated_pool_routing();
    policy.members.sort_by_key(|m| m.id != "siwc");
    scheduler.set_pool_routing(policy).unwrap();
    let order = scheduler.runtime_order(100);
    assert!(order.iter().all(|member| member.selection_rank.is_none()));
    assert_eq!(order[0].candidate_id, "siwc");
}

#[test]
fn unreported_siwc_cannot_bypass_eligibility() {
    for unavailable in ["cooldown", "disabled", "auth", "quota", "model"] {
        let mut scheduler = scheduler(PoolRoutingMode::Automatic);
        let siwc = scheduler.candidates.get_mut("siwc").unwrap();
        match unavailable {
            "cooldown" => {
                siwc.cooldowns.insert("*".into(), 200);
            }
            "disabled" => siwc.enabled = false,
            "auth" => siwc.health = CandidateHealth::ReauthRequired,
            "quota" => siwc.quota = CandidateQuota::Exhausted,
            "model" => siwc.models.clear(),
            _ => unreachable!(),
        }
        assert_eq!(policy::dispatch(&mut scheduler), "dated", "{unavailable}");
        assert_eq!(scheduler.runtime_order(100)[0].candidate_id, "dated");
    }
    let mut scheduler = scheduler(PoolRoutingMode::Automatic);
    let first = scheduler
        .reserve_request("siwc", "gpt-5", 100, false)
        .unwrap();
    let second = scheduler
        .reserve_request("siwc", "gpt-5", 100, false)
        .unwrap();
    assert_eq!(policy::dispatch(&mut scheduler), "dated");
    assert!(scheduler.release_reservation(first));
    assert!(scheduler.release_reservation(second));
}

#[test]
fn siwc_plan_priority_does_not_move_an_existing_chat_or_change_other_modes() {
    let mut scheduler = scheduler(PoolRoutingMode::Automatic);
    let scope = CandidateScope::default();
    let tried = HashSet::new();
    scheduler.bind_response_affinity("opaque", "dated", 100);
    scheduler.bind_prompt_affinity("warm", "dated", 100);
    assert_eq!(
        rotation::dispatch(&mut scheduler, 100, Some("warm")),
        "dated"
    );
    assert!(!scheduler.automatic_response_owner_should_yield(
        "opaque",
        "gpt-5",
        &[WireApi::Responses],
        &scope,
        &tried,
        100,
    ));
    let continuation = || SelectionRequest {
        model: "gpt-5",
        allowed_protocols: &[WireApi::Responses],
        scope: &scope,
        tried: &tried,
        response_affinity_key: Some("opaque"),
        prompt_affinity_key: None,
        now_ms: 100,
    };
    let selected = scheduler.select(continuation()).unwrap();
    assert_eq!(selected.candidate_id, "dated");
    assert_eq!(
        selected.diagnostics.reason,
        SelectionReason::ResponseAffinity
    );
    scheduler.candidates.get_mut("dated").unwrap().enabled = false;
    assert!(scheduler.select(continuation()).is_none());

    for mode in [
        PoolRoutingMode::SubscriptionExpiry,
        PoolRoutingMode::RoundRobin,
        PoolRoutingMode::WeightedRoundRobin,
        PoolRoutingMode::Failover,
    ] {
        let mut scheduler = self::scheduler(mode);
        assert_eq!(policy::dispatch(&mut scheduler), "dated", "{mode:?}");
    }
}
