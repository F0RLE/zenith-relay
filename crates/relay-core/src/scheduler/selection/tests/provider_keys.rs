use super::*;
use crate::{
    PoolSupply,
    providers::keys::{KeyAccess, KeyConnector},
    quota::{ProviderQuota, ProviderQuotaUnit, ProviderWindow},
    scheduler::rotation::{DispatchStartError, SharedRequestBudget},
};

fn plan() -> RuntimeCandidate {
    let mut value = candidate("plan");
    value.key_access = Some(KeyAccess {
        connector: KeyConnector::KimiCode,
        grant_expires_at_ms: None,
        extra_usage_disabled: true,
        reserve_basis_points: 0,
    });
    value
}

fn quota(at: u64, model: &str, remaining: u64) -> ProviderQuota {
    ProviderQuota {
        observed_at_ms: at,
        windows: vec![ProviderWindow {
            model: Some(model.into()),
            period_seconds: Some(90),
            unit: ProviderQuotaUnit::Requests,
            limit: 100,
            remaining,
            reset_at_ms: Some(250),
            attribution: Default::default(),
            retained_at_ms: None,
        }],
    }
}

fn choice(pool: &mut PoolScheduler, now_ms: u64) -> Option<String> {
    pool.select(SelectionRequest {
        model: "gpt-5",
        allowed_protocols: &[WireApi::Responses],
        scope: &Default::default(),
        tried: &Default::default(),
        response_affinity_key: None,
        prompt_affinity_key: None,
        now_ms,
    })
    .map(|s| s.candidate_id)
}

#[test]
fn a_shared_catalog_does_not_extend_plan_access_to_a_pay_as_you_go_only_model() {
    let mut source = plan();
    let highspeed = "MiniMax-M4-Highspeed";
    source.models = ["MiniMax-M4".into(), highspeed.into()].into();
    source.key_access.as_mut().unwrap().connector = KeyConnector::MinimaxPlan;
    assert!(source.supports_model("MiniMax-M4"));
    assert!(!source.supports_model(highspeed));
    assert!(!source.is_catalog_visible(
        "minimax-m4-highspeed",
        &[WireApi::Responses],
        &Default::default()
    ));
    let mut pool = PoolScheduler::new();
    pool.upsert(source);
    let mut paid = candidate("metered");
    paid.models = ["MiniMax-M4".into(), highspeed.into()].into();
    pool.upsert(paid);
    for (model, expected) in [("MiniMax-M4", "plan"), (highspeed, "metered")] {
        assert_eq!(
            pool.select(SelectionRequest {
                model,
                allowed_protocols: &[WireApi::Responses],
                scope: &Default::default(),
                tried: &Default::default(),
                response_affinity_key: None,
                prompt_affinity_key: None,
                now_ms: 100,
            })
            .unwrap()
            .candidate_id,
            expected
        );
    }
}

#[test]
fn selection_reports_the_applicable_counter_but_not_an_expired_value_or_identifier() {
    let mut pool = PoolScheduler::new();
    let mut source = plan();
    source.provider_quota = quota(80, "gpt-5", 37);
    source.provider_quota.windows[0].attribution.origin =
        Some(crate::quota::QuotaOrigin::SubscriptionUsage);
    source
        .provider_quota
        .windows
        .extend(quota(80, "private-other", 5).windows);
    pool.upsert(source);
    let mut report = |now_ms| {
        let selected = pool
            .select(SelectionRequest {
                model: "gpt-5",
                allowed_protocols: &[WireApi::Responses],
                scope: &Default::default(),
                tried: &Default::default(),
                response_affinity_key: None,
                prompt_affinity_key: None,
                now_ms,
            })
            .unwrap();
        serde_json::to_value(&selected.diagnostics).unwrap()
    };
    let fresh = report(100);
    assert_eq!(fresh["connector"], "kimi_code");
    assert_eq!(fresh["connectionMethod"], "subscription_key");
    assert_eq!(fresh["quotaRemainingBasisPoints"], 3700);
    assert_eq!(fresh["quotaOrigin"], "subscription_usage");
    assert_eq!(fresh["quotaFreshness"], "fresh");
    assert!(!fresh.to_string().contains("private-other"));
    let stale = report(250);
    assert!(stale["quotaRemainingBasisPoints"].is_null());
    assert!(stale["quotaOrigin"].is_null());
    assert_eq!(stale["quotaFreshness"], "stale");
}

