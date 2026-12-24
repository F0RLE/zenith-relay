use super::super::members;
use super::policy::{dispatch, mixed};
use super::*;
use crate::PoolRoutingMode;

fn add_models(scheduler: &mut PoolScheduler, id: &str, models: &[&str]) {
    let mut member = scheduler.candidates[id].clone();
    member.models.extend(models.iter().map(|s| s.to_string()));
    scheduler.upsert(member);
}

fn next(order: &[CandidateRuntimeSnapshot]) -> Option<&str> {
    order
        .iter()
        .find(|candidate| candidate.next_for_new_request)
        .map(|candidate| candidate.candidate_id.as_str())
}

#[test]
fn indexed_model_lookup_preserves_case_insensitive_fallback() {
    let mut entry = candidate("synthetic-indexed-models");
    entry.models = ["gpt-example", "MiXeD", "mödél"].map(str::to_string).into();
    for model in ["gpt-example", "GPT-EXAMPLE", "MiXeD", "mixed", "mödél"] {
        assert!(entry.supports_model(model), "{model}");
    }
    for model in ["missing", "gpt-example-extra", "MÖDÉL"] {
        assert!(!entry.supports_model(model), "{model}");
    }
}

// Reference the eager admission strategy, independent of the lazy preview loop.
fn eager_preview(mut scheduler: PoolScheduler, now_ms: u64) -> Vec<String> {
    let scope = CandidateScope::default();
    let models = crate::ModelRules::default();
    let protocols = WireApi::ALL_NATIVE;
    scheduler.sync_all_rotation_candidates();
    let routes = scheduler
        .candidates
        .values()
        .flat_map(|candidate| {
            candidate.models.iter().filter_map(|model| {
                (!crate::runtime::is_image_model_id(model)
                    && models.allows(model)
                    && candidate.is_configured(model, &protocols, &scope))
                .then_some((crate::model_id_key(model), candidate.protocol))
            })
        })
        .collect::<BTreeSet<_>>();
    let mut requests = Vec::new();
    for (model, protocol) in &routes {
        let Some(mut request) = scheduler.prepare_rotation_request(
            &SelectionRequest {
                model,
                allowed_protocols: &[*protocol],
                scope: &scope,
                tried: &HashSet::new(),
                response_affinity_key: None,
                prompt_affinity_key: None,
                now_ms,
            }
            .into(),
            RotationOperation::Text,
        ) else {
            return Vec::new();
        };
        if let Some(allowed) = &mut request.allowed_candidates {
            allowed
                .retain(|id| scheduler.lane_allows(&scheduler.candidates[id], InFlightLane::Text));
        }
        requests.push(request);
    }
    let mut order = Vec::new();
    loop {
        let picks = requests
            .iter()
            .map(|request| scheduler.rotation.select(request, now_ms))
            .collect::<Option<Vec<_>>>();
        let Some(picks) = picks else { return order };
        let Some(first) = picks.first() else {
            return order;
        };
        let member = members::member_key(&scheduler.candidates[&first.candidate_id]);
        if picks
            .iter()
            .any(|pick| members::member_key(&scheduler.candidates[&pick.candidate_id]) != member)
        {
            return order;
        }
        order.push(first.candidate_id.clone());
        for request in &mut requests {
            if let Some(allowed) = &mut request.allowed_candidates {
                allowed.retain(|id| members::member_key(&scheduler.candidates[id]) != member);
            }
        }
    }
}

