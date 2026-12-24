use super::*;
use crate::scheduler::rotation::DispatchCharge::GenerationOnly;
mod admission;
mod affinity;
mod automatic;
mod cache_owner;
mod capacity;
mod display_order;
mod large_pool;
mod live_order;
mod plan_priority;
mod policy;
mod preview;
mod provider_backoff;
mod provider_keys;
mod quota_limits;
mod rate_limits;
mod recovery;
mod rotation;
mod rotation_debug;
mod warm_fallback;

#[test]
fn scheduling_evidence_is_account_scoped_and_cannot_survive_removal() {
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(oauth_candidate("account"));
    scheduler.upsert(candidate("source"));
    let deadline = crate::quota::QuotaSpendDeadline {
        reset_credits: None,
        expires_at_ms: 5_000,
        observed_at_ms: 100,
        valid_until_ms: 1_000,
    };
    let reference = CandidateQuotaReference {
        source_account_id: "linked-reader".into(),
        remaining_basis_points: 4_000,
        observed_at_ms: 100,
        valid_until_ms: Some(1_000),
        block_when_exhausted: true,
        expected_reset_at_ms: None,
    };
    let resources = AccountSchedulingResources {
        spend_deadlines: BTreeMap::from([
            ("account".into(), deadline),
            ("source".into(), deadline),
            ("missing".into(), deadline),
        ]),
        quota_references: BTreeMap::from([
            ("account".into(), reference.clone()),
            ("source".into(), reference.clone()),
            ("missing".into(), reference.clone()),
        ]),
        ..Default::default()
    };
    assert!(scheduler.set_account_scheduling_resources(resources.clone()));
    assert!(!scheduler.set_account_scheduling_resources(resources.clone()));
    assert_eq!(scheduler.account_resources.spend_deadlines.len(), 1);
    assert_eq!(scheduler.account_resources.quota_references.len(), 1);
    let projected = scheduler
        .rotation_candidate(&oauth_candidate("account"))
        .unwrap();
    assert_eq!(projected.spend_deadline, Some(deadline));
    assert_eq!(projected.quota_reference, Some(reference));
    assert_eq!(projected.capacity_key, account_member_key("account"));

    scheduler.upsert(candidate("account"));
    assert_eq!(
        scheduler.account_resources,
        AccountSchedulingResources::default(),
        "a replaced identity must not inherit account observations"
    );
    scheduler.upsert(oauth_candidate("account"));
    assert_eq!(
        scheduler.account_resources,
        AccountSchedulingResources::default()
    );
    assert!(scheduler.set_account_scheduling_resources(resources));
    scheduler.remove("account");
    scheduler.upsert(oauth_candidate("account"));
    assert_eq!(
        scheduler.account_resources,
        AccountSchedulingResources::default()
    );
}
use crate::ModelRules;
use crate::scheduler::{CandidateKind, CandidateQuota};
use std::collections::{BTreeSet, HashSet};

#[test]
fn explicit_image_routes_survive_other_requests_without_polluting_inventory() {
    let mut scheduler = PoolScheduler::new();
    for id in ["first", "second"] {
        let mut candidate = oauth_candidate(id);
        candidate.native_images = true;
        scheduler.upsert(candidate);
    }
    let model = format!("gpt-image-{}", "x".repeat(256 - "gpt-image-".len()));
    let first = scheduler
        .reserve_request("first", &model, 100, true)
        .unwrap();
    let second = scheduler
        .reserve_request("second", "gpt-image-another-synthetic", 100, true)
        .unwrap();
    assert!(select(&mut scheduler, &HashSet::new()).is_some());
    let key = PoolScheduler::rotation_route_key(&model, RotationOperation::Image);
    let candidate = scheduler.candidate("first").unwrap();
    assert_eq!(candidate.models, BTreeSet::from(["gpt-5".into()]));
    let lease = &scheduler.rotation_leases[&first];
    let mut budget = RotationRequestBudget::default_for(lease.request_id);
    assert!(
        scheduler
            .begin_rotation_dispatch(first, &mut budget, 100, GenerationOnly)
            .is_ok()
    );
    scheduler
        .cancel_rotation(first, &budget, 101, true)
        .unwrap();
    assert!(scheduler.release_reservation(first));
    assert!(scheduler.release_reservation(second));
    assert!(select(&mut scheduler, &HashSet::new()).is_some());
    assert!(
        !scheduler
            .rotation
            .candidate("first")
            .unwrap()
            .routes
            .contains_key(&key)
    );
}

