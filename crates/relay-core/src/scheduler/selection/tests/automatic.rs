use super::policy::account_peers;
use super::*;
use crate::PoolRoutingMode;

#[test]
fn losing_a_reading_preserves_every_equal_turn_and_preview_rank() {
    for make in [oauth_candidate, candidate] {
        let mut baseline = PoolScheduler::new();
        for id in ["a", "b", "c", "d"] {
            let mut member = make(id);
            member.models.insert("other".into());
            member.quota = CandidateQuota::Available(8_000);
            member.quota_updated_at_ms = Some(100);
            baseline.upsert(member);
        }
        let mut policy = baseline.migrated_pool_routing();
        policy.members.reverse();
        baseline.set_pool_routing(policy).unwrap();
        let ranks = |pool: &PoolScheduler| {
            pool.runtime_order(100)
                .into_iter()
                .map(|row| {
                    (
                        row.candidate_id,
                        row.selection_rank,
                        row.next_for_new_request,
                    )
                })
                .collect::<Vec<_>>()
        };
        let expected = ranks(&baseline);
        assert_eq!(expected[0], ("a".into(), Some(0), true));
        assert_eq!(expected[3].1, Some(3));
        for id in ["a", "b", "d"] {
            for quota in [CandidateQuota::Unknown, CandidateQuota::Stale] {
                let mut pool = baseline.clone();
                assert!(pool.update_candidate_quota_at(
                    id,
                    crate::CandidateQuotaState {
                        quota,
                        ..Default::default()
                    }
                ));
                assert_eq!(ranks(&pool), expected, "{id} {quota:?}");
                let mut control = baseline.clone();
                for _ in 0..12 {
                    assert_eq!(
                        rotation::dispatch(&mut pool, 100, None),
                        rotation::dispatch(&mut control, 100, None)
                    );
                }
            }
        }
    }
}

fn reference_quota_scheduler() -> PoolScheduler {
    let mut scheduler = account_peers(PoolRoutingMode::Automatic);
    let member = scheduler.candidates.get_mut("api-a").unwrap();
    member.quota = CandidateQuota::Available(1_200);
    member.quota_updated_at_ms = Some(100);
    scheduler.set_account_scheduling_resources(AccountSchedulingResources {
        quota_references: BTreeMap::from([(
            "account".into(),
            crate::CandidateQuotaReference {
                source_account_id: "linked-bps".into(),
                remaining_basis_points: 9_700,
                observed_at_ms: 100,
                valid_until_ms: Some(1_000),
                block_when_exhausted: false,
                expected_reset_at_ms: None,
            },
        )]),
        ..Default::default()
    });
    scheduler
}

fn assert_neutral_turns(pool: &mut PoolScheduler) {
    let mut control = pool.clone();
    control.set_account_scheduling_resources(AccountSchedulingResources::default());
    assert!(control.update_candidate_quota_at("account", Default::default()));
    let order = pool.runtime_order(100);
    let account = order
        .iter()
        .find(|row| row.candidate_id == "account")
        .unwrap();
    let evidence = account.resource_headroom.as_ref().unwrap();
    assert!(account.available && !account.linked_quota_wait);
    assert_eq!(evidence.quota_remaining_basis_points, None);
    assert_eq!(evidence.provider_credits_micro_units, None);
    assert!(!evidence.provider_credits_unlimited);
    let mut counts = BTreeMap::new();
    for _ in 0..12 {
        let actual = rotation::dispatch(pool, 100, None);
        assert_eq!(actual, rotation::dispatch(&mut control, 100, None));
        *counts.entry(actual).or_insert(0) += 1;
    }
    assert_eq!(counts.len(), 3);
    assert!(counts.values().all(|&n| n == 4), "{counts:?}");
}

fn update_linked_reference(
    scheduler: &mut PoolScheduler,
    update: impl FnOnce(&mut crate::CandidateQuotaReference),
) {
    let mut resources = scheduler.account_resources.clone();
    update(resources.quota_references.get_mut("account").unwrap());
    scheduler.set_account_scheduling_resources(resources);
}

fn exhaust_linked_bps(scheduler: &mut PoolScheduler) {
    update_linked_reference(scheduler, |reference| {
        reference.block_when_exhausted = true;
        reference.remaining_basis_points = 0;
    });
}