#[test]
fn full_order_matches_eager_on_large_equal_and_changing_groups() {
    for mode in [
        PoolRoutingMode::Automatic,
        PoolRoutingMode::WeightedRoundRobin,
        PoolRoutingMode::RoundRobin,
    ] {
        let mut pool = PoolScheduler::new();
        for n in 0..80 {
            let mut account = oauth_candidate(&format!("member-{n:03}"));
            if n != 0 {
                account.quota = CandidateQuota::Available(8_000);
                account.quota_updated_at_ms = Some(100);
            }
            pool.upsert(account);
        }
        let mut routing = pool.migrated_pool_routing();
        routing.mode = mode;
        pool.set_pool_routing(routing.clone()).unwrap();
        for step in 0..6 {
            match step {
                1 => {
                    dispatch(&mut pool);
                }
                2 => {
                    for n in 0..9 {
                        assert!(pool.reserve_for(&format!("member-{n:03}"), "gpt-5", 100));
                    }
                }
                3 => {
                    for (n, member) in routing.members.iter_mut().enumerate() {
                        member.weight = 1 + (n % 5) as u32;
                    }
                    pool.set_pool_routing(routing.clone()).unwrap();
                    for _ in 0..23 {
                        dispatch(&mut pool);
                    }
                }
                4 => {
                    for n in 1..40 {
                        pool.candidates
                            .get_mut(&format!("member-{n:03}"))
                            .unwrap()
                            .quota = CandidateQuota::Available(100 + n * 120);
                    }
                }
                5 => {
                    for n in 0..80 {
                        add_models(&mut pool, &format!("member-{n:03}"), &["other"]);
                    }
                    pool.set_cooldown("member-055", "other", 201);
                }
                _ => {}
            }
            let expected = eager_preview(pool.clone(), 100);
            let mut ranked = pool.runtime_order(100);
            ranked.retain(|row| row.selection_rank.is_some());
            ranked.sort_by_key(|row| row.selection_rank);
            let ids = ranked
                .into_iter()
                .map(|row| row.candidate_id)
                .collect::<Vec<_>>();
            assert_eq!(ids, expected, "{mode:?} step {step}");
        }
    }
}

#[test]
fn status_only_matches_every_operational_field_without_previewing_a_turn() {
    let mut pool = mixed(PoolRoutingMode::WeightedRoundRobin);
    add_models(&mut pool, "account", &["hidden"]);
    pool.set_cooldown("account", "hidden", 600);
    pool.candidates.get_mut("api-b").unwrap().quota = CandidateQuota::Exhausted;
    let scope = CandidateScope::default();
    let allows = |model: &str| model != "hidden";
    for busy in [false, true] {
        if busy {
            assert!(pool.reserve_for("account", "gpt-5", 100));
            add_models(&mut pool, "account", &["other"]);
            pool.set_cooldown("account", "other", 500);
            let mut alias = candidate("api-a::chat");
            alias.source_id = "api-a".into();
            alias.protocol = WireApi::ChatCompletions;
            pool.upsert(alias);
        }
        let mut ordered =
            pool.clone()
                .into_runtime_order(&scope, allows, &WireApi::ALL_NATIVE, 100);
        assert_eq!(ordered.iter().any(|row| row.next_for_new_request), !busy);
        for row in &mut ordered {
            row.next_for_new_request = false;
            row.selection_rank = None;
            row.display_rank = 0;
        }
        ordered.sort_by(|a, b| a.candidate_id.cmp(&b.candidate_id));
        let statuses =
            pool.clone()
                .into_runtime_statuses(&scope, allows, &WireApi::ALL_NATIVE, 100);
        assert_eq!(statuses, ordered);
    }
}