#[test]
fn invalidated_catalog_does_not_keep_old_admissions_or_spend_a_dispatch() {
    use crate::scheduler::rotation::DispatchStartError;

    for models in [
        BTreeSet::new(),
        BTreeSet::from(["gpt-5".into(), "\n".into()]),
    ] {
        let mut scheduler = PoolScheduler::new();
        let mut account = oauth_candidate("account");
        scheduler.upsert(account.clone());
        let reservation = scheduler
            .reserve_request("account", "gpt-5", 100, false)
            .unwrap();
        let mut budget =
            RotationRequestBudget::default_for(scheduler.rotation_leases[&reservation].request_id);

        account.models = models;
        scheduler.upsert(account);
        assert!(select(&mut scheduler, &HashSet::new()).is_none());
        assert!(scheduler.rotation.candidate("account").is_none());
        assert_eq!(
            scheduler.begin_rotation_dispatch(reservation, &mut budget, 101, GenerationOnly),
            Err(DispatchStartError::CandidateChanged)
        );
        assert_eq!(budget.dispatches(), 0);
        assert!(scheduler.release_reservation(reservation));

        scheduler.upsert(oauth_candidate("account"));
        assert!(select(&mut scheduler, &HashSet::new()).is_some());
        assert_eq!(scheduler.active_request_count("account"), 0);
    }
}

#[test]
fn behavior_profile_projects_to_rotation_limits() {
    let mut scheduler = PoolScheduler::new();
    let mut member = candidate("partner");
    member.behavior = Some(crate::providers::client_profile::BehaviorProfile {
        max_concurrency: 1,
        requests_per_minute: 7,
        jitter_ms: 123,
        cooldown_ms: 456,
        session_affinity: false,
    });
    let projected = scheduler.rotation_candidate(&member).unwrap();
    assert_eq!(projected.max_concurrency, 1);
    assert_eq!(projected.requests_per_minute, 7);
    assert_eq!(projected.jitter_ms, 123);
    assert_eq!(projected.cooldown_ms, 456);
    assert!(!projected.session_affinity);
    scheduler.upsert(member.clone());
    for (owner, effective) in [(3, 3), (20, 7), (0, 7)] {
        let mut policy = scheduler.migrated_pool_routing();
        policy.members[0].requests_per_minute = owner;
        scheduler.set_pool_routing(policy).unwrap();
        let projected = scheduler.rotation_candidate(&member).unwrap();
        assert_eq!(projected.requests_per_minute, effective);
        assert_eq!(projected.max_concurrency, 1);
    }
}

fn candidate(id: &str) -> RuntimeCandidate {
    RuntimeCandidate {
        id: id.to_string(),
        kind: CandidateKind::ApiSource,
        key_access: None,
        provider_quota: Default::default(),
        source_id: id.to_string(),
        account_id: None,
        cohort: String::new(),
        protocol: WireApi::Responses,
        model_protocols: BTreeMap::new(),
        enabled: true,
        draining: false,
        priority: 0,
        weight: 1,
        models: ["gpt-5".to_string()].into(),
        native_images: false,
        model_rules: ModelRules::default(),
        health: CandidateHealth::Healthy,
        quota: CandidateQuota::Unknown,
        provider_credits_micro_units: None,
        provider_credits_unlimited: false,
        provider_credits_observed_at_ms: None,
        quota_updated_at_ms: None,
        quota_limit_evidence: Default::default(),
        quota_reset_at_ms: None,
        cooldowns: BTreeMap::new(),
        last_used_at: None,

        secret_available: true,
        behavior: None,
    }
}

#[test]
fn explicit_image_ids_keep_model_scoped_provider_backoff() {
    let mut scheduler = PoolScheduler::new();
    let model = "gpt-image-future-synthetic";
    let mut candidate = oauth_candidate("account");
    candidate.native_images = true;
    candidate.cooldowns.insert(model.into(), 500);
    scheduler.upsert(candidate);
    let scope = CandidateScope::default();
    let tried = HashSet::new();
    for (now_ms, ready) in [(100, false), (499, false), (500, true)] {
        scheduler.sync_all_rotation_candidates();
        let selected = scheduler.select_image(SelectionRequest {
            model,
            allowed_protocols: &[WireApi::Responses],
            scope: &scope,
            tried: &tried,
            response_affinity_key: None,
            prompt_affinity_key: None,
            now_ms,
        });
        assert_eq!(selected.is_some(), ready, "time={now_ms}");
    }
}

fn oauth_candidate(id: &str) -> RuntimeCandidate {
    RuntimeCandidate {
        kind: CandidateKind::OAuthAccount,
        account_id: Some(id.to_string()),
        ..candidate(id)
    }
}

fn select(scheduler: &mut PoolScheduler, tried: &HashSet<String>) -> Option<Selection> {
    scheduler.select(SelectionRequest {
        model: "gpt-5",
        allowed_protocols: &[WireApi::Responses, WireApi::ChatCompletions],
        scope: &CandidateScope::default(),
        tried,
        response_affinity_key: None,
        prompt_affinity_key: None,
        now_ms: 100,
    })
}

fn select_image(scheduler: &mut PoolScheduler, tried: &HashSet<String>) -> Option<Selection> {
    scheduler.select_image(SelectionRequest {
        model: "gpt-image-2",
        allowed_protocols: &[WireApi::Responses, WireApi::ChatCompletions],
        scope: &CandidateScope::default(),
        tried,
        response_affinity_key: None,
        prompt_affinity_key: None,
        now_ms: 100,
    })
}
