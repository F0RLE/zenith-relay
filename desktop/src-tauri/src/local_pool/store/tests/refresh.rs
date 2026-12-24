use super::*;

fn seeded() -> (PathBuf, LocalPoolStore) {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    store.upsert_account(account_record("account-a")).unwrap();
    store.upsert_account(account_record("account-b")).unwrap();
    (root, store)
}

#[test]
fn registration_events_exclude_usage_but_include_auth_eligibility_and_bulk_replacement() {
    let (root, mut store) = seeded();
    let mut changes = store.refresh_changes();
    let (account, original_fence) = store.account_refresh_scope("account-a").unwrap();
    let mut account = account.clone();
    account.account.quota.updated_at_ms = Some(12);
    account.account.last_used_at_ms = Some(12);
    account.account.token_generation += 1;
    store.upsert_account(account.clone()).unwrap();
    assert!(!changes.has_changed().unwrap());
    account.account.in_pool = !account.account.in_pool;
    store.upsert_account(account.clone()).unwrap();
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    account.account.auth_state =
        AccountAuthState::RequiresReauth(zenith_relay_core::accounts::ReauthReason::InvalidGrant);
    store.upsert_account(account.clone()).unwrap();
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    store
        .ensure_account_refresh_current(&original_fence)
        .unwrap();
    account.account.auth_state = AccountAuthState::Active;
    store
        .replace_accounts_and_keys(
            vec![account, store.account("account-b").unwrap().clone()],
            Vec::new(),
        )
        .unwrap();
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    store.invalidate_refresh_configuration().unwrap();
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    store.invalidate_account_refresh(&["account-a"]).unwrap();
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    store.replace_accounts_and_keys(vec![], vec![]).unwrap();
    assert!(changes.has_changed().unwrap());
    drop(store);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn account_refresh_revisions_survive_reopen_and_do_not_contain_credentials() {
    let (root, mut store) = seeded();
    let (_, before) = store.account_refresh_scope("account-a").unwrap();
    store.invalidate_account_refresh(&["account-a"]).unwrap();
    let (_, after) = store.account_refresh_scope("account-a").unwrap();
    assert_ne!(before, after);
    let json = store
        .database
        .state_json(STATE_REFRESH_REVISIONS)
        .unwrap()
        .unwrap();
    assert!(!json.contains("secret"));
    assert!(!json.contains("identity"));
    assert!(!json.contains("proxy"));
    drop(store);
    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(
        reopened.account_refresh_scope("account-a").unwrap().1,
        after
    );
    assert!(reopened.ensure_account_refresh_current(&before).is_err());
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn linking_and_detaching_routes_wake_refresh_without_invalidating_reader_scopes() {
    let (root, mut store) = seeded();
    let mut accounts = store.accounts().to_vec();
    for account in &mut accounts {
        account.account.in_pool = false;
    }
    store
        .replace_accounts_and_keys(accounts.clone(), Vec::new())
        .unwrap();
    let (_, fence) = store.account_refresh_scope("account-b").unwrap();
    let mut changes = store.refresh_changes();
    let mut gateway = store.gateway().clone();
    gateway.account_routes = vec![crate::local_pool::models::AccountRouteGroup {
        account_ids: vec!["account-a".into(), "account-b".into()],
        selected_account_id: "account-a".into(),
        notes_account_id: None,
    }];
    store.replace_gateway(gateway.clone()).unwrap();
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    store.ensure_account_refresh_current(&fence).unwrap();
    gateway.account_routes.clear();
    store
        .replace_account_routes(accounts, gateway, store.automations().clone())
        .unwrap();
    assert!(changes.has_changed().unwrap());
    store.ensure_account_refresh_current(&fence).unwrap();
    drop(store);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn account_scope_changes_retire_reads_even_if_the_record_is_restored() {
    let account_mutations: [fn(&mut LocalAccountRecord); 8] = [
        |account| account.account.enabled = false,
        |account| {
            account.oauth_client_kind =
                Some(zenith_relay_core::providers::chatgpt::OAuthClientKind::ExcelBps)
        },
        |account| account.account.source_id = "different-source".into(),
        |account| account.account.identity = account_record("other").account.identity,
        |account| account.account.auth_mode = AccountAuthMode::ImportedToken,
        |account| account.account.secret_refs = vec!["different-secret-ref".into()],
        |account| account.account.created_at_ms += 1,
        |account| account.recovery = Some(serde_json::json!({ "reason": "recovery_required" })),
    ];
    for mutate_account in account_mutations {
        let (root, mut store) = seeded();
        let (original, fence) = store.account_refresh_scope("account-a").unwrap();
        let original = original.clone();
        let (_, unrelated) = store.account_refresh_scope("account-b").unwrap();
        let mut updated_account = original.clone();
        mutate_account(&mut updated_account);
        store.upsert_account(updated_account).unwrap();
        assert!(store.ensure_account_refresh_current(&fence).is_err());
        store.upsert_account(original).unwrap();
        assert!(store.ensure_account_refresh_current(&fence).is_err());
        store.ensure_account_refresh_current(&unrelated).unwrap();
        drop(store);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn quota_models_usage_and_token_rotation_do_not_change_the_scope() {
    let (root, mut store) = seeded();
    let (account, fence) = store.account_refresh_scope("account-a").unwrap();
    assert!(std::ptr::eq(account, &store.accounts()[0]));
    assert_eq!(store.account_refresh_fence("account-a").unwrap(), fence);
    let mut account = account.clone();
    account.account.token_generation += 1;
    account.account.token_updated_at_ms = Some(200);
    account.account.last_used_at_ms = Some(200);
    account.account.quota.updated_at_ms = Some(200);
    account.account.subscription.plan_type = Some("plus".into());
    account.account.health = AccountHealthState::Degraded;
    account.account.auth_state = AccountAuthState::Error;
    account.account.label = "Renamed".into();
    account.account.in_pool = false;
    account.account.draining = true;
    account.priority = 8;
    account.weight = 9;
    account.allowed_models = vec!["gpt-test".into()];
    account.discovered_models = Some(vec!["gpt-test-new".into()]);
    account.client_auth_status = Some("signed-in".into());
    store.upsert_account(account.clone()).unwrap();
    store.ensure_account_refresh_current(&fence).unwrap();
    let applied = store
        .apply_account_refresh(&fence, |previous, current| {
            assert_eq!(previous, &account);
            current.account.quota.updated_at_ms = Some(300);
            Ok(())
        })
        .unwrap();
    assert_eq!(applied.previous_account, account);
    assert_eq!(applied.account.account.label, "Renamed");
    assert_eq!(applied.account.weight, 9);
    assert_eq!(applied.account.account.token_generation, 2);
    assert_eq!(applied.account.discovered_models, account.discovered_models);
    store.ensure_account_refresh_current(&fence).unwrap();
    drop(store);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn delete_and_readd_do_not_reuse_an_incarnation_across_restarts() {
    let (root, mut store) = seeded();
    let (account, fence) = store.account_refresh_scope("account-a").unwrap();
    let account = account.clone();
    store
        .replace_accounts_and_keys(vec![account_record("account-b")], Vec::new())
        .unwrap();
    assert!(store.apply_account_refresh(&fence, |_, _| Ok(())).is_err());
    drop(store);
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    store.upsert_account(account).unwrap();
    assert!(store.apply_account_refresh(&fence, |_, _| Ok(())).is_err());
    assert_ne!(store.account_refresh_scope("account-a").unwrap().1, fence);
    drop(store);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn ownership_transaction_and_reset_invalidate_account_reads() {
    let (root, mut store) = seeded();
    let (account, fence) = store.account_refresh_scope("account-a").unwrap();
    let account = account.clone();
    store
        .replace_accounts_and_keys(Vec::new(), Vec::new())
        .unwrap();
    store
        .replace_accounts_and_keys(vec![account.clone()], Vec::new())
        .unwrap();
    assert!(store.ensure_account_refresh_current(&fence).is_err());
    let (_, next) = store.account_refresh_scope("account-a").unwrap();
    store.reset_local_records().unwrap();
    store.upsert_account(account).unwrap();
    assert!(store.ensure_account_refresh_current(&next).is_err());
    drop(store);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn relevant_gateway_changes_and_secret_backed_proxy_changes_retire_reads() {
    let gateway_mutations: [fn(&mut GatewaySettings); 3] = [
        |gateway| gateway.common_proxy_configured = true,
        |gateway| gateway.account_proxy_required = true,
        |gateway| gateway.quota_request_timeout_seconds = 10,
    ];
    for mutate_gateway in gateway_mutations {
        let (root, mut store) = seeded();
        let (_, fence) = store.account_refresh_scope("account-a").unwrap();
        let original = store.gateway().clone();
        let mut updated_gateway = original.clone();
        mutate_gateway(&mut updated_gateway);
        store.replace_gateway(updated_gateway).unwrap();
        store.replace_gateway(original).unwrap();
        assert!(store.ensure_account_refresh_current(&fence).is_err());
        let (_, next) = store.account_refresh_scope("account-a").unwrap();
        store.invalidate_refresh_configuration().unwrap();
        assert!(store.ensure_account_refresh_current(&next).is_err());
        drop(store);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn display_and_inference_settings_do_not_invalidate_monitoring() {
    let (root, mut store) = seeded();
    let (_, fence) = store.account_refresh_scope("account-a").unwrap();
    let mut gateway = store.gateway().clone();
    gateway.enabled = !gateway.enabled;
    gateway.max_retry_candidates = 5;
    gateway.hidden_models = vec!["gpt-test".into()];
    gateway.catalog_refresh_error = Some("test-warning".into());
    gateway.client_catalog_refresh_failures.insert(
        crate::local_pool::models::CatalogRefreshClient::OpenCode,
        crate::local_pool::models::ClientCatalogRefreshFailure {
            code: crate::local_pool::error::ErrorCode::Io,
            recorded_at_ms: 1,
        },
    );
    store.replace_gateway(gateway).unwrap();
    store.ensure_account_refresh_current(&fence).unwrap();
    drop(store);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn mixed_account_and_proxy_changes_commit_both_fences() {
    let (root, mut store) = seeded();
    let (_, previous_a) = store.account_refresh_scope("account-a").unwrap();
    let (_, previous_b) = store.account_refresh_scope("account-b").unwrap();
    let mut accounts = store.accounts().to_vec();
    accounts[0].account.enabled = !accounts[0].account.enabled;
    let mut gateway = store.gateway().clone();
    gateway.common_proxy_configured = !gateway.common_proxy_configured;
    store
        .replace_account_routes(accounts, gateway, store.automations().clone())
        .unwrap();

    let (_, next_a) = store.account_refresh_scope("account-a").unwrap();
    let (_, next_b) = store.account_refresh_scope("account-b").unwrap();
    assert!(next_a.identity().auth_revision > previous_a.identity().auth_revision);
    assert_eq!(
        next_b.identity().auth_revision,
        previous_b.identity().auth_revision
    );
    assert!(next_b.identity().config_revision > previous_b.identity().config_revision);
    assert_eq!(
        next_a.identity().config_revision,
        next_b.identity().config_revision
    );
    drop(store);

    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    reopened.ensure_account_refresh_current(&next_a).unwrap();
    reopened.ensure_account_refresh_current(&next_b).unwrap();
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn account_and_revision_changes_commit_or_fail_together() {
    let (root, mut store) = seeded();
    let (original, fence) = store.account_refresh_scope("account-a").unwrap();
    let original = original.clone();
    let connection = rusqlite::Connection::open(root.join("data/database/relay.sqlite")).unwrap();
    connection.execute_batch("CREATE TRIGGER fail_account_write BEFORE UPDATE ON app_state WHEN NEW.key = 'accounts' BEGIN SELECT RAISE(ABORT, 'test write failure'); END;").unwrap();
    let mut changed = original.clone();
    changed.account.enabled = false;
    assert!(store.upsert_account(changed).is_err());
    assert_eq!(store.account("account-a"), Some(&original));
    store.ensure_account_refresh_current(&fence).unwrap();
    drop(store);
    drop(connection);
    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    reopened.ensure_account_refresh_current(&fence).unwrap();
    assert_eq!(reopened.account("account-a"), Some(&original));
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn refresh_callbacks_cannot_change_account_configuration() {
    let (root, mut store) = seeded();
    let (original, fence) = store.account_refresh_scope("account-a").unwrap();
    let original = original.clone();
    assert!(
        store
            .apply_account_refresh(&fence, |_, account| {
                account.account.enabled = false;
                Ok(())
            })
            .is_err()
    );
    assert!(
        store
            .apply_account_refresh(&fence, |_, account| {
                account.account.id = "replacement".into();
                Ok(())
            })
            .is_err()
    );
    assert_eq!(store.account("account-a"), Some(&original));
    drop(store);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn revision_upgrade_is_automatic_but_malformed_revisions_are_not_silently_reset() {
    let (root, store) = seeded();
    let connection = rusqlite::Connection::open(root.join("data/database/relay.sqlite")).unwrap();
    connection
        .execute(
            "DELETE FROM app_state WHERE key = ?1",
            [STATE_REFRESH_REVISIONS],
        )
        .unwrap();
    drop(store);
    let store = LocalPoolStore::open(root.clone()).unwrap();
    store.account_refresh_scope("account-a").unwrap();
    store
        .database
        .replace_state_json(&[(
            STATE_REFRESH_REVISIONS,
            r#"{"clock":0,"configuration":0,"accounts":{"account-a":3}}"#.into(),
        )])
        .unwrap();
    drop(store);
    assert!(matches!(
        LocalPoolStore::open(root.clone()),
        Err(LocalPoolError {
            code: ErrorCode::RecoveryRequired,
            ..
        })
    ));
    drop(connection);
    fs::remove_dir_all(root).unwrap();
}
