use super::*;
use crate::local_pool::{
    accounts::{credentials::StoredCodexCredentials, records},
    runtime::runtime_from_store,
    store::secret_store,
};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use zenith_relay_core::accounts::AccountAuthMode;

fn account_record(id: &str) -> LocalAccountRecord {
    let credentials = StoredCodexCredentials::new(
        id,
        "synthetic-access".into(),
        Some("synthetic-refresh".into()),
        None,
        None,
        1,
        0,
        None,
        Some(format!("synthetic-provider-{id}")),
        None,
        None,
        Some("plus".into()),
        false,
    )
    .unwrap();
    records::new_account_record(
        &credentials,
        AccountAuthMode::OAuth,
        vec!["gpt-test".into()],
        0,
        1,
    )
    .unwrap()
}

#[test]
fn account_edit_normalizes_settings_and_does_not_accept_membership() {
    let mut account = account_record("synthetic-policy");
    account.account.in_pool = true;
    account.image_pool_enabled = true;
    let mut policy = AccountPolicy::read(&account);
    policy
        .apply_update(
            serde_json::from_value(json!({
                "accountId": account.account.id,
                "label": "  Personal  ",
                "priority": 7,
                "weight": 2,
                "allowedModels": [" gpt-test ", "gpt-test"],
                "excludedModels": [" gpt-old "],
                "draining": true,
                "purchaseCostMicroUsd": 12_500_000
            }))
            .unwrap(),
        )
        .unwrap();
    policy.apply_to(&mut account);
    assert_eq!(account.account.label, "Personal");
    assert_eq!(account.priority, 7);
    assert_eq!(account.weight, 2);
    assert_eq!(account.allowed_models, ["gpt-test"]);
    assert_eq!(account.excluded_models, ["gpt-old"]);
    assert_eq!(account.purchase_cost_micro_usd, Some(12_500_000));
    assert!(account.account.draining);
    assert!(account.account.in_pool && account.image_pool_enabled);
    assert!(
        policy
            .apply_update(
                serde_json::from_value(json!({"accountId": account.account.id, "weight": 0}))
                    .unwrap(),
            )
            .is_err()
    );
    assert!(
        serde_json::from_value::<UpdateAccountInput>(
            json!({"accountId": account.account.id, "inPool": false})
        )
        .is_err()
    );
}

#[tokio::test]
async fn failed_policy_publication_restores_settings_without_losing_live_observations() {
    let root = crate::files::test_temp_root("account-policy-rollback");
    let state = DesktopState::open(root.clone()).unwrap();
    // Build without the saved member so applying its policy requires a rebuild.
    let runtime = runtime_from_store(&state).await.unwrap();
    let address = state.gateway.start(runtime, 0).await.unwrap();
    let blocked = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let blocked_port = blocked.local_addr().unwrap().port();
    let account_id = format!("synthetic-policy-{}", uuid::Uuid::new_v4().simple());
    let (mut changes, key) = {
        let mut store = state.store().unwrap();
        let mut gateway = store.gateway().clone();
        gateway.port = blocked_port;
        store.replace_gateway(gateway).unwrap();
        store.upsert_account(account_record(&account_id)).unwrap();
        (store.refresh_changes(), store.keys()[0].clone())
    };

    let seen_at = "2026-10-25T00:00:01Z";
    let observe = async {
        tokio::time::timeout(Duration::from_secs(5), changes.changed())
            .await
            .unwrap()
            .unwrap();
        let mut store = state.store().unwrap();
        let mut observed = store.account(&account_id).unwrap().clone();
        assert!(!observed.account.enabled);
        observed.account.last_used_at_ms = Some(123);
        observed.account.quota.updated_at_ms = Some(123);
        store
            .persist_account_usage(observed.clone(), &key.id, seen_at, None)
            .unwrap();
        observed
    };
    let (result, mut expected) = tokio::join!(
        edit_account_policy(&state, &account_id, PolicyEdit::Enabled(false)),
        observe
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::GatewayUnavailable);
    assert_eq!(state.gateway.address().await, Some(address));
    expected.account.enabled = true;
    {
        let store = state.store().unwrap();
        assert_eq!(store.account(&account_id), Some(&expected));
        assert_eq!(
            store.key(&key.id).unwrap().last_used_at.as_deref(),
            Some(seen_at)
        );
    }

    state.gateway.stop().await;
    for key in state.store().unwrap().keys() {
        secret_store::delete(&key.secret_ref).unwrap();
    }
    let database = Arc::downgrade(&state.telemetry);
    drop(state);
    tokio::time::timeout(Duration::from_secs(5), async {
        while database.strong_count() != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(reopened.account(&account_id), Some(&expected));
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}
