use super::*;
use crate::local_pool::models::synthetic_responses_source;

#[test]
fn pool_configuration_commits_gateway_and_inventory_together() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let account = account_record("preset-account");
    let source = synthetic_responses_source();
    store.upsert_account(account.clone()).unwrap();
    store.upsert_source(source.clone()).unwrap();
    let previous_gateway = store.gateway().clone();
    let previous_rows = store.database().state_json_entries().unwrap();
    let changes = store.refresh_changes();

    let mut gateway = previous_gateway.clone();
    gateway.quota_request_timeout_seconds = 10;
    gateway.hidden_models = vec![" model-a ".into(), "MODEL-A".into()];
    let mut next_source = source.clone();
    next_source.weight = source.weight + 1;
    let mut next_account = account.clone();
    next_account.priority = account.priority + 1;

    let connection = rusqlite::Connection::open(root.join("data/database/relay.sqlite")).unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER reject_preset_accounts BEFORE UPDATE ON app_state
             WHEN NEW.key = 'accounts'
             BEGIN SELECT RAISE(ABORT, 'synthetic preset write failure'); END;",
        )
        .unwrap();
    let error = store
        .replace_pool_configuration(
            gateway.clone(),
            vec![next_source.clone()],
            vec![next_account.clone()],
        )
        .unwrap_err();
    assert!(error.message.contains("synthetic preset write failure"));
    assert_eq!(store.gateway(), &previous_gateway);
    assert_eq!(store.sources(), &[source]);
    assert_eq!(store.accounts(), &[account]);
    assert_eq!(
        store.database().state_json_entries().unwrap(),
        previous_rows
    );
    assert!(!changes.has_changed().unwrap());

    connection
        .execute_batch("DROP TRIGGER reject_preset_accounts")
        .unwrap();
    drop(connection);
    store
        .replace_pool_configuration(
            gateway,
            vec![next_source.clone()],
            vec![next_account.clone()],
        )
        .unwrap();
    assert!(changes.has_changed().unwrap());
    drop(store);

    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(reopened.gateway().quota_request_timeout_seconds, 10);
    assert_eq!(reopened.gateway().hidden_models, ["model-a"]);
    assert_eq!(reopened.sources(), &[next_source]);
    assert_eq!(reopened.accounts(), &[next_account]);
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}
