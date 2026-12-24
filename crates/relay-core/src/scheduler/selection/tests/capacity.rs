use super::*;

#[test]
fn fresh_zero_fences_pending_dispatch_even_with_a_stale_week() {
    use crate::quota::{QuotaSnapshot, QuotaWindow, QuotaWindowKind};
    use crate::scheduler::rotation::DispatchStartError;
    use crate::{CandidateQuotaState, QUOTA_STALE_AFTER_MS};
    const NOW: u64 = 10_000_000;
    let window = |kind, minutes, age| QuotaWindow {
        kind,
        provider_cycle_id: None,
        window_start_ms: None,
        available_basis_points: Some(6_000),
        explicitly_full: None,
        reset_at_ms: Some(NOW + 3_600_000),
        window_minutes: Some(minutes),
        observed_at_ms: NOW - age,
        full_transition_fingerprint: None,
        exhaustion_transition_fingerprint: None,
    };
    let mut quota = QuotaSnapshot {
        primary: Some(window(QuotaWindowKind::Primary, 300, 60_000)),
        secondary: Some(window(QuotaWindowKind::Secondary, 10_080, 1_800_000)),
        ..Default::default()
    };
    let state =
        |q: &QuotaSnapshot| CandidateQuotaState::from_snapshot(q, NOW, QUOTA_STALE_AFTER_MS);
    assert_eq!(state(&quota).quota, CandidateQuota::Stale);
    let mut pool = PoolScheduler::new();
    pool.upsert(oauth_candidate("account"));
    pool.upsert(candidate("paid"));
    pool.set_pool_routing(pool.migrated_pool_routing()).unwrap();
    assert!(pool.update_candidate_quota_at("account", state(&quota)));
    let lease = pool
        .reserve_request("account", "gpt-5", NOW, false)
        .unwrap();
    let mut budget = RotationRequestBudget::default_for(pool.rotation_leases[&lease].request_id);
    assert!(quota.note_reported_window_exhaustion(NOW));
    assert!(!quota.limit_reached);
    assert_eq!(state(&quota).quota, CandidateQuota::Exhausted);
    assert!(pool.update_candidate_quota_at("account", state(&quota)));
    assert_eq!(
        pool.begin_rotation_dispatch(lease, &mut budget, NOW, GenerationOnly),
        Err(DispatchStartError::CandidateChanged)
    );
    assert_eq!(budget.dispatches(), 0);
    assert!(pool.release_reservation(lease));
    let rows = pool.runtime_order(NOW);
    assert!(rows.iter().all(|row| !row.available));
    assert!(
        rows.iter()
            .any(|row| row.candidate_id == "account" && row.quota_wait)
    );
    quota.primary = Some(window(QuotaWindowKind::Primary, 300, 0));
    quota.secondary = Some(window(QuotaWindowKind::Secondary, 10_080, 0));
    assert_eq!(state(&quota).quota, CandidateQuota::Available(6_000));
    assert!(pool.update_candidate_quota_at("account", state(&quota)));
    assert_eq!(rotation::dispatch(&mut pool, NOW, None), "account");
}

#[test]
fn busy_image_lane_does_not_offer_an_immediate_retry_or_block_text() {
    let mut scheduler = PoolScheduler::new();
    let mut account = oauth_candidate("account");
    account.models.insert("gpt-image-2".into());
    scheduler.upsert(account);
    let lease = scheduler
        .reserve_request("account", "gpt-image-2", 100, true)
        .unwrap();
    let scope = CandidateScope::default();
    let tried = HashSet::new();
    let request = |model| {
        SelectionQuery::from(SelectionRequest {
            model,
            allowed_protocols: &[WireApi::Responses],
            scope: &scope,
            tried: &tried,
            response_affinity_key: None,
            prompt_affinity_key: None,
            now_ms: 100,
        })
    };
    let image = RotationOperation::Image;
    let image_retry =
        |pool: &mut PoolScheduler| pool.recovery_retry_at_for(request("gpt-image-2"), image);
    let capacity = AdmissionMiss::Capacity { retry_at_ms: None };
    assert_eq!(image_retry(&mut scheduler), None);
    assert_eq!(
        scheduler.capacity_wait_for(request("gpt-image-2"), image, false),
        capacity
    );
    assert!(!scheduler.admission_ready_for(request("gpt-image-2"), image));
    assert_eq!(
        scheduler.capacity_wait_for(request("gpt-image-2"), image, true),
        capacity
    );
    assert_eq!(
        scheduler.recovery_retry_at_for(request("gpt-5"), RotationOperation::Text),
        Some(100)
    );
    scheduler.set_cooldown("account", "gpt-image-2", 300);
    assert_eq!(image_retry(&mut scheduler), Some(300));
    assert_eq!(
        scheduler.capacity_wait_for(request("gpt-image-2"), image, true),
        AdmissionMiss::Unavailable
    );
    assert!(scheduler.release_reservation(lease));
    assert_eq!(image_retry(&mut scheduler), Some(300));
    scheduler.clear_cooldown("account", "gpt-image-2");
    assert_eq!(image_retry(&mut scheduler), Some(100));
    assert!(scheduler.admission_ready_for(request("gpt-image-2"), image));
    assert_eq!(
        scheduler.capacity_wait_for(request("gpt-image-2"), image, false),
        AdmissionMiss::Unavailable
    );
    assert_eq!(
        scheduler.capacity_wait_for(request("gpt-image-2"), image, true),
        capacity
    );
}