#[test]
fn lazy_preview_matches_eager_admission_across_modes_and_live_state_changes() {
    for mode in [
        PoolRoutingMode::Automatic,
        PoolRoutingMode::SubscriptionExpiry,
        PoolRoutingMode::RoundRobin,
        PoolRoutingMode::WeightedRoundRobin,
        PoolRoutingMode::Failover,
    ] {
        for change in 0..7 {
            let mut scheduler = mixed(mode);
            for id in ["account", "api-a", "api-b"] {
                add_models(&mut scheduler, id, &["model-b", "model-c"]);
            }
            match change {
                1 => {
                    add_models(&mut scheduler, "api-b", &["model-d"]);
                }
                2 => {
                    scheduler
                        .candidates
                        .get_mut("api-a")
                        .unwrap()
                        .cooldowns
                        .insert("model-b".into(), 200);
                }
                3 => {
                    scheduler.candidates.get_mut("account").unwrap().draining = true;
                }
                4 => {
                    scheduler.candidates.get_mut("account").unwrap().quota =
                        CandidateQuota::Exhausted;
                }
                5 => {
                    let mut alias = candidate("api-a::chat");
                    alias.source_id = "api-a".into();
                    alias.protocol = WireApi::ChatCompletions;
                    scheduler.upsert(alias);
                }
                6 => {
                    scheduler.remove("api-b");
                }
                _ => {}
            }
            for now_ms in [100, 201] {
                let expected = eager_preview(scheduler.clone(), now_ms);
                let snapshots = scheduler.runtime_order(now_ms);
                assert_eq!(
                    next(&snapshots),
                    expected.first().map(String::as_str),
                    "{mode:?} change={change}"
                );
                for snapshot in snapshots {
                    let member = members::member_key(&scheduler.candidates[&snapshot.candidate_id]);
                    let rank = expected
                        .iter()
                        .position(|id| members::member_key(&scheduler.candidates[id]) == member);
                    assert_eq!(snapshot.selection_rank, rank, "{mode:?} change={change}");
                }
            }
        }
    }
}

#[test]
#[ignore = "synthetic routing preview timing; no network or real accounts"]
fn measure_large_routing_preview() {
    let mut scheduler = PoolScheduler::new();
    for source in 0..3 {
        let mut entry = candidate(&format!("synthetic-source-{source}"));
        entry.models = (0..200)
            .map(|model| format!("gpt-synthetic-{source}-{model}"))
            .collect();
        entry.model_protocols = entry
            .models
            .iter()
            .map(|model| (model.clone(), WireApi::ALL_NATIVE.into_iter().collect()))
            .collect();
        scheduler.upsert(entry);
    }
    for index in 0..19 {
        let mut entry = oauth_candidate(&format!("synthetic-account-{index}"));
        entry.models = (0..7)
            .map(|model| format!("gpt-synthetic-0-{model}"))
            .collect();
        scheduler.upsert(entry);
    }
    for phase in ["cold", "warm"] {
        let started = std::time::Instant::now();
        let order = scheduler.runtime_order(100);
        println!(
            "routing_preview phase={phase} members={} elapsed_ms={:.2}",
            order.len(),
            started.elapsed().as_secs_f64() * 1_000.0
        );
        assert_eq!(order.len(), 22);
        assert!(order.iter().all(|member| member.available));
        assert!(order.iter().all(|member| !member.next_for_new_request));
    }
}

#[test]
fn one_sync_preview_matches_per_route_sync_after_member_changes() {
    let mut scheduler = mixed(PoolRoutingMode::Failover);
    for id in ["account", "api-a", "api-b"] {
        add_models(&mut scheduler, id, &["model-b", "model-c"]);
    }
    scheduler
        .candidates
        .get_mut("api-a")
        .unwrap()
        .cooldowns
        .insert("model-b".into(), 200);
    scheduler.candidates.get_mut("api-b").unwrap().draining = true;
    scheduler.candidates.get_mut("account").unwrap().quota = CandidateQuota::Exhausted;
    let mut synced = scheduler.clone();
    synced.sync_all_rotation_candidates();
    for model in ["gpt-5", "model-b", "model-c"] {
        let scope = CandidateScope::default();
        let tried = HashSet::new();
        let query = SelectionQuery::from(SelectionRequest {
            model,
            allowed_protocols: &[WireApi::Responses],
            scope: &scope,
            tried: &tried,
            response_affinity_key: None,
            prompt_affinity_key: None,
            now_ms: 100,
        });
        let expected = scheduler
            .prepare_rotation_request(&query, RotationOperation::Text)
            .unwrap();
        let actual = synced
            .rotation_request_from_synced_state(&query, RotationOperation::Text)
            .unwrap();
        assert_eq!(actual.allowed_candidates, expected.allowed_candidates);
        assert_eq!(
            synced
                .rotation
                .select(&actual, 100)
                .map(|pick| pick.candidate_id),
            scheduler
                .rotation
                .select(&expected, 100)
                .map(|pick| pick.candidate_id)
        );
    }
}

