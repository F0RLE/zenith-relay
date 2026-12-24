use super::*;
use std::collections::BTreeMap;
use zenith_relay_core::{
    WireApi,
    accounts::{
        AccountAuthMode, AccountAuthState, AccountHealthState, AccountIdentity, AccountRecord,
    },
    automations::WakeExecutionPolicy,
    quota::{QuotaSnapshot, QuotaWindowKind, Subscription},
};

fn input(model_policy: WakeModelPolicy) -> WakeTaskSettings {
    WakeTaskSettings {
        enabled: true,
        account_selector: AccountSelector::AllEligible,
        model_policy,
        trigger: WakeTrigger::QuotaFull,
        weekly_reset_remaining_basis_points: None,
        jitter_seconds: 60,
        max_attempts_per_cycle: 1,
    }
}

#[test]
fn command_input_without_a_name_builds_a_countdown_rule() {
    let input = serde_json::from_value(serde_json::json!({
        "accountSelector": { "kind": "all_eligible" },
        "modelPolicy": { "kind": "explicit", "value": " gpt-test " }
    }))
    .unwrap();
    let task = build_task("wake_test".into(), input, 10, 20).unwrap();
    assert_eq!(task.trigger, WakeTrigger::QuotaFull);
    assert_eq!(task.fallback_schedule, None);
    assert_eq!(
        task.window_kinds,
        BTreeSet::from([QuotaWindowKind::Primary])
    );
    assert_eq!(
        task.model_policy,
        WakeModelPolicy::Explicit("gpt-test".into())
    );
    let saved = serde_json::to_value(task).unwrap();
    assert!(saved.get("name").is_none());
    assert!(saved.get("prompt").is_none());
}

#[test]
fn weekly_input_is_persisted_as_an_automatic_secondary_reset() {
    let mut input = input(WakeModelPolicy::Explicit("gpt-test".into()));
    input.trigger = WakeTrigger::Weekly;
    let task = build_task("weekly_reset".into(), input, 10, 20).unwrap();
    assert_eq!(task.trigger, WakeTrigger::Weekly);
    assert_eq!(
        task.window_kinds,
        BTreeSet::from([QuotaWindowKind::Secondary])
    );
    assert_eq!(task.model_policy, WakeModelPolicy::LightestSupported);
    assert_eq!(task.execution_policy, WakeExecutionPolicy::Automatic);
}

#[test]
fn legacy_manual_input_creates_an_automatic_task() {
    let input: WakeTaskSettings = serde_json::from_value(serde_json::json!({
        "name": "Primary wake",
        "accountSelector": { "kind": "all_eligible" },
        "modelPolicy": { "kind": "explicit", "value": "gpt-test" },
        "executionPolicy": "require_confirmation"
    }))
    .unwrap();
    let task = build_task("automatic_wake".into(), input, 10, 20).unwrap();
    assert_eq!(task.execution_policy, WakeExecutionPolicy::Automatic);
    assert_eq!(task.trigger, WakeTrigger::QuotaFull);
}

#[test]
fn weekly_threshold_is_validated_in_rust_and_absent_by_default() {
    let unset: WakeTaskSettings = serde_json::from_value(serde_json::json!({
        "accountSelector": { "kind": "all_eligible" },
        "modelPolicy": { "kind": "lightest_supported" },
        "trigger": { "kind": "weekly" }
    }))
    .unwrap();
    assert_eq!(unset.weekly_reset_remaining_basis_points, None);
    for threshold in [0, 1, 2_000, 10_000, 10_001] {
        let mut candidate = input(WakeModelPolicy::LightestSupported);
        candidate.trigger = WakeTrigger::Weekly;
        candidate.weekly_reset_remaining_basis_points = Some(threshold);
        assert_eq!(
            build_task("threshold".into(), candidate, 1, 1).is_ok(),
            threshold <= 10_000
        );
    }
    let mut non_weekly = input(WakeModelPolicy::LightestSupported);
    non_weekly.weekly_reset_remaining_basis_points = Some(0);
    assert!(build_task("threshold".into(), non_weekly, 1, 1).is_err());
}