#[test]
fn automatic_ranks_linked_quota_without_changing_own_capacity() {
    let mut scheduler = reference_quota_scheduler();
    assert_eq!(rotation::dispatch(&mut scheduler, 100, None), "account");
    assert_eq!(
        scheduler.candidates["account"].quota,
        CandidateQuota::Unknown
    );
    assert_eq!(scheduler.candidates["account"].quota_updated_at_ms, None);
    scheduler.set_account_scheduling_resources(AccountSchedulingResources::default());
    // The other unmeasured member earned its turn during the first dispatch.
    assert_eq!(rotation::dispatch(&mut scheduler, 100, None), "api-b");
    assert_eq!(rotation::dispatch(&mut scheduler, 100, None), "api-a");
}

#[test]
fn prompt_owner_survives_a_lost_linked_quota_observation() {
    let mut scheduler = reference_quota_scheduler();
    scheduler.bind_prompt_affinity("synthetic-chat", "account", 100);
    scheduler.set_account_scheduling_resources(AccountSchedulingResources::default());
    assert_eq!(
        rotation::dispatch(&mut scheduler, 100, Some("synthetic-chat")),
        "account"
    );
    assert_neutral_turns(&mut scheduler);
}

#[test]
fn a_linked_zero_preserves_or_moves_the_durable_siwc_owner_at_the_admission_margin() {
    for (remaining, moves) in [(100, false), (999, false), (1_000, true)] {
        let mut scheduler = reference_quota_scheduler();
        update_linked_reference(&mut scheduler, |reference| {
            reference.remaining_basis_points = 0
        });
        scheduler.candidates.get_mut("api-a").unwrap().quota = CandidateQuota::Available(remaining);
        scheduler.bind_prompt_affinity("chat", "account", 100);
        assert_eq!(
            rotation::dispatch(&mut scheduler, 100, Some("chat")),
            if moves { "api-a" } else { "account" }
        );
        assert_eq!(
            scheduler.bind_prompt_affinity_sticky("chat", "api-a", 101),
            moves
        );
        assert_eq!(
            scheduler.prompt_affinity.get("chat", 101),
            Some(if moves { "api-a" } else { "account" })
        );
    }
}

#[test]
fn reference_quota_never_overrides_own_observation_or_auth() {
    for quota in [
        CandidateQuota::Available(100),
        CandidateQuota::Available(0),
        CandidateQuota::Exhausted,
        CandidateQuota::Stale,
    ] {
        let mut scheduler = reference_quota_scheduler();
        exhaust_linked_bps(&mut scheduler);
        let member = scheduler.candidates.get_mut("account").unwrap();
        member.quota = quota;
        member.quota_updated_at_ms = Some(100);
        let order = scheduler.runtime_order(100);
        let account = order
            .iter()
            .find(|candidate| candidate.candidate_id == "account")
            .unwrap();
        assert!(!account.linked_quota_wait, "{quota:?}");
        if quota == CandidateQuota::Stale {
            assert_neutral_turns(&mut scheduler);
            continue;
        }
        assert_eq!(account.available, quota == CandidateQuota::Available(100));
        assert_eq!(
            rotation::dispatch(&mut scheduler, 100, None),
            "api-a",
            "{quota:?}"
        );
    }
    let mut scheduler = reference_quota_scheduler();
    exhaust_linked_bps(&mut scheduler);
    scheduler.candidates.get_mut("account").unwrap().health = CandidateHealth::ReauthRequired;
    let order = scheduler.runtime_order(100);
    let account = order
        .iter()
        .find(|candidate| candidate.candidate_id == "account")
        .unwrap();
    assert!(!account.available && !account.quota_wait && !account.linked_quota_wait);
    assert_eq!(rotation::dispatch(&mut scheduler, 100, None), "api-a");
}

#[test]
fn reference_quota_expires_and_rejects_future_zero_or_invalid_observations() {
    for (remaining, observed, deadline) in [
        (0, 100, 1_000),
        (10_001, 100, 1_000),
        (9_700, 101, 1_000),
        (9_700, 100, 100),
        (9_700, 1, 1_000),
    ] {
        let mut scheduler = reference_quota_scheduler();
        scheduler.set_quota_stale_after_ms(50);
        update_linked_reference(&mut scheduler, |reference| {
            reference.remaining_basis_points = remaining;
            reference.observed_at_ms = observed;
            reference.valid_until_ms = Some(deadline);
        });
        if remaining == 0 {
            // A valid linked zero can affect ranking without blocking execution.
            assert_eq!(rotation::dispatch(&mut scheduler, 100, None), "api-a");
        } else {
            assert_neutral_turns(&mut scheduler);
        }
    }
}

