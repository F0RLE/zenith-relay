use super::*;
use crate::{PoolMemberKind, PoolRoutingMember, PoolRoutingPolicy};

fn pool_rotation_view(
    policy: &PoolRoutingPolicy,
    sources: &[SourceSummary],
    accounts: &[AccountSummary],
    runtime_order: &[CandidateRuntimeSnapshot],
    now_ms: u64,
) -> PoolRotationView {
    PoolRotationProjection::new(policy, sources, accounts)
        .view(&RuntimeMemberIndex::new(runtime_order, now_ms))
}

fn rotation_policy(sources: &[SourceSummary], accounts: &[AccountSummary]) -> PoolRoutingPolicy {
    let member = |kind, id: &str| PoolRoutingMember {
        kind,
        id: id.to_owned(),
        weight: 1,
        max_concurrency: 0,
        requests_per_minute: 0,
    };
    PoolRoutingPolicy {
        members: accounts
            .iter()
            .map(|account| member(PoolMemberKind::Account, &account.id))
            .chain(
                sources
                    .iter()
                    .map(|source| member(PoolMemberKind::Source, &source.id)),
            )
            .collect(),
        ..Default::default()
    }
}

#[test]
fn lightweight_rotation_recovers_transient_statuses_from_live_admission() {
    let mut account = account_summary(true, &["model"]);
    account.operational_status = OperationalStatus::Unavailable;
    let mut source = source_summary("source", &["model"]);
    source.operational_status = OperationalStatus::Unavailable;
    let policy = rotation_policy(
        std::slice::from_ref(&source),
        std::slice::from_ref(&account),
    );
    let projection = PoolRotationProjection::new(&policy, &[source], &[account]);
    let mut runtime = [
        runtime_account("account", true),
        runtime_source("source", "source", true),
    ];
    let ready = projection.view(&RuntimeMemberIndex::new(&runtime, 100));
    assert!(
        ready
            .member_statuses
            .values()
            .all(|status| *status == OperationalStatus::Rotation)
    );
    runtime[0].available = false;
    runtime[0].quota_wait = true;
    runtime[1].available = false;
    runtime[1].capacity_wait = true;
    let waiting = projection.view(&RuntimeMemberIndex::new(&runtime, 100));
    assert_eq!(
        waiting.member_statuses["account:account"],
        OperationalStatus::QuotaWait
    );
    assert_eq!(
        waiting.member_statuses["source:source"],
        OperationalStatus::Rotation
    );
    runtime
        .iter_mut()
        .for_each(|candidate| candidate.available = true);
    assert!(
        projection
            .view(&RuntimeMemberIndex::new(&runtime, 100))
            .member_statuses
            .values()
            .all(|status| *status == OperationalStatus::Rotation)
    );
}

#[test]
fn image_capacity_wait_is_not_an_unavailable_member() {
    let mut account = account_summary(true, &[crate::IMAGE_API_MODEL]);
    account.operational_status = OperationalStatus::Unavailable;
    let policy = rotation_policy(&[], std::slice::from_ref(&account));
    let projection = PoolRotationProjection::new(&policy, &[], &[account]);
    let mut runtime = runtime_account("account", false);
    runtime.capacity_wait = true;
    runtime.active_request_count = 1;
    runtime.active_models = vec![crate::ActiveModelRuntime {
        model: crate::IMAGE_API_MODEL.into(),
        request_count: 1,
    }];
    let busy = projection.view(&RuntimeMemberIndex::new(
        std::slice::from_ref(&runtime),
        100,
    ));
    assert_eq!(
        busy.member_statuses["account:account"],
        OperationalStatus::Rotation
    );

    runtime.capacity_wait = false;
    let blocked = projection.view(&RuntimeMemberIndex::new(&[runtime], 100));
    assert_eq!(
        blocked.member_statuses["account:account"],
        OperationalStatus::Unavailable
    );
}

#[test]
fn shared_member_index_keeps_busy_work_distinct_from_available_routes() {
    let account = account_summary(true, &["model"]);
    let mut source = source_summary(&account.id, &["model"]);
    source.operational_status = OperationalStatus::Unavailable;
    let mut image = runtime_source("image-route", &source.id, false);
    image.capacity_wait = true;
    image.active_request_count = 1;
    let routes = [runtime_account(&account.id, true), image];
    let index = RuntimeMemberIndex::new(&routes, 100);
    assert!(index.account(&account.id).unwrap().operational);
    assert!(!index.source_available(&source.id));

    let sources = [source];
    let accounts = [account];
    let policy = rotation_policy(&sources, &accounts);
    let view = PoolRotationProjection::new(&policy, &sources, &accounts).view(&index);
    assert_eq!(view.member_order, ["source:account", "account:account"]);
    assert_eq!(
        view.member_statuses["source:account"],
        OperationalStatus::Rotation
    );
}

