use super::*;
use crate::runtime::admission::AdmissionRequest;
use crate::scheduler::rotation::{
    AttemptObservation, DispatchStartError, ExecutionObservation, HealthObservation,
    SharedRequestBudget,
};

const FIRST: &str = "account-1";
const SECOND: &str = "new-grant";

fn revision(
    old: Option<&GatewayRuntime>,
    grant: &str,
    retained: bool,
    limit: u32,
) -> GatewayRuntime {
    let mut auth = test_auth(None);
    if let Some(old) = old {
        let owner = old.account_state.executors.values().next().unwrap();
        auth.token_authority = owner.token_authority.clone();
    }
    let mut row = quota_account(QuotaSnapshot::default());
    row.id = grant.into();
    let runtime = GatewayRuntime::prepare_account_revision(
        old,
        retained.then(|| grant.to_owned()).into_iter().collect(),
        vec![row],
        vec![RuntimeLocalKey::unrestricted(key("key-1", "local-secret")).into()],
        auth,
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap()
    .publish();
    runtime.set_account_scheduling_resources(crate::AccountSchedulingResources {
        capacity_cards: [(grant.to_owned(), "card".into())].into(),
        ..Default::default()
    });
    let mut policy = crate::resolve_pool_routing(
        Some(&crate::PoolRoutingPolicy::default()),
        vec![(crate::PoolMemberKind::Account, grant.into(), 0, 1)],
    );
    policy.members[0].max_concurrency = limit;
    runtime.set_pool_routing_policy(policy, 2).unwrap();
    runtime
}

fn reserve(runtime: &GatewayRuntime) -> Option<CandidateLease> {
    let request = AdmissionRequest::for_route(
        AdmissionRoute::text(
            &runtime.authenticated_key(&runtime.keys[0]),
            "gpt-test",
            &[WireApi::Responses],
            &HashSet::new(),
            None,
        ),
        None,
        &SharedRequestBudget::for_incoming_request(2),
    );
    runtime
        .try_reserve_admission(&request, current_time_ms())
        .ok()
        .map(|(_, lease)| lease)
}

#[tokio::test]
async fn retained_grant_can_finish_on_the_old_router_but_only_the_new_one_admits() {
    let old = revision(None, FIRST, false, 1);
    let _token = usage_revision(&old);
    let pending = reserve(&old).unwrap();
    let prepared = old
        .prepare_authorization(FIRST, current_time_ms())
        .await
        .unwrap();
    let next = revision(Some(&old), FIRST, true, 1);
    assert!(Arc::ptr_eq(&old.scheduler, &next.scheduler));
    assert!(Arc::ptr_eq(
        &old.continuation_state.routes,
        &next.continuation_state.routes
    ));
    assert!(reserve(&next).is_none());
    let route = old
        .executor_route(
            FIRST,
            "gpt-test",
            &CandidateScope::default(),
            &[WireApi::Responses],
            false,
        )
        .unwrap();
    pending
        .begin_rotation_http_dispatch_for(&prepared, &old)
        .unwrap();
    let now = current_time_ms();
    old.bind_turn_affinity("key-1", ["call"], Some("response"), &route, now, None);
    pending.settle_rotation_success(now);
    assert!(reserve(&old).is_none());
    assert!(reserve(&next).is_some());
    for key in [
        next.response_affinity_key(Some("response")).unwrap(),
        next.tool_call_affinity_key("key-1", "call").unwrap(),
    ] {
        assert_eq!(
            next.lock_scheduler()
                .response_affinity_binding(&key, now)
                .unwrap()
                .0,
            FIRST
        );
    }
}

#[test]
fn revoked_reservations_cannot_start_and_late_errors_cannot_penalize_a_replacement() {
    for replacement in [FIRST, SECOND] {
        let old = revision(None, FIRST, false, 2);
        let active = reserve(&old).unwrap();
        active.begin_rotation_http_dispatch().unwrap();
        let pending = reserve(&old).unwrap();
        let next = revision(Some(&old), replacement, false, 2);
        assert!(!old.route_configured(
            FIRST,
            "gpt-test",
            &[WireApi::Responses],
            &CandidateScope::default()
        ));
        assert!(reserve(&next).is_none());
        assert_eq!(
            pending.begin_rotation_http_dispatch(),
            Err(DispatchStartError::CandidateChanged)
        );
        drop(pending);
        let current = reserve(&next).unwrap();
        current.begin_rotation_http_dispatch().unwrap();
        assert!(reserve(&next).is_none());
        let now = current_time_ms();
        assert!(!old.bind_completed_owner("stale".into(), FIRST, now));
        let result = active
            .settle_rotation(
                AttemptObservation {
                    execution: ExecutionObservation::committed(),
                    health: HealthObservation::CountableTransient {
                        provider_not_before_ms: None,
                    },
                },
                now,
            )
            .unwrap()
            .unwrap();
        assert!(!result.observation_current);
        assert_eq!(
            next.failure_state_for(replacement, "gpt-test", now),
            (0, None, None)
        );
        let last = reserve(&next).unwrap();
        assert!(reserve(&next).is_none());
        drop((last, current));
        assert!(next.active_member_keys(now, 0).is_empty());
        assert_eq!(next.lock_scheduler().candidates().count(), 1);
    }
}

#[test]
fn a_catalog_revocation_fences_older_pending_leases_even_after_access_returns() {
    let old = revision(None, FIRST, false, 1);
    let pending = reserve(&old).unwrap();
    let next = revision(Some(&old), FIRST, true, 1);
    let fence = next.fence_candidate_dispatch(FIRST).unwrap();
    fence.revoke_pending();
    drop(fence);
    assert_eq!(
        pending.begin_rotation_dispatch(),
        Err(DispatchStartError::CandidateChanged)
    );
    drop(pending);
    assert!(reserve(&next).is_some());
}

async fn wait(runtime: &GatewayRuntime) -> Option<(crate::Selection, CandidateLease)> {
    runtime
        .select_and_reserve(
            &runtime.authenticated_key(&runtime.keys[0]),
            "gpt-test",
            &[WireApi::Responses],
            &HashSet::new(),
            (None, None),
            current_time_ms(),
        )
        .await
}

#[tokio::test(start_paused = true)]
async fn queue_cancellation_in_a_detached_graph_does_not_lose_the_new_waiters_wakeup() {
    let old = revision(None, FIRST, false, 1);
    let held = reserve(&old).unwrap();
    let mut earlier = Box::pin(wait(&old));
    assert!(futures_util::poll!(&mut earlier).is_pending());
    let next = revision(Some(&old), FIRST, true, 1);
    assert!(Arc::ptr_eq(&old.admission, &next.admission));
    let mut later = Box::pin(wait(&next));
    assert!(futures_util::poll!(&mut later).is_pending());
    drop(earlier);
    assert!(futures_util::poll!(&mut later).is_pending());
    drop(held);
    let (_, lease) = tokio::time::timeout(Duration::from_millis(100), later)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lease.candidate_id(), FIRST);
}

