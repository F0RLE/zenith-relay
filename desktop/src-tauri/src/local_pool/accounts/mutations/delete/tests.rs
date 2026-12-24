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
        #[cfg(windows)]
        sign_in_profile: None,
        old_credential: None,
        old_rotation: None,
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
        let trash_id = store.account_trash()[0].trash_id.clone();
        store.restore_trashed_accounts(&[trash_id]).unwrap();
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

#[tokio::test]
async fn stale_trash_confirmation_cannot_purge_a_new_entry_or_the_rest_of_its_batch() {
    use crate::local_pool::{
        accounts::records,
        refresh::tests::{cleanup, state},
    };
    use zenith_relay_core::accounts::AccountAuthMode;

    let state = state();
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let ids = ["original", "other"].map(|name| {
        let id = format!("account_trash_{name}_{}", uuid::Uuid::new_v4().simple());
        let login = StoredCodexCredentials::new(
            &id,
            "synthetic-trash-access".into(),
            None,
            None,
            None,
            1,
            0,
            None,
            Some(format!("synthetic-trash-workspace-{name}")),
            None,
            None,
            None,
            false,
        )
        .unwrap();
        credentials.save(&login).unwrap();
        let record =
            records::new_account_record(&login, AccountAuthMode::OAuth, vec![], 0, 1).unwrap();
        state.store().unwrap().upsert_account(record).unwrap();
        id
    });
    let ([original_trash_id, other_trash_id], current_trash_id) = {
        let mut store = state.store().unwrap();
        store
            .trash_accounts(&ids, AutomationRecords::default(), 123)
            .unwrap();
        let initial = [0, 1].map(|index| store.account_trash()[index].trash_id.clone());
        store
            .restore_trashed_accounts(std::slice::from_ref(&initial[0]))
            .unwrap();
        store
            .trash_accounts(&ids[..1], AutomationRecords::default(), 123)
            .unwrap();
        let current = store.account_trash()[1].trash_id.clone();
        assert_ne!(initial[0], current);
        (initial, current)
    };
    let stale_batch = [other_trash_id.clone(), original_trash_id];
    assert_eq!(
        state
            .store()
            .unwrap()
            .restore_trashed_accounts(&stale_batch)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert_eq!(
        trash::purge_account_trash(&state, &stale_batch)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert_eq!(state.store().unwrap().account_trash().len(), 2);
    for id in &ids {
        assert!(credentials.load(id).unwrap().is_some());
    }

    trash::purge_account_trash(&state, &[current_trash_id, other_trash_id])
        .await
        .unwrap();
    assert!(state.store().unwrap().account_trash().is_empty());
    for id in &ids {
        assert!(credentials.load(id).unwrap().is_none());
    }
    cleanup(state).await;
}

#[tokio::test]
async fn failed_trash_purge_keeps_token_rotation_recovery() {
    assert_failed_removal_keeps_token_rotation(true).await;
}

#[tokio::test]
async fn failed_direct_delete_keeps_token_rotation_recovery() {
    assert_failed_removal_keeps_token_rotation(false).await;
}

async fn assert_failed_removal_keeps_token_rotation(from_trash: bool) {
    use crate::local_pool::{
        accounts::records,
        refresh::tests::{cleanup, state},
    };
    use zenith_relay_core::accounts::{AccountAuthMode, TokenSet};

    let state = state();
    let account_id = format!("account_rotation_{}", uuid::Uuid::new_v4().simple());
    let account_ids = std::slice::from_ref(&account_id);
    let before = StoredCodexCredentials::new(
        &account_id,
        "synthetic-original-access".into(),
        Some("synthetic-original-refresh".into()),
        None,
        None,
        1,
        1,
        None,
        Some("synthetic-removal-workspace".into()),
        None,
        None,
        None,
        false,
    )
    .unwrap();
    let tokens = TokenSet::new(
        "synthetic-rotated-access",
        Some("synthetic-rotated-refresh".into()),
        None,
        Some(100_000),
        2,
        2,
    )
    .unwrap();
    let after = before.with_token_set(&tokens).unwrap();
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    credentials.save(&before).unwrap();
    let mut record =
        records::new_account_record(&before, AccountAuthMode::OAuth, vec![], 0, 1).unwrap();
    record.account.enabled = false;
    let trash_id = {
        let mut store = state.store().unwrap();
        store.upsert_account(record).unwrap();
        from_trash.then(|| {
            store
                .trash_accounts(account_ids, AutomationRecords::default(), 1)
                .unwrap();
            store.account_trash()[0].trash_id.clone()
        })
    };
    credentials
        .checkpoint_token_rotation(&before, Some(&after))
        .unwrap();

    let connection =
        rusqlite::Connection::open(state.root.join("data/database/relay.sqlite")).unwrap();
    let state_key = if from_trash {
        "account_trash"
    } else {
        "accounts"
    };
    connection
        .execute_batch(&format!(
            "CREATE TRIGGER reject_removal BEFORE INSERT ON app_state
             WHEN NEW.key = '{state_key}' BEGIN SELECT RAISE(ABORT, 'synthetic removal failure'); END;"
        ))
        .unwrap();
    let removal = async {
        if let Some(id) = &trash_id {
            trash::purge_account_trash(&state, std::slice::from_ref(id)).await
        } else {
            let _guard = state.setup_guard().await;
            remove_local_account_batch(&state, account_ids, RemovalMode::Delete).await
        }
    };
    let error = removal.await.unwrap_err();
    assert!(error.message.contains("synthetic removal failure"));
    {
        let store = state.store().unwrap();
        if let Some(id) = &trash_id {
            store
                .resolve_trashed_accounts(std::slice::from_ref(id))
                .unwrap();
        } else {
            assert!(store.account(&account_id).is_some());
        }
    }
    let restored = credentials.require(&account_id).unwrap();
    let recovered = credentials.recover_token_rotation(&restored).unwrap();
    credentials.delete(&account_id).unwrap();
    drop(connection);
    cleanup(state).await;
    assert!(recovered.is_some_and(|result| result.matches_snapshot(&after)));
}

#[cfg(windows)]
#[tokio::test]
async fn rollback_batch_delete_restores_archived_sign_in_profile() {
    use crate::local_pool::{
        commands::oauth::window::private_profile::{ArchivedSignInProfile, account_path},
        refresh::tests::{cleanup, state},
    };

    let state = state();
    let account_id = format!("account_profile_{}", uuid::Uuid::new_v4().simple());
    let profile_path = account_path(&state.data_root(), &account_id);
    std::fs::create_dir_all(&profile_path).unwrap();
    std::fs::write(profile_path.join("synthetic-cookie"), "saved").unwrap();
    let archived = ArchivedSignInProfile::archive(&state.data_root(), &account_id)
        .unwrap()
        .unwrap();
    assert!(!profile_path.exists());
    let prepared = PreparedAccountDelete {
        provider_revoked: false,
        sign_in_profile: Some(archived),
        old_credential: None,
        old_rotation: None,
        previous_wake: state.wake_snapshot().unwrap(),
        old_automations: state.store().unwrap().automations().clone(),
        restored_bindings: Vec::new(),
        previous_proxy_pool: None,
    };
    let cause = LocalPoolError::new(ErrorCode::Io, "synthetic batch failure");
    let old_automations = state.store().unwrap().automations().clone();
    rollback_batch_delete(
        &state,
        &CredentialStore::from_backend(NativeSecretBackend),
        &[prepared],
        state.wake_snapshot().unwrap(),
        old_automations,
        &ProxyPool::default(),
        &cause,
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(profile_path.join("synthetic-cookie")).unwrap(),
        "saved"
    );
    cleanup(state).await;
}

#[cfg(windows)]
#[tokio::test]
async fn failed_trash_purge_restores_already_archived_sign_in_profiles() {
    use crate::local_pool::{
        accounts::records,
        commands::oauth::window::private_profile::account_path,
        refresh::tests::{cleanup, state},
    };
    use zenith_relay_core::accounts::AccountAuthMode;

    let state = state();
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let ids = ["first", "second"].map(|name| {
        let id = format!(
            "account_profile_trash_{name}_{}",
            uuid::Uuid::new_v4().simple()
        );
        let login = StoredCodexCredentials::new(
            &id,
            "synthetic-trash-access".into(),
            None,
            None,
            None,
            1,
            0,
            None,
            Some(format!("synthetic-trash-workspace-{name}")),
            None,
            None,
            None,
            false,
        )
        .unwrap();
        credentials.save(&login).unwrap();
        let record =
            records::new_account_record(&login, AccountAuthMode::OAuth, vec![], 0, 1).unwrap();
        state.store().unwrap().upsert_account(record).unwrap();
        id
    });
    let trash_ids = {
        let mut store = state.store().unwrap();
        store
            .trash_accounts(&ids, AutomationRecords::default(), 123)
            .unwrap();
        store
            .account_trash()
            .iter()
            .map(|entry| entry.trash_id.clone())
            .collect::<Vec<_>>()
    };
    let first_profile = account_path(&state.data_root(), &ids[0]);
    std::fs::create_dir_all(&first_profile).unwrap();
    std::fs::write(first_profile.join("synthetic-cookie"), "first").unwrap();
    let second_profile = account_path(&state.data_root(), &ids[1]);
    std::fs::create_dir_all(second_profile.parent().unwrap()).unwrap();
    // A non-directory makes the second archive fail after the first succeeded.
    std::fs::write(&second_profile, "not a directory").unwrap();

    let error = trash::purge_account_trash(&state, &trash_ids)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Io);
    assert_eq!(
        std::fs::read_to_string(first_profile.join("synthetic-cookie")).unwrap(),
        "first"
    );
    assert_eq!(state.store().unwrap().account_trash().len(), 2);
    for id in &ids {
        assert!(credentials.load(id).unwrap().is_some());
    }
    cleanup(state).await;
}
