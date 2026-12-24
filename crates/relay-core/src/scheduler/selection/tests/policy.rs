use super::*;
use crate::{PoolMemberKind, PoolRoutingMode, PoolRoutingPolicy};

pub(super) fn mixed(mode: PoolRoutingMode) -> PoolScheduler {
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(oauth_candidate("account"));
    scheduler.upsert(candidate("api-a"));
    scheduler.upsert(candidate("api-b"));
    let mut policy = scheduler.migrated_pool_routing();
    policy.mode = mode;
    scheduler.set_pool_routing(policy).unwrap();
    scheduler
}

// Ranking tests need three competitors in the same supply class. Keep the
// fixture IDs so mode and ordering comparisons still have identical inputs.
pub(super) fn account_peers(mode: PoolRoutingMode) -> PoolScheduler {
    let mut scheduler = PoolScheduler::new();
    for id in ["account", "api-a", "api-b"] {
        scheduler.upsert(oauth_candidate(id));
    }
    let mut policy = scheduler.migrated_pool_routing();
    policy.mode = mode;
    scheduler.set_pool_routing(policy).unwrap();
    scheduler
}

pub(super) fn dispatch(scheduler: &mut PoolScheduler) -> String {
    rotation::dispatch(scheduler, 100, None)
}

#[test]
fn automatic_requires_absent_not_temporarily_unavailable_accounts() {
    let mut scheduler = mixed(PoolRoutingMode::Automatic);
    let mut policy = scheduler.migrated_pool_routing();
    policy.members[0].max_concurrency = 1;
    scheduler.set_pool_routing(policy).unwrap();
    scheduler.bind_prompt_affinity("warm", "api-b", 100);
    assert_eq!(
        rotation::dispatch(&mut scheduler, 100, Some("warm")),
        "account"
    );
    assert!(select(&mut scheduler, &HashSet::from(["account".into()])).is_none());
    let scope = CandidateScope::default();
    let tried = HashSet::new();
    let request = |owner| SelectionRequest {
        model: "gpt-5",
        allowed_protocols: &[WireApi::Responses],
        scope: &scope,
        tried: &tried,
        response_affinity_key: owner,
        prompt_affinity_key: None,
        now_ms: 100,
    };
    scheduler.bind_response_affinity("opaque", "api-a", 100);
    assert!(scheduler.select(request(Some("opaque"))).is_none());
    let held = scheduler
        .reserve_request("account", "gpt-5", 100, false)
        .unwrap();
    assert!(matches!(
        scheduler.capacity_wait_for(request(None).into(), RotationOperation::Text, false),
        AdmissionMiss::Capacity { .. }
    ));
    assert!(scheduler.release_reservation(held));
    for block in ["auth", "secret", "cooldown", "exhausted", "fence"] {
        let mut blocked = scheduler.clone();
        let account = blocked.candidates.get_mut("account").unwrap();
        match block {
            "auth" => account.health = CandidateHealth::ReauthRequired,
            "secret" => account.secret_available = false,
            "cooldown" => {
                account.cooldowns.insert("*".into(), 200);
            }
            "exhausted" => account.quota = CandidateQuota::Exhausted,
            _ => assert!(blocked.set_execution_fence("account", true)),
        }
        assert!(blocked.select(request(None)).is_none(), "{block}");
        assert!(!blocked.dispatch_visible("api-a", "gpt-5", &[WireApi::Responses], &scope, 100));
    }
    scheduler.remove("account");
    assert_eq!(
        scheduler
            .select(request(Some("opaque")))
            .unwrap()
            .candidate_id,
        "api-a"
    );
}