#[tokio::test(start_paused = true)]
async fn an_unpolled_old_waiter_keeps_its_charge_but_not_the_next_turn() {
    let old = revision(None, FIRST, false, 1);
    old.admission.lock().unwrap().limits.requests = 2;
    let held = reserve(&old).unwrap();
    let mut earlier = Box::pin(wait(&old));
    assert!(futures_util::poll!(&mut earlier).is_pending());
    let next = revision(Some(&old), FIRST, true, 1);
    let mut later = Box::pin(wait(&next));
    assert!(futures_util::poll!(&mut later).is_pending());
    assert!(matches!(
        futures_util::poll!(Box::pin(wait(&next))),
        std::task::Poll::Ready(None)
    ));
    drop(held);
    let (_, lease) = tokio::time::timeout(Duration::from_millis(100), later)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lease.candidate_id(), FIRST);
    assert!(earlier.await.is_none());
}

fn mixed_runtime(mode: crate::PoolRoutingMode, supply: crate::PoolSupply) -> GatewayRuntime {
    let mut policy = crate::resolve_pool_routing(
        Some(&crate::PoolRoutingPolicy::default()),
        vec![
            (crate::PoolMemberKind::Account, FIRST.into(), 0, 1),
            (crate::PoolMemberKind::Source, "metered".into(), 0, 1),
        ],
    );
    for member in &mut policy.members {
        member.max_concurrency = 1;
    }
    policy.mode = mode;
    policy.supply = supply;
    GatewayRuntime::from_mixed_pool(
        vec![RuntimeSource::unrestricted(source(
            "metered",
            "synthetic",
            &["gpt-test"],
        ))],
        vec![quota_account(QuotaSnapshot::default())],
        vec![RuntimeLocalKey::unrestricted(key("key-1", "local-secret")).into()],
        test_auth(None),
        GatewayRuntimeOptions {
            pool_routing: Some(policy),
            ..Default::default()
        },
        Arc::new(|_| {}),
    )
    .unwrap()
}

