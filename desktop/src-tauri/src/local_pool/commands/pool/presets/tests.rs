use super::{snapshot::account_rule, *};
use crate::local_pool::{
    accounts::{credentials::StoredCodexCredentials, records::new_account_record},
    models::{LocalAccountRecord, synthetic_responses_source},
};
use zenith_relay_core::{
    accounts::{AccountAuthMode, AccountAuthState, ReauthReason},
    providers::chatgpt::OAuthClientKind,
};

fn account_fixture() -> (LocalAccountRecord, StoredCodexCredentials) {
    let credentials = StoredCodexCredentials::new(
        "account_preset",
        "fixture-access".into(),
        Some("fixture-refresh".into()),
        None,
        Some(60_000),
        1,
        2,
        None,
        Some("provider-account-fixture".into()),
        None,
        None,
        None,
        false,
    )
    .unwrap()
    .with_oauth_client_kind(OAuthClientKind::Codex);
    let account =
        new_account_record(&credentials, AccountAuthMode::OAuth, Vec::new(), 0, 2).unwrap();
    (account, credentials)
}

#[test]
fn apply_rejects_a_preview_of_different_inventory() {
    let root = crate::files::test_temp_root("preset-stale");
    let state = DesktopState::open(root.clone()).unwrap();
    let mut preset = LocalPresetSnapshot::read(&state).unwrap().preset;
    let base_revision = local_preset_revision(&preset).unwrap();
    preset.settings.routing.max_retry_candidates = 4;
    let input = ConfigurationPresetApplyInput {
        base_revision,
        preset,
    };
    let source = synthetic_responses_source();
    state
        .store()
        .unwrap()
        .upsert_source(source.clone())
        .unwrap();

    let error = prepare_preset_apply(&state, input).err().unwrap();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(state.store().unwrap().sources(), &[source]);
    assert_eq!(state.store().unwrap().gateway().max_retry_candidates, 3);
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn portable_account_reference_keeps_local_proxy_and_image_consent() {
    let root = crate::files::test_temp_root("preset-account-proxy");
    let state = DesktopState::open(root.clone()).unwrap();
    let mut snapshot = LocalPresetSnapshot::read(&state).unwrap();
    let (account, credentials) = account_fixture();
    let direct = credentials.with_proxy_route(None, true).unwrap();
    let (rule, admission) = account_rule(account, Some(&direct)).unwrap();
    snapshot.preset.settings.accounts.push(rule);
    snapshot.account_admission.push(admission);

    let mut foreign = snapshot.preset.clone();
    foreign.settings.accounts[0].id = "account_foreign".into();
    let resolved = prepare_local_configuration_preset(&snapshot, foreign.clone()).unwrap();
    assert_eq!(
        resolved.resolved.settings.accounts,
        snapshot.preset.settings.accounts
    );
    foreign.settings.accounts[0].bypass_common_proxy = false;
    for proxy_id in [None, Some("proxy_foreign".into())] {
        foreign.settings.accounts[0].proxy_id = proxy_id;
        let error = prepare_local_configuration_preset(&snapshot, foreign.clone())
            .err()
            .unwrap();
        assert_eq!(error.code, ErrorCode::Conflict);
    }
    foreign.settings.accounts[0].proxy_id = None;
    foreign.settings.accounts[0].bypass_common_proxy = true;
    foreign.settings.accounts[0].in_pool = true;
    let error = prepare_local_configuration_preset(&snapshot, foreign)
        .err()
        .unwrap();
    assert_eq!(error.code, ErrorCode::InvalidState);
    assert!(error.message.contains("explicitly for image generation"));
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn apply_and_rollback_keep_newer_runtime_observations_and_unrelated_rules() {
    let root = crate::files::test_temp_root("preset-rollback");
    let state = DesktopState::open(root.clone()).unwrap();
    let mut store = state.store().unwrap();
    let mut source = synthetic_responses_source();
    store.upsert_source(source.clone()).unwrap();
    let mut gateway = store.gateway().clone();
    gateway.pool_routing = None;
    store.replace_gateway(gateway).unwrap();
    drop(store);
    let mut snapshot = LocalPresetSnapshot::read(&state).unwrap();

    let (mut account, credentials) = account_fixture();
    account.account.in_pool = true;
    account.image_pool_enabled = true;
    let (rule, admission) = account_rule(account.clone(), Some(&credentials)).unwrap();
    snapshot.preset.settings.accounts.push(rule);
    snapshot.account_admission.push(admission);
    let mut request = snapshot.preset.clone();
    request.settings.sources.clear();
    request.settings.routing.pool_routing = None;
    request.settings.routing.max_retry_candidates = 4;
    request.settings.accounts[0].in_pool = false;
    let prepared = prepare_local_configuration_preset(&snapshot, request).unwrap();

    let mut store = state.store().unwrap();
    account.account.token_generation = 2;
    account.account.quota.updated_at_ms = Some(42);
    store.upsert_account(account.clone()).unwrap();
    source.models.push("model-b".into());
    store.upsert_source(source.clone()).unwrap();
    let mut previous = snapshot.preset.settings;
    let images = commit_preset_rules(&mut store, &mut previous, &prepared.target.settings).unwrap();
    let saved = &store.accounts()[0];
    assert!(!saved.account.in_pool);
    assert!(!saved.image_pool_enabled);
    assert_eq!(saved.account.token_generation, 2);
    assert_eq!(saved.account.quota.updated_at_ms, Some(42));
    assert_eq!(store.sources(), std::slice::from_ref(&source));
    assert_eq!(store.gateway().max_retry_candidates, 4);

    let mut after = saved.clone();
    after.account.token_generation = 3;
    after.account.auth_state = AccountAuthState::RequiresReauth(ReauthReason::InvalidGrant);
    store.upsert_account(after.clone()).unwrap();
    source.last_error = Some("fixture-runtime-error".into());
    store.upsert_source(source.clone()).unwrap();
    let mut gateway = store.gateway().clone();
    gateway.catalog_refresh_error = Some("fixture-catalog-error".into());
    store.replace_gateway(gateway).unwrap();
    write_preset_rules(&mut store, &previous, Some(&images)).unwrap();

    after.account.in_pool = true;
    after.image_pool_enabled = true;
    assert_eq!(store.accounts(), &[after]);
    assert_eq!(store.sources(), &[source]);
    assert_eq!(store.gateway().pool_routing, None);
    assert_eq!(store.gateway().max_retry_candidates, 3);
    assert_eq!(
        store.gateway().catalog_refresh_error.as_deref(),
        Some("fixture-catalog-error")
    );
    drop(store);
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}