#[test]
fn reference_quota_zero_is_not_an_execution_block_and_removal_clears_reference() {
    let mut scheduler = reference_quota_scheduler();
    update_linked_reference(&mut scheduler, |reference| {
        reference.remaining_basis_points = 0
    });
    scheduler.remove("api-a");
    scheduler.remove("api-b");
    assert_eq!(rotation::dispatch(&mut scheduler, 100, None), "account");
    scheduler.remove("account");
    scheduler.upsert(oauth_candidate("account"));
    assert!(scheduler.account_resources.quota_references.is_empty());
}

#[test]
fn linked_bps_exhaustion_excludes_siwc_without_reassigning_an_opaque_owner() {
    for mode in [
        PoolRoutingMode::Automatic,
        PoolRoutingMode::SubscriptionExpiry,
        PoolRoutingMode::WeightedRoundRobin,
        PoolRoutingMode::Failover,
        PoolRoutingMode::RoundRobin,
    ] {
        let mut scheduler = reference_quota_scheduler();
        let mut policy = scheduler.pool_routing.clone().unwrap();
        policy.mode = mode;
        scheduler.set_pool_routing(policy).unwrap();
        exhaust_linked_bps(&mut scheduler);
        scheduler.bind_response_affinity("opaque", "account", 100);
        let scope = CandidateScope::default();
        let tried = HashSet::new();
        let request = |now_ms| SelectionRequest {
            model: "gpt-5",
            allowed_protocols: &[WireApi::Responses],
            scope: &scope,
            tried: &tried,
            response_affinity_key: Some("opaque"),
            prompt_affinity_key: None,
            now_ms,
        };
        let order = scheduler.runtime_order(100);
        let account = order
            .iter()
            .find(|candidate| candidate.candidate_id == "account")
            .unwrap();
        assert!(!account.available && account.quota_wait && account.linked_quota_wait);
        assert!(!account.next_for_new_request);
        assert_ne!(rotation::dispatch(&mut scheduler, 100, None), "account");
        assert!(scheduler.select(request(100)).is_none());
        assert_eq!(scheduler.earliest_retry_at(request(100)), Some(1_000));
        assert_eq!(
            scheduler.select(request(1_000)).unwrap().candidate_id,
            "account"
        );
        assert_eq!(
            scheduler.candidates["account"].quota,
            CandidateQuota::Unknown
        );
    }
}

#[test]
fn linked_bps_recovery_is_not_the_next_observation_recheck() {
    let mut scheduler = reference_quota_scheduler();
    exhaust_linked_bps(&mut scheduler);
    let snapshot = |scheduler: &PoolScheduler| {
        scheduler
            .runtime_order(100)
            .into_iter()
            .find(|candidate| candidate.candidate_id == "account")
            .unwrap()
    };
    let without_reset = snapshot(&scheduler);
    assert_eq!(without_reset.next_retry_at_ms, Some(1_000));
    assert_eq!(without_reset.recovery_at_ms, None);

    update_linked_reference(&mut scheduler, |reference| {
        reference.expected_reset_at_ms = Some(10_000);
    });
    let linked = snapshot(&scheduler);
    assert_eq!(linked.next_retry_at_ms, Some(1_000));
    assert_eq!(linked.recovery_at_ms, Some(10_000));
    assert!(!linked.next_for_new_request);

    assert!(scheduler.set_cooldown("account", "*", 20_000));
    let limited = snapshot(&scheduler);
    assert_eq!(limited.next_retry_at_ms, Some(20_000));
    assert_eq!(limited.recovery_at_ms, Some(20_000));

    update_linked_reference(&mut scheduler, |reference| {
        reference.expected_reset_at_ms = None;
    });
    assert_eq!(snapshot(&scheduler).recovery_at_ms, None);
}

#[test]
fn linked_bps_exhaustion_rechecks_reserved_dispatch_and_clears_on_invalidation() {
    use crate::scheduler::rotation::{DispatchStartError, SharedRequestBudget};

    let mut scheduler = reference_quota_scheduler();
    let budget = SharedRequestBudget::for_incoming_request(1);
    let reservation = scheduler
        .reserve_request_with_operation(
            "account",
            "gpt-5",
            100,
            RotationOperation::Text,
            Some(budget.request_id()),
            None,
        )
        .unwrap();
    exhaust_linked_bps(&mut scheduler);
    budget.with_budget(|budget| {
        assert_eq!(
            scheduler.begin_rotation_dispatch(reservation, budget, 101, GenerationOnly),
            Err(DispatchStartError::CandidateChanged)
        );
        assert_eq!(budget.dispatches(), 0);
        assert!(scheduler.invalidate_quota_reference_source("linked-bps"));
        assert!(
            scheduler
                .begin_rotation_dispatch(reservation, budget, 102, GenerationOnly)
                .is_ok()
        );
    });
}