#[test]
fn removal_after_dispatch_does_not_upgrade_an_existing_request_to_paid_supply() {
    use crate::scheduler::rotation::DispatchStartError;
    let mut scheduler = mixed(PoolRoutingMode::Automatic);
    let mut budget = RotationRequestBudget::default_for(RotationRequestId(17));
    let reserve = |scheduler: &mut PoolScheduler, id| {
        scheduler
            .reserve_request_with_operation(
                id,
                "gpt-5",
                100,
                RotationOperation::Text,
                Some(RotationRequestId(17)),
                None,
            )
            .unwrap()
    };
    let first = reserve(&mut scheduler, "account");
    scheduler
        .begin_rotation_dispatch(first, &mut budget, 100, GenerationOnly)
        .unwrap();
    assert!(budget.account_only);
    scheduler
        .cancel_rotation(first, &budget, 100, true)
        .unwrap();
    assert!(scheduler.release_reservation(first));
    scheduler.remove("account");
    let scope = CandidateScope::default();
    let tried = HashSet::new();
    let mut retry = SelectionQuery::from(SelectionRequest {
        model: "gpt-5",
        allowed_protocols: &[WireApi::Responses],
        scope: &scope,
        tried: &tried,
        response_affinity_key: None,
        prompt_affinity_key: None,
        now_ms: 100,
    });
    retry.account_only = Some(std::cell::Cell::from_mut(&mut budget.account_only));
    assert!(!scheduler.admission_ready_for(retry, RotationOperation::Text));
    let stale = reserve(&mut scheduler, "api-a");
    assert_eq!(
        scheduler.begin_rotation_dispatch(stale, &mut budget, 100, GenerationOnly),
        Err(DispatchStartError::CandidateChanged)
    );
    assert_eq!(budget.dispatches(), 1);
    assert!(scheduler.release_reservation(stale));
    assert!(dispatch(&mut scheduler).starts_with("api-"));
}

#[test]
fn missing_account_executor_only_vetoes_paid_supply_in_its_own_scope() {
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(candidate("api"));
    let mut resources = AccountSchedulingResources::default();
    let models = ["GPT-5".to_owned(), "excluded".to_owned()];
    resources.guard_unavailable_account(
        "offline",
        "oauth",
        crate::AccountPoolCatalog::new(&models, Default::default(), None, true),
        crate::ModelRules::from_allow_deny(&[], &["excluded".into()]),
    );
    assert!(scheduler.set_account_scheduling_resources(resources));
    assert!(select(&mut scheduler, &HashSet::new()).is_none());
    assert!(!scheduler.candidates.contains_key("offline"));
    let scope = CandidateScope::default();
    let kind = |model, key| scheduler.allowed_supply(model, &[WireApi::Responses], key, 100);
    assert_eq!(kind("gpt-5", &scope), Some(SupplyClass::Subscription));
    assert_eq!(kind("excluded", &scope), Some(SupplyClass::Metered));
    let other = CandidateScope {
        source_ids: Some(BTreeSet::from(["api".into()])),
        ..Default::default()
    };
    assert_eq!(kind("gpt-5", &other), Some(SupplyClass::Metered));
    assert!(scheduler.set_account_scheduling_resources(Default::default()));
    assert_eq!(dispatch(&mut scheduler), "api");
}

#[test]
fn automatic_supply_follows_model_and_key_scope_including_after_replacement() {
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(candidate("api"));
    let mut account = oauth_candidate("account");
    account.models = BTreeSet::from(["other".into()]);
    scheduler.upsert(account.clone());
    assert_eq!(dispatch(&mut scheduler), "api");
    let scope = CandidateScope::default();
    let allowed = |s: &PoolScheduler, scope: &CandidateScope| {
        s.dispatch_visible("api", "gpt-5", &[WireApi::Responses], scope, 101)
    };
    assert!(allowed(&scheduler, &scope));
    account.models = BTreeSet::from(["GPT-5".into()]);
    scheduler.upsert(account.clone());
    assert!(!allowed(&scheduler, &scope), "account joined before send");
    assert_eq!(dispatch(&mut scheduler), "account");
    assert!(allowed(
        &scheduler,
        &CandidateScope {
            source_ids: Some(BTreeSet::from(["api".into()])),
            ..Default::default()
        }
    ));
    account.enabled = false;
    scheduler.upsert(account.clone());
    assert_eq!(dispatch(&mut scheduler), "api");
    // The same disabled runtime flag can also come from a login outage.
    // Only the host has the durable operator intent in that case.
    scheduler.set_account_scheduling_resources(AccountSchedulingResources {
        configured_accounts: BTreeSet::from([account.id.clone()]),
        ..Default::default()
    });
    assert!(!allowed(&scheduler, &scope));
    assert!(select(&mut scheduler, &HashSet::new()).is_none());
    account.enabled = true;
    account.model_protocols =
        BTreeMap::from([("gpt-5".into(), BTreeSet::from([WireApi::ChatCompletions]))]);
    scheduler.upsert(account);
    assert!(allowed(&scheduler, &scope));
    assert_eq!(dispatch(&mut scheduler), "account");
    scheduler.remove("account");
    assert_eq!(dispatch(&mut scheduler), "api");
}