#[test]
fn image_lane_is_separate_from_text_load_and_caps_each_oauth_account() {
    let mut first = oauth_candidate("first");
    first.models.insert("gpt-image-2".to_string());
    let mut second = oauth_candidate("second");
    second.models.insert("gpt-image-2".to_string());
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(first);
    scheduler.upsert(second);

    assert!(scheduler.reserve_for("first", "gpt-5", 100));
    let image = select_image(&mut scheduler, &HashSet::new()).unwrap();
    assert_eq!(image.candidate_id, "second");
    assert_eq!(image.diagnostics.in_flight_before, 0);
    assert!(scheduler.reserve_image_for("first", "gpt-image-2", 100));

    let next_image = select_image(&mut scheduler, &HashSet::new()).unwrap();
    assert_eq!(next_image.candidate_id, "second");
    let text = select(&mut scheduler, &HashSet::new()).unwrap();
    assert_eq!(text.candidate_id, "second");
    assert_eq!(text.diagnostics.in_flight_before, 0);

    assert!(scheduler.release_image_for("first", Some("gpt-image-2")));
    assert!(scheduler.release_for("first", Some("gpt-5")));
}
#[test]
fn conservative_policy_projects_single_flight_and_internal_quota_ceiling_for_accounts_only() {
    use crate::quota::{
        AccountQuotaWindow, CONSERVATIVE_QUOTA_LIMIT_BASIS_POINTS, FULL_QUOTA_BASIS_POINTS,
    };
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(oauth_candidate("account"));
    scheduler.upsert(candidate("source"));
    let mut limits = AccountQuotaLimits::default();
    limits
        .set_basis_points(AccountQuotaWindow::FiveHours, 5_000)
        .unwrap();
    assert!(
        scheduler.set_account_scheduling_resources(AccountSchedulingResources {
            quota_limits: BTreeMap::from([("account".into(), limits)]),
            ..Default::default()
        })
    );
    let mut policy = scheduler.migrated_pool_routing();
    for member in &mut policy.members {
        member.max_concurrency = 4;
    }
    policy.conservative = true;
    scheduler.set_pool_routing(policy).unwrap();
    scheduler.sync_all_rotation_candidates();

    let account = scheduler.rotation.candidate("account").unwrap();
    assert_eq!(account.capacity_limit, 1);
    assert_eq!(
        account
            .quota_limits
            .basis_points(AccountQuotaWindow::FiveHours),
        5_000
    );
    assert_eq!(
        account.quota_limits.basis_points(AccountQuotaWindow::Week),
        CONSERVATIVE_QUOTA_LIMIT_BASIS_POINTS
    );
    let source = scheduler.rotation.candidate("source").unwrap();
    assert_eq!(source.capacity_limit, 4);
    assert!(source.quota_limits.is_unlimited());

    // Leaving conservative mode restores the configured member capacity.
    let mut policy = scheduler.pool_routing.clone().unwrap();
    policy.conservative = false;
    scheduler.set_pool_routing(policy).unwrap();
    scheduler.sync_all_rotation_candidates();
    let account = scheduler.rotation.candidate("account").unwrap();
    assert_eq!(account.capacity_limit, 4);
    assert_eq!(
        account
            .quota_limits
            .basis_points(AccountQuotaWindow::FiveHours),
        5_000
    );
    assert!(!account.quota_limits.is_unlimited());
    assert_eq!(
        account.quota_limits.basis_points(AccountQuotaWindow::Week),
        FULL_QUOTA_BASIS_POINTS
    );
}

