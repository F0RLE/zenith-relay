use super::*;
use crate::auth::local_accounts::{
    pool::{Pool, tests::native_account},
    store::{Disposition, fixture_store},
};
use zenith_relay_core::{
    automations::{AccountSelector, WakeExecutionPolicy, WakeModelPolicy, WakeTask},
    providers::chatgpt::OAuthClientKind,
    quota::{QuotaWindowInput, ResetTime},
};

pub(super) fn task(
    now: u64,
    account: Uuid,
    trigger: WakeTrigger,
    threshold: Option<u16>,
) -> WakeTask {
    WakeTask {
        id: Uuid::new_v4().to_string(),
        enabled: true,
        account_selector: AccountSelector::AccountIds([account.to_string()].into()),
        window_kinds: [if trigger == WakeTrigger::Weekly {
            QuotaWindowKind::Secondary
        } else {
            QuotaWindowKind::Primary
        }]
        .into(),
        model_policy: WakeModelPolicy::LightestSupported,
        trigger,
        weekly_reset_remaining_basis_points: threshold,
        fallback_schedule: None,
        execution_policy: WakeExecutionPolicy::Automatic,
        jitter_seconds: 0,
        max_attempts_per_cycle: 1,
        created_at_ms: now,
        updated_at_ms: now,
    }
}

pub(super) fn quota_window(kind: QuotaWindowKind, percent: f64, now: u64) -> QuotaWindow {
    let minutes = if kind == QuotaWindowKind::Primary {
        300
    } else {
        10080
    };
    QuotaWindow::normalize(
        QuotaWindowInput {
            kind,
            available_percent: Some(percent),
            explicitly_full: Some(percent == 100.0),
            reset: Some(ResetTime::AbsoluteUnixMilliseconds(
                now + 60 * minutes * 1000,
            )),
            window_minutes: Some(minutes as u32),
            provider_cycle_id: Some("fixture-cycle".into()),
            observed_at_ms: now,
        },
        None,
    )
    .unwrap()
}

fn member(store: &Store) -> Account {
    let mut row = native_account(
        store,
        OAuthClientKind::ExcelBps,
        "fixture",
        "http://fixture.test:8080",
    );
    row.operating.in_pool = true;
    row
}

fn workspace(store: Store) -> Workspace {
    let store = Arc::new(Mutex::new(store));
    Workspace {
        pool: Pool::new(store.clone()).unwrap(),
        store,
        work: Mutex::default(),
        proxy_vault: None,
    }
}

#[test]
fn only_fresh_credits_from_an_enabled_weekly_rule_contribute_to_rotation() {
    use crate::auth::local_accounts::pool::resources;
    use zenith_relay_core::quota::{Subscription, SubscriptionInput};

    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut row = member(&store);
    let now = now_ms();
    row.operating.subscription = Subscription::normalize(SubscriptionInput {
        plan_type: Some("plus".into()),
        active_until_ms: Some(now + 86_400_000),
        observed_at_ms: now,
        ..Default::default()
    });
    row.operating.quota.reset_credits_available = Some(2);
    row.operating.quota.provider_credits_observed_at_ms = Some(now);
    let key = row.operating.binding.to_string();
    store
        .automations
        .tasks
        .push(task(now, row.id, WakeTrigger::Weekly, None));
    store.accounts.push(row);
    let projected =
        |store: &Store| resources::project(store, now).spend_deadlines[&key].reset_credits;
    assert_eq!(projected(&store).unwrap().count, 2);
    store.automations.tasks[0].enabled = false;
    assert_eq!(projected(&store), None);
    store.automations.tasks[0].enabled = true;
    store.accounts[0]
        .operating
        .quota
        .provider_credits_observed_at_ms = Some(now - zenith_relay_core::QUOTA_STALE_AFTER_MS - 1);
    assert_eq!(projected(&store), None);
}

#[tokio::test]
async fn full_quota_is_claimed_once_and_does_not_replay_after_restart() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut row = member(&store);
    let now = now_ms();
    row.operating.quota.primary = Some(quota_window(QuotaWindowKind::Primary, 100.0, now));
    let target = Target::from(&row);
    let task = task(now, row.id, WakeTrigger::QuotaFull, None);
    store.automations.tasks.push(task.clone());
    store.accounts.push(row);
    let running = workspace(store);
    let due = {
        let mut store = running.store.lock().unwrap();
        observed(&running, &mut store, target, &[]);
        observed(&running, &mut store, target, &[]);
        assert_eq!(store.automations.wake.pending().len(), 1);
        store.automations.wake.next_automatic_due().unwrap()
    };
    assert!(claim(&running, due - 1).is_none());
    let permit = claim(&running, due).unwrap();
    assert_eq!(permit.task_id, task.id);
    {
        let store = running.store.lock().unwrap();
        let runtime = running.pool.runtime();
        assert!(dispatch(&store, &runtime, &permit, due).is_some());
    }
    drop(running);

    let running = workspace(fixture_store(root.path()));
    {
        let mut store = running.store.lock().unwrap();
        assert_eq!(store.automations.tasks, [task]);
        observed(&running, &mut store, target, &[]);
        assert_eq!(store.automations.wake.next_automatic_due(), None);
    }
    assert!(claim(&running, due).is_none());
}

#[tokio::test]
async fn natural_use_cancels_wake_and_purge_cleans_explicit_rules() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut row = member(&store);
    let now = now_ms();
    row.operating.quota.primary = Some(quota_window(QuotaWindowKind::Primary, 100.0, now));
    let target = Target::from(&row);
    store
        .automations
        .tasks
        .push(task(now, row.id, WakeTrigger::QuotaFull, None));
    store
        .automations
        .reset_markers
        .insert(row.id.to_string(), "fixture-marker".into());
    store.accounts.push(row);
    let running = workspace(store);
    let mut store = running.store.lock().unwrap();
    observed(&running, &mut store, target, &[]);
    natural_use(&mut store, target, now_ms());
    assert!(store.automations.wake.pending().is_empty());
    let revision = store.trash_revision(target.id).unwrap();
    store
        .change_disposition(target.id, Disposition::Trash { revision }, now_ms())
        .unwrap();
    let trash_id = store.accounts[0].trash.unwrap().id;
    assert_eq!(store.automations.tasks.len(), 1);
    store
        .change_disposition(target.id, Disposition::Purge { trash_id }, now_ms())
        .unwrap();
    assert!(store.automations.tasks.is_empty());
    assert!(store.automations.reset_markers.is_empty());
}

#[test]
fn route_change_preserves_rule_target_but_rejects_an_unsupported_enabled_model() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let before = member(&store);
    let mut after = super::super::tests::account(&store);
    let mut rule = task(now_ms(), before.id, WakeTrigger::QuotaFull, None);
    let routes = [AccountRouteGroup {
        account_ids: vec![before.id.to_string(), after.id.to_string()],
        selected_account_id: after.id.to_string(),
        notes_account_id: None,
    }];
    rule.model_policy = WakeModelPolicy::Explicit("gpt-task-fixture".into());
    store.automations.tasks.push(rule);
    assert!(retarget(&store, &[before.clone(), after.clone()], &routes).is_err());
    after.operating.models = Some(vec!["gpt-task-fixture".into()]);
    let next = retarget(&store, &[before, after.clone()], &routes)
        .ok()
        .unwrap();
    assert_eq!(
        next.tasks[0].account_selector,
        AccountSelector::AccountIds([after.id.to_string()].into())
    );
    assert!(next.tasks[0].updated_at_ms > store.automations.tasks[0].updated_at_ms);
}
