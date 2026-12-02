use super::*;
use std::sync::Arc;
use zenith_relay_core::{GatewayRuntime, LocalGatewayKey, ProviderSource, WireApi};

#[test]
fn revoked_provider_grant_cannot_be_reopened_by_local_rollback() {
    assert!(prepare::ensure_provider_rollback_possible(false).is_ok());
    assert_eq!(
        prepare::ensure_provider_rollback_possible(true)
            .unwrap_err()
            .code,
        ErrorCode::RecoveryRequired
    );
}

#[tokio::test]
async fn incomplete_delete_rollback_closes_the_old_gateway() {
    let root = crate::files::test_temp_root("relay-delete-fail-closed");
    let state = DesktopState::open(root.clone()).unwrap();
    let runtime = Arc::new(
        GatewayRuntime::new(
            ProviderSource {
                id: "synthetic-source".into(),
                name: "Synthetic".into(),
                base_url: "http://127.0.0.1:9/v1".into(),
                api_key: "synthetic-upstream".into(),
                wire_api: WireApi::Responses,
                models: vec!["gpt-test".into()],
                proxy_url: None,
            },
            LocalGatewayKey {
                id: "synthetic-key".into(),
                secret: "synthetic-local".into(),
            },
            Arc::new(|_| {}),
        )
        .unwrap(),
    );
    state.gateway.start(runtime.clone(), 0).await.unwrap();
    state.store().unwrap().set_gateway_enabled(true).unwrap();
    let _dispatch_fences =
        fence_runtime_candidates(Some(&runtime), &[], &["synthetic-source".into()]);
    assert!(!_dispatch_fences.is_empty());

    let deleted = PreparedAccountDelete {
        provider_revoked: false,
        old_credential: None,
        previous_wake: state.wake_snapshot().unwrap(),
        old_automations: state.store().unwrap().automations().clone(),
        restored_bindings: vec![codex::ProfileBinding {
            profile_dir: root.join("profile").to_string_lossy().into_owned(),
            credential_kind: codex::ProfileCredentialKind::OAuthAccount,
            credential_id: "synthetic-account".into(),
            bound_oauth_account_id: None,
            active: true,
        }],
        previous_proxy_pool: None,
    };
    let cause = LocalPoolError::new(ErrorCode::Io, "injected deletion failure");
    let rollback = rollback_deleted_account_side_effects(
        &state,
        &CredentialStore::from_backend(NativeSecretBackend),
        &deleted,
        &cause,
    );
    assert_eq!(
        rollback.as_ref().unwrap_err().code,
        ErrorCode::RecoveryRequired
    );
    assert!(state.gateway.runtime().await.is_some());
    let error = ensure_delete_rollback_or_fail_closed(&state, rollback)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::RecoveryRequired);
    assert!(state.gateway.runtime().await.is_none());
    assert!(!state.store().unwrap().gateway().enabled);

    drop(_dispatch_fences);
    drop(runtime);
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn delete_waits_for_the_same_credential_lock_as_refresh() {
    use futures_util::poll;
    use std::task::Poll;

    let root = crate::files::test_temp_root("relay-delete-credential-lock");
    let state = DesktopState::open(root.clone()).unwrap();
    let locks =
        ProcessAccountLocks::with_config(state.transient_root(), ProcessLockConfig::default())
            .unwrap();
    let held = locks.acquire("synthetic_account").await.unwrap();
    let mut deleting = Box::pin(acquire_delete_credential_guards(
        &state,
        &["synthetic_account"],
    ));
    assert!(matches!(poll!(deleting.as_mut()), Poll::Pending));
    drop(held);
    let guards = tokio::time::timeout(std::time::Duration::from_secs(2), deleting)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(guards.len(), 1);
    drop(guards);
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn shared_removal_fences_old_refreshes_and_only_delete_erases_credentials() {
    use crate::local_pool::{
        accounts::records,
        refresh::tests::{cleanup, state},
    };
    use zenith_relay_core::accounts::AccountAuthMode;

    let state = state();
    let account_id = format!("account_removal_{}", uuid::Uuid::new_v4().simple());
    let ids = std::slice::from_ref(&account_id);
    let login = StoredCodexCredentials::new(
        &account_id,
        "synthetic-removal-access".into(),
        None,
        None,
        None,
        1,
        0,
        None,
        Some("synthetic-removal-workspace".into()),
        None,
        None,
        None,
        false,
    )
    .unwrap();
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    credentials.save(&login).unwrap();
    let record = records::new_account_record(&login, AccountAuthMode::OAuth, vec![], 0, 1).unwrap();
    let original_refresh = {
        let mut store = state.store().unwrap();
        store.upsert_account(record).unwrap();
        store.account_refresh_scope(&account_id).unwrap().1
    };

    let mutation = state.setup_guard().await;
    remove_local_account_batch(&state, ids, RemovalMode::Trash)
        .await
        .unwrap();
    assert_eq!(
        credentials.require(&account_id).unwrap().access_token(),
        login.access_token()
    );
    {
        let mut store = state.store().unwrap();
        assert!(store.account(&account_id).is_none());
        assert_eq!(store.account_trash()[0].record.account.id, account_id);
        assert!(
            store
                .ensure_account_refresh_current(&original_refresh)
                .is_err()
        );
        store.restore_trashed_accounts(ids).unwrap();
        let restored = store.account(&account_id).unwrap();
        assert!(!restored.account.enabled);
        assert!(!restored.account.in_pool);
    }

    remove_local_account_batch(&state, ids, RemovalMode::Delete)
        .await
        .unwrap();
    assert!(credentials.load(&account_id).unwrap().is_none());
    {
        let store = state.store().unwrap();
        assert!(store.account(&account_id).is_none());
        assert!(store.account_trash().is_empty());
        assert!(
            store
                .ensure_account_refresh_current(&original_refresh)
                .is_err()
        );
    }
    drop(mutation);
    cleanup(state).await;
}
