use super::*;
use crate::local_pool::models::AccountRouteGroup;
use zenith_relay_core::accounts::detach_account_route;

fn card(store: &LocalPoolStore, id: &str) -> String {
    let value = store.gateway().account_cards.id(id).unwrap();
    assert_eq!(uuid::Uuid::parse_str(value).unwrap().get_version_num(), 4);
    value.to_owned()
}

#[test]
fn legacy_card_survives_reordering_detaching_the_original_and_restart() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    for id in ["a", "b", "c", "other"] {
        let mut row = account_record(id);
        row.account.in_pool = false;
        store.upsert_account(row).unwrap();
    }
    let mut legacy = serde_json::to_value(store.gateway()).unwrap();
    legacy.as_object_mut().unwrap().remove("accountCards");
    legacy["accountRoutes"] = serde_json::json!([{
        "accountIds": ["a", "b", "c"], "selectedAccountId": "b", "notesAccountId": "a"
    }]);
    store
        .database()
        .replace_state_json(&[(STATE_GATEWAY, legacy.to_string())])
        .unwrap();
    let records = store.accounts().to_vec();
    drop(store);

    let store = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(store.accounts(), records);
    let original = card(&store, "b");
    let other = card(&store, "other");
    assert_ne!(original, other);
    assert_eq!(card(&store, "a"), original);
    assert_eq!(store.gateway().account_device_profile_id("b"), "a");
    drop(store);

    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(card(&store, "b"), original);
    let mut gateway = store.gateway().clone();
    gateway.account_routes[0].account_ids.reverse();
    gateway.account_routes[0].selected_account_id = "c".into();
    store.replace_gateway(gateway).unwrap();
    assert_eq!(card(&store, "c"), original);
    assert_eq!(store.gateway().account_device_profile_id("c"), "a");
    for detached in ["a", "b"] {
        let mut gateway = store.gateway().clone();
        detach_account_route(&mut gateway.account_routes, "c", detached).unwrap();
        store.replace_gateway(gateway).unwrap();
        assert_eq!(card(&store, "c"), original);
        assert_ne!(card(&store, detached), original);
        assert_eq!(store.gateway().account_device_profile_id("c"), "a");
        assert_ne!(store.gateway().account_device_profile_id(detached), "a");
    }
    assert!(store.gateway().account_routes.is_empty());
    let detached = card(&store, "a");
    assert_ne!(detached, card(&store, "b"));
    let mut updated = store.account("c").unwrap().clone();
    updated.account.label = "changed".into();
    updated.account.token_generation += 1;
    store.upsert_account(updated).unwrap();
    drop(store);

    let store = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(card(&store, "c"), original);
    assert_eq!(card(&store, "a"), detached);
    assert_eq!(card(&store, "other"), other);
    assert_eq!(store.gateway().account_device_profile_id("c"), "a");
    drop(store);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn deletion_trash_restore_and_purge_keep_live_card_bindings_distinct() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    for id in ["removed", "reader", "selected"] {
        let mut row = account_record(id);
        row.account.in_pool = id == "selected";
        store.upsert_account(row).unwrap();
    }
    let original = card(&store, "selected");
    let mut gateway = store.gateway().clone();
    gateway.account_routes.push(AccountRouteGroup {
        account_ids: vec!["removed".into(), "reader".into(), "selected".into()],
        selected_account_id: "selected".into(),
        notes_account_id: Some("removed".into()),
    });
    store.replace_gateway(gateway).unwrap();
    store
        .delete_accounts_state(&["removed".into()], None)
        .unwrap();
    assert!(store.gateway().account_cards.id("removed").is_none());
    assert_eq!(card(&store, "reader"), original);
    store
        .trash_accounts(&["reader".into()], AutomationRecords::default(), 1)
        .unwrap();
    let trash_id = store.account_trash()[0].trash_id.clone();
    assert_eq!(card(&store, "selected"), original);
    store.restore_trashed_accounts(&[trash_id]).unwrap();
    assert_ne!(card(&store, "reader"), original);
    store
        .trash_accounts(&["selected".into()], AutomationRecords::default(), 2)
        .unwrap();
    let trash_id = store.account_trash()[0].trash_id.clone();
    drop(store);
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    store.restore_trashed_accounts(&[trash_id]).unwrap();
    assert_eq!(card(&store, "selected"), original);
    store
        .trash_accounts(&["reader".into()], AutomationRecords::default(), 3)
        .unwrap();
    let trash_id = store.account_trash()[0].trash_id.clone();
    store.purge_trashed_accounts(&[trash_id]).unwrap();
    assert!(store.gateway().account_cards.id("reader").is_none());
    assert_eq!(card(&store, "selected"), original);
    drop(store);
    fs::remove_dir_all(root).unwrap();
}