#[test]
fn reference_source_invalidation_removes_ranking_without_blocking_siwc() {
    let mut scheduler = reference_quota_scheduler();
    assert_eq!(rotation::dispatch(&mut scheduler, 100, None), "account");
    assert!(scheduler.invalidate_quota_reference_source("linked-bps"));
    assert!(!scheduler.invalidate_quota_reference_source("linked-bps"));
    assert_eq!(rotation::dispatch(&mut scheduler, 100, None), "api-b");
    assert_eq!(rotation::dispatch(&mut scheduler, 100, None), "api-a");
    scheduler.remove("api-a");
    scheduler.remove("api-b");
    assert_eq!(rotation::dispatch(&mut scheduler, 100, None), "account");
}

#[test]
fn removing_an_inactive_reference_source_clears_its_ranking() {
    let mut scheduler = reference_quota_scheduler();
    assert!(scheduler.remove("linked-bps").is_none());
    assert!(scheduler.account_resources.quota_references.is_empty());
    assert_neutral_turns(&mut scheduler);
}

#[test]
fn automatic_uses_the_largest_known_quota_before_credits_or_recency() {
    let mut scheduler = account_peers(PoolRoutingMode::Automatic);
    for (id, quota, credits, reset, priority) in [
        ("account", 1, 1, 900, -1_000),
        ("api-a", 9_999, 100_000, 100, 1_000),
        ("api-b", 500, 10, 500, 10),
    ] {
        let member = scheduler.candidates.get_mut(id).unwrap();
        member.quota = CandidateQuota::Available(quota);
        member.quota_updated_at_ms = Some(100);
        member.provider_credits_micro_units = Some(credits);
        member.provider_credits_observed_at_ms = Some(100);
        member.quota_reset_at_ms = Some(reset);
        member.last_used_at = Some(reset);
        member.priority = priority;
    }
    for _ in 0..12 {
        assert_eq!(rotation::dispatch(&mut scheduler, 100, None), "api-a");
    }
}

#[test]
fn automatic_uses_fresh_provider_credits_only_when_no_quota_ranks() {
    let mut scheduler = account_peers(PoolRoutingMode::Automatic);
    for (id, credits) in [
        ("account", 1_000_000_000_u64),
        ("api-a", 500_000_000),
        ("api-b", 250_000_000),
    ] {
        let member = scheduler.candidates.get_mut(id).unwrap();
        member.quota = CandidateQuota::CreditFallback;
        member.provider_credits_micro_units = Some(credits);
        member.provider_credits_observed_at_ms = Some(100);
        member.quota_updated_at_ms = Some(100);
    }
    assert_eq!(
        select(&mut scheduler, &HashSet::new())
            .unwrap()
            .candidate_id,
        "account"
    );

    scheduler.candidates.get_mut("account").unwrap().quota = CandidateQuota::Available(1);
    assert_eq!(
        select(&mut scheduler, &HashSet::new())
            .unwrap()
            .candidate_id,
        "account"
    );
}

#[test]
fn session_affinity_switches_only_when_another_balance_leads_by_fifteen_credits() {
    let mut scheduler = account_peers(PoolRoutingMode::Automatic);
    for (id, credits) in [
        ("account", 1_000_000_000_u64),
        ("api-a", 500_000_000),
        ("api-b", 250_000_000),
    ] {
        let member = scheduler.candidates.get_mut(id).unwrap();
        member.quota = CandidateQuota::CreditFallback;
        member.provider_credits_micro_units = Some(credits);
        member.provider_credits_observed_at_ms = Some(100);
        member.quota_updated_at_ms = Some(100);
    }
    scheduler.bind_prompt_affinity("session:chat", "account", 100);
    let select_session = |scheduler: &mut PoolScheduler| {
        scheduler
            .select(SelectionRequest {
                model: "gpt-5",
                allowed_protocols: &[WireApi::Responses, WireApi::ChatCompletions],
                scope: &CandidateScope::default(),
                tried: &HashSet::new(),
                response_affinity_key: None,
                prompt_affinity_key: Some("session:chat"),
                now_ms: 100,
            })
            .unwrap()
    };

    scheduler
        .candidates
        .get_mut("account")
        .unwrap()
        .provider_credits_micro_units = Some(514_000_000);
    assert_eq!(select_session(&mut scheduler).candidate_id, "account");

    scheduler
        .candidates
        .get_mut("account")
        .unwrap()
        .provider_credits_micro_units = Some(485_000_000);
    let selected = select_session(&mut scheduler);
    assert_eq!(selected.candidate_id, "api-a");
    assert_eq!(
        selected.diagnostics.reason,
        SelectionReason::ProviderCredits
    );
}

