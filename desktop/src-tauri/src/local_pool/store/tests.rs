use crate::local_pool::models::CURRENT_SCHEMA_VERSION;
use serde::Serialize;
use std::fs;
use std::path::Path;

mod account_trash;
mod card_identity;
mod fixture_ownership;
mod refresh;
mod retired_accounts;
mod rotation_upgrade;
mod source_refresh;
mod usage;
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use zenith_relay_core::{
    WireApi,
    accounts::{
        AccountAuthMode, AccountAuthState, AccountHealthState, AccountIdentity, AccountRecord,
    },
    quota::{QuotaSnapshot, Subscription},
};

fn temp_root() -> PathBuf {
    crate::files::test_temp_root("store")
}

// For tests that seed rows through today's writer. Remove shared schema additions
// before applying the case-specific historical layout, including its column drops.
pub(super) fn downgrade_seeded_fixture(connection: &rusqlite::Connection, version: u32, sql: &str) {
    let execute = |statement: &str| connection.execute_batch(statement).unwrap();
    if version < 51 {
        execute("DROP VIEW conversation_turns;");
    }
    if version < 41 {
        execute("DROP TABLE weekly_capacity_history; DROP TABLE weekly_capacity_anchors;");
    }
    if version < 40 {
        execute("DROP TABLE app_state_items;");
    }
    execute(sql);
    connection
        .pragma_update(None, "user_version", version)
        .unwrap();
}