#[test]
fn failover_keeps_the_primary_until_its_capacity_is_full() {
    let mut scheduler = mixed(PoolRoutingMode::Failover);
    let mut policy = scheduler.pool_routing.clone().unwrap();
    policy.members[0].max_concurrency = 1;
    scheduler.set_pool_routing(policy).unwrap();
    for _ in 0..5 {
        assert_eq!(dispatch(&mut scheduler), "account");
    }
    let lease = scheduler
        .reserve_request("account", "gpt-5", 100, false)
        .unwrap();
    assert_eq!(dispatch(&mut scheduler), "api-a");
    assert_eq!(scheduler.active_request_count("account"), 1);
    scheduler.release_reservation(lease);
    assert_eq!(dispatch(&mut scheduler), "account");
}

#[test]
fn weighted_round_robin_shares_are_per_physical_member_not_protocol_alias() {
    let mut scheduler = mixed(PoolRoutingMode::WeightedRoundRobin);
    scheduler.candidates.get_mut("account").unwrap().enabled = false;
    let mut alias = candidate("api-a::chat");
    alias.source_id = "api-a".into();
    alias.protocol = WireApi::ChatCompletions;
    scheduler.upsert(alias);
    let mut policy = scheduler.pool_routing.clone().unwrap();
    for member in &mut policy.members {
        member.weight = if member.id == "api-b" { 3 } else { 1 };
    }
    scheduler.set_pool_routing(policy).unwrap();
    let mut counts = BTreeMap::new();
    for _ in 0..40 {
        let id = dispatch(&mut scheduler);
        let member = super::super::members::member_key(&scheduler.candidates[&id]);
        *counts.entry(member).or_insert(0) += 1;
    }
    assert_eq!(counts["source:api-a"], 10);
    assert_eq!(counts["source:api-b"], 30);
}

#[test]
fn projection_keeps_member_namespaces_and_stable_route_preference() {
    let mut scheduler = PoolScheduler::new();
    let mut account = oauth_candidate("account-route");
    account.account_id = Some("shared-id".into());
    let mut alias = candidate("api-alias");
    alias.source_id = "shared-id".into();
    alias.protocol = WireApi::ChatCompletions;
    let mut native = candidate("api-native");
    native.source_id = alias.source_id.clone();
    for route in [native, account, alias] {
        scheduler.upsert(route);
    }
    let mut policy = scheduler.migrated_pool_routing();
    policy.mode = PoolRoutingMode::RoundRobin;
    scheduler.set_pool_routing(policy).unwrap();

    for (native_preferred, expected) in [(false, "api-alias"), (true, "api-native")] {
        scheduler.set_native_route("api-native", native_preferred);
        let request = scheduler
            .prepare_rotation_request(
                &SelectionRequest {
                    model: "gpt-5",
                    allowed_protocols: &[WireApi::Responses, WireApi::ChatCompletions],
                    scope: &CandidateScope::default(),
                    tried: &HashSet::new(),
                    response_affinity_key: None,
                    prompt_affinity_key: None,
                    now_ms: 100,
                }
                .into(),
                RotationOperation::Text,
            )
            .unwrap();
        assert_eq!(
            request.allowed_candidates,
            Some(BTreeSet::from(["account-route".into(), expected.into()]))
        );
    }
}

#[test]
fn strategy_changes_keep_active_owners_and_existing_cooldowns() {
    let mut scheduler = mixed(PoolRoutingMode::Automatic);
    let lease = scheduler
        .reserve_request("account", "gpt-5", 100, false)
        .unwrap();
    scheduler.bind_response_affinity("response", "account", 100);
    scheduler
        .candidates
        .get_mut("api-a")
        .unwrap()
        .cooldowns
        .insert("gpt-5".into(), 200);
    for mode in [
        PoolRoutingMode::Failover,
        PoolRoutingMode::WeightedRoundRobin,
        PoolRoutingMode::RoundRobin,
        PoolRoutingMode::Automatic,
    ] {
        let mut policy = scheduler.pool_routing.clone().unwrap();
        policy.mode = mode;
        scheduler.set_pool_routing(policy).unwrap();
        assert_eq!(scheduler.active_request_count("account"), 1);
        assert_eq!(
            scheduler.response_affinity.get("response", 100),
            Some("account")
        );
        assert_eq!(
            scheduler.candidates["api-a"].cooldowns.get("gpt-5"),
            Some(&200)
        );
    }
    assert!(scheduler.release_reservation(lease));
}

