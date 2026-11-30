use super::*;
use crate::local_pool::accounts::records::AccountPoolMembership;

fn seeded() -> (PathBuf, LocalPoolStore, rusqlite::Connection) {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    store
        .replace_accounts_and_keys(
            vec![account_record("a"), account_record("b")],
            vec![LocalGatewayKeyRecord {
                id: "key".into(),
                label: "Synthetic".into(),
                enabled: true,
                system: false,
                secret_ref: "key:synthetic".into(),
                created_at: "2026-10-25T00:00:00Z".into(),
                last_used_at: None,
            }],
        )
        .unwrap();
    store
        .upsert_source(crate::local_pool::models::synthetic_responses_source())
        .unwrap();
    let connection = rusqlite::Connection::open(root.join("data/database/relay.sqlite")).unwrap();
    (root, store, connection)
}

#[test]
fn mixed_membership_is_atomic_and_rollback_keeps_new_usage() {
    let (root, mut store, connection) = seeded();
    let mut member = store.account("a").unwrap().clone();
    member.image_pool_enabled = true;
    store.upsert_account(member.clone()).unwrap();
    let source = store.sources()[0].clone();
    let previous = PoolMembershipPatch {
        accounts: BTreeMap::from([("a".into(), AccountPoolMembership::from_record(&member))]),
        sources: BTreeMap::from([(source.id.clone(), source.in_pool)]),
    };
    let removal = PoolMembershipPatch {
        accounts: BTreeMap::from([(
            "a".into(),
            AccountPoolMembership::requested("a", false).unwrap(),
        )]),
        sources: BTreeMap::from([(source.id.clone(), false)]),
    };

    let previous_rows = store.database().state_json_entries().unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER reject_membership_write BEFORE UPDATE ON app_state
             WHEN NEW.key = 'accounts'
             BEGIN SELECT RAISE(ABORT, 'synthetic membership write failure'); END;",
        )
        .unwrap();
    let error = store.write_pool_membership(&removal).unwrap_err();
    assert!(error.message.contains("synthetic membership write failure"));
    assert_eq!(store.account("a"), Some(&member));
    assert_eq!(store.sources(), std::slice::from_ref(&source));
    assert_eq!(
        store.database().state_json_entries().unwrap(),
        previous_rows
    );
    connection
        .execute_batch("DROP TRIGGER reject_membership_write")
        .unwrap();

    store.write_pool_membership(&removal).unwrap();
    let mut observed = store.account("a").unwrap().clone();
    assert!(!observed.account.in_pool);
    assert!(!observed.image_pool_enabled);
    assert!(!store.source(&source.id).unwrap().in_pool);
    let mut other = store.account("b").unwrap().clone();
    observed.account.last_used_at_ms = Some(123);
    observed.account.quota.updated_at_ms = Some(123);
    other.account.last_used_at_ms = Some(456);
    for account in [observed.clone(), other.clone()] {
        store
            .persist_account_usage(account, "key", "2026-10-25T00:00:01Z", None)
            .unwrap();
    }
    let seen_at = "2026-10-25T00:00:02Z";
    store.touch_usage("key", &source.id, seen_at).unwrap();
    store.write_pool_membership(&previous).unwrap();
    drop(connection);
    drop(store);

    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    observed.account.in_pool = true;
    observed.image_pool_enabled = true;
    assert_eq!(reopened.account("a"), Some(&observed));
    assert_eq!(reopened.account("b"), Some(&other));
    assert!(reopened.source(&source.id).unwrap().in_pool);
    for last_used_at in [
        &reopened.source(&source.id).unwrap().last_used_at,
        &reopened.key("key").unwrap().last_used_at,
    ] {
        assert_eq!(last_used_at.as_deref(), Some(seen_at));
    }
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn key_and_automation_writes_keep_other_inventory_in_place() {
    let (root, mut store, connection) = seeded();
    let source_id = store.sources()[0].id.clone();
    let seen_at = "2026-10-25T00:00:01Z";
    store.touch_usage("key", &source_id, seen_at).unwrap();
    let (_, source_fence) = store.source_refresh_scope(&source_id).unwrap();
    let (_, account_fence) = store.account_refresh_scope("a").unwrap();
    let accounts = store.accounts().as_ptr();
    let sources = store.sources().as_ptr();
    let changes = store.refresh_changes();

    let mut key = store.keys()[0].clone();
    key.label = "Updated".into();
    store.upsert_key(key.clone()).unwrap();
    assert_eq!(store.accounts().as_ptr(), accounts);
    assert_eq!(store.sources().as_ptr(), sources);
    let keys = store.keys().as_ptr();

    let mut automations = store.automations().clone();
    automations.weekly_reset_fingerprints = BTreeMap::from([("synthetic".into(), "reset".into())]);
    store.replace_automations(automations.clone()).unwrap();
    assert_eq!(store.accounts().as_ptr(), accounts);
    assert_eq!(store.sources().as_ptr(), sources);
    assert_eq!(store.keys().as_ptr(), keys);
    assert!(!changes.has_changed().unwrap());
    drop(store);

    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(reopened.key("key"), Some(&key));
    assert_eq!(reopened.automations(), &automations);
    assert_eq!(
        reopened.source(&source_id).unwrap().last_used_at.as_deref(),
        Some(seen_at)
    );
    reopened
        .ensure_account_refresh_current(&account_fence)
        .unwrap();
    reopened
        .ensure_source_refresh_current(&source_fence)
        .unwrap();
    drop(reopened);
    drop(connection);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn usage_items_survive_restart_without_rewriting_inventory_or_refresh_identity() {
    let (root, mut store, connection) = seeded();
    let base: String = connection
        .query_row(
            "SELECT value_json FROM app_state WHERE key='accounts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let changes = store.refresh_changes();
    let (account, fence) = store.account_refresh_scope("a").unwrap();
    let mut account = account.clone();
    account.account.last_used_at_ms = Some(123);
    account.account.quota.updated_at_ms = Some(123);
    store
        .persist_account_usage(account.clone(), "key", "2026-10-25T00:00:01Z", None)
        .unwrap();
    assert!(!changes.has_changed().unwrap());
    store.ensure_account_refresh_current(&fence).unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT value_json FROM app_state WHERE key='accounts'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        base
    );
    let mut b = store.account("b").unwrap().clone();
    b.account.last_used_at_ms = Some(456);
    store
        .persist_account_usage(b.clone(), "key", "2026-10-25T00:00:02Z", None)
        .unwrap();
    let source_id = store.sources()[0].id.clone();
    store
        .touch_usage("key", &source_id, "2026-10-25T00:00:03Z")
        .unwrap();
    drop(store);
    let mut reopened = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(reopened.account("a"), Some(&account));
    assert_eq!(reopened.account("b"), Some(&b));
    assert_eq!(
        reopened.keys()[0].last_used_at.as_deref(),
        Some("2026-10-25T00:00:03Z")
    );
    assert_eq!(
        reopened.sources()[0].last_used_at,
        reopened.keys()[0].last_used_at
    );
    // Reordering/replacing inventory folds observations into the new baseline.
    reopened
        .replace_accounts_and_keys(vec![b, account], reopened.keys().to_vec())
        .unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT COUNT(*) FROM app_state_items WHERE state_key='accounts'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    reopened
        .replace_accounts_and_keys(vec![account_record("a")], reopened.keys().to_vec())
        .unwrap();
    drop(reopened);
    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(reopened.accounts().len(), 1);
    assert_eq!(reopened.account("a").unwrap().account.last_used_at_ms, None);
    drop(reopened);
    drop(connection);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn delayed_usage_preserves_latest_key_and_source_times_across_restart() {
    let (root, mut store, connection) = seeded();
    let source_id = store.sources()[0].id.clone();
    let latest = "2026-10-25T00:00:03Z";
    store.touch_usage("key", &source_id, latest).unwrap();
    for older in ["2026-10-25T00:00:01Z", "2026-10-25T01:00:02+01:00"] {
        store.touch_usage("key", &source_id, older).unwrap();
        store
            .persist_account_usage(store.account("a").unwrap().clone(), "key", older, None)
            .unwrap();
        assert_eq!(store.keys()[0].last_used_at.as_deref(), Some(latest));
        assert_eq!(store.sources()[0].last_used_at.as_deref(), Some(latest));
    }
    // Equal instants with different offsets must not churn durable state.
    connection.execute_batch("CREATE TRIGGER reject_usage_rewrite BEFORE INSERT ON app_state_items BEGIN SELECT RAISE(ABORT, 'unexpected timestamp rewrite'); END;").unwrap();
    store
        .touch_usage("key", &source_id, "2026-10-25T01:00:03+01:00")
        .unwrap();
    connection
        .execute_batch("DROP TRIGGER reject_usage_rewrite;")
        .unwrap();
    drop(store);
    let mut reopened = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(reopened.keys()[0].last_used_at.as_deref(), Some(latest));
    assert_eq!(reopened.sources()[0].last_used_at.as_deref(), Some(latest));
    let next = "2026-10-25T00:00:04Z";
    reopened.touch_usage("key", &source_id, next).unwrap();
    assert_eq!(reopened.keys()[0].last_used_at.as_deref(), Some(next));
    assert_eq!(reopened.sources()[0].last_used_at.as_deref(), Some(next));
    drop(reopened);
    drop(connection);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn failed_usage_item_commit_preserves_memory_and_all_persisted_items() {
    let (root, mut store, connection) = seeded();
    let original = store.account("a").unwrap().clone();
    connection.execute_batch("CREATE TRIGGER fail_usage_key BEFORE INSERT ON app_state_items WHEN NEW.state_key='keys' BEGIN SELECT RAISE(ABORT, 'synthetic failure'); END;").unwrap();
    let mut next = original.clone();
    next.account.last_used_at_ms = Some(123);
    assert!(
        store
            .persist_account_usage(next, "key", "2026-10-25T00:00:01Z", None)
            .is_err()
    );
    assert_eq!(store.account("a"), Some(&original));
    assert_eq!(store.keys()[0].last_used_at, None);
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM app_state_items", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    connection
        .execute_batch("DROP TRIGGER fail_usage_key;")
        .unwrap();
    let mut next = original.clone();
    next.account.enabled = !next.account.enabled;
    assert!(
        store
            .persist_account_usage(next, "key", "2026-10-25T00:00:01Z", None)
            .is_err()
    );
    let mut next = original;
    next.account.auth_state =
        AccountAuthState::RequiresReauth(zenith_relay_core::accounts::ReauthReason::InvalidGrant);
    let changes = store.refresh_changes();
    store
        .persist_account_usage(next, "key", "2026-10-25T00:00:02Z", None)
        .unwrap();
    assert!(changes.has_changed().unwrap());
    drop(store);
    drop(connection);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn state_items_upgrade_preserves_the_previous_inventory() {
    let (root, store, connection) = seeded();
    let before = store.accounts().to_vec();
    drop(store);
    connection
        .execute_batch(
            "DROP TABLE app_state_items;
             DROP TABLE weekly_capacity_history;
             DROP TABLE weekly_capacity_anchors;
             PRAGMA user_version = 39;",
        )
        .unwrap();
    let store = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(store.accounts(), before);
    assert_eq!(
        connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_schema
                 WHERE type='table' AND name IN
                 ('app_state_items', 'weekly_capacity_history', 'weekly_capacity_anchors')",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        3,
    );
    drop(store);
    drop(connection);
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "paired synthetic inventory-write timing; no real accounts or credentials"]
fn measure_usage_inventory_writes() {
    for mode in ["full_inventory", "single_item"] {
        let mut samples = Vec::new();
        for _ in 0..3 {
            let root = temp_root();
            let mut store = LocalPoolStore::open(root.clone()).unwrap();
            let accounts = (0..64)
                .map(|index| {
                    let mut account = account_record(&format!("synthetic-{index}"));
                    account.models = (0..200)
                        .map(|model| format!("synthetic-model-{model}"))
                        .collect();
                    account
                })
                .collect::<Vec<_>>();
            store
                .replace_accounts_and_keys(accounts, Vec::new())
                .unwrap();
            let started = std::time::Instant::now();
            for sequence in 1..=64 {
                let mut account = store.accounts()[0].clone();
                account.account.last_used_at_ms = Some(sequence);
                if mode == "single_item" {
                    store
                        .persist_account_usage(account, "unused-key", "2026-10-25T00:00:00Z", None)
                        .unwrap();
                } else {
                    let mut accounts = store.accounts().to_vec();
                    accounts[0] = account;
                    store
                        .replace_account_state(accounts, Vec::new(), store.automations().clone())
                        .unwrap();
                }
            }
            samples.push(started.elapsed().as_secs_f64() * 1000.0);
            drop(store);
            let store = LocalPoolStore::open(root.clone()).unwrap();
            assert_eq!(store.accounts()[0].account.last_used_at_ms, Some(64));
            drop(store);
            fs::remove_dir_all(root).unwrap();
        }
        samples.sort_by(f64::total_cmp);
        println!(
            "usage_inventory mode={mode} accounts=64 models_per_account=200 writes=64 median_ms={:.2}",
            samples[1]
        );
    }
}