#[test]
fn conservative_policy_makes_accounts_single_flight_and_waits_when_both_are_busy() {
    use crate::quota::{QuotaSnapshot, QuotaWindow, QuotaWindowKind};
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(oauth_candidate("first"));
    scheduler.upsert(oauth_candidate("second"));
    let window = |kind, minutes| QuotaWindow {
        kind,
        provider_cycle_id: None,
        window_start_ms: None,
        available_basis_points: Some(8_000),
        explicitly_full: None,
        reset_at_ms: Some(100 + 3_600_000),
        window_minutes: Some(minutes),
        observed_at_ms: 100,
        full_transition_fingerprint: None,
        exhaustion_transition_fingerprint: None,
    };
    let state = CandidateQuotaState::from_snapshot(
        &QuotaSnapshot {
            primary: Some(window(QuotaWindowKind::Primary, 300)),
            secondary: Some(window(QuotaWindowKind::Secondary, 10_080)),
            ..Default::default()
        },
        100,
        QUOTA_STALE_AFTER_MS,
    );
    assert!(scheduler.update_candidate_quota_at("first", state));
    assert!(scheduler.update_candidate_quota_at("second", state));
    let mut policy = scheduler.migrated_pool_routing();
    policy.conservative = true;
    scheduler.set_pool_routing(policy).unwrap();

    assert!(scheduler.reserve_for("first", "gpt-5", 100));
    assert!(
        !scheduler.reserve_for("first", "gpt-5", 100),
        "a single-flight account rejects its second request"
    );
    let selected = select(&mut scheduler, &HashSet::new()).unwrap();
    assert_eq!(selected.candidate_id, "second");
    assert!(scheduler.reserve_for("second", "gpt-5", 100));
    assert!(select(&mut scheduler, &HashSet::new()).is_none());

    let scope = CandidateScope::default();
    let tried = HashSet::new();
    let query = SelectionQuery::from(SelectionRequest {
        model: "gpt-5",
        allowed_protocols: &[WireApi::Responses],
        scope: &scope,
        tried: &tried,
        response_affinity_key: None,
        prompt_affinity_key: None,
        now_ms: 100,
    });
    assert_eq!(
        scheduler.capacity_wait_for(query, RotationOperation::Text, false),
        AdmissionMiss::Capacity { retry_at_ms: None }
    );

    assert!(scheduler.release_for("first", Some("gpt-5")));
    let next = select(&mut scheduler, &HashSet::new()).unwrap();
    assert_eq!(next.candidate_id, "first");
    assert!(scheduler.reserve_for("first", "gpt-5", 100));
}

#[test]
fn oauth_text_leases_allow_parallel_account_requests() {
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(oauth_candidate("oauth"));
    scheduler.upsert(candidate("api"));

    assert!(scheduler.reserve_for("oauth", "gpt-5", 100));
    assert!(scheduler.reserve_for("oauth", "gpt-5", 100));
    assert!(scheduler.reserve_for("api", "gpt-5", 100));
    assert!(scheduler.reserve_for("api", "gpt-5", 100));

    assert_eq!(
        select(&mut scheduler, &HashSet::new())
            .unwrap()
            .candidate_id,
        "oauth"
    );
    assert!(scheduler.release_for("oauth", Some("gpt-5")));
    assert!(scheduler.release_for("oauth", Some("gpt-5")));
    assert!(scheduler.release_for("api", Some("gpt-5")));
    assert!(scheduler.release_for("api", Some("gpt-5")));
}
#[test]
fn removing_a_busy_candidate_drains_its_lease_before_final_removal() {
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(candidate("busy"));
    assert!(scheduler.reserve_for("busy", "gpt-5", 100));

    assert!(scheduler.remove("busy").is_some());
    // The candidate is no longer selectable, but its activity remains visible
    // so the in-flight request can release its lease normally.
    assert!(scheduler.candidate("busy").is_some());
    assert_eq!(scheduler.runtime_activity_for("busy").1, 1);
    assert!(select(&mut scheduler, &HashSet::new()).is_none());

    assert!(scheduler.release_for("busy", Some("gpt-5")));
    assert!(scheduler.candidate("busy").is_none());
    assert_eq!(scheduler.runtime_activity_for("busy").1, 0);
}
#[test]
fn automatic_load_spreading_prefers_a_free_account_before_a_slightly_larger_quota() {
    let mut scheduler = PoolScheduler::new();
    let mut busy = oauth_candidate("busy");
    busy.quota = CandidateQuota::Available(5_000);
    scheduler.upsert(busy);
    let mut free = oauth_candidate("free");
    free.quota = CandidateQuota::Available(4_999);
    scheduler.upsert(free);
    assert!(scheduler.reserve("busy"));

    let selected = select(&mut scheduler, &HashSet::new()).unwrap();

    assert_eq!(selected.candidate_id, "free");
    assert_eq!(selected.diagnostics.reason, SelectionReason::ParallelLoad);
}
#[test]
fn one_oauth_account_accepts_parallel_text_requests() {
    let mut scheduler = PoolScheduler::new();
    let mut account = oauth_candidate("only");
    account.quota = CandidateQuota::Available(5_000);
    scheduler.upsert(account);

    assert_eq!(
        select(&mut scheduler, &HashSet::new())
            .unwrap()
            .candidate_id,
        "only"
    );
    assert!(scheduler.reserve("only"));
    let second = select(&mut scheduler, &HashSet::new()).unwrap();
    assert_eq!(second.candidate_id, "only");
    assert_eq!(second.diagnostics.in_flight_before, 1);
    assert!(scheduler.reserve("only"));
    assert!(scheduler.release("only"));
    assert!(scheduler.release("only"));
}
#[test]
fn concurrent_requests_spread_across_least_loaded_quota_accounts() {
    let mut scheduler = PoolScheduler::new();
    for (id, quota) in [
        ("sixty-three", 6_300),
        ("fifty-four", 5_400),
        ("fifty-two", 5_200),
        ("fifty-one", 5_100),
    ] {
        let mut account = oauth_candidate(id);
        account.quota = CandidateQuota::Available(quota);
        scheduler.upsert(account);
    }

    // Leave enough room for the entire batch on any one card so that only
    // the load comparison, not slot exhaustion, determines the distribution.
    let mut policy = scheduler.migrated_pool_routing();
    for member in &mut policy.members {
        member.max_concurrency = 200;
    }
    scheduler.set_pool_routing(policy).unwrap();
    let mut counts = BTreeMap::new();
    for _ in 0..200 {
        let selected = select(&mut scheduler, &HashSet::new()).unwrap();
        assert!(scheduler.reserve(&selected.candidate_id));
        *counts.entry(selected.candidate_id).or_insert(0_u32) += 1;
    }

    assert_eq!(
        counts,
        [
            ("sixty-three".into(), 50),
            ("fifty-four".into(), 50),
            ("fifty-two".into(), 50),
            ("fifty-one".into(), 50),
        ]
        .into()
    );
    for (id, count) in counts {
        for _ in 0..count {
            assert!(scheduler.release(&id));
        }
    }
}