#[test]
fn preview_matches_dispatch_in_every_mode_without_advancing_rotation() {
    for mode in [
        PoolRoutingMode::Automatic,
        PoolRoutingMode::SubscriptionExpiry,
        PoolRoutingMode::RoundRobin,
        PoolRoutingMode::WeightedRoundRobin,
        PoolRoutingMode::Failover,
    ] {
        let mut scheduler = mixed(mode);
        for _ in 0..24 {
            let selected = select(&mut scheduler, &HashSet::new()).unwrap();
            for _ in 0..3 {
                assert_eq!(
                    next(&scheduler.runtime_order(100)),
                    Some(selected.candidate_id.as_str())
                );
            }
            assert_eq!(dispatch(&mut scheduler), selected.candidate_id);
        }
    }
}

#[test]
fn display_preference_matches_fallback_selection_in_every_mode() {
    for mode in [
        PoolRoutingMode::Automatic,
        PoolRoutingMode::SubscriptionExpiry,
        PoolRoutingMode::RoundRobin,
        PoolRoutingMode::WeightedRoundRobin,
        PoolRoutingMode::Failover,
    ] {
        let mut scheduler = mixed(mode);
        let mut policy = scheduler.pool_routing.clone().unwrap();
        policy.members[1].weight = 3;
        scheduler.set_pool_routing(policy).unwrap();
        for _ in 0..12 {
            let snapshots = scheduler.runtime_order(100);
            assert_eq!(snapshots, scheduler.runtime_order(100));
            let mut ranked = snapshots
                .iter()
                .filter(|candidate| candidate.selection_rank.is_some())
                .collect::<Vec<_>>();
            ranked.sort_by_key(|candidate| candidate.selection_rank);
            let automatic = mode == PoolRoutingMode::Automatic;
            assert_eq!(ranked.len(), if automatic { 1 } else { 3 });
            if automatic {
                assert_eq!(ranked[0].candidate_id, "account");
            }
            let mut tried = HashSet::new();
            for (rank, candidate) in ranked.iter().enumerate() {
                assert_eq!(candidate.selection_rank, Some(rank));
                let selected = select(&mut scheduler, &tried).unwrap();
                assert_eq!(candidate.candidate_id, selected.candidate_id);
                tried.insert(selected.candidate_id);
            }
            assert_eq!(dispatch(&mut scheduler), ranked[0].candidate_id);
        }
    }
}

#[test]
fn display_preference_wraps_from_the_live_round_robin_cursor() {
    let mut scheduler = mixed(PoolRoutingMode::RoundRobin);
    assert_eq!(dispatch(&mut scheduler), "account");
    let mut snapshots = scheduler.runtime_order(100);
    snapshots.sort_by_key(|candidate| candidate.selection_rank);
    assert_eq!(
        snapshots
            .iter()
            .map(|candidate| candidate.candidate_id.as_str())
            .collect::<Vec<_>>(),
        ["api-a", "api-b", "account"]
    );
}

#[test]
fn display_preference_covers_a_large_pool_without_advancing_it() {
    let mut scheduler = PoolScheduler::new();
    for index in 0..64 {
        let mut account = oauth_candidate(&format!("account-{index:03}"));
        account.models.extend(["model-b".into(), "model-c".into()]);
        scheduler.upsert(account);
    }
    let started = std::time::Instant::now();
    let snapshots = scheduler.runtime_order(100);
    let elapsed = started.elapsed();
    assert_eq!(snapshots, scheduler.runtime_order(100));
    assert_eq!(
        snapshots
            .iter()
            .filter_map(|candidate| candidate.selection_rank)
            .collect::<BTreeSet<_>>(),
        (0..64).collect()
    );
    eprintln!("64-member, 3-model read-only preference: {elapsed:?}");
}

