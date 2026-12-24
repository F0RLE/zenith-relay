use super::*;
use crate::{
    quota::{
        AccountQuotaWindow, QuotaSnapshot, QuotaWindow, QuotaWindowInput, QuotaWindowKind,
        ResetTime,
    },
    scheduler::rotation::{DispatchStartError, SharedRequestBudget},
};

fn quota(remaining: f64, observed_at_ms: u64, reset_ms: u64) -> CandidateQuotaState {
    let window = QuotaWindow::normalize(
        QuotaWindowInput {
            kind: QuotaWindowKind::Primary,
            available_percent: Some(remaining),
            explicitly_full: None,
            reset: Some(ResetTime::AbsoluteUnixMilliseconds(reset_ms)),
            window_minutes: Some(300),
            provider_cycle_id: None,
            observed_at_ms,
        },
        None,
    )
    .unwrap();
    CandidateQuotaState::from_snapshot(
        &QuotaSnapshot {
            primary: Some(window),
            updated_at_ms: Some(observed_at_ms),
            ..Default::default()
        },
        observed_at_ms,
        QUOTA_STALE_AFTER_MS,
    )
}

#[test]
fn paid_backup_needs_current_exhaustion_of_every_authorized_account_even_on_retry() {
    use crate::PoolSupply;
    let mut scheduler = policy::mixed(crate::PoolRoutingMode::Automatic);
    scheduler.upsert(oauth_candidate("peer"));
    let mut policy = scheduler.migrated_pool_routing();
    policy.supply = PoolSupply::QuotaFallback;
    scheduler.set_pool_routing(policy.clone()).unwrap();
    let retry = HashSet::from(["account".into(), "peer".into()]);
    let api_allowed = |scheduler: &PoolScheduler, at| {
        scheduler.dispatch_visible(
            "api-a",
            "gpt-5",
            &[WireApi::Responses],
            &CandidateScope::default(),
            at,
        )
    };
    assert!(!api_allowed(&scheduler, 100));
    assert!(select(&mut scheduler, &retry).is_none());
    for id in ["account", "peer"] {
        scheduler.candidates.get_mut(id).unwrap().quota = CandidateQuota::Exhausted;
    }
    assert!(!api_allowed(&scheduler, 100), "a bare error is not proof");
    for id in ["account", "peer"] {
        assert!(!api_allowed(&scheduler, 100));
        scheduler
            .candidates
            .get_mut(id)
            .unwrap()
            .quota_limit_evidence = quota(0.0, 100, 500).quota_limit_evidence;
    }
    assert!(api_allowed(&scheduler, 100));
    assert!(
        select(&mut scheduler, &retry)
            .unwrap()
            .candidate_id
            .starts_with("api-")
    );
    assert!(!api_allowed(&scheduler, 500));
    scheduler.set_quota_stale_after_ms(10);
    assert!(api_allowed(&scheduler, 105));
    assert!(!api_allowed(&scheduler, 111));
    scheduler.set_quota_stale_after_ms(QUOTA_STALE_AFTER_MS);
    let api_scope = CandidateScope {
        source_ids: Some(BTreeSet::from(["api-a".to_owned()])),
        ..Default::default()
    };
    assert!(!scheduler.dispatch_visible("api-a", "gpt-5", &[WireApi::Responses], &api_scope, 100));
    scheduler
        .candidates
        .get_mut("peer")
        .unwrap()
        .secret_available = false;
    assert!(!api_allowed(&scheduler, 100));
    scheduler
        .candidates
        .get_mut("peer")
        .unwrap()
        .secret_available = true;
    scheduler.candidates.get_mut("peer").unwrap().health = CandidateHealth::ReauthRequired;
    assert!(!api_allowed(&scheduler, 100));
    scheduler.candidates.get_mut("peer").unwrap().health = CandidateHealth::Healthy;
    scheduler.candidates.get_mut("peer").unwrap().quota = CandidateQuota::Available(8_000);
    assert!(
        !api_allowed(&scheduler, 100),
        "dispatch must recheck recovered peers"
    );
    assert_eq!(policy::dispatch(&mut scheduler), "peer");
    policy.supply = PoolSupply::ApiOnly;
    scheduler.set_pool_routing(policy.clone()).unwrap();
    assert!(policy::dispatch(&mut scheduler).starts_with("api-"));
    policy.supply = PoolSupply::AccountsOnly;
    scheduler.set_pool_routing(policy).unwrap();
    assert!(!api_allowed(&scheduler, 100));
    assert!(select(&mut scheduler, &retry).is_none());
}