#[test]
fn expiring_device_grant_is_rechecked_at_the_dispatch_boundary() {
    let mut pool = PoolScheduler::new();
    let mut source = candidate("device");
    source.key_access = Some(KeyAccess {
        connector: KeyConnector::Huggingface,
        grant_expires_at_ms: Some(120),
        extra_usage_disabled: false,
        reserve_basis_points: 0,
    });
    pool.upsert(source);
    assert_eq!(choice(&mut pool, 100).as_deref(), Some("device"));
    let budget = SharedRequestBudget::for_incoming_request(1);
    let reservation = pool
        .reserve_request_with_operation(
            "device",
            "gpt-5",
            119,
            RotationOperation::Text,
            Some(budget.request_id()),
            None,
        )
        .unwrap();
    budget.with_budget(|budget| {
        assert_eq!(
            pool.begin_rotation_dispatch(reservation, budget, 120, GenerationOnly),
            Err(DispatchStartError::CandidateChanged)
        );
        assert_eq!(budget.dispatches(), 0);
    });
    assert!(pool.release_reservation(reservation));
    assert!(choice(&mut pool, 121).is_none());
}

#[test]
fn plan_retains_source_transport_but_pins_subscription_spending_across_retries() {
    let mut pool = PoolScheduler::new();
    pool.upsert(candidate("metered"));
    pool.upsert(plan());
    assert_eq!(choice(&mut pool, 100).as_deref(), Some("plan"));
    assert_eq!(
        pool.candidate("plan").unwrap().kind,
        CandidateKind::ApiSource
    );
    let budget = SharedRequestBudget::for_incoming_request(2);
    let reservation = pool
        .reserve_request_with_operation(
            "plan",
            "gpt-5",
            100,
            RotationOperation::Text,
            Some(budget.request_id()),
            None,
        )
        .unwrap();
    assert!(pool.update_provider_quota("plan", KeyConnector::KimiCode, quota(101, "GPT-5", 0)));
    assert!(!pool.update_provider_quota("plan", KeyConnector::KimiCode, quota(99, "GPT-5", 99)));
    assert!(!pool.update_provider_quota(
        "plan",
        KeyConnector::MinimaxPlan,
        quota(102, "GPT-5", 99)
    ));
    budget.with_budget(|budget| {
        assert_eq!(
            pool.begin_rotation_dispatch(reservation, budget, 101, GenerationOnly),
            Err(DispatchStartError::CandidateChanged)
        );
        assert_eq!(budget.dispatches(), 0);
    });
    assert!(pool.release_reservation(reservation));
    assert_eq!(choice(&mut pool, 102), None);
    let mut policy = pool.migrated_pool_routing();
    policy.supply = PoolSupply::QuotaFallback;
    pool.set_pool_routing(policy).unwrap();
    assert_eq!(choice(&mut pool, 102).as_deref(), Some("metered"));
    pool.set_quota_stale_after_ms(5);
    assert_eq!(choice(&mut pool, 120), None);
    assert_eq!(choice(&mut pool, 250).as_deref(), Some("plan"));
}

#[test]
fn two_plan_issuers_must_agree_before_the_first_paid_dispatch() {
    let mut pool = PoolScheduler::new();
    pool.upsert(candidate("metered"));
    pool.upsert(plan());
    let mut mini = candidate("mini");
    mini.key_access = Some(KeyAccess {
        connector: KeyConnector::MinimaxPlan,
        grant_expires_at_ms: None,
        extra_usage_disabled: true,
        reserve_basis_points: 0,
    });
    pool.upsert(mini);
    let mut policy = pool.migrated_pool_routing();
    policy.supply = PoolSupply::QuotaFallback;
    pool.set_pool_routing(policy).unwrap();
    assert!(pool.update_provider_quota("plan", KeyConnector::KimiCode, quota(100, "gpt-5", 0)));
    assert_eq!(choice(&mut pool, 100).as_deref(), Some("mini"));
    let mut rounded = quota(101, "gpt-5", 0);
    let window = &mut rounded.windows[0];
    window.limit = 10_000;
    window.unit = ProviderQuotaUnit::BasisPoints;
    window.attribution.origin = Some(crate::quota::QuotaOrigin::PlanRemains);
    window.attribution.funding = Some(crate::quota::QuotaFunding::Included);
    assert!(pool.update_provider_quota("mini", KeyConnector::MinimaxPlan, rounded.clone()));
    assert_eq!(choice(&mut pool, 101), None);
    rounded.observed_at_ms = 102;
    rounded.windows[0].attribution.confirmed_exhaustion = true;
    assert!(pool.update_provider_quota("mini", KeyConnector::MinimaxPlan, rounded));
    assert_eq!(choice(&mut pool, 102).as_deref(), Some("metered"));
    assert!(pool.invalidate_provider_quota("mini", KeyConnector::MinimaxPlan, 103));
    assert_eq!(choice(&mut pool, 103), None);
    assert_ne!(choice(&mut pool, 250).as_deref(), Some("metered"));
}

