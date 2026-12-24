use super::*;
use zenith_relay_core::providers::chatgpt::connector::import::{
    IMPORT_QUOTA_BATCH_SIZE, should_probe_quota,
};

#[tokio::test]
async fn hybrid_agent_import_preserves_oauth_for_subscription_metadata() {
    const PRIVATE_KEY: &str = "MC4CAQAwBQYDK2VwBCIEIAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8g";
    let parsed = parse_import(
        &serde_json::json!({
            "email": "hybrid@example.test",
            "account_id": "account-hybrid",
            "access_token": "access-hybrid",
            "refresh_token": "refresh-hybrid",
            "agent_private_key": PRIVATE_KEY,
            "agent_runtime_id": "runtime-hybrid",
            "task_id": "task-hybrid"
        })
        .to_string(),
        None,
        &[],
    )
    .unwrap();
    let (account_check_endpoint, account_check_server) =
        spawn_import_account_check_server("account-hybrid").await;
    let material = build_import_credential_material(
        &parsed.items[0],
        1,
        None,
        None,
        None,
        30,
        &account_check_endpoint,
    )
    .await
    .unwrap();

    assert!(
        material
            .authorization(1_700_000_000_000)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("AgentAssertion ")
    );
    assert_eq!(
        material
            .subscription_authorization()
            .unwrap()
            .unwrap()
            .to_str()
            .unwrap(),
        "Bearer access-hybrid"
    );
    let stored = material.into_stored("account_local_hybrid", 1, 0).unwrap();
    assert!(stored.is_agent_identity());
    assert!(stored.has_oauth());
    assert_eq!(stored.refresh_token(), Some("refresh-hybrid"));
    account_check_server.abort();
}
#[test]
fn large_import_preview_defers_quota_network_calls() {
    assert!(should_probe_quota(true, IMPORT_QUOTA_BATCH_SIZE));
    assert!(!should_probe_quota(true, IMPORT_QUOTA_BATCH_SIZE + 1));
    assert!(!should_probe_quota(false, 1));
}

#[tokio::test]
async fn confirmation_rejects_invalid_selection_or_models_before_opening_a_session() {
    use crate::local_pool::refresh::tests::{cleanup, state};

    let state = state();
    let valid_selection = || vec!["import_0123456789abcdef".into()];
    for (selected_item_ids, models, message) in [
        (
            vec!["../secret".into()],
            vec![],
            "selected import item id is invalid",
        ),
        (
            valid_selection(),
            vec!["bad\nid".into()],
            "model name is invalid",
        ),
        (
            valid_selection(),
            vec![String::new(); zenith_relay_core::MAX_MODEL_LIST_LEN + 1],
            "model list exceeds the supported limit",
        ),
    ] {
        let error = confirm_local_account_import_inner(
            ConfirmAccountImportInput {
                session_id: "unused".into(),
                selected_item_ids,
                use_bundle_proxies: None,
                link_bundle_methods: false,
                link_saved_item_ids: Default::default(),
                add_to_pool: false,
                discover_models: false,
                probe_quota: false,
                models,
            },
            &state,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidState);
        assert_eq!(error.message, message);
    }
    cleanup(state).await;
}

