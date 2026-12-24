use super::*;

#[test]
fn weekly_reset_fingerprint_is_persisted_per_account_and_cycle() {
    let root = temp_root("weekly-reset-fingerprint");
    let state = DesktopState::open(root.clone()).unwrap();
    assert!(
        !state
            .weekly_reset_was_applied("account-1", "cycle-1")
            .unwrap()
    );
    state
        .mark_weekly_reset_applied("account-1", "cycle-1")
        .unwrap();
    assert!(
        state
            .weekly_reset_was_applied("account-1", "cycle-1")
            .unwrap()
    );
    assert!(
        !state
            .weekly_reset_was_applied("account-1", "cycle-2")
            .unwrap()
    );
    drop(state);

    let reopened = DesktopState::open(root.clone()).unwrap();
    assert!(
        reopened
            .weekly_reset_was_applied("account-1", "cycle-1")
            .unwrap()
    );
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn usage_callback_persists_before_returning() {
    let root = crate::files::test_temp_root("zenith-relay-state");
    let state = DesktopState::open(root.clone()).unwrap();
    assert!(Arc::ptr_eq(
        &state.usage_callback(),
        &state.clone().usage_callback()
    ));
    state
        .store()
        .unwrap()
        .upsert_source(ProviderSourceRecord {
            key_access: None,
            purchase_cost_micro_usd: None,
            id: "source_1".into(),
            name: "Synthetic".into(),
            enabled: true,
            in_pool: true,
            draining: false,
            base_url: "https://example.test/v1".into(),
            secret_ref: "source:source_1".into(),
            pricing_provider: None,
            proxy_id: None,
            official_provider_family: None,
            wire_api: WireApi::Responses,
            protocol_config: Default::default(),
            protocol_bindings: Vec::new(),
            models: vec!["gpt-test".into()],
            allowed_models: Vec::new(),
            excluded_models: Vec::new(),
            priority: 0,
            weight: 1,
            recovery_delay_seconds: 0,
            model_price_overrides: Default::default(),
            detected_model_prices: Default::default(),
            last_used_at: None,
            last_test_at: None,
            last_test_status: None,
            last_error: None,
            catalog_issue: None,
        })
        .unwrap();
    state
        .store()
        .unwrap()
        .upsert_key(LocalGatewayKeyRecord {
            id: "key_1".into(),
            label: "Default".into(),
            enabled: true,
            system: false,
            secret_ref: "key:key_1".into(),
            created_at: "2026-07-10T00:00:00Z".into(),
            last_used_at: None,
        })
        .unwrap();

    let event = UsageEvent {
        request_id: "req_callback".into(),
        attempt: 1,
        local_key_id: "key_1".into(),
        source_id: "source_1".into(),
        candidate_id: Some("source_1".into()),
        account_id: None,
        account_token_generation: None,
        account_token_revision: None,
        client_context_id: None,
        routing: None,
        requested_model: Some("gpt-test".into()),
        resolved_model: Some("gpt-test".into()),
        requested_reasoning_effort: None,
        effective_reasoning_effort: None,
        wire_api: WireApi::Responses,
        transport: zenith_relay_core::UsageTransport::Http,
        service_tier: DefaultServiceTier::Standard,
        applied_service_tier: None,
        success: true,
        http_status: 200,
        error_category: None,
        tool_use: zenith_relay_core::ToolUseDiagnostics::default(),
        cooldown_scope: None,
        retry_at_ms: None,
        consecutive_failures: Some(0),
        latency_ms: 7,
        ttft_ms: None,
        generation_ms: None,
        input_tokens: Some(2),
        cached_input_tokens: None,
        cache_write_input_tokens: None,
        cache_write_ttl: None,
        reasoning_tokens: None,
        output_tokens: Some(3),
        total_tokens: Some(5),
        upstream_error: None,
        quota_snapshot: None,
        image_usage: None,
    };
    (state.usage_callback())(observed_event(&state, event));

    let logs = state.telemetry.list(10).unwrap();
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].request_id, "req_callback");
    assert_eq!(logs[0].total_tokens, Some(5));
    let store = state.store().unwrap();
    assert!(store.source("source_1").unwrap().last_used_at.is_some());
    assert!(store.key("key_1").unwrap().last_used_at.is_some());
    drop(store);
    drop(state);
    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    assert!(reopened.source("source_1").unwrap().last_used_at.is_some());
    assert!(reopened.key("key_1").unwrap().last_used_at.is_some());
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}
#[tokio::test]
async fn persisted_passive_quota_defers_the_desktop_poll_without_touching_models() {
    let root = temp_root("passive-quota");
    let state = DesktopState::open(root.clone()).unwrap();
    let now = now_ms();
    let mut account = account_record("account-1");
    account.account.subscription.active_until_ms = Some(now + 3_600_000);
    account.account.subscription.updated_at_ms = Some(now);
    state
        .store()
        .unwrap()
        .replace_accounts_and_keys(vec![account.clone()], vec![key_record("key-1")])
        .unwrap();
    let identity = state
        .store()
        .unwrap()
        .account_refresh_scope("account-1")
        .unwrap()
        .1
        .identity();
    state
        .refresh
        .register(
            RefreshRegistration {
                identity: identity.clone(),
                kind: RefreshKind::Quota,
                origin: "https://provider.example.test".into(),
                active: true,
                automatic: true,
                due_now: false,
            },
            |_| {
                Box::pin(async {
                    RefreshResult {
                        refresh_value: Err(
                            crate::local_pool::error::LocalPoolError::invalid_state(
                                "synthetic read",
                            ),
                        ),
                        outcome: RefreshOutcome::Success,
                    }
                })
            },
        )
        .unwrap();
    let mut quota = account.account.quota;
    quota.primary.as_mut().unwrap().observed_at_ms = now;
    quota.primary.as_mut().unwrap().reset_at_ms = None;
    quota.updated_at_ms = Some(now);
    quota.provider_credits_observed_at_ms = Some(now);
    let mut event = account_usage_event("req-passive", true);
    event.quota_snapshot = Some(quota.clone());
    (state.usage_callback())(observed_event(&state, event));
    assert_eq!(
        state
            .store()
            .unwrap()
            .account("account-1")
            .unwrap()
            .account
            .quota,
        quota
    );
    assert!(matches!(
        state.refresh.freshness(&identity, RefreshKind::Quota),
        RefreshFreshness::Fresh { .. }
    ));
    assert_eq!(
        state.refresh.freshness(&identity, RefreshKind::Models),
        RefreshFreshness::Unknown
    );
    state.refresh.shutdown().await;
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn queued_usage_never_rolls_back_a_newer_credit_read() {
    let mut account = account_record("account-1");
    account.account.quota.available_credits_micro_units = Some(20);
    account.account.quota.provider_credits_available = true;
    account.account.quota.provider_credits_observed_at_ms = Some(200);
    account.account.quota.updated_at_ms = Some(200);
    let mut event = account_usage_event("req-queued-ledger", true);
    event.quota_snapshot = Some(zenith_relay_core::quota::QuotaSnapshot {
        available_credits_micro_units: Some(100),
        provider_credits_available: true,
        provider_credits_observed_at_ms: Some(100),
        updated_at_ms: Some(300),
        ..Default::default()
    });
    apply_account_usage_state(&mut account, &event, 300, None, None);
    assert_eq!(account.account.quota.updated_at_ms, Some(300));
    assert_eq!(
        account.account.quota.provider_credits_observed_at_ms,
        Some(200)
    );
    assert_eq!(
        account.account.quota.available_credits_micro_units,
        Some(20)
    );
}
#[test]
fn quota_classification_queues_refresh_without_blocking_the_account() {
    use zenith_relay_core::{CandidateQuota, QUOTA_STALE_AFTER_MS};
    let mut account = account_record("account-quota");
    let now = QUOTA_STALE_AFTER_MS + 200;
    let primary = account.account.quota.primary.as_mut().unwrap();
    primary.reset_at_ms = Some(now + 60_000);
    let mut week = primary.clone();
    week.kind = QuotaWindowKind::Secondary;
    week.window_minutes = Some(10_080);
    week.reset_at_ms = Some(now + 3_600_000);
    account.account.quota.secondary = Some(week.clone());
    let mut event = account_status_event("account-quota", 403, Some("*"), Some(now + 60_000), 1);
    event.error_category = Some("upstream_quota_exhausted".into());

    assert!(apply_account_usage_state(
        &mut account,
        &event,
        now,
        None,
        None,
    ));
    assert_eq!(account.account.health, AccountHealthState::Healthy);
    assert_eq!(account.account.last_error_code, None);
    assert_eq!(
        account
            .account
            .quota
            .primary
            .as_ref()
            .unwrap()
            .available_basis_points,
        Some(0)
    );
    assert_eq!(
        account
            .account
            .quota
            .primary
            .as_ref()
            .unwrap()
            .explicitly_full,
        Some(false)
    );
    assert!(!account.account.quota.limit_reached);
    assert_eq!(account.account.quota.secondary, Some(week));
    assert_eq!(
        CandidateQuota::from_snapshot(&account.account.quota, now, QUOTA_STALE_AFTER_MS),
        CandidateQuota::Exhausted
    );
}
#[test]
fn account_usage_persists_natural_wake_completion_across_restart() {
    let root = temp_root("natural-use");
    let task = wake_task("task-1", WakeExecutionPolicy::Automatic);
    let state = DesktopState::open(root.clone()).unwrap();
    let mut account = account_record("account-1");
    account.account.token_generation = 2;
    {
        let mut store = state.store().unwrap();
        let mut automations = store.automations().clone();
        automations.tasks = vec![task.clone()];
        store
            .replace_account_state(
                vec![account.clone()],
                vec![key_record("key-1")],
                automations,
            )
            .unwrap();
    }
    state
        .mark_weekly_reset_applied("account-1", "weekly-1")
        .unwrap();
    assert!(matches!(
        state
            .evaluate_wake_transition(
                &task,
                &account.account,
                &wake_transition(),
                &wake_policy(),
                110,
            )
            .unwrap(),
        WakeDecision::Scheduled(_)
    ));
    let permit = state
        .claim_due_automatic_wakes(u64::MAX, 1)
        .unwrap()
        .pop()
        .unwrap();
    assert!(state.is_wake_permit_active(&permit).unwrap());

    let record = |id, success, generation| {
        let mut event = account_usage_event(id, success);
        event.account_token_generation = Some(generation);
        (state.usage_callback())(observed_event(&state, event));
    };
    record("req-failed", false, 2);
    record("req-stale-use", true, 1);
    let (before_account, before_key, before_automations) = {
        let store = state.store().unwrap();
        let account = store.account("account-1").unwrap();
        assert!(account.account.last_used_at_ms.is_none());
        (
            account.clone(),
            store.key("key-1").unwrap().clone(),
            store.automations().clone(),
        )
    };
    assert!(state.is_wake_permit_active(&permit).unwrap());

    let observer = rusqlite::Connection::open(root.join("data/database/relay.sqlite")).unwrap();
    observer
        .execute_batch(
            "CREATE TRIGGER reject_usage_account BEFORE INSERT ON app_state_items
             WHEN NEW.state_key = 'accounts'
             BEGIN SELECT RAISE(ABORT, 'synthetic usage write failure'); END;",
        )
        .unwrap();
    let read_wake = || {
        observer
            .query_row(
                "SELECT value_json FROM app_state WHERE key = 'automations'",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap()
    };
    let before_wake = read_wake();
    record("req-uncommitted-use", true, 2);
    assert_eq!(state.failed_usage_writes.load(Ordering::Relaxed), 1);
    assert!(state.is_wake_permit_active(&permit).unwrap());
    assert_eq!(read_wake(), before_wake);
    {
        let store = state.store().unwrap();
        assert_eq!(store.account("account-1"), Some(&before_account));
        assert_eq!(store.key("key-1"), Some(&before_key));
        assert_eq!(store.automations(), &before_automations);
    }
    observer
        .execute_batch("DROP TRIGGER reject_usage_account;")
        .unwrap();
    drop(observer);
    record("req-natural-use", true, 2);
    assert!(!state.is_wake_permit_active(&permit).unwrap());
    assert!(
        !state
            .complete_wake(
                permit,
                WakeCompletion {
                    outcome: zenith_relay_core::automations::WakeCompletionOutcome::Unconfirmed,
                    completed_at_ms: now_ms(),
                    latency_ms: Some(1),
                    input_tokens: Some(1),
                    output_tokens: Some(1),
                    error_code: None,
                },
            )
            .unwrap()
    );
    drop(state);

    let reopened = DesktopState::open(root.clone()).unwrap();
    assert!(
        reopened
            .weekly_reset_was_applied("account-1", "weekly-1")
            .unwrap()
    );
    let store = reopened.store().unwrap();
    assert!(
        store
            .account("account-1")
            .unwrap()
            .account
            .last_used_at_ms
            .is_some()
    );
    assert!(store.key("key-1").unwrap().last_used_at.is_some());
    let coordinator = wake_coordinator(store.automations()).unwrap();
    assert!(coordinator.pending().is_empty());
    let history = coordinator.state().history().back().unwrap();
    assert_eq!(history.outcome, WakeOutcome::SkippedAlreadyStarted);
    assert!(history.model_id.is_none());
    assert!(history.input_tokens.is_none());
    assert!(history.output_tokens.is_none());
    drop(store);
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn reopening_migrates_manual_rules_and_their_pending_cycles_to_automatic() {
    let root = temp_root("wake-automatic-migration");
    let task = wake_task("task-legacy", WakeExecutionPolicy::RequireConfirmation);
    let mut disabled = wake_task("task-disabled", WakeExecutionPolicy::RequireConfirmation);
    disabled.enabled = false;
    let state = DesktopState::open(root.clone()).unwrap();
    let account = account_record("account-1");
    {
        let mut store = state.store().unwrap();
        let mut automations = store.automations().clone();
        automations.tasks = vec![task.clone(), disabled];
        store
            .replace_account_state(vec![account.clone()], Vec::new(), automations)
            .unwrap();
    }
    assert!(matches!(
        state
            .evaluate_wake_transition(
                &task,
                &account.account,
                &wake_transition(),
                &wake_policy(),
                110,
            )
            .unwrap(),
        WakeDecision::Scheduled(_)
    ));
    let pending = state.wake_snapshot().unwrap().pending();
    let due = pending[0].due_at_ms;
    assert!(due > 110);
    assert!(state.claim_due_automatic_wakes(110, 1).unwrap().is_empty());
    drop(state);

    for _ in 0..2 {
        let reopened = DesktopState::open(root.clone()).unwrap();
        let store = reopened.store().unwrap();
        let mut automatic = task.clone();
        automatic.execution_policy = WakeExecutionPolicy::Automatic;
        assert_eq!(store.automations().tasks[0], automatic);
        assert!(!store.automations().tasks[1].enabled);
        assert_eq!(
            store.automations().tasks[1].execution_policy,
            WakeExecutionPolicy::Automatic
        );
        assert_eq!(reopened.wake_snapshot().unwrap().pending(), pending);
        assert_eq!(reopened.next_automatic_wake_due().unwrap(), Some(due));
        drop(store);
        drop(reopened);
    }
    let reopened = DesktopState::open(root.clone()).unwrap();
    let permits = reopened.claim_due_automatic_wakes(due, 2).unwrap();
    assert_eq!(permits.len(), 1);
    assert_eq!(permits[0].task_id, task.id);
    assert!(!permits[0].requires_confirmation);
    assert!(
        reopened
            .claim_due_automatic_wakes(u64::MAX, 2)
            .unwrap()
            .is_empty()
    );
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn automatic_wake_claim_does_not_claim_confirmation_cycle() {
    let root = temp_root("wake-confirmation");
    let automatic = wake_task("task-auto", WakeExecutionPolicy::Automatic);
    let confirmation = wake_task("task-confirm", WakeExecutionPolicy::RequireConfirmation);
    let state = DesktopState::open(root.clone()).unwrap();
    let account = account_record("account-1");
    {
        let mut store = state.store().unwrap();
        let mut automations = store.automations().clone();
        automations.tasks = vec![automatic.clone(), confirmation.clone()];
        store
            .replace_account_state(vec![account.clone()], Vec::new(), automations)
            .unwrap();
    }
    assert!(matches!(
        state
            .evaluate_wake_transition(
                &automatic,
                &account.account,
                &wake_transition(),
                &wake_policy(),
                110,
            )
            .unwrap(),
        WakeDecision::Scheduled(_)
    ));
    assert!(matches!(
        state
            .evaluate_wake_transition(
                &confirmation,
                &account.account,
                &wake_transition_with_fingerprint("cycle-2"),
                &wake_policy(),
                110,
            )
            .unwrap(),
        WakeDecision::Scheduled(_)
    ));

    let due = state.next_automatic_wake_due().unwrap().unwrap();
    let mut permits = state.claim_due_automatic_wakes(due, 8).unwrap();
    assert_eq!(permits.len(), 1);
    assert_eq!(permits[0].task_id, automatic.id);
    assert_eq!(state.next_automatic_wake_due().unwrap(), None);
    let pending = state.wake_snapshot().unwrap().pending();
    assert_eq!(pending.len(), 1);
    assert!(
        state
            .complete_wake(
                permits.remove(0),
                WakeCompletion {
                    outcome: zenith_relay_core::automations::WakeCompletionOutcome::Confirmed,
                    completed_at_ms: 120,
                    latency_ms: Some(10),
                    input_tokens: Some(1),
                    output_tokens: Some(1),
                    error_code: None,
                },
            )
            .unwrap()
    );
    assert_eq!(
        state
            .remove_pending_wakes_for_account("missing-account")
            .unwrap(),
        0
    );
    state
        .edit_wake_tasks(|_, tasks| {
            tasks.retain(|task| task.id != confirmation.id);
            Ok(Some(WakeTaskEdit {
                saved_task: None,
                cancel_pending_for: Some(confirmation.id.clone()),
            }))
        })
        .unwrap();
    assert!(state.next_automatic_wake_due().unwrap().is_none());
    assert!(state.wake_snapshot().unwrap().pending().is_empty());
    assert_eq!(state.store().unwrap().automations().tasks, vec![automatic]);
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn editing_a_wake_task_commits_the_rule_and_its_canceled_cycle_together() {
    let root = temp_root("wake-edit-transaction");
    let state = DesktopState::open(root.clone()).unwrap();
    let task = wake_task("task-1", WakeExecutionPolicy::Automatic);
    let other = wake_task("task-2", WakeExecutionPolicy::Automatic);
    let account = account_record("account-1");
    {
        let mut store = state.store().unwrap();
        let mut records = store.automations().clone();
        records.tasks = vec![task.clone(), other.clone()];
        store
            .replace_account_state(vec![account.clone()], Vec::new(), records)
            .unwrap();
    }
    for (task, cycle) in [(&task, "cycle-1"), (&other, "cycle-2")] {
        assert!(matches!(
            state
                .evaluate_wake_transition(
                    task,
                    &account.account,
                    &wake_transition_with_fingerprint(cycle),
                    &wake_policy(),
                    110,
                )
                .unwrap(),
            WakeDecision::Scheduled(_)
        ));
    }
    state
        .mark_weekly_reset_applied("account-1", "weekly-1")
        .unwrap();
    let before = state.store().unwrap().automations().clone();
    let observer = rusqlite::Connection::open(root.join("data/database/relay.sqlite")).unwrap();
    observer
        .execute_batch(
            "CREATE TABLE synthetic_wake_writes (written INTEGER);
             CREATE TRIGGER count_wake_write AFTER UPDATE ON app_state
             WHEN NEW.key = 'automations'
             BEGIN INSERT INTO synthetic_wake_writes VALUES (1); END;
             CREATE TRIGGER reject_wake_edit BEFORE UPDATE ON app_state
             WHEN NEW.key = 'automations' AND json_extract(NEW.value_json, '$.tasks[0].jitterSeconds') = 30
             BEGIN SELECT RAISE(ABORT, 'synthetic wake edit failure'); END;",
        )
        .unwrap();
    let edit = |_: &LocalPoolStore, tasks: &mut Vec<WakeTask>| {
        tasks[0].jitter_seconds = 30;
        Ok(Some(WakeTaskEdit {
            saved_task: Some(tasks[0].clone()),
            cancel_pending_for: Some(task.id.clone()),
        }))
    };
    assert!(state.edit_wake_tasks(|_, _| Ok(None)).unwrap().is_none());
    assert!(state.edit_wake_tasks(edit).is_err());
    assert_eq!(*state.store().unwrap().automations(), before);
    assert_eq!(state.wake_snapshot().unwrap().pending().len(), 2);

    observer
        .execute_batch("DROP TRIGGER reject_wake_edit;")
        .unwrap();
    state.edit_wake_tasks(edit).unwrap();
    let writes: i64 = observer
        .query_row("SELECT COUNT(*) FROM synthetic_wake_writes", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(writes, 1);
    drop(observer);
    drop(state);

    let reopened = DesktopState::open(root.clone()).unwrap();
    {
        let store = reopened.store().unwrap();
        let records = store.automations();
        assert_eq!(records.tasks[0].jitter_seconds, 30);
        assert_eq!(records.tasks[0].id, task.id);
        assert_eq!(records.tasks[1], other);
        let history = records.state.history();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].task_id, task.id);
        assert_eq!(history[0].error_code.as_deref(), Some("wake_task_canceled"));
    }
    let due = reopened.next_automatic_wake_due().unwrap().unwrap();
    let permits = reopened.claim_due_automatic_wakes(due, 2).unwrap();
    assert_eq!(permits.len(), 1);
    assert_eq!(permits[0].task_id, other.id);
    assert!(
        reopened
            .weekly_reset_was_applied("account-1", "weekly-1")
            .unwrap()
    );
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}
