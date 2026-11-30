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

pub(super) fn dispatch(scheduler: &mut PoolScheduler) -> String {
    rotation::dispatch(scheduler, 100, None)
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
                },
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
    let mut scheduler = mixed(PoolRoutingMode::Automatic);
    let selected: BTreeSet<_> = (0..12).map(|_| dispatch(&mut scheduler)).collect();
    assert_eq!(selected.len(), 3);
    scheduler.candidates.get_mut("account").unwrap().quota = CandidateQuota::Exhausted;
    assert!(scheduler.reserve_for("api-a", "gpt-5", 100));
    assert_eq!(dispatch(&mut scheduler), "api-b");
}

#[test]
fn smart_selection_is_independent_of_saved_manual_order() {
    let sequence = |reverse: bool| {
        let mut scheduler = mixed(PoolRoutingMode::Automatic);
        scheduler.upsert(candidate("api-c"));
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
    let mut scheduler = mixed(PoolRoutingMode::Automatic);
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
        let mut scheduler = mixed(PoolRoutingMode::Automatic);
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
    let mut scheduler = mixed(PoolRoutingMode::Automatic);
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
