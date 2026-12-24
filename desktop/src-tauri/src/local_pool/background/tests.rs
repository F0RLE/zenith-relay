use super::*;
use crate::local_pool::models::LocalAccountRecord;
use std::collections::BTreeSet;
use zenith_relay_core::{
    WireApi,
    accounts::{
        AccountAuthMode, AccountAuthState, AccountHealthState, AccountIdentity, AccountRecord,
    },
    automations::{WakeExecutionRequest, WakeTrigger, WakeVerificationMetadata},
    quota::{QuotaAdapterCapabilities, QuotaSnapshot, QuotaWindow, QuotaWindowKind, Subscription},
};

#[test]
fn codex_policy_uses_capability_windows_and_lightest_allowed_model() {
    let mut account = account_record();
    account.models = vec![
        "gpt-codex".into(),
        "gpt-codex-mini".into(),
        "gpt-codex-nano".into(),
        "gpt-excluded-mini".into(),
    ];
    account.excluded_models = vec!["GPT-EXCLUDED-MINI".into()];
    let capabilities = QuotaAdapterCapabilities {
        supports_quota: true,
        supports_subscription: true,
        supported_windows: BTreeSet::from([QuotaWindowKind::Primary]),
        wake_windows: BTreeSet::from([QuotaWindowKind::Secondary]),
    };

    let policy = codex_wake_policy(&account, &capabilities);
    assert_eq!(
        policy.windows_requiring_activity,
        BTreeSet::from([QuotaWindowKind::Secondary])
    );
    assert_eq!(policy.models.len(), 3);
    assert_eq!(
        policy
            .models
            .iter()
            .min_by_key(|model| model.lightness_rank)
            .unwrap()
            .id,
        "gpt-codex-nano"
    );
    account.discovered_models = Some(vec!["gpt-discovered-mini".into()]);
    let discovered_policy = codex_wake_policy(&account, &capabilities);
    assert_eq!(
        discovered_policy
            .models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        vec!["gpt-discovered-mini"]
    );
}

#[test]
fn verification_requires_a_new_observation_from_the_bound_reader() {
    let baseline = full_window(Some(10_000), 100);
    let mut response = quota_response(full_window(Some(20_000), 200));
    response.account.account.id = "quota-reader".into();
    assert_eq!(
        verification_from_refresh("quota-reader", &baseline, 150, &response),
        WakeVerificationOutcome::ConfirmedCountdownAdvanced
    );
    for (id, after_ms) in [("account-1", 150), ("quota-reader", 201)] {
        assert_eq!(
            verification_from_refresh(id, &baseline, after_ms, &response),
            WakeVerificationOutcome::Unconfirmed
        );
    }
    response.account.account.quota.primary = Some(full_window(Some(10_100), 200));
    assert_eq!(
        verification_from_refresh("quota-reader", &baseline, 150, &response),
        WakeVerificationOutcome::Unconfirmed
    );
    response.quota = AccountQuotaOutcome::Failed {
        code: "quota_transport".into(),
        retryable: true,
    };
    assert_eq!(
        verification_from_refresh("quota-reader", &baseline, 150, &response),
        WakeVerificationOutcome::Unconfirmed
    );
}

#[tokio::test]
async fn inactive_wake_permit_is_skipped_before_credentials_or_http() {
    let root = crate::files::test_temp_root("inactive-wake");
    let state = DesktopState::open(root.clone()).unwrap();
    assert!(
        execute_wake_permit(&state, &wake_permit(full_window(Some(10_000), 100)))
            .await
            .unwrap()
            .is_none()
    );
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

pub(super) fn account_record() -> LocalAccountRecord {
    LocalAccountRecord {
        account: AccountRecord {
            id: "account-1".into(),
            label: "Account".into(),
            identity: AccountIdentity::from_hashed_parts(
                "openai",
                "chatgpt.com/backend-api/codex",
                "identity-hash",
                "secret-hash",
                "default",
                None,
            )
            .unwrap(),
            auth_mode: AccountAuthMode::OAuth,
            auth_state: AccountAuthState::Active,
            health: AccountHealthState::Healthy,
            source_id: "openai_codex".into(),
            secret_refs: vec!["account:account-1".into()],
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
        oauth_client_kind: None,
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
        models: Vec::new(),
        discovered_models: None,
        allowed_models: Vec::new(),
        excluded_models: Vec::new(),
        priority: 0,
        weight: 1,
        cooldowns: Default::default(),
        consecutive_failures: 0,
        client_auth_status: None,
        last_client_login_redirect_at_ms: None,
        sign_in_network: None,
    }
}

pub(super) fn full_window(reset_at_ms: Option<u64>, observed_at_ms: u64) -> QuotaWindow {
    QuotaWindow {
        kind: QuotaWindowKind::Primary,
        provider_cycle_id: None,
        window_start_ms: None,
        available_basis_points: Some(10_000),
        explicitly_full: Some(true),
        reset_at_ms,
        window_minutes: Some(300),
        observed_at_ms,
        full_transition_fingerprint: Some("cycle-1".into()),
        exhaustion_transition_fingerprint: None,
    }
}

fn wake_permit(baseline: QuotaWindow) -> WakePermit {
    WakePermit {
        cycle_key: "cycle-key".into(),
        task_id: "task-1".into(),
        account_id: "account-1".into(),
        window_kind: QuotaWindowKind::Primary,
        transition_fingerprint: "cycle-1".into(),
        model_id: "gpt-codex-mini".into(),
        trigger: WakeTrigger::QuotaFull,
        requires_confirmation: false,
        verification_delay_ms: 1,
        output_token_cap: 8,
        attempt: 1,
        due_at_ms: 100,
        reserved_at_ms: 100,
        request: WakeExecutionRequest {
            account_id: "account-1".into(),
            model_id: "gpt-codex-mini".into(),
            window_kind: QuotaWindowKind::Primary,
            output_token_cap: 8,
        },
        verification: WakeVerificationMetadata {
            quota_reader_account_id: None,
            window_kind: QuotaWindowKind::Primary,
            transitioned_at_ms: Some(baseline.observed_at_ms),
            baseline_window: Some(baseline),
            verify_after_ms: 1,
        },
    }
}

fn quota_response(after: QuotaWindow) -> AccountQuotaRefreshResponse {
    let mut account = account_record();
    account.account.quota.primary = Some(after);
    AccountQuotaRefreshResponse {
        account,
        quota: AccountQuotaOutcome::Updated {
            transitions: Vec::new(),
            exhaustion_transitions: Vec::new(),
        },
    }
}