#[test]
fn failed_refresh_prevents_paid_dispatch_and_reserve_use_until_new_evidence() {
    let mut pool = PoolScheduler::new();
    let mut source = plan();
    source.key_access.as_mut().unwrap().reserve_basis_points = 500;
    pool.upsert(source);
    pool.upsert(candidate("metered"));
    let mut policy = pool.migrated_pool_routing();
    policy.supply = PoolSupply::QuotaFallback;
    pool.set_pool_routing(policy).unwrap();
    let issuer = KeyConnector::KimiCode;
    assert!(pool.update_provider_quota("plan", issuer, quota(100, "gpt-5", 0)));
    assert_eq!(choice(&mut pool, 101).as_deref(), Some("metered"));
    assert!(!pool.invalidate_provider_quota("plan", issuer, 99));
    assert!(!pool.invalidate_provider_quota("plan", KeyConnector::MinimaxPlan, 101));
    assert_eq!(choice(&mut pool, 102).as_deref(), Some("metered"));
    assert!(pool.invalidate_provider_quota("plan", issuer, 102));
    assert!(!pool.dispatch_visible(
        "metered",
        "gpt-5",
        &[WireApi::Responses],
        &Default::default(),
        103,
    ));
    assert_eq!(choice(&mut pool, 103), None);
    assert!(pool.update_provider_quota("plan", issuer, quota(104, "gpt-5", 50)));
    assert_eq!(choice(&mut pool, 105).as_deref(), Some("plan"));
    assert!(pool.invalidate_provider_quota("plan", issuer, 106));
    assert_eq!(choice(&mut pool, 107), None);
    assert!(pool.update_provider_quota("plan", issuer, quota(108, "gpt-5", 45)));
    assert_eq!(choice(&mut pool, 109).as_deref(), Some("plan"));
}

#[test]
fn checkpoint_failure_keeps_new_and_old_denials_without_authorizing_paid_fallback() {
    let mut pool = PoolScheduler::new();
    pool.upsert(plan());
    pool.upsert(candidate("metered"));
    let mut policy = pool.migrated_pool_routing();
    policy.supply = PoolSupply::QuotaFallback;
    pool.set_pool_routing(policy).unwrap();
    let issuer = KeyConnector::KimiCode;
    let mut first = quota(100, "other", 0);
    first.windows.extend(quota(100, "gpt-5", 23).windows);
    assert!(pool.update_provider_quota("plan", issuer, first));
    assert_eq!(choice(&mut pool, 100).as_deref(), Some("plan"));
    let mut failed = quota(102, "gpt-5", 0);
    failed.windows.extend(quota(102, "other", 77).windows);
    assert!(pool.reject_provider_quota_checkpoint("plan", issuer, failed));
    let blocks = &pool.candidate("plan").unwrap().provider_quota.windows;
    assert_eq!(blocks.len(), 2);
    assert!(
        blocks
            .iter()
            .all(|w| w.retained_at_ms.is_some() && w.remaining == 0)
    );
    assert_eq!(choice(&mut pool, 103), None);
    assert!(pool.update_provider_quota("plan", issuer, quota(105, "gpt-5", 0)));
    assert_eq!(choice(&mut pool, 106).as_deref(), Some("metered"));
    assert!(!pool.reject_provider_quota_checkpoint("plan", issuer, quota(104, "gpt-5", 30)));
    assert_eq!(choice(&mut pool, 107).as_deref(), Some("metered"));
    assert!(pool.reject_provider_quota_checkpoint("plan", issuer, quota(108, "gpt-5", 30)));
    assert_eq!(choice(&mut pool, 109), None);
    assert_eq!(choice(&mut pool, 250).as_deref(), Some("plan"));
}

