use super::*;

#[test]
fn trashing_one_login_preserves_the_remaining_routes_without_selecting_a_replacement() {
    use crate::local_pool::models::AccountRouteGroup;

    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let ids = ["selected", "reader", "other", "backup"].map(String::from);
    for id in &ids {
        let mut record = account_record(id);
        record.account.in_pool = id == "selected";
        store.upsert_account(record).unwrap();
    }
    let mut gateway = store.gateway().clone();
    gateway.account_routes = vec![AccountRouteGroup {
        account_ids: ids.to_vec(),
        selected_account_id: ids[0].clone(),
        notes_account_id: Some(ids[1].clone()),
    }];
    store.replace_gateway(gateway).unwrap();
    store
        .trash_accounts(&ids[1..2], AutomationRecords::default(), 1)
        .unwrap();
    drop(store);

    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let group = store.gateway().account_route_group("selected").unwrap();
    assert_eq!(group.account_ids, ["selected", "other", "backup"]);
    assert_eq!(group.selected_account_id, "selected");
    assert_eq!(group.notes_account_id, None);
    assert!(store.account("selected").unwrap().account.in_pool);
    assert_eq!(store.account_trash().len(), 1);
    assert_eq!(store.account_trash()[0].record.account.id, "reader");

    store
        .trash_accounts(&ids[..1], AutomationRecords::default(), 2)
        .unwrap();
    assert!(store.gateway().account_routes.is_empty());
    assert_eq!(store.accounts().len(), 2);
    assert!(store.accounts().iter().all(|row| !row.account.in_pool));
    drop(store);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn trash_survives_restart_and_restore_keeps_the_account_disabled() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let mut record = account_record("synthetic-trash");
    record.account.in_pool = true;
    record.image_pool_enabled = true;
    store.upsert_account(record.clone()).unwrap();
    let (_, old_refresh) = store.account_refresh_scope(&record.account.id).unwrap();
    store
        .trash_accounts(
            std::slice::from_ref(&record.account.id),
            AutomationRecords::default(),
            123,
        )
        .unwrap();
    assert!(store.accounts().is_empty());
    assert_eq!(store.account_trash()[0].record, record);
    assert!(store.ensure_account_refresh_current(&old_refresh).is_err());
    let trash_id = store.account_trash()[0].trash_id.clone();
    drop(store);
    let mut reopened = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(reopened.account_trash()[0].trashed_at_ms, 123);
    assert_eq!(reopened.account_trash()[0].trash_id, trash_id);
    reopened.restore_trashed_accounts(&[trash_id]).unwrap();
    assert!(reopened.account_trash().is_empty());
    let restored = reopened.account(&record.account.id).unwrap();
    assert!(!restored.account.enabled);
    assert!(!restored.account.in_pool);
    assert!(!restored.image_pool_enabled);
    assert_eq!(restored.account.secret_refs, record.account.secret_refs);
    assert_eq!(restored.models, record.models);
    assert!(
        reopened
            .ensure_account_refresh_current(&old_refresh)
            .is_err()
    );
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn trash_batch_validates_every_id_and_prevents_import_over_the_saved_account() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let record = account_record("synthetic-trash");
    store.upsert_account(record.clone()).unwrap();
    assert!(
        store
            .trash_accounts(
                &[record.account.id.clone(), "missing".into()],
                AutomationRecords::default(),
                1
            )
            .is_err()
    );
    assert_eq!(store.accounts(), std::slice::from_ref(&record));
    assert!(store.account_trash().is_empty());
    store
        .trash_accounts(
            std::slice::from_ref(&record.account.id),
            AutomationRecords::default(),
            1,
        )
        .unwrap();
    assert!(store.upsert_account(record.clone()).is_err());
    assert!(store.accounts().is_empty());
    assert_eq!(store.account_trash()[0].record, record);
    let trash_id = store.account_trash()[0].trash_id.clone();
    store.purge_trashed_accounts(&[trash_id]).unwrap();
    assert!(store.account_trash().is_empty());
    store.upsert_account(record).unwrap();
    drop(store);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn failed_trash_and_restore_writes_preserve_both_durable_inventories() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let record = account_record("synthetic-trash");
    store.upsert_account(record.clone()).unwrap();
    let connection = rusqlite::Connection::open(root.join("data/database/relay.sqlite")).unwrap();
    let reject_writes = || {
        connection
            .execute_batch(
                "CREATE TRIGGER reject_trash_write BEFORE INSERT ON app_state
         WHEN NEW.key = 'account_trash' BEGIN SELECT RAISE(ABORT, 'synthetic failure'); END;",
            )
            .unwrap()
    };
    reject_writes();
    assert!(
        store
            .trash_accounts(
                std::slice::from_ref(&record.account.id),
                AutomationRecords::default(),
                1
            )
            .is_err()
    );
    assert_eq!(store.accounts(), std::slice::from_ref(&record));
    assert!(store.account_trash().is_empty());
    connection
        .execute_batch("DROP TRIGGER reject_trash_write")
        .unwrap();
    store
        .trash_accounts(
            std::slice::from_ref(&record.account.id),
            AutomationRecords::default(),
            1,
        )
        .unwrap();
    reject_writes();
    let trash_id = store.account_trash()[0].trash_id.clone();
    assert!(store.restore_trashed_accounts(&[trash_id]).is_err());
    assert!(store.accounts().is_empty());
    assert_eq!(store.account_trash()[0].record, record);
    drop(store);
    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    assert!(reopened.accounts().is_empty());
    assert_eq!(reopened.account_trash()[0].record, record);
    drop(reopened);
    drop(connection);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn legacy_trash_entry_gets_a_persistent_id_without_changing_the_account() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let record = account_record("synthetic-legacy-trash");
    store.upsert_account(record.clone()).unwrap();
    store
        .trash_accounts(
            std::slice::from_ref(&record.account.id),
            AutomationRecords::default(),
            123,
        )
        .unwrap();
    let mut legacy = serde_json::to_value(store.account_trash()).unwrap();
    legacy[0].as_object_mut().unwrap().remove("trashId");
    store
        .database
        .replace_state_json(&[(STATE_ACCOUNT_TRASH, legacy.to_string())])
        .unwrap();
    drop(store);

    let store = LocalPoolStore::open(root.clone()).unwrap();
    let trash_id = store.account_trash()[0].trash_id.clone();
    assert!(uuid::Uuid::parse_str(&trash_id).is_ok());
    assert_eq!(store.account_trash()[0].record, record);
    assert_eq!(store.account_trash()[0].trashed_at_ms, 123);
    drop(store);

    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    store.restore_trashed_accounts(&[trash_id]).unwrap();
    assert!(store.account(&record.account.id).is_some());
    drop(store);
    fs::remove_dir_all(root).unwrap();
}