#[test]
fn stale_provider_credits_do_not_rank_automatic_candidates() {
    let mut scheduler = account_peers(PoolRoutingMode::Automatic);
    scheduler.set_quota_stale_after_ms(10);
    let stale = scheduler.candidates.get_mut("account").unwrap();
    stale.quota = CandidateQuota::CreditFallback;
    stale.provider_credits_micro_units = Some(1_000_000_000);
    stale.provider_credits_observed_at_ms = Some(1);
    stale.quota_updated_at_ms = Some(1);
    let fresh = scheduler.candidates.get_mut("api-a").unwrap();
    fresh.quota = CandidateQuota::CreditFallback;
    fresh.provider_credits_micro_units = Some(500_000_000);
    fresh.provider_credits_observed_at_ms = Some(100);
    fresh.quota_updated_at_ms = Some(100);

    assert_eq!(
        select(&mut scheduler, &HashSet::new())
            .unwrap()
            .candidate_id,
        "api-a"
    );
}

#[test]
fn undated_or_future_observations_rank_like_missing_data() {
    for observed_at_ms in [None, Some(101)] {
        let mut scheduler = account_peers(PoolRoutingMode::Automatic);
        let account = scheduler.candidates.get_mut("account").unwrap();
        account.quota = CandidateQuota::Available(10_000);
        account.quota_updated_at_ms = observed_at_ms;
        account.provider_credits_micro_units = Some(1_000_000_000);
        account.provider_credits_observed_at_ms = observed_at_ms;
        let fresh = scheduler.candidates.get_mut("api-a").unwrap();
        fresh.provider_credits_micro_units = Some(500_000_000);
        fresh.provider_credits_observed_at_ms = Some(100);
        assert_neutral_turns(&mut scheduler);
    }
}

#[test]
fn credit_only_admission_expires_without_another_snapshot() {
    for mode in [PoolRoutingMode::Automatic, PoolRoutingMode::RoundRobin] {
        for unlimited in [false, true] {
            let mut scheduler = account_peers(mode);
            scheduler.set_quota_stale_after_ms(10);
            let account = scheduler.candidates.get_mut("account").unwrap();
            account.quota = CandidateQuota::CreditFallback;
            account.provider_credits_micro_units = (!unlimited).then_some(1_000_000_000);
            account.provider_credits_unlimited = unlimited;
            account.provider_credits_observed_at_ms = Some(100);
            assert_eq!(rotation::dispatch(&mut scheduler, 100, None), "account");
            for _ in 0..6 {
                assert_ne!(rotation::dispatch(&mut scheduler, 111, None), "account");
            }
        }
    }
}

#[test]
fn automatic_quota_rebalancing_waits_for_a_low_warm_owner() {
    let mut scheduler = account_peers(PoolRoutingMode::Automatic);
    for (id, quota) in [("account", 9_900_u64), ("api-a", 3_300), ("api-b", 3_200)] {
        let member = scheduler.candidates.get_mut(id).unwrap();
        member.quota = CandidateQuota::Available(quota);
        member.quota_updated_at_ms = Some(100);
    }
    assert_eq!(rotation::dispatch(&mut scheduler, 100, None), "account");

    let account = scheduler.candidates.get_mut("account").unwrap();
    account.quota = CandidateQuota::Available(3_200);
    account.quota_updated_at_ms = Some(100);
    scheduler.bind_prompt_affinity("session:quota", "account", 100);
    assert_eq!(
        rotation::dispatch(&mut scheduler, 100, Some("session:quota")),
        "account"
    );

    for remaining in [3_700, 4_199, 4_200, 9_000] {
        let api_a = scheduler.candidates.get_mut("api-a").unwrap();
        api_a.quota = CandidateQuota::Available(remaining);
        api_a.quota_updated_at_ms = Some(100);
        assert_eq!(
            rotation::dispatch(&mut scheduler, 100, Some("session:quota")),
            "account"
        );
        assert!(!scheduler.bind_prompt_affinity_sticky("session:quota", "api-a", 100));
    }
    let account = scheduler.candidates.get_mut("account").unwrap();
    account.quota = CandidateQuota::Available(1_000);
    assert_eq!(
        rotation::dispatch(&mut scheduler, 100, Some("session:quota")),
        "api-a"
    );
    assert!(scheduler.bind_prompt_affinity_sticky("session:quota", "api-a", 100));
}

