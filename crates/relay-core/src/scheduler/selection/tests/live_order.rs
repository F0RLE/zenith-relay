use super::*;

fn source_snapshot() -> CandidateRuntimeSnapshot {
    CandidateRuntimeSnapshot {
        candidate_id: "source".into(),
        member_key: "source:source".into(),
        dispatch_slots: 1,
        minute_wait: false,
        runtime_wait: false,
        affinity_work: 0,
        display_rank: 0,
        kind: CandidateKind::ApiSource,
        available: true,
        quota_wait: false,
        linked_quota_wait: false,
        balance_wait: false,
        capacity_wait: false,
        next_for_new_request: false,
        selection_rank: None,
        resource_headroom: None,
        activity_revision: 0,
        runtime_id: 0,
        in_flight: 0,
        active_request_count: 0,
        active_models: Vec::new(),
        model_retries: Vec::new(),
        all_models_have_retry: false,
        last_used_at_ms: None,
        next_retry_at_ms: None,
        recovery_at_ms: None,
        half_open: false,
        dispatches: 0,
    }
}

#[test]
fn model_readiness_keeps_waits_scoped_and_distinguishes_busy_from_quota() {
    let mut row = source_snapshot();
    row.model_retries.push(ModelRetryRuntime {
        model: "Model-A".into(),
        retry_at_ms: 100,
    });
    assert_eq!(row.model_readiness("model-a", 99), ModelReadiness::Retry);
    assert_eq!(row.model_readiness("model-b", 99), ModelReadiness::Ready);
    assert_eq!(row.model_readiness("model-a", 100), ModelReadiness::Ready);
    row.available = false;
    assert_eq!(
        row.model_readiness("model-b", 99),
        ModelReadiness::Unavailable
    );
    row.capacity_wait = true;
    assert_eq!(row.model_readiness("model-b", 99), ModelReadiness::Busy);
    assert_eq!(row.model_readiness("model-a", 99), ModelReadiness::Retry);
    row.quota_wait = true;
    assert_eq!(row.model_readiness("model-a", 99), ModelReadiness::Quota);
}

#[test]
fn runtime_snapshot_keeps_the_management_wire_shape() {
    let mut value = serde_json::to_value(source_snapshot()).unwrap();
    assert_eq!(value["memberKey"], "source:source");
    assert_eq!(value["quotaWait"], false);
    assert_eq!(value["activeRequestCount"], 0);
    assert_eq!(value["activeModels"], serde_json::json!([]));
    assert_eq!(value["modelRetries"], serde_json::json!([]));
    assert!(value.get("active_request_count").is_none());
    assert!(value.get("resourceHeadroom").is_none());
    assert!(value.get("linkedQuotaWait").is_none());
    assert!(value.get("balanceWait").is_none());
    assert!(value.get("allModelsHaveRetry").is_none());
    value.as_object_mut().unwrap().remove("quotaWait");
    value.as_object_mut().unwrap().remove("capacityWait");
    value.as_object_mut().unwrap().remove("memberKey");
    let restored: CandidateRuntimeSnapshot = serde_json::from_value(value).unwrap();
    assert!(restored.member_key.is_empty());
    assert!(!restored.quota_wait);
    assert!(!restored.linked_quota_wait);
    assert!(!restored.balance_wait);
    assert!(!restored.capacity_wait);
    assert!(!restored.all_models_have_retry);
    assert!(restored.resource_headroom.is_none());
    assert!(restored.selection_rank.is_none());
}

