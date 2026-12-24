use super::super::tests::{record, stored};
use super::*;
use zenith_relay_core::providers::chatgpt::OAuthClientKind;

#[test]
fn confirmation_reads_each_candidate_once_for_repeated_fallback_lookups() {
    let direct = record(&stored(
        "account_native",
        OAuthClientKind::Codex,
        "synthetic-native",
    ));
    let direct_hash = direct.account.identity.identity_hash.clone();
    let excel = stored(
        "account_excel",
        OAuthClientKind::ExcelBps,
        "synthetic-excel",
    );
    let excel_hash = stored_identity_hash(&excel).unwrap();
    let mut legacy = record(&excel);
    legacy.account.identity.identity_hash = "legacy-hash".into();
    let mut unrelated = direct.clone();
    unrelated.account.id = "unrelated".into();
    unrelated.account.source_id = "non-codex".into();
    let mut targets = ConfirmAccountTargets::read(&[direct, legacy, unrelated]);
    assert_eq!(
        targets
            .find(&direct_hash, |_| panic!("unexpected credential read"))
            .unwrap()
            .unwrap()
            .id,
        "account_native"
    );
    let mut reads = Vec::new();
    let mut load = |id: &str| {
        reads.push(id.to_owned());
        Ok((id == "account_excel").then(|| excel_hash.clone()))
    };
    for _ in 0..128 {
        assert_eq!(
            targets.find(&excel_hash, &mut load).unwrap().unwrap().id,
            "account_excel"
        );
        assert!(targets.find("unknown-hash", &mut load).unwrap().is_none());
    }
    assert_eq!(reads, ["account_native", "account_excel"]);
}

#[test]
fn fallback_fails_on_unreadable_credentials_or_ambiguous_identity() {
    let accounts = ["account_first", "account_second", "account_third"].map(|id| {
        let mut account = record(&stored(id, OAuthClientKind::Codex, "synthetic-shared"));
        account.account.identity.identity_hash = id.to_owned();
        account
    });
    let mut targets = ConfirmAccountTargets::read(&accounts);
    let error = targets
        .find("shared-identity", |id| {
            if id == "account_third" {
                Err(ImportItemError::new(
                    error_codes::CREDENTIAL_STORE_UNAVAILABLE,
                    "credential store is unavailable",
                ))
            } else {
                Ok(Some("shared-identity".into()))
            }
        })
        .err()
        .expect("an unreadable account must not be treated as a miss or duplicate");
    assert_eq!(error.code, error_codes::CREDENTIAL_STORE_UNAVAILABLE);
    assert_eq!(
        targets
            .find("shared-identity", |id| {
                Ok((id != "account_third").then(|| "shared-identity".into()))
            })
            .err()
            .expect("both credentials match")
            .code,
        error_codes::RECOVERY_REQUIRED
    );
    assert_eq!(
        targets
            .find("account_first", |_| panic!("unexpected credential read"))
            .unwrap()
            .unwrap()
            .id,
        "account_first"
    );
    targets.upsert("account_third", "account_first".into(), None);
    assert_eq!(
        targets
            .find("account_first", |_| panic!("unexpected credential read"))
            .err()
            .expect("both records match")
            .code,
        error_codes::RECOVERY_REQUIRED
    );
}

#[tokio::test]
async fn updating_the_index_uses_durable_state_and_invalidates_after_failed_writes() {
    use crate::local_pool::refresh::tests::{cleanup, state};
    let state = state();
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let id = format!("account_{}", uuid::Uuid::new_v4().simple());
    let original = stored(&id, OAuthClientKind::Codex, "synthetic-original");
    let original_hash = stored_identity_hash(&original).unwrap();
    let mut saved = record(&original);
    saved.account.identity.identity_hash = "old-record".into();
    credentials.save(&original).unwrap();
    let mutation = state.setup_guard().await;
    state
        .store()
        .unwrap()
        .upsert_account(saved.clone())
        .unwrap();
    let batch = AccountImportBatch::new(&state, &credentials);
    assert!(batch.find_account(&original_hash).unwrap().is_some());

    let current = stored(&id, OAuthClientKind::ExcelBps, "synthetic-current");
    let current_hash = stored_identity_hash(&current).unwrap();
    let mut current_record = record(&current);
    current_record.account.identity.identity_hash = "new-record".into();
    credentials.save(&current).unwrap();
    state
        .store()
        .unwrap()
        .upsert_account(current_record.clone())
        .unwrap();
    batch.update_after_write(&id, true);
    assert!(batch.find_account("old-record").unwrap().is_none());
    assert!(batch.find_account(&original_hash).unwrap().is_none());
    assert_eq!(
        batch.find_account("new-record").unwrap().as_ref(),
        Some(&current_record)
    );
    assert_eq!(
        batch.find_account(&current_hash).unwrap().as_ref(),
        Some(&current_record)
    );

    credentials.save(&original).unwrap();
    state
        .store()
        .unwrap()
        .upsert_account(saved.clone())
        .unwrap();
    batch.update_after_write(&id, false);
    assert!(batch.targets.lock().unwrap().is_none());
    assert_eq!(
        batch.find_account(&original_hash).unwrap().as_ref(),
        Some(&saved)
    );
    assert!(batch.find_account(&current_hash).unwrap().is_none());
    drop(mutation);
    credentials.delete(&id).unwrap();
    cleanup(state).await;
}