#[test]
fn stale_high_quota_has_no_advantage_over_a_smaller_fresh_remainder() {
    let mut scheduler = account_peers(PoolRoutingMode::Automatic);
    scheduler.set_quota_stale_after_ms(10);
    let account = scheduler.candidates.get_mut("account").unwrap();
    account.quota = CandidateQuota::Available(10_000);
    account.quota_updated_at_ms = Some(1);
    let api_a = scheduler.candidates.get_mut("api-a").unwrap();
    api_a.quota = CandidateQuota::Available(3_300);
    api_a.quota_updated_at_ms = Some(100);
    assert_neutral_turns(&mut scheduler);
}

#[test]
fn quota_refresh_changes_admission_without_rebuilding_or_reweighting() {
    let mut scheduler = account_peers(PoolRoutingMode::Automatic);
    assert!(scheduler.update_candidate_availability(
        "account",
        true,
        CandidateHealth::Healthy,
        CandidateQuota::Exhausted,
    ));
    let selected: BTreeSet<_> = (0..12)
        .map(|_| rotation::dispatch(&mut scheduler, 100, None))
        .collect();
    assert_eq!(selected, BTreeSet::from(["api-a".into(), "api-b".into()]));
    for quota in [
        CandidateQuota::Available(1),
        CandidateQuota::Unknown,
        CandidateQuota::Stale,
    ] {
        assert!(scheduler.update_candidate_availability_at(
            "account",
            true,
            CandidateHealth::Healthy,
            quota,
            Some(100),
        ));
        let mut turns = BTreeMap::new();
        for _ in 0..12 {
            *turns
                .entry(rotation::dispatch(&mut scheduler, 100, None))
                .or_insert(0) += 1;
        }
        assert_eq!(turns.len(), 3);
        assert!(
            turns.values().all(|&count| count == 4),
            "{quota:?}: {turns:?}"
        );
    }
}

#[test]
fn explicit_modes_ignore_quota_percentages() {
    for mode in [
        PoolRoutingMode::RoundRobin,
        PoolRoutingMode::WeightedRoundRobin,
        PoolRoutingMode::Failover,
    ] {
        let mut scheduler = policy::mixed(mode);
        for (id, quota) in [("account", 1_u64), ("api-a", 9_900), ("api-b", 8_000)] {
            let member = scheduler.candidates.get_mut(id).unwrap();
            member.quota = CandidateQuota::Available(quota);
            member.quota_updated_at_ms = Some(100);
        }
        let first = rotation::dispatch(&mut scheduler, 100, None);
        if mode == PoolRoutingMode::Failover {
            assert_eq!(first, "account");
        } else {
            let mut counts = BTreeMap::new();
            *counts.entry(first).or_insert(0) += 1;
            for _ in 0..11 {
                *counts
                    .entry(rotation::dispatch(&mut scheduler, 100, None))
                    .or_insert(0) += 1;
            }
            assert_eq!(counts.len(), 3);
        }
    }
}

#[test]
fn automatic_uses_normalized_physical_load_before_weight() {
    let mut scheduler = account_peers(PoolRoutingMode::Automatic);
    let mut policy = scheduler.pool_routing.clone().unwrap();
    for member in &mut policy.members {
        member.max_concurrency = if member.id == "api-a" { 4 } else { 2 };
        member.weight = if member.id == "account" { 100 } else { 1 };
    }
    scheduler.set_pool_routing(policy).unwrap();
    for id in ["account", "api-a", "api-b"] {
        assert!(scheduler.reserve_for(id, "gpt-5", 100));
    }
    // 1/4 beats 1/2 even against a much larger weight.
    assert_eq!(rotation::dispatch(&mut scheduler, 100, None), "api-a");
    for id in ["account", "api-a", "api-b"] {
        assert!(scheduler.release_for(id, Some("gpt-5")));
    }
}

