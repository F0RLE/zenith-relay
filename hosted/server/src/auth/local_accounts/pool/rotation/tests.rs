use super::*;
use crate::auth::local_accounts::pool::{
    POOL_KEY, Pool,
    catalog::enable_fixture_model,
    resources, sync_after_disposition,
    tests::{MODEL, account, native_account},
};
use crate::auth::local_accounts::store::{Disposition, fixture_store};
use std::sync::{Arc, Mutex};
use zenith_relay_core::{
    PoolRoutingMode,
    providers::chatgpt::{OAuthClientKind, parse_codex_usage},
    quota::{Subscription, SubscriptionInput},
};

fn workspace(store: Store) -> Workspace {
    let store = Arc::new(Mutex::new(store));
    Workspace {
        pool: Pool::new(store.clone()).unwrap(),
        store,
        work: Mutex::default(),
        proxy_vault: None,
    }
}

fn member(store: &Store) -> Account {
    let mut row = account(store);
    let registration = row.registration.as_mut().unwrap();
    registration.subject = row.id.to_string();
    row.identity = registration.identity_key();
    row.operating.in_pool = true;
    row
}

fn make_change(workspace: &Workspace, edit: impl FnOnce(&mut PoolRoutingPolicy)) -> Change {
    let store = workspace.store.lock().unwrap();
    let view = snapshot(&store, &workspace.pool.member_statuses()).unwrap();
    let mut policy = view.policy;
    edit(&mut policy);
    Change {
        expected_revision: view.revision,
        policy,
    }
}

fn next_member(workspace: &Workspace) -> String {
    workspace
        .pool
        .runtime()
        .candidate_runtime_order_for_key(POOL_KEY)
        .into_iter()
        .find(|row| row.next_for_new_request)
        .unwrap()
        .member_key
}

#[tokio::test]
async fn a_save_during_projection_discards_previous_readiness_even_without_rebinding() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    store.accounts.push(member(&store));
    let workspace = workspace(store);
    let original = workspace.pool.runtime();
    let projections = std::cell::Cell::new(0);
    workspace
        .with_member_view(
            |runtime| {
                let rows = runtime.candidate_runtime_statuses();
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].selection_rank, None);
                assert!(!rows[0].next_for_new_request);
                let pass = projections.get();
                projections.set(pass + 1);
                if pass == 0 {
                    assert!(rows[0].available);
                    let mut store = workspace
                        .store
                        .try_lock()
                        .expect("projection held the store");
                    let mut next = store.accounts.clone();
                    let id = next[0].id;
                    next[0].operating.enabled = false;
                    workspace
                        .pool
                        .commit(&mut store, next, &[id], false)
                        .unwrap();
                    assert!(Arc::ptr_eq(&original, &workspace.pool.runtime()));
                }
                rows
            },
            |store, runtime| {
                assert!(!store.accounts[0].operating.enabled);
                let key = account_member_key(&store.accounts[0].operating.binding.to_string());
                assert!(!runtime[&key].available);
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(projections.get(), 2);
}

#[tokio::test]
async fn continuous_inventory_changes_never_publish_a_mixed_view() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    store.accounts.push(member(&store));
    let workspace = workspace(store);
    let projections = std::cell::Cell::new(0);
    let result = workspace.with_member_view(
        |runtime| {
            let rows = runtime.candidate_runtime_statuses();
            projections.set(projections.get() + 1);
            let store = workspace.store.try_lock().unwrap();
            store.save(&store.accounts).unwrap();
            rows
        },
        |_, _| -> http::ResponseResult<()> { panic!("stale view was published") },
    );
    assert_eq!(result.unwrap_err().status(), StatusCode::CONFLICT);
    assert_eq!(projections.get(), 3);
}

#[tokio::test]
async fn the_roster_includes_waiting_paused_and_signed_out_members_without_enabling_them() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut waiting = member(&store);
    waiting.label = "fixture@example.test".into();
    waiting.operating.quota.limit_reached = true;
    let mut paused = member(&store);
    paused.operating.enabled = false;
    let mut signed_out = member(&store);
    signed_out.credential = None;
    let mut outside = member(&store);
    outside.operating.in_pool = false;
    store.accounts = vec![waiting, paused, signed_out, outside];
    let workspace = workspace(store);
    let store = workspace.store.lock().unwrap();
    let view = snapshot(&store, &workspace.pool.member_statuses()).unwrap();
    assert_eq!(view.members.len(), 3);
    assert_eq!(view.policy.members.len(), 3);
    assert_ne!(view.members[0].label, store.accounts[0].label);
    let data = serde_json::to_value(view).unwrap();
    assert_eq!(data["members"][0]["status"], "waiting");
    assert_eq!(data["members"][1]["status"], "disabled");
    assert_eq!(data["members"][2]["status"], "error");
    assert!(
        workspace
            .pool
            .runtime()
            .candidate_runtime_order_for_key(POOL_KEY)
            .into_iter()
            .all(|row| !row.available)
    );
}