#[test]
fn three_parallel_account_chats_use_three_accounts_then_reuse_the_largest_remainder() {
    let mut scheduler = PoolScheduler::new();
    for (id, quota) in [
        ("account-1", 10_000),
        ("account-2", 5_000),
        ("account-3", 2_500),
    ] {
        let mut account = oauth_candidate(id);
        account.quota = CandidateQuota::Available(quota);
        account.quota_updated_at_ms = Some(100);
        scheduler.upsert(account);
    }

    for expected in ["account-1", "account-2", "account-3"] {
        let selected = select(&mut scheduler, &HashSet::new()).unwrap();
        assert_eq!(selected.candidate_id, expected);
        assert!(scheduler.reserve_for(&selected.candidate_id, "gpt-5", 100));
    }

    assert_eq!(
        select(&mut scheduler, &HashSet::new())
            .unwrap()
            .candidate_id,
        "account-1"
    );
    for id in ["account-1", "account-2", "account-3"] {
        assert!(scheduler.release_for(id, Some("gpt-5")));
    }
}
#[test]
fn execution_fences_are_reference_counted_and_capability_blocks_are_model_scoped() {
    let mut scheduler = PoolScheduler::new();
    let mut account = oauth_candidate("account");
    account.models.insert("gpt-5-mini".into());
    scheduler.upsert(account);

    assert!(scheduler.set_execution_fence("account", true));
    assert!(scheduler.set_execution_fence("account", true));
    assert!(select(&mut scheduler, &HashSet::new()).is_none());
    assert!(scheduler.set_execution_fence("account", false));
    assert!(select(&mut scheduler, &HashSet::new()).is_none());
    assert!(scheduler.set_execution_fence("account", false));

    assert!(scheduler.block_capability("account", "gpt-5"));
    assert!(select(&mut scheduler, &HashSet::new()).is_none());
    assert!(
        scheduler
            .select(SelectionRequest {
                model: "gpt-5-mini",
                allowed_protocols: &[WireApi::Responses],
                scope: &CandidateScope::default(),
                tried: &HashSet::new(),
                response_affinity_key: None,
                prompt_affinity_key: None,
                now_ms: 100,
            })
            .is_some()
    );
    assert!(scheduler.clear_capability_blocks("account"));
    assert!(select(&mut scheduler, &HashSet::new()).is_some());
}
#[test]
fn old_dispatch_fence_cannot_release_a_reintroduced_candidate_fence() {
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(candidate("source"));
    let old_epoch = scheduler.begin_execution_fence("source").unwrap();
    scheduler.remove("source").unwrap();
    scheduler.upsert(candidate("source"));
    let new_epoch = scheduler.begin_execution_fence("source").unwrap();
    assert_ne!(old_epoch, new_epoch);

    scheduler.end_execution_fence("source", old_epoch);
    assert!(select(&mut scheduler, &HashSet::new()).is_none());
    scheduler.end_execution_fence("source", new_epoch);
    assert!(select(&mut scheduler, &HashSet::new()).is_some());
}