#[test]
fn saved_order_skips_unavailable_accounts_and_falls_back_between_apis() {
    let mut scheduler = mixed(PoolRoutingMode::RoundRobin);
    assert_eq!(dispatch(&mut scheduler), "account");
    scheduler.candidates.get_mut("account").unwrap().health = CandidateHealth::ReauthRequired;
    assert_eq!(dispatch(&mut scheduler), "api-a");
    scheduler
        .candidates
        .get_mut("api-a")
        .unwrap()
        .cooldowns
        .insert("gpt-5".into(), 200);
    assert_eq!(dispatch(&mut scheduler), "api-b");
    scheduler.remove("account");
    assert_eq!(dispatch(&mut scheduler), "api-b");
    scheduler.clear_cooldown("api-a", "gpt-5");
    assert_eq!(dispatch(&mut scheduler), "api-a");
}

#[test]
fn saved_order_can_place_apis_before_accounts_without_type_gates() {
    let mut scheduler = mixed(PoolRoutingMode::RoundRobin);
    let mut policy = scheduler.pool_routing.clone().unwrap();
    policy.members.rotate_left(1);
    scheduler.set_pool_routing(policy).unwrap();
    assert_eq!(dispatch(&mut scheduler), "api-a");
    assert_eq!(
        select(&mut scheduler, &HashSet::from(["api-a".into()]))
            .unwrap()
            .candidate_id,
        "api-b"
    );
    assert_eq!(
        select(
            &mut scheduler,
            &HashSet::from(["api-a".into(), "api-b".into()])
        )
        .unwrap()
        .candidate_id,
        "account"
    );
}

#[test]
fn round_robin_cycles_saved_members_and_ignores_weights() {
    let mut scheduler = mixed(PoolRoutingMode::RoundRobin);
    let mut alias = candidate("api-a::chat");
    alias.source_id = "api-a".into();
    alias.protocol = WireApi::ChatCompletions;
    scheduler.upsert(alias);
    let mut policy = scheduler.pool_routing.clone().unwrap();
    policy
        .members
        .iter_mut()
        .find(|m| m.id == "api-b")
        .unwrap()
        .weight = 3;
    scheduler.set_pool_routing(policy).unwrap();
    let mut counts = BTreeMap::new();
    for _ in 0..100 {
        let id = dispatch(&mut scheduler);
        let member = super::super::members::member_key(&scheduler.candidates[&id]);
        *counts.entry(member).or_insert(0) += 1;
    }
    assert_eq!(counts["account:account"], 34);
    assert_eq!(counts["source:api-a"], 33);
    assert_eq!(counts["source:api-b"], 33);
}

#[test]
fn previews_do_not_advance_manual_cursor_and_hot_updates_keep_active_leases() {
    let mut scheduler = mixed(PoolRoutingMode::RoundRobin);
    for _ in 0..10 {
        assert_eq!(
            select(&mut scheduler, &HashSet::new())
                .unwrap()
                .candidate_id,
            "account"
        );
    }
    assert_eq!(dispatch(&mut scheduler), "account");
    assert_eq!(dispatch(&mut scheduler), "api-a");
    assert!(scheduler.reserve_for("api-a", "gpt-5", 100));
    let mut policy = scheduler.pool_routing.clone().unwrap();
    policy.mode = PoolRoutingMode::RoundRobin;
    policy.members.rotate_left(1);
    policy.members[0].max_concurrency = 1;
    scheduler.set_pool_routing(policy).unwrap();
    assert_eq!(scheduler.active_request_count("api-a"), 1);
    assert_eq!(dispatch(&mut scheduler), "api-b");
    assert!(scheduler.release_for("api-a", Some("gpt-5")));
    assert_eq!(dispatch(&mut scheduler), "account");
}