#[test]
fn selected_import_files_are_read_and_parsed_only_in_rust() {
    let root = crate::files::test_temp_root("zenith-relay-import-files");
    let paths = (1..=3)
        .map(|index| {
            let path = root.join(format!("account-{index}.json"));
            std::fs::write(
                &path,
                serde_json::json!({
                    "account_id": format!("provider-{index}"),
                    "access_token": format!("synthetic-access-{index}")
                })
                .to_string(),
            )
            .unwrap();
            path
        })
        .collect::<Vec<_>>();

    let documents = read_import_documents(paths).unwrap();
    let parsed = parse_import_documents(&documents).unwrap();

    assert_eq!(parsed.items.len(), 3);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn dropped_import_accepts_txt_tokens_and_rejects_other_extensions() {
    let root = crate::files::test_temp_root("import-dropped-files");
    let metadata = std::fs::symlink_metadata(&root).unwrap();
    assert!(metadata.is_dir() && !metadata.file_type().is_symlink());
    assert!(std::fs::read_dir(&root).unwrap().next().is_none());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
    }
    let txt_path = root.join("account.txt");
    assert!(!txt_path.exists());
    std::fs::write(&txt_path, "at-synthetic-token").unwrap();
    assert_eq!(
        read_import_documents(vec![txt_path.clone()]).unwrap(),
        ["at-synthetic-token"]
    );
    let unsupported_path = root.join("account.md");
    assert!(!unsupported_path.exists());
    std::fs::write(&unsupported_path, "at-synthetic-token").unwrap();
    assert!(read_import_documents(vec![unsupported_path.clone()]).is_err());
    std::fs::remove_dir_all(root).unwrap();
}
#[tokio::test]
async fn batch_confirm_persists_every_selected_account_and_credential() {
    let root = crate::files::test_temp_root("zenith-relay-batch-import");
    let mut state = DesktopState::open(root.clone()).unwrap();
    let (account_check_endpoint, account_check_server) =
        spawn_import_account_check_server_for_accounts(&[
            "synthetic-provider-1",
            "synthetic-provider-2",
            "synthetic-provider-3",
        ])
        .await;
    state.set_account_check_url_for_test(account_check_endpoint);
    let documents = (1..=3)
        .map(|index| {
            serde_json::json!({
                "name": format!("Imported {index}"),
                "credentials": {
                    "access_token": format!("synthetic-access-{index}"),
                    "refresh_token": format!("synthetic-refresh-{index}"),
                    "chatgpt_account_id": format!("synthetic-provider-{index}"),
                    "email": format!("member-{index}@example.test"),
                    "expires_at": "2026-10-19T14:17:45Z",
                    "subscription_expires_at": format!("2026-08-0{index}T00:00:00Z")
                }
            })
            .to_string()
        })
        .collect::<Vec<_>>();
    let sessions = ImportSessionStore::new(state.transient_root(), NativeSecretBackend);
    let session = sessions.start_documents(&documents).unwrap();
    let selected_item_ids = session
        .preview
        .rows
        .iter()
        .map(|row| row.item_id.clone())
        .collect::<Vec<_>>();

    let response = confirm_local_account_import_inner(
        ConfirmAccountImportInput {
            session_id: session.session_id,
            use_bundle_proxies: None,
            link_bundle_methods: false,
            link_saved_item_ids: Default::default(),
            selected_item_ids,
            add_to_pool: true,
            discover_models: false,
            probe_quota: false,
            models: vec!["gpt-test".into()],
        },
        &state,
        None,
    )
    .await
    .unwrap();

    assert_eq!(response.results.len(), 3);
    assert!(
        response
            .results
            .iter()
            .all(|result| result.status == ImportItemStatus::Succeeded)
    );
    let accounts = state.store().unwrap().accounts().to_vec();
    assert_eq!(accounts.len(), 3);
    assert_eq!(
        accounts
            .iter()
            .map(|account| account.account.id.as_str())
            .collect::<HashSet<_>>()
            .len(),
        3
    );
    let credential_store = CredentialStore::from_backend(NativeSecretBackend);
    let mut provider_ids = HashSet::new();
    for account in &accounts {
        let credentials = credential_store.require(&account.account.id).unwrap();
        assert_eq!(credentials.expires_at_ms(), Some(1_792_419_465_000));
        provider_ids.insert(credentials.provider_account_id().unwrap().to_string());
        credential_store.delete(&account.account.id).unwrap();
    }
    assert_eq!(provider_ids.len(), 3);
    assert!(
        accounts
            .iter()
            .all(|account| account.account.subscription.active_until_ms.is_some())
    );
    assert!(accounts.iter().all(|account| !account.account.in_pool));
    assert!(
        state
            .store()
            .unwrap()
            .accounts()
            .iter()
            .any(|record| record.account.is_automatic_quota_monitoring_eligible())
    );

    account_check_server.abort();
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn batch_confirm_reuses_an_account_resolved_by_an_earlier_row() {
    let root = crate::files::test_temp_root("zenith-relay-import-batch-reuse");
    let mut state = DesktopState::open(root.clone()).unwrap();
    let (endpoint, server) = spawn_import_account_check_server("synthetic-shared").await;
    state.set_account_check_url_for_test(endpoint);
    let session = ImportSessionStore::new(state.transient_root(), NativeSecretBackend)
        .start(
            r#"[
                {"account_id":"synthetic-shared","access_token":"synthetic-original",
                 "refresh_token":"synthetic-refresh"},
                {"access_token":"synthetic-replacement"}
            ]"#,
            None,
        )
        .unwrap();
    assert_eq!(session.preview.rows.len(), 2);
    let mutation = state.setup_guard().await;
    let response = confirm_local_account_import_inner(
        ConfirmAccountImportInput {
            session_id: session.session_id,
            use_bundle_proxies: None,
            link_bundle_methods: false,
            link_saved_item_ids: Default::default(),
            selected_item_ids: session
                .preview
                .rows
                .into_iter()
                .map(|row| row.item_id)
                .collect(),
            add_to_pool: false,
            discover_models: false,
            probe_quota: false,
            models: Vec::new(),
        },
        &state,
        None,
    )
    .await
    .unwrap();
    drop(mutation);
    assert_eq!(response.results[0].created, Some(true));
    assert_eq!(response.results[1].created, Some(false));
    let first = response.results[0].account.as_ref().unwrap();
    let second = response.results[1].account.as_ref().unwrap();
    assert_eq!(first.account.id, second.account.id);
    assert_eq!(state.store().unwrap().accounts().len(), 1);
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let saved = credentials.require(&second.account.id).unwrap();
    assert_eq!(saved.access_token(), "synthetic-replacement");
    assert_eq!(saved.refresh_token(), Some("synthetic-refresh"));
    credentials.delete(&second.account.id).unwrap();
    server.abort();
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn access_only_reimport_preserves_existing_refresh_token() {
    let root = crate::files::test_temp_root("zenith-relay-refresh-preserve");
    let mut state = DesktopState::open(root.clone()).unwrap();
    let (account_check_endpoint, account_check_server) =
        spawn_import_account_check_server("provider-preserve").await;
    state.set_account_check_url_for_test(account_check_endpoint);
    let sessions = ImportSessionStore::new(state.transient_root(), NativeSecretBackend);
    let first = sessions
            .start(
                r#"{"auth_mode":"chatgpt","account_id":"provider-preserve","access_token":"access-original","refresh_token":"refresh-original","id_token":"identity-original"}"#,
                None,
            )
            .unwrap();
    let first_item_id = first.preview.rows[0].item_id.clone();
    let response = confirm_local_account_import_inner(
        ConfirmAccountImportInput {
            session_id: first.session_id,
            use_bundle_proxies: None,
            link_bundle_methods: false,
            link_saved_item_ids: Default::default(),
            selected_item_ids: vec![first_item_id],
            add_to_pool: false,
            discover_models: false,
            probe_quota: false,
            models: vec!["gpt-test".into()],
        },
        &state,
        None,
    )
    .await
    .unwrap();
    let account_id = response.results[0]
        .account
        .as_ref()
        .unwrap()
        .account
        .id
        .clone();
    let credential_store = CredentialStore::from_backend(NativeSecretBackend);
    let direct_credentials = credential_store
        .require(&account_id)
        .unwrap()
        .with_proxy_route(None, true)
        .unwrap();
    credential_store.save(&direct_credentials).unwrap();

    for (access, expected_id) in [
        ("access-original", Some("identity-original")),
        ("access-replacement", None),
    ] {
        let input = format!(r#"{{"account_id":"provider-preserve","access_token":"{access}"}}"#);
        let second = sessions.start(&input, None).unwrap();
        let response = confirm_local_account_import_inner(
            ConfirmAccountImportInput {
                session_id: second.session_id,
                use_bundle_proxies: None,
                link_bundle_methods: false,
                link_saved_item_ids: Default::default(),
                selected_item_ids: vec![second.preview.rows[0].item_id.clone()],
                add_to_pool: false,
                discover_models: false,
                probe_quota: false,
                models: vec!["gpt-test".into()],
            },
            &state,
            None,
        )
        .await
        .unwrap();

        assert_eq!(response.results[0].status, ImportItemStatus::Succeeded);
        let credentials = credential_store.require(&account_id).unwrap();
        assert_eq!(credentials.access_token(), access);
        assert_eq!(credentials.refresh_token(), Some("refresh-original"));
        assert_eq!(credentials.id_token(), expected_id);
        assert!(credentials.bypass_common_proxy());
    }
    assert_eq!(
        state
            .store()
            .unwrap()
            .account(&account_id)
            .unwrap()
            .account
            .auth_mode,
        AccountAuthMode::OAuth
    );
    account_check_server.abort();
    credential_store.delete(&account_id).unwrap();
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}
#[tokio::test]
async fn import_outside_pool_is_scheduled_for_quota_monitoring() {
    let root = crate::files::test_temp_root("zenith-relay-import-retry");
    let mut state = DesktopState::open(root.clone()).unwrap();
    let (account_check_endpoint, account_check_server) =
        spawn_import_account_check_server("provider-retry").await;
    state.set_account_check_url_for_test(account_check_endpoint);
    let sessions = ImportSessionStore::new(state.transient_root(), NativeSecretBackend);
    let session = sessions
        .start(
            r#"{"account_id":"provider-retry","access_token":"access-retry"}"#,
            None,
        )
        .unwrap();
    let item_id = session.preview.rows[0].item_id.clone();
    let session_id = session.session_id.clone();

    let response = confirm_local_account_import_inner(
        ConfirmAccountImportInput {
            session_id: session_id.clone(),
            use_bundle_proxies: None,
            link_bundle_methods: false,
            link_saved_item_ids: Default::default(),
            selected_item_ids: vec![item_id],
            add_to_pool: false,
            discover_models: false,
            probe_quota: false,
            models: Vec::new(),
        },
        &state,
        None,
    )
    .await
    .unwrap();

    assert_eq!(response.results[0].status, ImportItemStatus::Succeeded);
    let account = response.results[0].account.as_ref().unwrap();
    assert!(account.models.is_empty());
    assert!(
        state
            .store()
            .unwrap()
            .accounts()
            .iter()
            .any(|record| record.account.is_automatic_quota_monitoring_eligible())
    );
    assert!(sessions.resume(&session_id).is_err());
    account_check_server.abort();
    CredentialStore::from_backend(NativeSecretBackend)
        .delete(&account.account.id)
        .unwrap();
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}
#[tokio::test]
async fn cockpit_api_keys_do_not_require_oauth_quota_preview() {
    let root = crate::files::test_temp_root("zenith-relay-cockpit-source-import");
    let state = DesktopState::open(root.clone()).unwrap();
    let content = r#"[
            {"auth_mode":"apikey","OPENAI_API_KEY":"synthetic-key-one","api_base_url":"https://one.example.test/v1","api_provider_name":"One API"},
            {"auth_mode":"apikey","OPENAI_API_KEY":"synthetic-key-two","api_base_url":"https://two.example.test/v1","api_provider_name":"Two API"}
        ]"#;
    let sessions = ImportSessionStore::new(state.transient_root(), NativeSecretBackend);
    let session = sessions.start(content, None).unwrap();
    let selected_item_ids = session
        .preview
        .rows
        .iter()
        .map(|row| row.item_id.clone())
        .collect();

    let response = confirm_local_account_import_inner(
        ConfirmAccountImportInput {
            session_id: session.session_id,
            selected_item_ids,
            use_bundle_proxies: None,
            link_bundle_methods: false,
            link_saved_item_ids: Default::default(),
            add_to_pool: true,
            discover_models: false,
            probe_quota: true,
            models: vec!["gpt-test".into()],
        },
        &state,
        None,
    )
    .await
    .unwrap();

    assert_eq!(response.results.len(), 2);
    assert!(
        response
            .results
            .iter()
            .all(|result| result.status == ImportItemStatus::Succeeded)
    );
    let sources = state.store().unwrap().sources().to_vec();
    assert_eq!(sources.len(), 2);
    assert!(sources.iter().all(|source| source.in_pool));
    assert_eq!(
        sources
            .iter()
            .map(|source| source.name.as_str())
            .collect::<HashSet<_>>(),
        HashSet::from(["One API", "Two API"])
    );
    for source in sources {
        secret_store::delete(&source.secret_ref).unwrap();
    }

    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}
#[tokio::test]
async fn api_key_auth_json_builds_a_safe_default_responses_source() {
    use crate::local_pool::refresh::tests::{cleanup, state};
    let state = state();
    let mut parsed = parse_import(
        r#"{"auth_mode":"api_key","OPENAI_API_KEY":"sk-private"}"#,
        None,
        &[],
    )
    .unwrap();
    let item = parsed.items.remove(0);
    let item_id = item.item_id.clone();
    let mutation = state.setup_guard().await;
    let source = import_source_item(
        &mut SourceImportBatch::new(&state),
        item,
        false,
        false,
        &["gpt-test".into()],
    )
    .await
    .unwrap();
    drop(mutation);
    let serialized =
        serde_json::to_string(&ImportItemResult::source_success(item_id, source.clone())).unwrap();

    assert_eq!(source.base_url, DEFAULT_OPENAI_SOURCE_URL);
    assert_eq!(source.wire_api, WireApi::Responses);
    assert_eq!(source.models, ["gpt-test"]);
    assert!(!serialized.contains("sk-private"));
    assert!(serialized.contains("source"));
    secret_store::delete(&source.secret_ref).unwrap();
    cleanup(state).await;
}
#[tokio::test]
async fn source_duplicate_identity_updates_the_existing_local_record() {
    use crate::local_pool::refresh::tests::{cleanup, state};
    let state = state();
    let mut parsed = parse_import(
        r#"{"api_key":"sk-private","base_url":"https://api.example.test/v1/"}"#,
        None,
        &[],
    )
    .unwrap();
    let item = parsed.items.remove(0);
    let mut existing = ProviderSourceRecord::new(
        format!("source_{}", Uuid::new_v4().simple()),
        "Custom name".into(),
        "https://api.example.test/v1".into(),
        WireApi::ChatCompletions,
    );
    existing.enabled = false;
    existing.in_pool = true;
    existing.draining = true;
    existing.models = vec!["old-model".into()];
    existing.allowed_models = vec!["gpt-*".into()];
    existing.excluded_models = vec!["gpt-old".into()];
    existing.priority = 7;
    existing.weight = 3;
    existing.recovery_delay_seconds = 60;
    existing.last_used_at = Some("2026-07-10T00:00:00Z".into());
    existing.use_manual_catalog().unwrap();
    secret_store::save(&existing.secret_ref, "sk-private").unwrap();
    let _mutation = state.setup_guard().await;
    state
        .store()
        .unwrap()
        .upsert_source(existing.clone())
        .unwrap();
    let updated = import_source_item(
        &mut SourceImportBatch::new(&state),
        item,
        false,
        false,
        &["new-model".into()],
    )
    .await
    .unwrap();
    drop(_mutation);

    existing.models = vec!["new-model".into()];
    assert_eq!(updated, existing);
    assert_eq!(state.store().unwrap().sources(), &[existing]);
    secret_store::delete(&updated.secret_ref).unwrap();
    cleanup(state).await;
}
#[tokio::test]
async fn source_import_rebuilds_legacy_protocol_routes_automatically() {
    let id = Uuid::new_v4().simple().to_string();
    let root = crate::files::test_temp_root("zenith-relay-source-import-invalid");
    let secret_ref = format!("source:import-invalid-{id}");
    let state = DesktopState::open(root.clone()).unwrap();
    secret_store::save(&secret_ref, "sk-import-test").unwrap();
    let source = ProviderSourceRecord {
        id: "source_existing_invalid".into(),
        key_access: None,
        purchase_cost_micro_usd: None,
        name: "Existing invalid source".into(),
        enabled: true,
        in_pool: false,
        draining: false,
        base_url: "https://api.example.test/v1".into(),
        secret_ref: secret_ref.clone(),
        pricing_provider: None,
        proxy_id: None,
        official_provider_family: None,
        wire_api: WireApi::Responses,
        protocol_config: Default::default(),
        protocol_bindings: vec![SourceProtocolBinding {
            wire_api: WireApi::Messages,
            adapter: SourceAdapter::ResponsesToMessages,
            reasoning_mode: MessagesReasoningMode::Disabled,
            cache_write_ttl: Default::default(),
            model_ids: vec!["gpt-test".into()],
        }],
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
    state
        .store()
        .unwrap()
        .upsert_source(source.clone())
        .unwrap();

    let mut parsed = parse_import(
        r#"{"api_key":"sk-import-test","base_url":"https://api.example.test/v1"}"#,
        None,
        &[],
    )
    .unwrap();
    let item = parsed.items.remove(0);
    let mutation = state.setup_guard().await;
    let updated = import_source_item(
        &mut SourceImportBatch::new(&state),
        item,
        false,
        false,
        &["gpt-test".into()],
    )
    .await
    .unwrap();
    drop(mutation);
    assert_eq!(updated.id, source.id);
    let routes = updated.effective_protocol_bindings().unwrap();
    assert_eq!(routes.len(), WireApi::ALL_NATIVE.len());
    assert!(routes.iter().all(|route| route.model_ids == ["gpt-test"]));
    assert_eq!(state.store().unwrap().source(&source.id), Some(&source));

    secret_store::delete(&secret_ref).unwrap();
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn missing_import_secret_requires_recovery() {
    let error = import_session_error(ImportSessionError {
        code: ImportSessionErrorCode::SecretMissing,
        message: "import session secret is missing".into(),
        session_id: None,
        import_code: None,
    });
    assert!(
        serde_json::to_string(&error)
            .unwrap()
            .contains("recovery_required")
    );
}