#[test]
fn lightweight_rotation_never_recovers_inventory_blocks_from_activity() {
    for reason in [
        AccountRoutingBlockReason::SecretUnavailable,
        AccountRoutingBlockReason::ReauthRequired,
        AccountRoutingBlockReason::ProxyUnavailable,
        AccountRoutingBlockReason::QuotaExhausted,
        AccountRoutingBlockReason::AccountUnhealthy,
    ] {
        let mut account = account_summary(true, &["model"]);
        account.routing_block_reason = Some(reason);
        account.operational_status = if reason == AccountRoutingBlockReason::QuotaExhausted {
            OperationalStatus::QuotaWait
        } else {
            OperationalStatus::Unavailable
        };
        let policy = rotation_policy(&[], std::slice::from_ref(&account));
        let mut runtime = runtime_account("account", true);
        runtime.active_request_count = 1;
        let view = pool_rotation_view(&policy, &[], &[account.clone()], &[runtime], 100);
        assert_eq!(
            view.member_statuses["account:account"],
            account.operational_status
        );
    }
    for (disabled, draining, recovery, plan_disabled) in [
        (true, false, false, false),
        (false, true, false, false),
        (false, false, true, false),
        (false, false, false, true),
    ] {
        let mut account = account_summary(true, &["model"]);
        account.enabled = !disabled;
        account.draining = draining;
        account.recovery_required = recovery;
        account.last_error_code = plan_disabled.then(|| "siwc_plan_use_disabled".into());
        account.operational_status = if disabled {
            OperationalStatus::Disabled
        } else {
            OperationalStatus::Unavailable
        };
        let policy = rotation_policy(&[], std::slice::from_ref(&account));
        let runtime = runtime_account("account", true);
        let view = pool_rotation_view(&policy, &[], &[account.clone()], &[runtime], 100);
        assert_eq!(
            view.member_statuses["account:account"],
            account.operational_status
        );
    }
}

#[test]
fn rotation_view_keeps_inventory_and_deduplicates_source_bindings() {
    let mut source = source_summary("source::nested", &["model"]);
    source.operational_status = OperationalStatus::Unavailable;
    let mut neighbor = source_summary("source::nested::responses", &["model"]);
    neighbor.operational_status = OperationalStatus::Unavailable;
    let mut account = account_summary(true, &["model"]);
    account.id = source.id.clone();
    let mut hidden = account.clone();
    hidden.id = "inactive".into();
    hidden.route_inactive = true;
    account.operational_status = OperationalStatus::Unavailable;
    let accounts = [account, hidden];
    let sources = [source, neighbor];
    let policy = rotation_policy(&sources, &accounts);
    let mut malformed = runtime_source("wrong-kind", "source::nested", true);
    malformed.member_key = crate::scheduler::account_member_key("source::nested");
    let runtime = [
        malformed,
        runtime_source("source::nested::responses", "source::nested", true),
        runtime_source("source::nested::messages", "source::nested", false),
    ];
    let view = pool_rotation_view(&policy, &sources, &accounts, &runtime, 100);
    assert_eq!(
        view.member_order,
        [
            "source:source::nested",
            "account:source::nested",
            "source:source::nested::responses"
        ]
    );
    assert_eq!(
        view.member_statuses["source:source::nested"],
        OperationalStatus::Rotation
    );
    assert_eq!(
        view.member_statuses["account:source::nested"],
        OperationalStatus::Unavailable
    );
    assert_eq!(
        view.member_statuses["source:source::nested::responses"],
        OperationalStatus::Unavailable
    );
    assert_eq!(view.preset, Some(crate::RotationPreset::Recommended));
    assert_eq!(
        pool_rotation_view(&policy, &sources, &accounts, &[], 100)
            .member_order
            .len(),
        3
    );
}

#[test]
fn rotation_view_groups_waits_and_preserves_live_work_for_every_mode() {
    let accounts = [
        "weekly",
        "temporary",
        "unknown",
        "ready",
        "unavailable",
        "disabled",
    ]
    .map(|id| {
        let mut account = account_summary(true, &["model"]);
        account.id = id.into();
        account.operational_status = match id {
            "weekly" | "temporary" | "unknown" => OperationalStatus::QuotaWait,
            "unavailable" => {
                account.routing_block_reason = Some(AccountRoutingBlockReason::ReauthRequired);
                OperationalStatus::Unavailable
            }
            "disabled" => OperationalStatus::Disabled,
            _ => OperationalStatus::Rotation,
        };
        if id == "weekly" {
            account.routing_block_reason = Some(AccountRoutingBlockReason::QuotaExhausted);
        }
        account
    });
    for mode in [
        crate::PoolRoutingMode::Automatic,
        crate::PoolRoutingMode::RoundRobin,
        crate::PoolRoutingMode::WeightedRoundRobin,
        crate::PoolRoutingMode::Failover,
    ] {
        let mut policy = rotation_policy(&[], &accounts);
        policy.mode = mode;
        let mut runtime = accounts
            .iter()
            .map(|account| {
                let mut candidate = runtime_account(&account.id, account.id == "ready");
                if account.operational_status == OperationalStatus::QuotaWait {
                    candidate.quota_wait = true;
                }
                candidate.recovery_at_ms = match account.id.as_str() {
                    "temporary" => Some(500),
                    "weekly" => Some(200),
                    "unavailable" | "disabled" => Some(150),
                    _ => None,
                };
                candidate.next_retry_at_ms = candidate
                    .recovery_at_ms
                    .or((account.id == "unknown").then_some(120));
                candidate
            })
            .collect::<Vec<_>>();
        let projected = pool_rotation_view(&policy, &[], &accounts, &runtime, 100);
        assert_eq!(
            projected.member_order,
            [
                "account:ready",
                "account:weekly",
                "account:temporary",
                "account:unknown",
                "account:unavailable",
                "account:disabled"
            ]
        );
        assert_eq!(projected.recovery_order.len(), 2);
        assert_eq!(projected.recovery_order[0].member_key, "account:weekly");
        assert_eq!(projected.recovery_order[0].at_ms, 200);
        runtime[1].active_request_count = 1;
        let active = pool_rotation_view(&policy, &[], &accounts, &runtime, 100);
        assert_eq!(active.member_order[0], "account:temporary");
        assert_eq!(active.recovery_order, projected.recovery_order);
        let elapsed = pool_rotation_view(&policy, &[], &accounts, &runtime, 200);
        assert_eq!(elapsed.recovery_order.len(), 1);
        assert_eq!(elapsed.recovery_order[0].member_key, "account:temporary");
        assert_eq!(
            elapsed.member_statuses["account:weekly"],
            OperationalStatus::QuotaWait
        );
    }
}