#[test]
fn stale_monitoring_is_neutral_for_accounts_and_sources() {
    for make in [candidate, oauth_candidate] {
        for quota in [
            CandidateQuota::Unknown,
            CandidateQuota::Stale,
            CandidateQuota::Available(10_000),
        ] {
            let mut scheduler = PoolScheduler::new();
            scheduler.set_quota_stale_after_ms(10);
            let mut member = make("member");
            member.quota = quota;
            member.quota_updated_at_ms = Some(1);
            assert!(member.is_visible("gpt-5", &[WireApi::Responses], &CandidateScope::default()));
            let mut peer = make("peer");
            peer.quota = CandidateQuota::Available(8_000);
            peer.quota_updated_at_ms = Some(100);
            scheduler.upsert(member);
            scheduler.upsert(peer);
            let mut turns = 0;
            for _ in 0..100 {
                let order = scheduler.runtime_order(100);
                let row = order.iter().find(|m| m.candidate_id == "member").unwrap();
                assert!(row.available);
                let evidence = row.resource_headroom.as_ref().unwrap();
                assert_eq!(evidence.quota_remaining_basis_points, None);
                let next = rotation::dispatch(&mut scheduler, 100, None);
                assert_eq!(next, order[0].candidate_id);
                turns += usize::from(next == "member");
            }
            assert_eq!(turns, 50, "{quota:?}");
        }
    }
}

#[test]
fn prompt_affinity_has_a_bounded_load_margin_and_never_overrides_explicit_order() {
    let mut scheduler = account_peers(PoolRoutingMode::Automatic);
    scheduler.bind_prompt_affinity("cache:test", "api-b", 100);
    assert_eq!(
        rotation::dispatch(&mut scheduler, 100, Some("cache:test")),
        "api-b"
    );
    assert!(scheduler.reserve_for("api-b", "gpt-5", 100));
    for _ in 0..12 {
        assert_eq!(
            rotation::dispatch(&mut scheduler, 100, Some("cache:test")),
            "api-b"
        );
        assert_ne!(rotation::dispatch(&mut scheduler, 100, None), "api-b");
    }
    assert!(scheduler.reserve_for("api-b", "gpt-5", 100));
    for _ in 0..12 {
        assert_ne!(
            rotation::dispatch(&mut scheduler, 100, Some("cache:test")),
            "api-b"
        );
    }
    assert!(scheduler.release_for("api-b", Some("gpt-5")));
    assert!(scheduler.release_for("api-b", Some("gpt-5")));
    let mut policy = scheduler.pool_routing.clone().unwrap();
    policy.mode = PoolRoutingMode::RoundRobin;
    scheduler.set_pool_routing(policy).unwrap();
    assert_eq!(
        rotation::dispatch(&mut scheduler, 100, Some("cache:test")),
        "account"
    );
}

#[test]
fn automatic_owner_yields_only_when_its_fresh_quota_is_low() {
    let mut scheduler = account_peers(PoolRoutingMode::Automatic);
    for (id, quota) in [("account", 3_300_u64), ("api-a", 9_800), ("api-b", 3_200)] {
        let member = scheduler.candidates.get_mut(id).unwrap();
        member.quota = CandidateQuota::Available(quota);
        member.quota_updated_at_ms = Some(100);
    }
    assert!(scheduler.bind_response_affinity("response", "account", 100));
    let scope = CandidateScope::default();
    let tried = HashSet::new();
    let protocols = [WireApi::Responses, WireApi::ChatCompletions];
    assert!(!scheduler.automatic_response_owner_should_yield(
        "response", "gpt-5", &protocols, &scope, &tried, 100,
    ));
    scheduler.candidates.get_mut("account").unwrap().quota = CandidateQuota::Available(1_000);
    assert!(scheduler.automatic_response_owner_should_yield(
        "response", "gpt-5", &protocols, &scope, &tried, 100,
    ));
    let selected = scheduler
        .select(SelectionRequest {
            model: "gpt-5",
            allowed_protocols: &protocols,
            scope: &scope,
            tried: &tried,
            response_affinity_key: Some("response"),
            prompt_affinity_key: None,
            now_ms: 100,
        })
        .unwrap();
    assert_eq!(selected.candidate_id, "account");
    assert_eq!(
        selected.diagnostics.reason,
        SelectionReason::ResponseAffinity
    );

    scheduler.candidates.get_mut("api-a").unwrap().quota = CandidateQuota::Available(1_000);
    scheduler.candidates.get_mut("api-b").unwrap().quota = CandidateQuota::Available(1_000);
    assert!(!scheduler.automatic_response_owner_should_yield(
        "response", "gpt-5", &protocols, &scope, &tried, 100,
    ));
    let mut policy = scheduler.pool_routing.clone().unwrap();
    policy.mode = PoolRoutingMode::RoundRobin;
    scheduler.set_pool_routing(policy).unwrap();
    scheduler.candidates.get_mut("api-a").unwrap().quota = CandidateQuota::Available(9_800);
    assert!(!scheduler.automatic_response_owner_should_yield(
        "response", "gpt-5", &protocols, &scope, &tried, 100,
    ));
}