#[tokio::test]
async fn saved_rotation_changes_the_scheduler_and_survives_rebinding_and_restart() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let first = member(&store);
    let second = member(&store);
    let key = account_member_key(&second.operating.binding.to_string());
    store.accounts = vec![first, second];
    let installed = workspace(store);
    enable_fixture_model(&installed, MODEL);
    let change = make_change(&installed, |policy| {
        policy.mode = PoolRoutingMode::Failover;
        policy.members.swap(0, 1);
        policy.members[0].max_concurrency = 3;
        policy.members[0].requests_per_minute = 17;
    });
    let retry = Change {
        policy: change.policy.clone(),
        expected_revision: change.expected_revision.clone(),
    };
    save(&installed, change).unwrap();
    assert_eq!(next_member(&installed), key);
    {
        let view = installed
            .with_member_view(GatewayRuntime::candidate_runtime_order, |store, runtime| {
                Ok(crate::auth::local_accounts::inventory_view(
                    store,
                    now_ms(),
                    runtime,
                    &Default::default(),
                    |_| None,
                ))
            })
            .unwrap();
        let store = installed.store.lock().unwrap();
        let items = view["items"].as_array().unwrap();
        assert_eq!(items[0]["id"], store.accounts[0].id.to_string());
        assert_eq!(items[0]["pool_rank"], 1);
        assert_eq!(items[1]["pool_rank"], 0);
    }
    assert!(save(&installed, retry).is_ok());

    let key = {
        let mut store = installed.store.lock().unwrap();
        let mut next = store.accounts.clone();
        let id = next[1].id;
        next[1].operating.binding = Uuid::new_v4();
        next[1].operating.revision = Uuid::new_v4();
        let key = next[1].operating.binding.to_string();
        installed
            .pool
            .commit(&mut store, next, &[id], true)
            .unwrap();
        key
    };
    assert_eq!(next_member(&installed), account_member_key(&key));
    drop(installed);

    let store = Store::open(
        "https://localhost:14742",
        &root.path().join("private"),
        &root.path().join("web"),
    )
    .unwrap();
    let reopened = workspace(store);
    let store = reopened.store.lock().unwrap();
    let policy = snapshot(&store, &reopened.pool.member_statuses())
        .unwrap()
        .policy;
    assert_eq!(policy.mode, PoolRoutingMode::Failover);
    assert_eq!(policy.members[0].id, store.accounts[1].id.to_string());
    assert_eq!(policy.members[0].max_concurrency, 3);
    assert_eq!(policy.members[0].requests_per_minute, 17);
    assert_eq!(next_member(&reopened), account_member_key(&key));
}

#[tokio::test]
async fn membership_changes_reject_stale_edits_and_prune_removed_settings() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    store.accounts = vec![member(&store), member(&store)];
    let workspace = workspace(store);
    save(
        &workspace,
        make_change(&workspace, |policy| policy.members[0].weight = 4),
    )
    .unwrap();
    let stale = make_change(&workspace, |policy| {
        policy.mode = PoolRoutingMode::RoundRobin
    });
    {
        let mut store = workspace.store.lock().unwrap();
        let id = store.accounts[0].id;
        let revision = store.trash_revision(id).unwrap();
        let policy = store
            .change_disposition(id, Disposition::Trash { revision }, now_ms())
            .unwrap_or_else(|_| panic!("trash failed"));
        sync_after_disposition(&workspace.pool.runtime(), &store, policy);
        assert_eq!(store.pool_routing.as_ref().unwrap().members.len(), 1);
        assert_eq!(
            snapshot(&store, &workspace.pool.member_statuses())
                .unwrap()
                .members[0]
                .id,
            store.accounts[1].id
        );
    }
    let error = save(&workspace, stale).unwrap_err();
    assert_eq!(error.status(), StatusCode::CONFLICT);
    let wrong_roster = make_change(&workspace, |policy| policy.members.clear());
    let error = save(&workspace, wrong_roster).unwrap_err();
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
}