#[test]
fn quota_wait_without_an_exhausted_window_has_no_recovery_deadline() {
    let mut account = account_summary(true, &["model"]);
    account.operational_status = OperationalStatus::QuotaWait;
    account.routing_block_reason = Some(AccountRoutingBlockReason::QuotaExhausted);
    account.quota.limit_reached = true;
    account.quota.primary = Some(QuotaWindow {
        kind: QuotaWindowKind::Primary,
        provider_cycle_id: None,
        window_start_ms: None,
        available_basis_points: Some(5_000),
        explicitly_full: None,
        reset_at_ms: Some(400),
        window_minutes: Some(300),
        observed_at_ms: 100,
        full_transition_fingerprint: None,
        exhaustion_transition_fingerprint: None,
    });
    let policy = rotation_policy(&[], std::slice::from_ref(&account));
    let mut runtime = runtime_account("account", false);
    runtime.quota_wait = true;
    runtime.next_retry_at_ms = Some(400);
    runtime.recovery_at_ms = Some(400);

    let project = |account: &AccountSummary| {
        pool_rotation_view(
            &policy,
            &[],
            std::slice::from_ref(account),
            std::slice::from_ref(&runtime),
            100,
        )
    };
    let unknown = project(&account);
    assert_eq!(
        unknown.member_statuses["account:account"],
        OperationalStatus::QuotaWait
    );
    assert!(unknown.recovery_order.is_empty());

    account
        .quota
        .primary
        .as_mut()
        .unwrap()
        .available_basis_points = Some(0);
    assert_eq!(project(&account).recovery_order[0].at_ms, 400);
}

#[test]
fn source_recovery_uses_the_first_timed_route_only_when_none_are_ready_or_busy() {
    let source = source_summary("source", &["model"]);
    let policy = rotation_policy(std::slice::from_ref(&source), &[]);
    let sources = [source];
    let mut routes = [
        runtime_source("source::responses", "source", false),
        runtime_source("source::messages", "source", false),
    ];
    routes[0].next_retry_at_ms = Some(500);
    routes[0].recovery_at_ms = Some(500);
    routes[1].next_retry_at_ms = Some(400);
    routes[1].recovery_at_ms = Some(400);
    let timed = pool_rotation_view(&policy, &sources, &[], &routes, 100);
    assert_eq!(timed.recovery_order.len(), 1);
    assert_eq!(timed.recovery_order[0].member_key, "source:source");
    assert_eq!(timed.recovery_order[0].at_ms, 400);
    let after_first = pool_rotation_view(&policy, &sources, &[], &routes, 400);
    assert_eq!(after_first.recovery_order[0].at_ms, 500);

    routes[1].available = true;
    assert!(
        pool_rotation_view(&policy, &sources, &[], &routes, 100)
            .recovery_order
            .is_empty()
    );
    routes[1].available = false;
    routes[1].capacity_wait = true;
    assert!(
        pool_rotation_view(&policy, &sources, &[], &routes, 100)
            .recovery_order
            .is_empty()
    );
}

#[test]
fn rotation_view_respects_backend_order_without_reinterpreting_counters() {
    let sources = [source_summary("a", &["one"]), source_summary("b", &["two"])];
    let policy = rotation_policy(&sources, &[]);
    let runtime = [
        runtime_source("b::responses", "b", true),
        runtime_source("a", "a", true),
    ];
    assert_eq!(
        pool_rotation_view(&policy, &sources, &[], &runtime, 100).member_order,
        ["source:b", "source:a"]
    );
    assert_eq!(runtime[0].selection_rank, None);
    assert!(!runtime[0].next_for_new_request);
}
