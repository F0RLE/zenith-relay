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
                excel_bps: true,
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
            false,
            RotationOperation::Text,
            Some(budget.request_id()),
            None,
        )
        .unwrap();
    assert!(scheduler.set_account_scheduling_resources(resources(50.0, 101)));
    budget.with_budget(|budget| {
        assert_eq!(
            scheduler.begin_rotation_dispatch(reservation, budget, 101),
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
            excel_bps: false,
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
                excel_bps: false,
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
    scheduler.upsert(candidate("backup"));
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
            false,
            RotationOperation::Text,
            Some(budget.request_id()),
            None,
        )
        .unwrap();
    assert!(scheduler.update_candidate_quota_at(account, quota(50.0, 101, 200)));
    budget.with_budget(|budget| {
        assert_eq!(
            scheduler.begin_rotation_dispatch(reservation, budget, 101),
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