#[test]
fn member_capacity_covers_protocols_and_lanes_and_survives_removal() {
    let mut scheduler = mixed(PoolRoutingMode::RoundRobin);
    let mut alias = candidate("api-a::chat");
    alias.source_id = "api-a".into();
    alias.models.insert("gpt-image-2".into());
    scheduler.upsert(alias);
    let mut policy = scheduler.pool_routing.clone().unwrap();
    policy
        .members
        .iter_mut()
        .find(|m| m.id == "api-a")
        .unwrap()
        .max_concurrency = 1;
    scheduler.set_pool_routing(policy).unwrap();
    assert!(scheduler.reserve_image_for("api-a::chat", "gpt-image-2", 100));
    assert!(!scheduler.reserve_for("api-a", "gpt-5", 100));
    scheduler.remove("api-a::chat");
    assert!(!scheduler.reserve_for("api-a", "gpt-5", 100));
    assert!(scheduler.release_image_for("api-a::chat", Some("gpt-image-2")));
    assert!(scheduler.reserve_for("api-a", "gpt-5", 100));
}

#[test]
fn member_capacity_stays_reserved_until_release_after_settlement() {
    use crate::scheduler::rotation::{
        AttemptObservation, ExecutionObservation, HealthObservation, SharedRequestBudget,
    };

    let mut scheduler = mixed(PoolRoutingMode::RoundRobin);
    let mut alias = candidate("api-a::chat");
    alias.source_id = "api-a".into();
    alias.protocol = WireApi::ChatCompletions;
    scheduler.upsert(alias);
    let mut policy = scheduler.pool_routing.clone().unwrap();
    policy
        .members
        .iter_mut()
        .find(|m| m.id == "api-a")
        .unwrap()
        .max_concurrency = 1;
    scheduler.set_pool_routing(policy).unwrap();

    let budget = SharedRequestBudget::for_incoming_request(1);
    let reservation = scheduler
        .reserve_request_with_operation(
            "api-a::chat",
            "gpt-5",
            100,
            RotationOperation::Text,
            Some(budget.request_id()),
            None,
        )
        .unwrap();
    budget.with_budget(|budget| {
        scheduler
            .begin_rotation_dispatch(reservation, budget, 100, GenerationOnly)
            .unwrap();
        scheduler
            .settle_rotation(
                reservation,
                AttemptObservation {
                    execution: ExecutionObservation::committed(),
                    health: HealthObservation::Success,
                },
                budget,
                101,
            )
            .unwrap();
    });

    assert_eq!(scheduler.rotation.active_leases(), 0);
    assert_eq!(scheduler.active_request_count("api-a::chat"), 1);
    assert_eq!(scheduler.active_request_count("api-a"), 0);
    assert_eq!(
        scheduler.dispatch_count("api-a::chat", InFlightLane::Text),
        1
    );
    assert_eq!(scheduler.dispatch_count("api-a", InFlightLane::Text), 0);
    assert!(!scheduler.reserve_for("api-a", "gpt-5", 101));
    assert!(scheduler.reserve_for("api-b", "gpt-5", 101));
    assert!(scheduler.release_reservation(reservation));
    assert!(!scheduler.release_reservation(reservation));
    assert!(scheduler.reserve_for("api-a", "gpt-5", 101));
}

#[test]
fn ownership_overrides_rotation_but_soft_affinity_does_not_override_order() {
    let mut scheduler = mixed(PoolRoutingMode::RoundRobin);
    scheduler.bind_prompt_affinity("cache:prompt", "api-b", 100);
    scheduler.bind_response_affinity("response", "api-b", 100);
    let request = SelectionRequest {
        model: "gpt-5",
        allowed_protocols: &[WireApi::Responses],
        scope: &CandidateScope::default(),
        tried: &HashSet::new(),
        response_affinity_key: None,
        prompt_affinity_key: Some("cache:prompt"),
        now_ms: 100,
    };
    assert_eq!(scheduler.select(request).unwrap().candidate_id, "account");
    let request = SelectionRequest {
        model: "gpt-5",
        allowed_protocols: &[WireApi::Responses],
        scope: &CandidateScope::default(),
        tried: &HashSet::new(),
        response_affinity_key: Some("response"),
        prompt_affinity_key: None,
        now_ms: 100,
    };
    assert_eq!(scheduler.select(request).unwrap().candidate_id, "api-b");
    scheduler.candidates.get_mut("api-b").unwrap().enabled = false;
    assert!(
        scheduler
            .select(SelectionRequest {
                model: "gpt-5",
                allowed_protocols: &[WireApi::Responses],
                scope: &CandidateScope::default(),
                tried: &HashSet::new(),
                response_affinity_key: Some("response"),
                prompt_affinity_key: None,
                now_ms: 100,
            })
            .is_none()
    );
}