#[test]
fn linked_quota_cap_uses_per_window_evidence_at_reservation_and_dispatch() {
    let account = "siwc";
    let reader = "linked-excel";
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(oauth_candidate(account));
    scheduler.upsert(candidate("backup"));
    let mut limits = AccountQuotaLimits::default();
    limits
        .set_basis_points(AccountQuotaWindow::FiveHours, 5_000)
        .unwrap();
    let resources = |remaining, observed_at_ms| AccountSchedulingResources {
        quota_limits: BTreeMap::from([(account.to_owned(), limits)]),
        linked_quota_limit_readers: BTreeMap::from([(
            account.to_owned(),
            vec![LinkedAccountQuotaEvidence {
                source_account_id: reader.to_owned(),
                windows: quota(remaining, observed_at_ms, 300)
                    .quota_limit_evidence
                    .with_source_expiry(200),
                authoritative: true,
            }],
        )]),
        ..Default::default()
    };
    let available = |scheduler: &mut PoolScheduler, now| {
        let member = scheduler
            .runtime_order(now)
            .into_iter()
            .find(|item| item.candidate_id == account)
            .unwrap();
        assert_eq!(member.quota_wait, !member.available);
        assert!(!member.linked_quota_wait); // This is the user's cap, not provider exhaustion.
        member.available
    };
    assert!(scheduler.set_account_scheduling_resources(resources(50.01, 100)));
    assert!(available(&mut scheduler, 100));
    let budget = SharedRequestBudget::for_incoming_request(1);
    let reservation = scheduler
        .reserve_request_with_operation(
            account,
            "gpt-5",
            100,
            RotationOperation::Text,
            Some(budget.request_id()),
            None,
        )
        .unwrap();
    assert!(scheduler.set_account_scheduling_resources(resources(50.0, 101)));
    budget.with_budget(|budget| {
        assert_eq!(
            scheduler.begin_rotation_dispatch(reservation, budget, 101, GenerationOnly),
            Err(DispatchStartError::CandidateChanged)
        );
        assert_eq!(budget.dispatches(), 0);
    });
    assert!(scheduler.release_reservation(reservation));
    assert!(!available(&mut scheduler, 101));

    let mut with_fallback = resources(100.0, 102);
    with_fallback
        .linked_quota_limit_readers
        .get_mut(account)
        .unwrap()
        .push(LinkedAccountQuotaEvidence {
            source_account_id: "linked-codex".into(),
            windows: quota(85.0, 102, 400).quota_limit_evidence,
            authoritative: false,
        });
    assert!(scheduler.set_account_scheduling_resources(with_fallback));
    assert!(available(&mut scheduler, 200)); // The fresh Codex reader needs no new projection.
    assert!(scheduler.set_account_scheduling_resources(resources(100.0, 102)));
    assert!(available(&mut scheduler, 199));
    assert!(!available(&mut scheduler, 200)); // Reader expired before the reported reset.
    assert!(scheduler.invalidate_quota_reference_source(reader));
    assert!(!available(&mut scheduler, 103));
    assert!(scheduler.set_account_quota_limits(account, AccountQuotaLimits::default()));
    assert!(available(&mut scheduler, 103));
}

