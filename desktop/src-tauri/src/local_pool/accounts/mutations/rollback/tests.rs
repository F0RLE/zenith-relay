use super::*;
use crate::{
    files::test_temp_root,
    local_pool::accounts::{NativeSecretBackend, records::new_account_record},
};
use zenith_relay_core::accounts::AccountAuthMode;

fn snapshot(id: &str, generation: u64) -> (StoredCodexCredentials, LocalAccountRecord) {
    let credentials = StoredCodexCredentials::new(
        id,
        format!("synthetic-access-{generation}"),
        Some(format!("synthetic-refresh-{generation}")),
        None,
        Some(90_000),
        generation * 1000,
        generation,
        Some("rollback@example.test".into()),
        Some("synthetic-provider".into()),
        None,
        None,
        Some("plus".into()),
        false,
    )
    .unwrap();
    let mut record = new_account_record(
        &credentials,
        AccountAuthMode::OAuth,
        vec!["test-model".into()],
        0,
        credentials.issued_at_ms(),
    )
    .unwrap();
    record.account.label = format!("Generation {generation}");
    (credentials, record)
}

#[test]
fn partial_rollback_accepts_the_previous_record_but_committed_rollback_does_not() {
    let root = test_temp_root("account-rollback-partial");
    let state = DesktopState::open(root.clone()).unwrap();
    let store = CredentialStore::from_backend(NativeSecretBackend);
    let id = "account_partial";
    let (previous_credentials, mut previous_record) = snapshot(id, 1);
    let (attempted_credentials, attempted_record) = snapshot(id, 2);
    state
        .store()
        .unwrap()
        .upsert_account(previous_record.clone())
        .unwrap();
    store.save(&attempted_credentials).unwrap();
    let rollback = AccountWriteRollback {
        previous_credentials: Some(&previous_credentials),
        previous_record: Some(&previous_record),
        attempted_credentials: &attempted_credentials,
        attempted_record: &attempted_record,
    };

    assert!(
        !rollback
            .restore_if_current(&state, &store, AccountRecordCommit::Committed)
            .unwrap()
    );
    assert!(
        store
            .require(id)
            .unwrap()
            .matches_snapshot(&attempted_credentials)
    );
    state
        .store()
        .unwrap()
        .update_client_auth_observation(id, Some("login_required".into()), Some(99))
        .unwrap();
    assert!(
        rollback
            .restore_if_current(&state, &store, AccountRecordCommit::PossiblyPartial)
            .unwrap()
    );
    assert!(
        store
            .require(id)
            .unwrap()
            .matches_snapshot(&previous_credentials)
    );
    previous_record.client_auth_status = Some("login_required".into());
    previous_record.last_client_login_redirect_at_ms = Some(99);
    assert_eq!(state.store().unwrap().account(id), Some(&previous_record));

    store.delete(id).unwrap();
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn rollback_refuses_a_newer_record_or_credential_even_when_the_other_still_matches() {
    let root = test_temp_root("account-rollback-superseded");
    let state = DesktopState::open(root.clone()).unwrap();
    let store = CredentialStore::from_backend(NativeSecretBackend);
    let id = "account_superseded";
    let (previous_credentials, previous_record) = snapshot(id, 1);
    let (attempted_credentials, attempted_record) = snapshot(id, 2);
    let (newer_credentials, newer_record) = snapshot(id, 3);
    let rollback = AccountWriteRollback {
        previous_credentials: Some(&previous_credentials),
        previous_record: Some(&previous_record),
        attempted_credentials: &attempted_credentials,
        attempted_record: &attempted_record,
    };
    for (credentials, record) in [
        (&attempted_credentials, &newer_record),
        (&newer_credentials, &attempted_record),
    ] {
        store.save(credentials).unwrap();
        state
            .store()
            .unwrap()
            .upsert_account(record.clone())
            .unwrap();
        assert!(
            !rollback
                .restore_if_current(&state, &store, AccountRecordCommit::PossiblyPartial)
                .unwrap()
        );
        assert!(store.require(id).unwrap().matches_snapshot(credentials));
        assert_eq!(state.store().unwrap().account(id), Some(record));
    }

    store.delete(id).unwrap();
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn failed_row_rollback_compensates_the_secret_then_a_retry_removes_only_the_attempt() {
    let root = test_temp_root("account-rollback-row-failure");
    let state = DesktopState::open(root.clone()).unwrap();
    let store = CredentialStore::from_backend(NativeSecretBackend);
    let id = "account_failed_commit";
    let (attempted_credentials, attempted_record) = snapshot(id, 2);
    let (_, unrelated) = snapshot("account_neighbor", 3);
    {
        let mut records = state.store().unwrap();
        records.upsert_account(attempted_record.clone()).unwrap();
        records.upsert_account(unrelated.clone()).unwrap();
    }
    store.save(&attempted_credentials).unwrap();
    let rollback = AccountWriteRollback {
        previous_credentials: None,
        previous_record: None,
        attempted_credentials: &attempted_credentials,
        attempted_record: &attempted_record,
    };
    let connection = rusqlite::Connection::open(root.join("data/database/relay.sqlite")).unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER reject_account_rollback BEFORE UPDATE ON app_state
             WHEN NEW.key = 'accounts'
             BEGIN SELECT RAISE(ABORT, 'synthetic rollback failure'); END;",
        )
        .unwrap();

    assert!(matches!(
        rollback.restore_if_current(&state, &store, AccountRecordCommit::Committed),
        Err(AccountRollbackError::RecoveryRequired(
            "failed to restore account record"
        ))
    ));
    assert!(
        store
            .require(id)
            .unwrap()
            .matches_snapshot(&attempted_credentials)
    );
    assert_eq!(state.store().unwrap().account(id), Some(&attempted_record));
    connection
        .execute_batch("DROP TRIGGER reject_account_rollback")
        .unwrap();
    assert!(
        rollback
            .restore_if_current(&state, &store, AccountRecordCommit::Committed)
            .unwrap()
    );
    assert!(store.load(id).unwrap().is_none());
    assert_eq!(state.store().unwrap().accounts(), &[unrelated]);

    drop(connection);
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}