#[test]
fn linked_sign_ins_share_one_rotation_member_with_the_selected_binding() {
    let root = tempfile::tempdir().unwrap();
    let store = fixture_store(root.path());
    let mut card = member(&store);
    let mut selected = native_account(
        &store,
        OAuthClientKind::ExcelBps,
        "fixture-excel",
        "http://proxy.example.test:8080",
    );
    let mut links = vec![AccountRouteGroup {
        account_ids: vec![card.id.to_string(), selected.id.to_string()],
        selected_account_id: card.id.to_string(),
        notes_account_id: None,
    }];
    let initial = [card.clone(), selected.clone()];
    let mut policy = inventory(&initial, &links).reconcile(None);
    policy.members[0].weight = 9;
    card.operating.in_pool = false;
    selected.operating.in_pool = true;
    let new_binding = selected.operating.binding.to_string();
    links[0].selected_account_id = selected.id.to_string();
    let rows = [card, selected];
    let roster = inventory(&rows, &links);
    assert_eq!(roster.reconcile(Some(&policy)), policy);
    let live = roster.for_runtime(&policy).unwrap();
    assert_eq!(live.members.len(), 1);
    assert_eq!(live.members[0].id, new_binding);
    assert_eq!(live.members[0].weight, 9);
}

#[tokio::test]
async fn adaptive_rotation_uses_fresh_linked_quota_for_the_same_plan() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let now = now_ms();
    let quota = parse_codex_usage(
        br#"{"rate_limit":{"secondary_window":{
        "used_percent":20,"limit_window_seconds":604800,"reset_after_seconds":3600
    }}}"#,
        now,
    )
    .unwrap()
    .quota
    .normalize(&Default::default())
    .unwrap()
    .0;
    let subscription = |days: u64| {
        Subscription::normalize(SubscriptionInput {
            plan_type: Some("plus".into()),
            active_until_ms: Some(now + days * 86_400_000),
            observed_at_ms: now,
            ..Default::default()
        })
    };
    let mut early = member(&store);
    early.plan = Some("chatgpt_plus".into());
    let early_key = account_member_key(&early.operating.binding.to_string());
    let mut reader = native_account(
        &store,
        OAuthClientKind::ExcelBps,
        "fixture-excel",
        "http://proxy.example.test:8080",
    );
    reader.operating.quota = quota.clone();
    reader.operating.subscription = subscription(1);
    store.routes.push(AccountRouteGroup {
        account_ids: vec![early.id.to_string(), reader.id.to_string()],
        selected_account_id: early.id.to_string(),
        notes_account_id: None,
    });
    let mut late = member(&store);
    let late_key = account_member_key(&late.operating.binding.to_string());
    late.operating.quota = quota;
    late.operating.subscription = subscription(15);
    store.accounts = vec![late, early, reader];
    let workspace = workspace(store);
    enable_fixture_model(&workspace, MODEL);
    assert_eq!(next_member(&workspace), early_key);
    save(
        &workspace,
        make_change(&workspace, |policy| policy.mode = PoolRoutingMode::Failover),
    )
    .unwrap();
    assert_eq!(next_member(&workspace), late_key);
    save(
        &workspace,
        make_change(&workspace, |policy| {
            policy.mode = PoolRoutingMode::SubscriptionExpiry
        }),
    )
    .unwrap();
    assert_eq!(next_member(&workspace), early_key);
}

#[tokio::test]
async fn an_unreported_plan_cannot_displace_measured_quota_or_create_a_linked_reading() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut unknown = member(&store);
    unknown.plan = None;
    let binding = unknown.operating.binding.to_string();
    let mut known = member(&store);
    let now = now_ms();
    known.operating.subscription = Subscription::normalize(SubscriptionInput {
        plan_type: Some("plus".into()),
        active_until_ms: Some(now + 86_400_000),
        observed_at_ms: now,
        ..Default::default()
    });
    known.operating.quota = parse_codex_usage(
        br#"{"rate_limit":{"secondary_window":{
        "used_percent":20,"limit_window_seconds":604800,"reset_after_seconds":3600
    }}}"#,
        now,
    )
    .unwrap()
    .quota
    .normalize(&Default::default())
    .unwrap()
    .0;
    let reader = native_account(
        &store,
        OAuthClientKind::ExcelBps,
        "fixture-excel",
        "http://proxy.example.test:8080",
    );
    let group = AccountRouteGroup {
        account_ids: vec![unknown.id.to_string(), reader.id.to_string()],
        selected_account_id: unknown.id.to_string(),
        notes_account_id: None,
    };
    let known_key = account_member_key(&known.operating.binding.to_string());
    store.accounts = vec![known, unknown, reader];
    let installed = workspace(store);
    enable_fixture_model(&installed, MODEL);
    assert_eq!(next_member(&installed), known_key);

    let mut store = installed.store.lock().unwrap();
    store.routes.push(group);
    let projected = resources::project(&store, now);
    assert!(!projected.quota_references.contains_key(&binding));
    store.accounts[2].operating.enabled = false;
    assert!(
        !resources::project(&store, now)
            .quota_references
            .contains_key(&binding)
    );
}