#[test]
fn display_preference_omits_blocked_members_and_stops_at_ambiguous_fallbacks() {
    let mut scheduler = mixed(PoolRoutingMode::Failover);
    scheduler.candidates.get_mut("account").unwrap().draining = true;
    scheduler
        .candidates
        .get_mut("api-a")
        .unwrap()
        .cooldowns
        .insert("gpt-5".into(), 200);
    let snapshots = scheduler.runtime_order(100);
    assert_eq!(
        snapshots
            .iter()
            .filter(|candidate| candidate.selection_rank.is_some())
            .map(|candidate| candidate.candidate_id.as_str())
            .collect::<Vec<_>>(),
        ["api-b"]
    );

    let mut scheduler = mixed(PoolRoutingMode::Failover);
    for id in ["account", "api-b"] {
        add_models(&mut scheduler, id, &["other-model"]);
    }
    let snapshots = scheduler.runtime_order(100);
    assert_eq!(next(&snapshots), Some("account"));
    assert_eq!(
        snapshots
            .iter()
            .filter(|candidate| candidate.selection_rank.is_some())
            .count(),
        1
    );
}

#[test]
fn preview_keeps_a_busy_primary_until_its_member_capacity_is_full() {
    let mut scheduler = mixed(PoolRoutingMode::RoundRobin);
    let lease = scheduler
        .reserve_request("account", "gpt-5", 100, false)
        .unwrap();
    assert_eq!(next(&scheduler.runtime_order(100)), Some("account"));
    let mut policy = scheduler.pool_routing.clone().unwrap();
    policy.members[0].max_concurrency = 1;
    scheduler.set_pool_routing(policy).unwrap();
    assert_eq!(next(&scheduler.runtime_order(100)), Some("api-a"));
    assert!(
        scheduler
            .runtime_order(100)
            .iter()
            .find(|candidate| candidate.candidate_id == "account")
            .unwrap()
            .capacity_wait
    );
    scheduler.release_reservation(lease);
    assert_eq!(next(&scheduler.runtime_order(100)), Some("account"));
    assert!(
        !scheduler
            .runtime_order(100)
            .iter()
            .find(|candidate| candidate.candidate_id == "account")
            .unwrap()
            .capacity_wait
    );
}

#[test]
fn preview_does_not_guess_a_single_candidate_for_different_model_routes() {
    let mut scheduler = mixed(PoolRoutingMode::RoundRobin);
    add_models(&mut scheduler, "api-b", &["other-model"]);
    assert!(next(&scheduler.runtime_order(100)).is_none());
    assert!(
        scheduler
            .runtime_order(100)
            .iter()
            .all(|candidate| candidate.selection_rank.is_none())
    );
    let rules = crate::ModelRules {
        allowed: BTreeSet::from(["gpt-5".into()]),
        ..Default::default()
    };
    let scope = CandidateScope {
        source_ids: Some(BTreeSet::from(["api-a".into()])),
        ..Default::default()
    };
    assert_eq!(
        next(&scheduler.runtime_order_for(&scope, &rules, &[WireApi::Responses], 100)),
        Some("api-a")
    );
}

#[test]
fn preview_agrees_across_bindings_of_the_same_member_but_not_other_providers() {
    let mut scheduler = mixed(PoolRoutingMode::RoundRobin);
    scheduler.remove("account");
    let mut chat = candidate("api-a::chat");
    chat.source_id = "api-a".into();
    chat.protocol = WireApi::ChatCompletions;
    scheduler.upsert(chat.clone());
    assert_eq!(next(&scheduler.runtime_order(100)), Some("api-a"));
    let snapshots = scheduler.runtime_order(100);
    for id in ["api-a", "api-a::chat"] {
        assert_eq!(
            snapshots
                .iter()
                .find(|candidate| candidate.candidate_id == id)
                .unwrap()
                .selection_rank,
            Some(0)
        );
    }
    chat.source_id = "api-b".into();
    scheduler.upsert(chat);
    assert!(next(&scheduler.runtime_order(100)).is_none());
}