#[test]
fn runtime_marks_timed_retries_covering_every_model_in_scope() {
    let mut scheduler = PoolScheduler::new();
    let mut account = oauth_candidate("account");
    account
        .models
        .extend(["gpt-other".into(), "gpt-off".into()]);
    scheduler.upsert(account);
    let scope = CandidateScope::default();
    let protocols = &[WireApi::Responses];
    let rules = ModelRules::from_allow_deny(&[], &["gpt-off".into()]);
    assert!(scheduler.set_cooldown_with_reason(
        "account",
        "gpt-5",
        200,
        CooldownReason::QuotaExhausted
    ));
    assert!(!scheduler.runtime_order_for(&scope, &rules, protocols, 100)[0].all_models_have_retry);
    assert!(scheduler.set_cooldown_with_reason(
        "account",
        "gpt-other",
        300,
        CooldownReason::QuotaExhausted
    ));
    let full = scheduler
        .runtime_order_for(&scope, &rules, protocols, 100)
        .remove(0);
    assert_eq!(full.model_retries.len(), 2);
    assert!(full.all_models_have_retry);
    assert_eq!(
        serde_json::to_value(full).unwrap()["allModelsHaveRetry"],
        true
    );
    assert!(!scheduler.runtime_order_for(&scope, &rules, protocols, 200)[0].all_models_have_retry);
    assert!(
        !scheduler.runtime_order_for(&scope, &ModelRules::default(), protocols, 100)[0]
            .all_models_have_retry
    );
    let empty = ModelRules::from_allow_deny(&[], &["*".into()]);
    let empty = scheduler
        .runtime_order_for(&scope, &empty, protocols, 100)
        .remove(0);
    assert!(empty.model_retries.is_empty());
    assert!(!empty.all_models_have_retry);
}

#[test]
fn runtime_snapshots_use_owner_identity_independent_of_route_ids() {
    let mut scheduler = PoolScheduler::new();
    let mut account = oauth_candidate("account-route");
    account.account_id = Some("shared::id".into());
    scheduler.upsert(account);
    for id in ["direct-source-route", "bridged::route"] {
        let mut source = candidate(id);
        source.source_id = "shared::id".into();
        scheduler.upsert(source);
    }
    let keys = scheduler
        .runtime_order(100)
        .into_iter()
        .map(|candidate| (candidate.candidate_id, candidate.member_key))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(keys.len(), 3);
    assert_eq!(keys["account-route"], "account:shared::id");
    assert_eq!(keys["direct-source-route"], "source:shared::id");
    assert_eq!(keys["bridged::route"], "source:shared::id");
}

#[test]
fn runtime_quota_wait_preserves_the_cause_without_inventing_missing_counters() {
    let mut scheduler = PoolScheduler::new();
    let mut member = candidate("member");
    member.quota = CandidateQuota::Unknown;
    scheduler.upsert(member);
    assert!(!scheduler.runtime_order(100)[0].quota_wait);
    for reason in [
        CooldownReason::Mandatory,
        CooldownReason::Transient,
        CooldownReason::RateLimit,
        CooldownReason::QuotaExhausted,
        CooldownReason::InsufficientBalance,
    ] {
        let mut paused = scheduler.clone();
        assert_eq!(
            paused.set_cooldown_with_reason("member", "*", 200, reason),
            reason != CooldownReason::Transient
        );
        let waiting = paused.runtime_order(100).remove(0);
        assert_eq!(waiting.quota_wait, reason == CooldownReason::QuotaExhausted);
        assert_eq!(
            waiting.balance_wait,
            reason == CooldownReason::InsufficientBalance
        );
        assert_eq!(waiting.available, reason == CooldownReason::Transient);
        assert_eq!(
            waiting.next_retry_at_ms,
            (reason != CooldownReason::Transient).then_some(200)
        );
        let recovered = paused.runtime_order(200).remove(0);
        assert!(recovered.available);
        assert!(!recovered.quota_wait);
        assert!(!recovered.balance_wait);
    }
    let member = scheduler.candidates.get_mut("member").unwrap();
    member.quota = CandidateQuota::Exhausted;
    member.quota_updated_at_ms = Some(200);
    let exhausted = scheduler.runtime_order(200).remove(0);
    assert!(!exhausted.available);
    assert!(exhausted.quota_wait);
}