#[test]
fn automatic_response_owner_yields_when_another_credit_balance_leads_by_fifteen() {
    let mut scheduler = account_peers(PoolRoutingMode::Automatic);
    for (id, credits) in [
        ("account", 1_000_000_000_u64),
        ("api-a", 500_000_000),
        ("api-b", 250_000_000),
    ] {
        let member = scheduler.candidates.get_mut(id).unwrap();
        member.quota = CandidateQuota::CreditFallback;
        member.provider_credits_micro_units = Some(credits);
        member.provider_credits_observed_at_ms = Some(100);
        member.quota_updated_at_ms = Some(100);
    }
    assert!(scheduler.bind_response_affinity("response", "account", 100));
    let scope = CandidateScope::default();
    let tried = HashSet::new();
    let protocols = [WireApi::Responses, WireApi::ChatCompletions];

    assert!(!scheduler.automatic_response_owner_should_yield(
        "response", "gpt-5", &protocols, &scope, &tried, 100,
    ));
    scheduler
        .candidates
        .get_mut("account")
        .unwrap()
        .provider_credits_micro_units = Some(485_000_000);
    assert!(scheduler.automatic_response_owner_should_yield(
        "response", "gpt-5", &protocols, &scope, &tried, 100,
    ));
}

#[test]
fn automatic_response_owner_uses_the_same_load_priority_as_new_requests() {
    for (busy, in_flight, owner_quota, other_quota, expected) in [
        ("api-a", 1, 8_000, 9_000, false),
        ("api-a", 2, 8_000, 9_000, false),
        ("account", 1, 9_000, 8_000, false),
        ("account", 2, 9_000, 8_000, true),
        ("account", 1, 8_000, 9_000, false),
        ("account", 1, 1_000, 9_000, true),
    ] {
        let mut scheduler = account_peers(PoolRoutingMode::Automatic);
        scheduler.candidates.get_mut("api-b").unwrap().enabled = false;
        for (id, quota) in [("account", owner_quota), ("api-a", other_quota)] {
            let member = scheduler.candidates.get_mut(id).unwrap();
            member.quota = CandidateQuota::Available(quota);
            member.quota_updated_at_ms = Some(100);
        }
        assert!(scheduler.bind_response_affinity("response", "account", 100));
        assert!(scheduler.bind_prompt_affinity("cache:owner", "account", 100));
        let leases = (0..in_flight)
            .map(|_| {
                scheduler
                    .reserve_request(busy, "gpt-5", 100, false)
                    .unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            scheduler.automatic_response_owner_should_yield(
                "response",
                "gpt-5",
                &[WireApi::Responses, WireApi::ChatCompletions],
                &CandidateScope::default(),
                &HashSet::new(),
                100,
            ),
            expected,
            "busy member: {busy}, in flight: {in_flight}"
        );
        let selected = scheduler
            .select(SelectionRequest {
                model: "gpt-5",
                allowed_protocols: &[WireApi::Responses, WireApi::ChatCompletions],
                scope: &CandidateScope::default(),
                tried: &HashSet::new(),
                response_affinity_key: None,
                prompt_affinity_key: Some("cache:owner"),
                now_ms: 100,
            })
            .unwrap();
        assert_eq!(selected.candidate_id != "account", expected);
        for lease in leases {
            scheduler.release_reservation(lease);
        }
    }
}

#[test]
fn automatic_response_owner_with_unknown_capacity_is_not_displaced_by_credits() {
    let mut scheduler = account_peers(PoolRoutingMode::Automatic);
    scheduler.candidates.get_mut("api-b").unwrap().enabled = false;
    let owner = scheduler.candidates.get_mut("account").unwrap();
    owner.quota = CandidateQuota::Unknown;
    owner.provider_credits_micro_units = None;
    owner.provider_credits_observed_at_ms = None;
    let other = scheduler.candidates.get_mut("api-a").unwrap();
    other.quota = CandidateQuota::CreditFallback;
    other.provider_credits_micro_units = Some(100_000_000);
    other.provider_credits_observed_at_ms = Some(100);
    assert!(scheduler.bind_response_affinity("response", "account", 100));
    assert!(!scheduler.automatic_response_owner_should_yield(
        "response",
        "gpt-5",
        &[WireApi::Responses, WireApi::ChatCompletions],
        &CandidateScope::default(),
        &HashSet::new(),
        100,
    ));
}