#[test]
fn a_dispatched_key_plan_cannot_be_replaced_by_a_metered_retry() {
    let mut pool = PoolScheduler::new();
    pool.upsert(candidate("metered"));
    pool.upsert(plan());
    let request = RotationRequestId(19);
    let mut budget = RotationRequestBudget::default_for(request);
    let reserve = |pool: &mut PoolScheduler, id| {
        pool.reserve_request_with_operation(
            id,
            "gpt-5",
            100,
            RotationOperation::Text,
            Some(request),
            None,
        )
        .unwrap()
    };
    let first = reserve(&mut pool, "plan");
    pool.begin_rotation_dispatch(first, &mut budget, 100, GenerationOnly)
        .unwrap();
    assert!(budget.account_only);
    pool.cancel_rotation(first, &budget, 100, true).unwrap();
    assert!(pool.release_reservation(first));
    pool.remove("plan");
    let retry = reserve(&mut pool, "metered");
    assert_eq!(
        pool.begin_rotation_dispatch(retry, &mut budget, 100, GenerationOnly),
        Err(DispatchStartError::CandidateChanged)
    );
    assert_eq!(budget.dispatches(), 1);
    assert!(pool.release_reservation(retry));
}

#[test]
fn missing_plan_cannot_charge_a_backup_or_escape_source_acl() {
    let mut pool = PoolScheduler::new();
    pool.upsert(candidate("metered"));
    let plan = plan();
    let mut guards = AccountSchedulingResources::default();
    guards.guard_unavailable_subscription(
        &plan.id,
        plan.key_access.unwrap(),
        &["gpt-5".into()],
        &[],
        Default::default(),
    );
    assert!(pool.set_account_scheduling_resources(guards));
    assert!(choice(&mut pool, 100).is_none());
    let scope = CandidateScope {
        source_ids: Some(["metered".into()].into()),
        ..Default::default()
    };
    assert_eq!(
        pool.allowed_supply("gpt-5", &[WireApi::Responses], &scope, 100),
        Some(SupplyClass::Metered)
    );
}

#[test]
fn reserve_requires_fresh_matching_evidence_without_making_other_models_exhausted() {
    let mut pool = PoolScheduler::new();
    let mut plan = plan();
    plan.key_access.as_mut().unwrap().reserve_basis_points = 500;
    pool.upsert(plan);
    pool.upsert(candidate("metered"));
    assert!(choice(&mut pool, 100).is_none());
    for (at, model, left, allowed) in [
        (101, "other", 40, false),
        (102, "gpt-5", 5, false),
        (103, "gpt-5", 6, true),
    ] {
        assert!(pool.update_provider_quota("plan", KeyConnector::KimiCode, quota(at, model, left)));
        assert_eq!(choice(&mut pool, at).as_deref(), allowed.then_some("plan"));
    }
    pool.set_quota_stale_after_ms(5);
    assert!(choice(&mut pool, 115).is_none());
}

#[test]
fn a_verified_refill_replaces_a_pre_upgrade_block_in_both_scheduler_views() {
    use crate::quota::{QuotaFunding, QuotaOrigin, QuotaPeriod};

    let mut pool = PoolScheduler::new();
    let mut source = plan();
    let mut saved = quota(90, "gpt-5", 0);
    saved.windows[0].retained_at_ms = Some(90);
    source.provider_quota = saved;
    pool.upsert(source);
    pool.upsert(candidate("metered"));
    let mut policy = pool.migrated_pool_routing();
    policy.supply = PoolSupply::QuotaFallback;
    pool.set_pool_routing(policy).unwrap();
    assert_eq!(choice(&mut pool, 100), None);

    let mut refill = quota(110, "gpt-5", 70);
    let attribution = &mut refill.windows[0].attribution;
    attribution.origin = Some(QuotaOrigin::SubscriptionUsage);
    attribution.funding = Some(QuotaFunding::Included);
    attribution.period = Some(QuotaPeriod::Rolling);
    assert!(pool.update_provider_quota("plan", KeyConnector::KimiCode, refill));
    assert_eq!(choice(&mut pool, 111).as_deref(), Some("plan"));
    assert_eq!(
        pool.candidate("plan").unwrap().provider_quota.windows.len(),
        1
    );
}