#[tokio::test(start_paused = true)]
async fn removing_the_last_busy_account_cannot_sell_a_queued_turn_to_an_api() {
    let runtime = mixed_runtime(Default::default(), Default::default());
    let held = reserve(&runtime).unwrap();
    assert_eq!(held.candidate_id(), FIRST);
    let budget = SharedRequestBudget::for_incoming_request(2);
    let key = runtime.authenticated_key(&runtime.keys[0]);
    let tried = HashSet::new();
    let route = AdmissionRoute::text(&key, "gpt-test", &[WireApi::Responses], &tried, None);
    let select = || runtime.select_and_reserve_route(route, None, current_time_ms(), &budget);
    let mut waiting = Box::pin(select());
    assert!(futures_util::poll!(&mut waiting).is_pending());
    assert!(runtime.remove_candidate(FIRST));
    drop(held);
    assert!(
        waiting.await.is_none(),
        "queued request switched to the API"
    );
    assert!(select().await.is_none(), "retry expanded spending consent");
    assert_eq!(
        runtime.recovery_retry_at(route, current_time_ms(), &budget),
        None
    );
    assert_eq!(budget.dispatches(), 0);
    assert_eq!(reserve(&runtime).unwrap().candidate_id(), "metered");
}

#[tokio::test]
async fn an_unsent_reservation_and_a_missing_grant_already_preserve_automatic_consent() {
    for (available, mixed) in [(true, false), (false, false), (true, true)] {
        let runtime = mixed_runtime(Default::default(), Default::default());
        runtime.lock_scheduler().rotate_mixed_supply = mixed;
        if !available {
            assert!(runtime.set_candidate_health(FIRST, CandidateHealth::ReauthRequired));
        }
        let key = runtime.authenticated_key(&runtime.keys[0]);
        let tried = HashSet::new();
        let route = AdmissionRoute::text(&key, "gpt-test", &[WireApi::Responses], &tried, None);
        let budget = SharedRequestBudget::for_incoming_request(2);
        let select = || runtime.select_and_reserve_route(route, None, current_time_ms(), &budget);
        let reserved = select().await;
        assert_eq!(reserved.is_some(), available);
        assert!(budget.with_budget(|state| state.account_only));
        drop(reserved);
        assert!(runtime.remove_candidate(FIRST));
        budget.begin_recovery_pass();
        assert!(select().await.is_none());
        assert_eq!(budget.dispatches(), 0);
        assert_eq!(reserve(&runtime).unwrap().candidate_id(), "metered");
    }
}

#[test]
fn automatic_consent_does_not_override_manual_or_explicit_supply_policy() {
    use crate::{PoolRoutingMode as Mode, PoolSupply as Supply};
    for (mode, supply) in [
        (Mode::Automatic, Supply::ApiOnly),
        (Mode::Automatic, Supply::AccountsOnly),
        (Mode::Automatic, Supply::QuotaFallback),
        (Mode::RoundRobin, Supply::Mixed),
        (Mode::Failover, Supply::Mixed),
        (Mode::SubscriptionExpiry, Supply::Mixed),
    ] {
        let runtime = mixed_runtime(mode, supply);
        let lease = reserve(&runtime).unwrap();
        assert!(
            !lease
                .rotation_budget
                .with_budget(|state| state.account_only)
        );
        if supply == Supply::ApiOnly {
            assert_eq!(lease.candidate_id(), "metered");
        }
    }
}