#[test]
fn runtime_quota_wait_uses_the_last_exhausted_window_reset() {
    use crate::quota::{QuotaSnapshot, QuotaWindow, QuotaWindowInput, QuotaWindowKind, ResetTime};

    for secondary_reset in [Some(5_000), None] {
        let window = |kind: QuotaWindowKind, reset: Option<u64>| {
            QuotaWindow::normalize(
                QuotaWindowInput {
                    kind,
                    available_percent: Some(0.0),
                    explicitly_full: None,
                    reset: reset.map(ResetTime::AbsoluteUnixMilliseconds),
                    window_minutes: Some(if kind == QuotaWindowKind::Primary {
                        300
                    } else {
                        10_080
                    }),
                    provider_cycle_id: None,
                    observed_at_ms: 100,
                },
                None,
            )
            .unwrap()
        };
        let quota = QuotaSnapshot {
            primary: Some(window(QuotaWindowKind::Primary, Some(2_000))),
            secondary: Some(window(QuotaWindowKind::Secondary, secondary_reset)),
            updated_at_ms: Some(100),
            ..Default::default()
        };
        let state = crate::CandidateQuotaState::from_snapshot(&quota, 100, 60_000);
        let mut member = oauth_candidate("synthetic-exhausted-windows");
        member.quota = state.quota;
        member.quota_updated_at_ms = state.updated_at_ms;
        member.quota_reset_at_ms = state.reset_at_ms;
        let mut scheduler = PoolScheduler::new();
        scheduler.upsert(member);
        let waiting = scheduler.runtime_order(100).remove(0);
        assert!(!waiting.available);
        assert!(waiting.quota_wait);
        assert_eq!(waiting.next_retry_at_ms, secondary_reset);
        assert_eq!(
            waiting.model_retries.first().map(|retry| retry.retry_at_ms),
            secondary_reset
        );
    }
}

#[test]
fn full_quota_refresh_keeps_rate_limit_until_its_deadline() {
    for scope in ["*", "gpt-5"] {
        let mut scheduler = PoolScheduler::new();
        let mut member = candidate("member");
        member.quota = CandidateQuota::Exhausted;
        member.quota_updated_at_ms = Some(100);
        scheduler.upsert(member);
        assert!(scheduler.runtime_order(100)[0].quota_wait);
        assert!(scheduler.set_cooldown_with_reason(
            "member",
            scope,
            300,
            CooldownReason::RateLimit,
        ));
        assert!(scheduler.update_candidate_availability_at(
            "member",
            true,
            CandidateHealth::Healthy,
            CandidateQuota::Available(10_000),
            Some(200),
        ));

        let waiting = scheduler.runtime_order(200).remove(0);
        assert!(!waiting.available);
        assert!(!waiting.quota_wait);
        assert_eq!(waiting.next_retry_at_ms, Some(300));
        assert_eq!(
            waiting
                .resource_headroom
                .unwrap()
                .quota_remaining_basis_points,
            Some(10_000)
        );

        let recovered = scheduler.runtime_order(300).remove(0);
        assert!(recovered.available);
        assert!(!recovered.quota_wait);
        assert_eq!(recovered.next_retry_at_ms, None);
    }
}

