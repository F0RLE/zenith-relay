use super::*;

mod siwc_permissions;

#[tokio::test]
async fn manual_quota_checks_only_fill_a_missing_catalog_on_the_selected_connection() {
    use crate::local_pool::{
        models::AccountRouteGroup,
        refresh::tests::{account, cleanup, state},
    };
    use zenith_relay_core::providers::chatgpt::OAuthClientKind;
    let state = state();
    let mut selected = account();
    selected.oauth_client_kind = Some(OAuthClientKind::Siwc);
    let mut reader = account();
    reader.oauth_client_kind = Some(OAuthClientKind::ExcelBps);
    let ids = vec![selected.account.id.clone(), reader.account.id.clone()];
    {
        let mut store = state.store().unwrap();
        store.upsert_account(selected.clone()).unwrap();
        store.upsert_account(reader).unwrap();
        let mut gateway = store.gateway().clone();
        gateway.account_routes.push(AccountRouteGroup {
            account_ids: ids.clone(),
            selected_account_id: selected.account.id.clone(),
            notes_account_id: None,
        });
        store.replace_gateway(gateway).unwrap();
    }
    let missing = || missing_model_targets(&state, ids.clone()).unwrap();
    assert_eq!(missing(), &ids[..1]);
    selected.discovered_models = Some(Vec::new());
    state
        .store()
        .unwrap()
        .upsert_account(selected.clone())
        .unwrap();
    assert!(missing().is_empty());
    selected.discovered_models = None;
    selected.account.auth_state = AccountAuthState::RequiresReauth(ReauthReason::InvalidGrant);
    state.store().unwrap().upsert_account(selected).unwrap();
    assert!(missing().is_empty());
    cleanup(state).await;
}

#[test]
fn successful_refresh_only_clears_credential_owned_error_codes() {
    assert!(is_credential_refresh_error_code("invalid_grant"));
    assert!(is_credential_refresh_error_code("auth_invalid_grant"));
    assert!(is_credential_refresh_error_code("token_invalidated"));
    assert!(!is_credential_refresh_error_code("models_unauthorized"));
    assert!(!is_credential_refresh_error_code("quota_exhausted"));
}

#[test]
fn model_refresh_preparation_errors_have_stable_codes() {
    assert_eq!(
        model_refresh_error_kind(ErrorCode::GatewayUnavailable),
        Some(("models_proxy_unavailable", true))
    );
    assert_eq!(
        model_refresh_error_kind(ErrorCode::SecretStoreUnavailable),
        Some(("models_secret_store", true))
    );
    assert_eq!(
        model_refresh_error_kind(ErrorCode::ProfileRestoreBlocked),
        Some(("models_profile_restore", false))
    );
    assert_eq!(model_refresh_error_kind(ErrorCode::NotFound), None);
}

#[test]
fn authorization_debug_and_refresh_cache_never_expose_prepared_secrets() {
    let prepared = PreparedAccountAuthorization {
        oauth_client_kind: Default::default(),
        authorization: bearer_authorization("synthetic-unique-access").unwrap(),
        subscription_authorization: None,
        tokens: None,
        token_revision: None,
        agent_task_id: Some("synthetic-unique-task".into()),
        provider_account_id: "synthetic-unique-provider".into(),
        proxy: None,
    };
    let value = Ok(RefreshRead::Authorization(Box::new(prepared)));
    let debug = format!("{value:?}");
    for secret in [
        "synthetic-unique-access",
        "synthetic-unique-task",
        "synthetic-unique-provider",
    ] {
        assert!(!debug.contains(secret));
    }
    assert!(!refresh::cache_observation(&value));
}