#[test]
fn direct_siwc_quota_cannot_be_overridden_by_linked_quota_for_caps() {
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(oauth_candidate("siwc"));
    let mut limits = AccountQuotaLimits::default();
    limits
        .set_basis_points(AccountQuotaWindow::FiveHours, 5_000)
        .unwrap();
    scheduler.set_account_scheduling_resources(AccountSchedulingResources {
        quota_limits: BTreeMap::from([("siwc".into(), limits)]),
        linked_quota_limit_readers: BTreeMap::from([(
            "siwc".into(),
            vec![LinkedAccountQuotaEvidence {
                source_account_id: "linked-codex".into(),
                windows: quota(100.0, 100, 300).quota_limit_evidence,
                authoritative: false,
            }],
        )]),
        ..Default::default()
    });
    assert!(scheduler.update_candidate_quota_at("siwc", quota(40.0, 100, 200)));
    let member = scheduler.runtime_order(100).pop().unwrap();
    assert!(!member.available);
    assert!(member.quota_wait);
    assert!(!member.linked_quota_wait);
}

#[test]
fn quota_limit_rechecks_reserved_dispatch_and_keeps_the_continuation_owner() {
    let account = "limited";
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(oauth_candidate(account));
    scheduler.upsert(oauth_candidate("backup"));
    scheduler.bind_response_affinity("owned-response", account, 100);
    let mut limits = AccountQuotaLimits::default();
    limits
        .set_basis_points(AccountQuotaWindow::FiveHours, 5_000)
        .unwrap();
    assert!(scheduler.set_account_quota_limits(account, limits));
    assert!(scheduler.update_candidate_quota_at(account, quota(50.01, 100, 200)));
    let budget = SharedRequestBudget::for_incoming_request(1);
    let reservation = scheduler
        .reserve_request_with_operation(
            account,
            "gpt-5",
            100,
            RotationOperation::Text,
            Some(budget.request_id()),
            None,
        )
        .unwrap();
    assert!(scheduler.update_candidate_quota_at(account, quota(50.0, 101, 200)));
    budget.with_budget(|budget| {
        assert_eq!(
            scheduler.begin_rotation_dispatch(reservation, budget, 101, GenerationOnly),
            Err(DispatchStartError::CandidateChanged)
        );
        assert_eq!(budget.dispatches(), 0);
    });
    assert!(scheduler.release_reservation(reservation));

    let scope = CandidateScope::default();
    let tried = HashSet::new();
    let select = |scheduler: &mut PoolScheduler, now_ms, affinity| {
        scheduler.select(SelectionRequest {
            model: "gpt-5",
            allowed_protocols: &[WireApi::Responses],
            scope: &scope,
            tried: &tried,
            response_affinity_key: affinity,
            prompt_affinity_key: None,
            now_ms,
        })
    };
    assert!(select(&mut scheduler, 101, Some("owned-response")).is_none());
    assert_eq!(
        select(&mut scheduler, 101, None).unwrap().candidate_id,
        "backup"
    );
    let limited = scheduler
        .runtime_order(101)
        .into_iter()
        .find(|item| item.candidate_id == account)
        .unwrap();
    assert!(!limited.available && limited.quota_wait);
    assert_eq!(limited.next_retry_at_ms, None);

    assert_eq!(
        select(&mut scheduler, 200, None).unwrap().candidate_id,
        "backup"
    );
    assert!(scheduler.update_candidate_quota_at(account, quota(100.0, 201, 300)));
    let owner = |scheduler: &mut PoolScheduler| {
        select(scheduler, 201, Some("owned-response")).map(|selection| selection.candidate_id)
    };
    assert_eq!(owner(&mut scheduler).as_deref(), Some(account));
    limits
        .set_basis_points(AccountQuotaWindow::FiveHours, 0)
        .unwrap();
    assert!(scheduler.set_account_quota_limits(account, limits));
    assert_eq!(owner(&mut scheduler), None);
    assert!(scheduler.set_account_quota_limits(account, AccountQuotaLimits::default()));
    assert_eq!(owner(&mut scheduler).as_deref(), Some(account));
}