#[test]
fn runtime_headroom_uses_independent_admission_freshness_clocks() {
    let mut scheduler = PoolScheduler::new();
    scheduler.set_quota_stale_after_ms(10);
    let mut member = candidate("member");
    member.quota = CandidateQuota::Available(9_000);
    member.quota_updated_at_ms = Some(100);
    member.provider_credits_micro_units = Some(2_000_000);
    member.provider_credits_observed_at_ms = Some(1);
    scheduler.upsert(member);
    let fresh = scheduler
        .runtime_order(100)
        .remove(0)
        .resource_headroom
        .unwrap();
    assert_eq!(fresh.quota_remaining_basis_points, Some(9_000));
    assert_eq!(fresh.provider_credits_micro_units, None);
    assert!(!fresh.provider_credits_unlimited);
    let member = scheduler.candidates.get_mut("member").unwrap();
    member.provider_credits_observed_at_ms = Some(111);
    let credit_only = scheduler
        .runtime_order(111)
        .remove(0)
        .resource_headroom
        .unwrap();
    assert_eq!(credit_only.quota_remaining_basis_points, None);
    assert_eq!(credit_only.provider_credits_micro_units, Some(2_000_000));
    let member = scheduler.candidates.get_mut("member").unwrap();
    member.provider_credits_unlimited = true;
    let unlimited = scheduler
        .runtime_order(111)
        .remove(0)
        .resource_headroom
        .unwrap();
    assert_eq!(unlimited.provider_credits_micro_units, None);
    assert!(unlimited.provider_credits_unlimited);
    let stale = scheduler
        .runtime_order(122)
        .remove(0)
        .resource_headroom
        .unwrap();
    assert_eq!(stale.quota_remaining_basis_points, None);
    assert_eq!(stale.provider_credits_micro_units, None);
    assert!(!stale.provider_credits_unlimited);
}
#[test]
fn runtime_order_uses_scheduler_preference_and_exposes_live_state() {
    let mut scheduler = PoolScheduler::new();
    scheduler.upsert(candidate("first"));
    scheduler.upsert(candidate("second"));

    let initial = scheduler.runtime_order(50);
    assert_eq!(initial[0].candidate_id, "first");
    assert!(initial.iter().all(|candidate| candidate.available));

    assert!(scheduler.reserve_for("first", "gpt-5", 50));
    let loaded = scheduler.runtime_order(50);
    assert_eq!(loaded[0].candidate_id, "first");
    assert_eq!(loaded[0].in_flight, 1);
    assert_eq!(loaded[0].active_request_count, 1);
    assert_eq!(
        loaded[0].active_models,
        vec![ActiveModelRuntime {
            model: "gpt-5".into(),
            request_count: 1,
        }]
    );
    assert_eq!(loaded[0].dispatches, 0);
    assert_eq!(loaded[0].last_used_at_ms, None);
    assert_eq!(
        scheduler
            .select(SelectionRequest {
                model: "gpt-5",
                allowed_protocols: &[WireApi::Responses],
                scope: &CandidateScope::default(),
                tried: &HashSet::new(),
                response_affinity_key: None,
                prompt_affinity_key: None,
                now_ms: 50,
            })
            .unwrap()
            .candidate_id,
        "second"
    );
    assert!(scheduler.record_success("first", "gpt-5", 75));
    assert_eq!(scheduler.runtime_order(75)[0].last_used_at_ms, Some(75));

    assert!(scheduler.set_cooldown("second", "gpt-5", 100));
    let cooling = scheduler.runtime_order(50);
    let second = cooling
        .iter()
        .find(|candidate| candidate.candidate_id == "second")
        .unwrap();
    assert!(!second.available);
    assert_eq!(second.next_retry_at_ms, Some(100));
    assert_eq!(
        second.model_retries,
        vec![ModelRetryRuntime {
            model: "gpt-5".into(),
            retry_at_ms: 100,
        }]
    );

    assert!(scheduler.reserve_for("second", "gpt-5", 101));
    let probing = scheduler.runtime_order(101);
    let second = probing
        .iter()
        .find(|candidate| candidate.candidate_id == "second")
        .unwrap();
    assert!(!second.half_open);
    assert!(second.available);
}
#[test]
fn runtime_order_groups_parallel_requests_by_active_model() {
    let mut scheduler = PoolScheduler::new();
    let mut first = candidate("first");
    first
        .models
        .extend(["claude-opus-5".to_string(), "gpt-image-2".to_string()]);
    scheduler.upsert(first);

    assert!(scheduler.reserve_for("first", "GPT-5", 50));
    assert!(scheduler.reserve_for("first", "gpt-5", 50));
    assert!(scheduler.reserve_for("first", "claude-opus-5", 50));
    assert!(scheduler.reserve_image_for("first", "gpt-image-2", 50));

    let snapshot = scheduler.runtime_order(50).remove(0);
    assert_eq!(snapshot.in_flight, 3);
    assert_eq!(snapshot.active_request_count, 4);
    assert_eq!(
        snapshot.active_models,
        vec![
            ActiveModelRuntime {
                model: "claude-opus-5".into(),
                request_count: 1,
            },
            ActiveModelRuntime {
                model: "gpt-5".into(),
                request_count: 2,
            },
            ActiveModelRuntime {
                model: "gpt-image-2".into(),
                request_count: 1,
            },
        ]
    );

    assert!(scheduler.release_for("first", Some("gpt-5")));
    assert!(scheduler.release_for("first", Some("gpt-5")));
    assert!(scheduler.release_for("first", Some("claude-opus-5")));
    assert!(scheduler.release_image_for("first", Some("gpt-image-2")));
    let released = scheduler.runtime_order(50).remove(0);
    assert_eq!(released.active_request_count, 0);
    assert!(released.active_models.is_empty());
}