#[test]
fn fresh_store_is_versioned_and_restart_safe() {
    let root = temp_root();
    let store = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(store.gateway().port, 14998);
    assert_eq!(store.database().state_count().unwrap(), 8);
    for retired in ["remote_target", "ownership_operation"] {
        assert!(store.database().state_json(retired).unwrap().is_none());
    }
    assert!(root.join("data/database/relay.sqlite").exists());
    assert!(!root.join("data/metadata.json").exists());
    drop(store);
    assert_eq!(
        LocalPoolStore::open(root.clone()).unwrap().gateway().port,
        14998
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn legacy_model_block_is_repaired_durably_without_changing_account_policy() {
    let root = temp_root();
    let mut legacy = account_record("legacy-models");
    legacy.account.health = AccountHealthState::Blocked;
    legacy.account.last_error_code = Some("models_forbidden".into());
    legacy.account.enabled = false;
    legacy.account.in_pool = false;
    legacy.models.clear();
    let mut disabled = account_record("provider-disabled");
    disabled.account.health = AccountHealthState::Blocked;
    disabled.account.last_error_code = Some("workspace_disabled".into());
    let mut reauth = legacy.clone();
    reauth.account.id = "reauth".into();
    reauth.account.auth_state =
        AccountAuthState::RequiresReauth(zenith_relay_core::accounts::ReauthReason::InvalidGrant);
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    store
        .replace_accounts_and_keys(
            vec![legacy.clone(), disabled.clone(), reauth.clone()],
            vec![],
        )
        .unwrap();
    drop(store);

    legacy.account.health = AccountHealthState::Degraded;
    for _ in 0..2 {
        let store = LocalPoolStore::open(root.clone()).unwrap();
        assert_eq!(store.account("legacy-models"), Some(&legacy));
        assert_eq!(store.account("provider-disabled"), Some(&disabled));
        assert_eq!(store.account("reauth"), Some(&reauth));
        let persisted: Vec<LocalAccountRecord> = serde_json::from_str(
            &store
                .database()
                .state_json(STATE_ACCOUNTS)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            persisted
                .iter()
                .find(|record| record.account.id == "legacy-models"),
            Some(&legacy)
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn legacy_model_catalog_failure_is_repaired_durably_without_changing_saved_data() {
    let root = temp_root();
    let mut legacy = account_record("synthetic-legacy-catalog");
    legacy.account.health = AccountHealthState::Unhealthy;
    legacy.account.last_error_code = Some("models_http_status".into());
    legacy.account.enabled = false;
    legacy.account.in_pool = false;
    legacy.account.draining = true;
    legacy.account.quota.limit_reached = true;
    legacy.discovered_models = Some(vec!["synthetic-saved-model".into()]);
    let mut reauth = legacy.clone();
    reauth.account.id = "synthetic-auth-error".into();
    reauth.account.auth_state = AccountAuthState::Error;
    let mut blocked = legacy.clone();
    blocked.account.id = "synthetic-blocked".into();
    blocked.account.health = AccountHealthState::Blocked;
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    store
        .replace_accounts_and_keys(
            vec![legacy.clone(), reauth.clone(), blocked.clone()],
            vec![],
        )
        .unwrap();
    drop(store);

    legacy.account.health = AccountHealthState::Degraded;
    for _ in 0..2 {
        let store = LocalPoolStore::open(root.clone()).unwrap();
        assert_eq!(store.account(&legacy.account.id), Some(&legacy));
        assert_eq!(store.account(&reauth.account.id), Some(&reauth));
        assert_eq!(store.account(&blocked.account.id), Some(&blocked));
        let saved: Vec<LocalAccountRecord> = serde_json::from_str(
            &store
                .database()
                .state_json(STATE_ACCOUNTS)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(saved, [legacy.clone(), reauth.clone(), blocked.clone()]);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn retired_gateway_fields_are_removed_without_changing_other_controls() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let mut expected = store.gateway().clone();
    expected.quota_request_timeout_seconds = 10;
    expected.request_policy.codex_websockets_enabled = false;
    let canonical = serde_json::to_value(&expected).unwrap();

    for (key, value) in [
        (
            "requestTimezone",
            serde_json::json!({
                "enabled": true, "accountTimezones": { "synthetic": "Invalid/Legacy" },
                "accountTimezoneBindings": { "synthetic": false }
            }),
        ),
        ("chatgptInterfaceQuotaReserveBasisPoints", 700.into()),
    ] {
        let mut saved = canonical.clone();
        saved[key] = value;
        store
            .database()
            .replace_state_json(&[(STATE_GATEWAY, saved.to_string())])
            .unwrap();
        drop(store);
        store = LocalPoolStore::open(root.clone()).unwrap();
        assert_eq!(store.gateway(), &expected, "{key}");
        let persisted = store.database().state_json(STATE_GATEWAY).unwrap().unwrap();
        let persisted: serde_json::Value = serde_json::from_str(&persisted).unwrap();
        assert_eq!(persisted, canonical, "{key}");
    }
    drop(store);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn quota_and_routing_policy_survive_restart() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let mut gateway = store.gateway().clone();
    gateway.tool_policy = zenith_relay_core::ToolPolicy {
        mode: zenith_relay_core::ToolPolicyMode::Automatic,
    };
    gateway.quota_request_timeout_seconds = 10;
    gateway.image_base_model = Some("gpt-5.4-mini".into());
    gateway.model_price_overrides.insert(
        "GPT-5.4".into(),
        zenith_relay_core::ApiModelPriceOverride {
            input_micro_usd_per_million: 1_250_000,
            cached_input_micro_usd_per_million: Some(125_000),
            cache_write_5m_micro_usd_per_million: None,
            cache_write_1h_micro_usd_per_million: None,
            output_micro_usd_per_million: 7_500_000,
            ..Default::default()
        },
    );
    store.replace_gateway(gateway).unwrap();
    drop(store);

    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(
        reopened.gateway().tool_policy.mode,
        zenith_relay_core::ToolPolicyMode::Automatic
    );
    assert_eq!(
        reopened.gateway().tool_policy.mode,
        zenith_relay_core::ToolPolicyMode::Automatic
    );
    assert_eq!(reopened.gateway().quota_request_timeout_seconds, 10);
    assert_eq!(
        reopened.gateway().image_base_model.as_deref(),
        Some("gpt-5.4-mini")
    );
    assert_eq!(
        reopened.gateway().model_price_overrides.get("gpt-5.4"),
        Some(&zenith_relay_core::ApiModelPriceOverride {
            input_micro_usd_per_million: 1_250_000,
            cached_input_micro_usd_per_million: Some(125_000),
            cache_write_5m_micro_usd_per_million: None,
            cache_write_1h_micro_usd_per_million: None,
            output_micro_usd_per_million: 7_500_000,
            ..Default::default()
        })
    );
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn corrupt_database_state_is_rejected_without_deleting_the_database() {
    let root = temp_root();
    let store = LocalPoolStore::open(root.clone()).unwrap();
    store
        .database()
        .replace_state_json(&[(STATE_GATEWAY, "not-json".to_string())])
        .unwrap();
    drop(store);
    let error = LocalPoolStore::open(root.clone()).err().unwrap();
    assert!(matches!(error.code, ErrorCode::RecoveryRequired));
    assert!(root.join("data/database/relay.sqlite").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn current_json_store_is_imported_once_and_removed() {
    let root = temp_root();
    let data = root.join("data");
    fs::create_dir_all(&data).unwrap();
    write_json(
        &data.join("metadata.json"),
        &serde_json::json!({"schemaVersion": CURRENT_SCHEMA_VERSION}),
    );
    write_json(&data.join("settings.json"), &GatewaySettings::default());
    write_json(
        &data.join("connections.json"),
        &Vec::<ProviderSourceRecord>::new(),
    );
    write_json(
        &data.join("accounts.json"),
        &vec![account_record("imported")],
    );
    write_json(
        &data.join("pool-keys.json"),
        &Vec::<LocalGatewayKeyRecord>::new(),
    );
    write_json(
        &data.join("automations.json"),
        &AutomationRecords::default(),
    );
    let target = serde_json::json!({
        "origin": "https://retired.example.test", "secretRef": "synthetic-old-ref"
    });
    write_json(
        &data.join("remote-target.json"),
        &serde_json::json!({ "active": target }),
    );
    rusqlite::Connection::open(data.join("usage.sqlite")).unwrap();

    let store = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(store.accounts()[0].account.id, "imported");
    let archived: serde_json::Value = serde_json::from_str(
        &store
            .database()
            .state_json("retired_server_state")
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(archived["target"], target);
    assert!(data.join("database/relay.sqlite").exists());
    assert!(!data.join("usage.sqlite").exists());
    for name in LEGACY_STATE_FILES {
        assert!(!data.join(name).exists());
    }
    drop(store);
    assert_eq!(
        LocalPoolStore::open(root.clone()).unwrap().accounts()[0]
            .account
            .id,
        "imported"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn flat_relay_database_and_sidecars_move_together() {
    let root = temp_root();
    let data = root.join("data");
    let database = data.join("database");
    fs::create_dir_all(&database).unwrap();
    fs::write(data.join("relay.sqlite"), "database").unwrap();
    fs::write(data.join("relay.sqlite-wal"), "wal").unwrap();
    fs::write(data.join("relay.sqlite-shm"), "shm").unwrap();
    fs::write(data.join("relay.sqlite-journal"), "journal").unwrap();

    persistence::migrate_database_file(&data, &database).unwrap();

    assert_eq!(
        fs::read_to_string(database.join("relay.sqlite")).unwrap(),
        "database"
    );
    assert_eq!(
        fs::read_to_string(database.join("relay.sqlite-wal")).unwrap(),
        "wal"
    );
    assert_eq!(
        fs::read_to_string(database.join("relay.sqlite-shm")).unwrap(),
        "shm"
    );
    assert_eq!(
        fs::read_to_string(database.join("relay.sqlite-journal")).unwrap(),
        "journal"
    );
    assert!(!data.join("relay.sqlite").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn interrupted_database_move_finishes_the_remaining_sidecars() {
    let root = temp_root();
    let data = root.join("data");
    let database = data.join("database");
    fs::create_dir_all(&database).unwrap();
    fs::write(database.join("relay.sqlite"), "database").unwrap();
    fs::write(data.join("relay.sqlite-wal"), "wal").unwrap();
    fs::write(data.join("relay.sqlite-shm"), "shm").unwrap();
    fs::write(data.join("relay.sqlite-journal"), "journal").unwrap();

    persistence::migrate_database_file(&data, &database).unwrap();

    assert_eq!(
        fs::read_to_string(database.join("relay.sqlite-wal")).unwrap(),
        "wal"
    );
    assert_eq!(
        fs::read_to_string(database.join("relay.sqlite-shm")).unwrap(),
        "shm"
    );
    assert_eq!(
        fs::read_to_string(database.join("relay.sqlite-journal")).unwrap(),
        "journal"
    );
    assert!(!data.join("relay.sqlite-wal").exists());
    assert!(!data.join("relay.sqlite-shm").exists());
    assert!(!data.join("relay.sqlite-journal").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn competing_flat_and_categorized_databases_are_not_merged() {
    let root = temp_root();
    let data = root.join("data");
    let database = data.join("database");
    fs::create_dir_all(&database).unwrap();
    fs::write(data.join("relay.sqlite"), "legacy").unwrap();
    fs::write(database.join("relay.sqlite"), "current").unwrap();

    assert!(persistence::migrate_database_file(&data, &database).is_err());
    assert_eq!(
        fs::read_to_string(data.join("relay.sqlite")).unwrap(),
        "legacy"
    );
    assert_eq!(
        fs::read_to_string(database.join("relay.sqlite")).unwrap(),
        "current"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn source_and_key_records_survive_restart_without_secret_values() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    store
        .upsert_source(ProviderSourceRecord {
            key_access: None,
            purchase_cost_micro_usd: None,
            id: "source_1".into(),
            name: "Synthetic".into(),
            enabled: true,
            in_pool: true,
            draining: false,
            base_url: "https://example.test/v1".into(),
            secret_ref: "source:source_1".into(),
            pricing_provider: None,
            proxy_id: None,
            official_provider_family: None,
            wire_api: WireApi::Responses,
            protocol_config: Default::default(),
            protocol_bindings: Vec::new(),
            models: vec!["gpt-test".into()],
            allowed_models: Vec::new(),
            excluded_models: Vec::new(),
            priority: 0,
            weight: 1,
            recovery_delay_seconds: 0,
            model_price_overrides: Default::default(),
            detected_model_prices: std::collections::BTreeMap::from([(
                "gpt-test".into(),
                zenith_relay_core::ApiModelPriceOverride {
                    input_micro_usd_per_million: 1_000_000,
                    cached_input_micro_usd_per_million: Some(100_000),
                    cache_write_5m_micro_usd_per_million: None,
                    cache_write_1h_micro_usd_per_million: None,
                    output_micro_usd_per_million: 2_000_000,
                    ..Default::default()
                },
            )]),
            last_used_at: None,
            last_test_at: None,
            last_test_status: None,
            last_error: None,
            catalog_issue: None,
        })
        .unwrap();
    store
        .upsert_key(LocalGatewayKeyRecord {
            id: "key_1".into(),
            label: "Default".into(),
            enabled: true,
            system: false,
            secret_ref: "key:key_1".into(),
            created_at: "2026-07-10T00:00:00Z".into(),
            last_used_at: None,
        })
        .unwrap();
    drop(store);

    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(reopened.sources()[0].models, ["gpt-test"]);
    assert_eq!(
        reopened.sources()[0].detected_model_prices.get("gpt-test"),
        Some(&zenith_relay_core::ApiModelPriceOverride {
            input_micro_usd_per_million: 1_000_000,
            cached_input_micro_usd_per_million: Some(100_000),
            cache_write_5m_micro_usd_per_million: None,
            cache_write_1h_micro_usd_per_million: None,
            output_micro_usd_per_million: 2_000_000,
            ..Default::default()
        })
    );
    assert_eq!(reopened.keys()[0].secret_ref, "key:key_1");
    let records = reopened
        .database()
        .state_json(STATE_SOURCES)
        .unwrap()
        .unwrap();
    assert!(!records.contains("upstream-secret"));
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn failed_transaction_preserves_all_state_and_memory() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let source = ProviderSourceRecord {
        key_access: None,
        purchase_cost_micro_usd: None,
        id: "source_1".into(),
        name: "Before".into(),
        enabled: true,
        in_pool: true,
        draining: false,
        base_url: "https://example.test/v1".into(),
        secret_ref: "source:source_1".into(),
        pricing_provider: None,
        proxy_id: None,
        official_provider_family: None,
        wire_api: WireApi::Responses,
        protocol_config: Default::default(),
        protocol_bindings: Vec::new(),
        models: vec!["gpt-test".into()],
        allowed_models: Vec::new(),
        excluded_models: Vec::new(),
        priority: 0,
        weight: 1,
        recovery_delay_seconds: 0,
        model_price_overrides: Default::default(),
        detected_model_prices: Default::default(),
        last_used_at: None,
        last_test_at: None,
        last_test_status: None,
        last_error: None,
        catalog_issue: None,
    };
    let key = LocalGatewayKeyRecord {
        id: "key_1".into(),
        label: "Before".into(),
        enabled: true,
        system: false,
        secret_ref: "key:key_1".into(),
        created_at: "2026-07-10T00:00:00Z".into(),
        last_used_at: None,
    };
    store
        .replace_records(vec![source.clone()], vec![key.clone()])
        .unwrap();
    let mut changed_source = source;
    changed_source.name = "After".into();
    let mut changed_key = key;
    changed_key.label = "x".repeat(17 * 1024 * 1024);

    assert!(
        store
            .replace_records(vec![changed_source], vec![changed_key])
            .is_err()
    );
    assert_eq!(store.sources()[0].name, "Before");
    drop(store);
    assert_eq!(
        LocalPoolStore::open(root.clone()).unwrap().sources()[0].name,
        "Before"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn store_rejects_account_overflow_without_changing_persisted_state() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let accounts = (0..MAX_LOCAL_ACCOUNTS)
        .map(|index| account_record(&format!("account-{index}")))
        .collect::<Vec<_>>();
    store
        .replace_accounts_and_keys(accounts.clone(), Vec::new())
        .unwrap();

    let mut overflow = accounts;
    overflow.push(account_record("account-overflow"));
    let error = store
        .replace_accounts_and_keys(overflow, Vec::new())
        .unwrap_err();
    assert!(matches!(error.code, ErrorCode::InvalidState));
    assert_eq!(store.accounts().len(), MAX_LOCAL_ACCOUNTS);
    drop(store);
    assert_eq!(
        LocalPoolStore::open(root.clone()).unwrap().accounts().len(),
        MAX_LOCAL_ACCOUNTS
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn reset_clears_runtime_records_but_keeps_profile_backups() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    store
        .replace_accounts_and_keys(vec![account_record("account-reset")], Vec::new())
        .unwrap();
    let backup = root.join("recovery/profiles/config.toml");
    fs::create_dir_all(backup.parent().unwrap()).unwrap();
    fs::write(&backup, "preserved").unwrap();

    store.reset_local_records().unwrap();
    drop(store);

    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    assert!(reopened.accounts().is_empty());
    assert!(reopened.sources().is_empty());
    assert!(reopened.keys().is_empty());
    assert!(reopened.automations().tasks.is_empty());
    assert!(!reopened.gateway().enabled);
    assert_eq!(fs::read_to_string(backup).unwrap(), "preserved");
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

fn account_record(id: &str) -> LocalAccountRecord {
    LocalAccountRecord {
        account: AccountRecord {
            id: id.into(),
            label: id.into(),
            identity: AccountIdentity::from_hashed_parts(
                "openai",
                "chatgpt.com/backend-api/codex",
                &format!("identity-{id}"),
                &format!("secret-{id}"),
                "default",
                None,
            )
            .unwrap(),
            auth_mode: AccountAuthMode::OAuth,
            auth_state: AccountAuthState::Active,
            health: AccountHealthState::Healthy,
            source_id: "openai_codex".into(),
            secret_refs: vec![format!("account:{id}")],
            subscription: Subscription::default(),
            quota: QuotaSnapshot::default(),
            token_generation: 1,
            token_updated_at_ms: Some(1),
            tags: BTreeSet::new(),
            enabled: true,
            in_pool: true,
            draining: false,
            created_at_ms: 1,
            last_used_at_ms: None,
            last_error_code: None,
            validation_url: None,
        },
        oauth_client_kind: None,
        hosted_note: None,
        handoff_principal: None,
        imported_proxy_endpoint: None,
        image_pool_enabled: false,
        provider_family: Some("openai".into()),
        purchase_cost_micro_usd: None,
        sale_pricing: Default::default(),
        quota_limits: Default::default(),
        recovery: None,
        wire_api: WireApi::Responses,
        models: vec!["gpt-test".into()],
        discovered_models: None,
        allowed_models: Vec::new(),
        excluded_models: Vec::new(),
        priority: 0,
        weight: 1,
        cooldowns: BTreeMap::new(),
        consecutive_failures: 0,
        client_auth_status: None,
        last_client_login_redirect_at_ms: None,
        sign_in_network: None,
    }
}

#[test]
fn client_auth_observation_is_durable_and_does_not_change_account_policy() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let mut account = account_record("observed-account");
    account.account.in_pool = true;
    store.upsert_account(account).unwrap();

    assert!(
        store
            .update_client_auth_observation(
                "observed-account",
                Some("login_required".into()),
                Some(123),
            )
            .unwrap()
    );
    assert!(
        !store
            .update_client_auth_observation(
                "observed-account",
                Some("login_required".into()),
                Some(123),
            )
            .unwrap()
    );
    let observed = store.account("observed-account").unwrap();
    assert_eq!(
        observed.client_auth_status.as_deref(),
        Some("login_required")
    );
    assert_eq!(observed.last_client_login_redirect_at_ms, Some(123));
    assert!(observed.account.enabled);
    assert!(observed.account.in_pool);

    drop(store);
    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    let observed = reopened.account("observed-account").unwrap();
    assert_eq!(
        observed.client_auth_status.as_deref(),
        Some("login_required")
    );
    assert_eq!(observed.last_client_login_redirect_at_ms, Some(123));
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn conditional_account_rollback_keeps_other_account_changes_and_watchdog_state() {
    let root = temp_root();
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let previous = account_record("rollback-target");
    let mut attempted = previous.clone();
    attempted.account.label = "Attempted account edit".into();
    let mut unrelated = account_record("rollback-unrelated");
    unrelated.account.last_error_code = Some("newer_quota_observation".into());
    store
        .replace_accounts_and_keys(vec![attempted.clone(), unrelated.clone()], Vec::new())
        .unwrap();
    store
        .update_client_auth_observation("rollback-target", Some("login_required".into()), Some(123))
        .unwrap();

    assert!(
        store
            .restore_account_if_current(Some(&previous), &attempted)
            .unwrap()
    );
    let restored = store.account("rollback-target").unwrap();
    assert_eq!(restored.account.label, previous.account.label);
    assert_eq!(
        restored.client_auth_status.as_deref(),
        Some("login_required")
    );
    assert_eq!(restored.last_client_login_redirect_at_ms, Some(123));
    assert_eq!(store.account("rollback-unrelated"), Some(&unrelated));

    let mut newer = attempted.clone();
    newer.account.token_generation = newer.account.token_generation.saturating_add(1);
    store.upsert_account(newer.clone()).unwrap();
    assert!(
        !store
            .restore_account_if_current(Some(&previous), &attempted)
            .unwrap()
    );
    assert_eq!(store.account("rollback-target"), Some(&newer));

    drop(store);
    fs::remove_dir_all(root).unwrap();
}

fn write_json(path: &Path, value: &impl Serialize) {
    fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}