#[test]
fn explicit_model_must_be_available_for_every_selected_account() {
    let root = crate::files::test_temp_root("wake-model");
    let state = DesktopState::open(root.clone()).unwrap();
    state
        .store()
        .unwrap()
        .replace_accounts_and_keys(vec![account("account-1", &["gpt-test"])], Vec::new())
        .unwrap();
    let mut selected = input(WakeModelPolicy::Explicit("gpt-test".into()));
    selected.account_selector =
        AccountSelector::AccountIds(BTreeSet::from(["account-1".to_string()]));
    let task = build_task("wake_test".into(), selected, 10, 20).unwrap();
    {
        let store = state.store().unwrap();
        validate_automation_targets(&task, &store).unwrap();
        assert_eq!(
            selected_automation_accounts(&task, &store).unwrap().len(),
            1
        );
    }

    state
        .store()
        .unwrap()
        .replace_accounts_and_keys(
            vec![
                account("account-1", &["gpt-test"]),
                account("account-2", &["gpt-other"]),
            ],
            Vec::new(),
        )
        .unwrap();
    let mut unsupported = input(WakeModelPolicy::Explicit("gpt-test".into()));
    unsupported.account_selector = AccountSelector::AccountIds(BTreeSet::from([
        "account-1".to_string(),
        "account-2".to_string(),
    ]));
    let unsupported = build_task("wake_missing".into(), unsupported, 10, 20).unwrap();
    assert!(validate_automation_targets(&unsupported, &state.store().unwrap()).is_err());
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn saving_and_wake_execution_agree_on_discovered_models_and_rules() {
    use crate::local_pool::background::codex_wake_policy;

    let root = crate::files::test_temp_root("wake-model-rules");
    let state = DesktopState::open(root.clone()).unwrap();
    let mut candidate = account("account-1", &["gpt-saved"]);
    candidate.excluded_models = vec!["GPT-PRIVATE".into()];
    let discovered = ["new-model", "gpt-private", "gpt-original"];
    for (allow, inventory, expected) in [
        (
            "gpt-original",
            discovered.as_slice(),
            &["new-model", "gpt-original"][..],
        ),
        ("gpt-*", discovered.as_slice(), &["gpt-original"][..]),
        ("gpt-*", &[][..], &[][..]),
    ] {
        candidate.allowed_models = vec![allow.into()];
        candidate.discovered_models = Some(inventory.iter().map(|id| (*id).into()).collect());
        let mut store = state.store().unwrap();
        store
            .replace_accounts_and_keys(vec![candidate.clone()], Vec::new())
            .unwrap();
        let policy = codex_wake_policy(store.account("account-1").unwrap(), &Default::default());
        assert_eq!(
            policy
                .models
                .iter()
                .map(|model| model.id.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        for model in ["NEW-MODEL", "gpt-original", "gpt-private", "gpt-saved"] {
            let mut selected = input(WakeModelPolicy::Explicit(model.into()));
            selected.account_selector = AccountSelector::AccountIds(["account-1".into()].into());
            let task = build_task("wake_test".into(), selected, 10, 20).unwrap();
            assert_eq!(
                validate_automation_targets(&task, &store).is_ok(),
                expected.iter().any(|id| id.eq_ignore_ascii_case(model)),
                "{allow} / {model}"
            );
        }
    }
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn countdown_changes_request_a_shared_refresh_only_for_selected_pool_accounts() {
    let root = crate::files::test_temp_root("countdown-refresh");
    let state = DesktopState::open(root.clone()).unwrap();
    let mut outside_pool = account("outside-pool", &["gpt-test"]);
    outside_pool.account.in_pool = false;
    state
        .store()
        .unwrap()
        .replace_accounts_and_keys(
            vec![account("eligible", &["gpt-test"]), outside_pool],
            Vec::new(),
        )
        .unwrap();
    let mut changes = state.store().unwrap().refresh_changes();
    let mut task = build_task(
        "wake_test".into(),
        input(WakeModelPolicy::Explicit("gpt-test".into())),
        10,
        20,
    )
    .unwrap();

    task.enabled = false;
    schedule_countdown_refresh(&task, &state).unwrap();
    assert!(!changes.has_changed().unwrap());
    task.enabled = true;
    task.account_selector = AccountSelector::AccountIds(["outside-pool".into()].into());
    schedule_countdown_refresh(&task, &state).unwrap();
    assert!(!changes.has_changed().unwrap());

    task.account_selector = AccountSelector::AccountIds(["eligible".into()].into());
    schedule_countdown_refresh(&task, &state).unwrap();
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();

    task.trigger = WakeTrigger::Weekly;
    schedule_countdown_refresh(&task, &state).unwrap();
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    task.weekly_reset_remaining_basis_points = Some(2_000);
    schedule_countdown_refresh(&task, &state).unwrap();
    assert!(changes.has_changed().unwrap());
    drop(changes);
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn weekly_countdown_refresh_requires_a_known_reset_capable_connector() {
    use zenith_relay_core::providers::chatgpt::OAuthClientKind;

    let root = crate::files::test_temp_root("countdown-connector");
    let state = DesktopState::open(root.clone()).unwrap();
    let mut task = build_task(
        "wake_test".into(),
        input(WakeModelPolicy::Explicit("gpt-test".into())),
        10,
        20,
    )
    .unwrap();
    task.trigger = WakeTrigger::Weekly;
    task.account_selector = AccountSelector::AccountIds(["eligible".into()].into());
    for client_kind in [None, Some(OAuthClientKind::Siwc)] {
        let mut candidate = account("eligible", &["gpt-test"]);
        candidate.oauth_client_kind = client_kind;
        state
            .store()
            .unwrap()
            .replace_accounts_and_keys(vec![candidate], Vec::new())
            .unwrap();
        let changes = state.store().unwrap().refresh_changes();
        for threshold in [None, Some(2_000)] {
            task.weekly_reset_remaining_basis_points = threshold;
            schedule_countdown_refresh(&task, &state).unwrap();
            assert!(!changes.has_changed().unwrap(), "{client_kind:?}");
        }
    }
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

fn account(id: &str, models: &[&str]) -> LocalAccountRecord {
    LocalAccountRecord {
        account: AccountRecord {
            id: id.into(),
            label: id.into(),
            identity: AccountIdentity::from_hashed_parts(
                "openai",
                "chatgpt.com/backend-api/codex",
                &format!("identity-{id}"),
                &format!("secret-{id}"),
                "default",
                None,
            )
            .unwrap(),
            auth_mode: AccountAuthMode::OAuth,
            auth_state: AccountAuthState::Active,
            health: AccountHealthState::Healthy,
            source_id: "openai_codex".into(),
            secret_refs: vec![format!("account:{id}")],
            subscription: Subscription::default(),
            quota: QuotaSnapshot::default(),
            token_generation: 1,
            token_updated_at_ms: Some(1),
            tags: BTreeSet::new(),
            enabled: true,
            in_pool: true,
            draining: false,
            created_at_ms: 1,
            last_used_at_ms: None,
            last_error_code: None,
            validation_url: None,
        },
        oauth_client_kind: Some(zenith_relay_core::providers::chatgpt::OAuthClientKind::Codex),
        hosted_note: None,
        handoff_principal: None,
        imported_proxy_endpoint: None,
        image_pool_enabled: false,
        provider_family: Some("openai".into()),
        purchase_cost_micro_usd: None,
        sale_pricing: Default::default(),
        quota_limits: Default::default(),
        recovery: None,
        wire_api: WireApi::Responses,
        models: models.iter().map(|model| (*model).to_string()).collect(),
        discovered_models: None,
        allowed_models: Vec::new(),
        excluded_models: Vec::new(),
        priority: 0,
        weight: 1,
        cooldowns: BTreeMap::new(),
        consecutive_failures: 0,
        client_auth_status: None,
        last_client_login_redirect_at_ms: None,
        sign_in_network: None,
    }
}