#[test]
fn smart_spreads_neutral_members_and_avoids_busy_and_exhausted_members() {
    let mut scheduler = account_peers(PoolRoutingMode::Automatic);
    let selected: BTreeSet<_> = (0..12).map(|_| dispatch(&mut scheduler)).collect();
    assert_eq!(selected.len(), 3);
    scheduler.candidates.get_mut("account").unwrap().quota = CandidateQuota::Exhausted;
    assert!(scheduler.reserve_for("api-a", "gpt-5", 100));
    assert_eq!(dispatch(&mut scheduler), "api-b");
}

#[test]
fn smart_selection_is_independent_of_saved_manual_order() {
    let sequence = |reverse: bool| {
        let mut scheduler = account_peers(PoolRoutingMode::Automatic);
        scheduler.upsert(oauth_candidate("api-c"));
        let mut policy = scheduler.migrated_pool_routing();
        if reverse {
            policy.members.reverse();
        }
        scheduler.set_pool_routing(policy).unwrap();
        (0..24)
            .map(|_| dispatch(&mut scheduler))
            .collect::<Vec<_>>()
    };
    let selected = sequence(false);
    assert_eq!(selected, sequence(true));
    for id in ["account", "api-a", "api-b", "api-c"] {
        assert_eq!(
            selected.iter().filter(|selected| *selected == id).count(),
            6
        );
    }
}

#[test]
fn smart_does_not_keep_preferring_quota_that_aged_without_a_refresh() {
    let mut scheduler = account_peers(PoolRoutingMode::Automatic);
    scheduler.set_quota_stale_after_ms(10);
    let account = scheduler.candidates.get_mut("account").unwrap();
    account.quota = CandidateQuota::Available(10_000);
    account.quota_updated_at_ms = Some(1);

    let selected: BTreeSet<_> = (0..12).map(|_| dispatch(&mut scheduler)).collect();
    assert_eq!(
        selected,
        BTreeSet::from(["account".into(), "api-a".into(), "api-b".into()])
    );
    // Aging removes a preference; it does not erase a confirmed quota limit.
    scheduler.candidates.get_mut("account").unwrap().quota = CandidateQuota::Exhausted;
    assert_ne!(dispatch(&mut scheduler), "account");
}

#[test]
fn automatic_quota_rebalances_prompt_cache_only_at_low_water() {
    for (warm_remaining, expected) in [(6_000, "api-b"), (1_001, "api-b"), (1_000, "account")] {
        let mut scheduler = account_peers(PoolRoutingMode::Automatic);
        for (id, remaining) in [
            ("account", 10_000),
            ("api-a", 8_000),
            ("api-b", warm_remaining),
        ] {
            let member = scheduler.candidates.get_mut(id).unwrap();
            member.quota = CandidateQuota::Available(remaining);
            member.quota_updated_at_ms = Some(100);
        }
        scheduler.bind_prompt_affinity("cache:prompt", "api-b", 100);
        for _ in 0..12 {
            assert_eq!(
                rotation::dispatch(&mut scheduler, 100, Some("cache:prompt")),
                expected
            );
        }
    }
}

#[test]
fn smart_cache_affinity_within_the_best_group_still_counts_toward_rotation() {
    let mut scheduler = account_peers(PoolRoutingMode::Automatic);
    scheduler.bind_prompt_affinity("cache:prompt", "api-b", 100);
    assert_eq!(
        rotation::dispatch(&mut scheduler, 100, Some("cache:prompt")),
        "api-b"
    );
    assert_eq!(dispatch(&mut scheduler), "account");
    assert_eq!(dispatch(&mut scheduler), "api-a");
}

#[test]
fn migration_matches_shared_inventory_order() {
    let scheduler = mixed(PoolRoutingMode::Automatic);
    let expected = crate::resolve_pool_routing(
        Some(&PoolRoutingPolicy::default()),
        vec![
            (PoolMemberKind::Source, "api-a".into(), 0, 1),
            (PoolMemberKind::Account, "account".into(), 0, 1),
            (PoolMemberKind::Source, "api-b".into(), 0, 1),
        ],
    );
    assert_eq!(scheduler.pool_routing, Some(expected));
    assert_eq!(
        PoolRoutingPolicy::default().mode,
        PoolRoutingMode::Automatic
    );
}
