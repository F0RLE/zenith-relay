use super::*;
use zenith_relay_core::accounts::{AccountAuthorizationSnapshot, AccountLoginNotes};

#[test]
fn revealable_identity_prefers_email_and_falls_back_to_provider_account() {
    let with_email = StoredCodexCredentials::new(
        "account_email",
        "access-private".into(),
        None,
        None,
        None,
        1,
        0,
        Some("private@example.test".into()),
        Some("provider-account".into()),
        Some("provider-user".into()),
        None,
        None,
        false,
    )
    .unwrap();
    assert_eq!(
        revealable_account_identity(&with_email),
        Some("private@example.test")
    );

    let without_email = StoredCodexCredentials::new(
        "account_provider",
        "access-private".into(),
        None,
        None,
        None,
        1,
        0,
        None,
        Some("provider-account".into()),
        Some("provider-user".into()),
        None,
        None,
        false,
    )
    .unwrap();
    assert_eq!(
        revealable_account_identity(&without_email),
        Some("provider-account")
    );
}
#[test]
fn export_restores_generated_identity_but_preserves_custom_labels() {
    let credentials = StoredCodexCredentials::new(
        "account_export",
        "access-private".into(),
        None,
        None,
        None,
        1,
        0,
        Some("private@example.test".into()),
        Some("provider-account".into()),
        None,
        None,
        None,
        false,
    )
    .unwrap();
    let masked = credentials.snapshot().identity.unwrap();

    assert_eq!(
        export_account_label(&masked, &credentials),
        "private@example.test"
    );
    assert_eq!(export_account_label("Work Plus", &credentials), "Work Plus");
}

#[tokio::test]
async fn exporting_linked_route_keeps_shared_notes_and_only_its_own_tokens() {
    use crate::local_pool::refresh::tests::{cleanup, state};
    use zenith_relay_core::accounts::{AccountExportFormat, AccountRouteGroup};
    use zenith_relay_core::providers::chatgpt::OAuthClientKind;

    let state = state();
    let suffix = Uuid::new_v4().simple().to_string();
    let owner_id = format!("account_notes_{suffix}");
    let route_id = format!("account_route_{suffix}");
    let password = format!("notes-fixture-{suffix}");
    let grant = |id: &str, access: &str, refresh: &str, kind| {
        StoredCodexCredentials::new(
            id,
            access.into(),
            Some(refresh.into()),
            None,
            None,
            1,
            0,
            Some("route@example.test".into()),
            Some("synthetic-workspace".into()),
            Some("synthetic-user".into()),
            None,
            None,
            false,
        )
        .unwrap()
        .with_oauth_client_kind(kind)
    };
    let owner = grant(
        &owner_id,
        "owner-access",
        "owner-refresh",
        OAuthClientKind::ExcelBps,
    )
    .replace_login_notes(AccountLoginNotes {
        email: Some("notes@example.test"),
        phone: Some("+15550000123"),
        password: Some(password.as_str()),
        totp_secret: Some("GEZDGNBVGY3TQOJQ"),
    })
    .unwrap();
    let route = grant(
        &route_id,
        "route-access",
        "route-refresh",
        OAuthClientKind::Codex,
    )
    .apply_stored_login_material(
        None,
        Some("old-route-password".into()),
        Some("JBSWY3DPEHPK3PXP".into()),
    );
    let credential_store = CredentialStore::from_backend(NativeSecretBackend);
    let records = [&owner, &route]
        .into_iter()
        .map(|credentials| {
            credential_store.save(credentials).unwrap();
            records::new_account_record(credentials, AccountAuthMode::OAuth, vec![], 0, 1).unwrap()
        })
        .collect();
    {
        let mut store = state.store().unwrap();
        let mut gateway = store.gateway().clone();
        gateway.account_routes = vec![AccountRouteGroup {
            account_ids: vec![route_id.clone(), owner_id.clone()],
            selected_account_id: route_id.clone(),
            notes_account_id: Some(owner_id.clone()),
        }];
        let automations = store.automations().clone();
        store
            .replace_account_routes(records, gateway, automations)
            .unwrap();
    }

    let round_trip = |format| {
        let export = build_local_account_export_document(
            std::slice::from_ref(&route_id),
            format,
            None,
            false,
            &state,
        )
        .unwrap();
        assert_eq!(export.account_count, 1);
        assert!(!export.content.contains("owner-access"));
        assert!(!export.content.contains("owner-refresh"));
        let mut parsed = parse_import(&export.content, None, &[]).unwrap();
        assert_eq!(parsed.items.len(), 1);
        let item = parsed.items.pop().unwrap();
        assert_eq!(item.secrets().access_token(), Some("route-access"));
        assert_eq!(item.secrets().refresh_token(), Some("route-refresh"));
        assert_eq!(
            item.secrets().oauth_client_kind(),
            Some(OAuthClientKind::Codex)
        );
        item
    };
    for format in [
        AccountExportFormat::Zenith,
        AccountExportFormat::Cpa,
        AccountExportFormat::Sub2api,
    ] {
        let item = round_trip(format);
        assert_eq!(item.email(), Some("notes@example.test"));
        assert_eq!(item.phone(), Some("+15550000123"));
        assert_eq!(item.password(), Some(password.as_str()));
        assert_eq!(item.totp_secret(), Some("GEZDGNBVGY3TQOJQ"));
    }

    credential_store.delete(&owner_id).unwrap();
    let item = round_trip(AccountExportFormat::Zenith);
    assert_eq!(item.email(), Some("route@example.test"));
    assert!(item.phone().is_none());
    assert!(item.password().is_none());
    assert!(item.totp_secret().is_none());
    credential_store.delete(&route_id).unwrap();
    cleanup(state).await;
}

#[test]
fn selected_ids_are_validated_and_deduplicated_in_order() {
    let selected = normalize_selected_item_ids(vec![
        "import_0123456789abcdef".into(),
        " import_0123456789abcdef ".into(),
        "import_fedcba9876543210".into(),
    ])
    .unwrap();
    assert_eq!(
        selected,
        [
            "import_0123456789abcdef".to_string(),
            "import_fedcba9876543210".to_string()
        ]
    );
    assert!(normalize_selected_item_ids(vec!["../secret".into()]).is_err());
}
#[test]
fn deleting_account_prunes_explicit_selectors_without_rewriting_wake_state() {
    let mut automations = AutomationRecords::default();
    let original_state = automations.state.clone();
    automations.tasks = vec![
        wake_task("only-deleted", &["account_1"]),
        wake_task("shared", &["account_1", "account_2"]),
    ];

    let pruned = prune_account_task_selectors(automations, "account_1");

    assert_eq!(pruned.tasks.len(), 1);
    assert_eq!(pruned.tasks[0].id, "shared");
    assert_eq!(
        pruned.tasks[0].account_selector,
        AccountSelector::AccountIds(BTreeSet::from(["account_2".to_string()]))
    );
    assert_eq!(pruned.state, original_state);
}
#[test]
fn bulk_delete_preflights_every_account_before_mutation() {
    let accounts = vec![account_record("account_1"), account_record("account_2")];
    assert!(ensure_accounts_exist(&accounts, &["account_1".into(), "account_2".into()],).is_ok());
    let error =
        ensure_accounts_exist(&accounts, &["account_1".into(), "missing".into()]).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(error.message.contains("missing"));
}
#[test]
fn failed_delete_restores_credentials_quota_and_profile_binding() {
    let root = crate::files::test_temp_root("zenith-relay-delete-rollback");
    let profile = root.join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(profile.join("config.toml"), "model_provider = \"custom\"\n").unwrap();
    let state = DesktopState::open(root.clone()).unwrap();
    let account_id = format!("account_{}", Uuid::new_v4().simple());
    let stored = StoredCodexCredentials::new(
        &account_id,
        "access-private".into(),
        Some("refresh-private".into()),
        None,
        Some(60_000),
        1,
        1,
        None,
        Some("provider-private".into()),
        None,
        None,
        None,
        false,
    )
    .unwrap();
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    credentials.save(&stored).unwrap();
    state
        .store()
        .unwrap()
        .upsert_account(account_record(&account_id))
        .unwrap();
    let before_refresh = state
        .store()
        .unwrap()
        .account_refresh_scope(&account_id)
        .unwrap()
        .1;
    codex::attach_account(
        &profile,
        &state.profile_backup_root(),
        &account_id,
        &stored.to_token_set().unwrap(),
        "provider-private",
    )
    .unwrap();

    let previous_wake = state.wake_snapshot().unwrap();
    let old_automations = state.store().unwrap().automations().clone();
    let bindings = codex::account_bindings(&state.profile_backup_root()).unwrap();
    let restored = restore_bound_account_profiles(&state, &bindings, Some(&stored)).unwrap();
    credentials.delete(&account_id).unwrap();
    state
        .store()
        .unwrap()
        .invalidate_account_refresh(&[&account_id])
        .unwrap();
    state.remove_account_refresh(&account_id);

    rollback_deleted_account_side_effects(
        &state,
        &credentials,
        &crate::local_pool::accounts::mutations::delete::PreparedAccountDelete {
            provider_revoked: false,
            old_credential: Some(stored.clone()),
            previous_wake,
            old_automations,
            restored_bindings: restored,
            previous_proxy_pool: None,
        },
        &LocalPoolError::new(ErrorCode::Io, "injected delete failure"),
    )
    .unwrap();

    assert!(credentials.require(&account_id).is_ok());
    assert!(
        state
            .store()
            .unwrap()
            .ensure_account_refresh_current(&before_refresh)
            .is_err()
    );
    assert!(
        state
            .sync_account_quota_refresh(&account_id, current_time_ms())
            .unwrap()
    );
    assert_eq!(
        codex::account_bindings(&state.profile_backup_root())
            .unwrap()
            .len(),
        1
    );
    assert!(
        std::fs::read_to_string(profile.join("auth.json"))
            .unwrap()
            .contains("access-private")
    );

    codex::restore_account_profile(&profile, &state.profile_backup_root()).unwrap();
    credentials.delete(&account_id).unwrap();
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn registered_account_projection_preserves_newer_tokens_and_reauth_state() {
    let root = crate::files::test_temp_root("zenith-relay-authority-projection");
    let state = DesktopState::open(root.clone()).unwrap();
    let account_id = format!("account_{}", Uuid::new_v4().simple());
    let expected = TokenSet::new(
        "access-before",
        Some("refresh-before".into()),
        None,
        Some(60_000),
        100,
        1,
    )
    .unwrap();
    let authorization = AccountAuthorizationSnapshot {
        tokens: TokenSet::new(
            "access-after",
            Some("refresh-after".into()),
            None,
            Some(120_000),
            200,
            2,
        )
        .unwrap(),
        auth_state: AccountAuthState::Active,
    };
    for (generation, updated_at_ms, auth_state) in [
        (2, 200, AccountAuthState::Active),
        (1, 101, AccountAuthState::Active),
        (
            1,
            100,
            AccountAuthState::RequiresReauth(ReauthReason::InvalidGrant),
        ),
    ] {
        let mut record = account_record(&account_id);
        record.account.token_generation = generation;
        record.account.token_updated_at_ms = Some(updated_at_ms);
        record.account.auth_state = auth_state;
        record.account.last_error_code = Some("newer_state".into());
        state
            .store()
            .unwrap()
            .upsert_account(record.clone())
            .unwrap();
        reconcile_registered_account_record(&state, &account_id, &expected, &authorization)
            .unwrap();
        assert_eq!(state.store().unwrap().account(&account_id), Some(&record));
    }
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn refreshed_authority_reconciliation_keeps_a_real_client_login_warning() {
    let root = crate::files::test_temp_root("zenith-relay-refresh-watchdog");
    let state = DesktopState::open(root.clone()).unwrap();
    let account_id = format!("account_{}", Uuid::new_v4().simple());
    let mut record = account_record(&account_id);
    record.client_auth_status = Some("login_required".into());
    record.last_client_login_redirect_at_ms = Some(123);
    state.store().unwrap().upsert_account(record).unwrap();
    let attempted = TokenSet::new(
        "access-before",
        Some("refresh-before".into()),
        None,
        Some(60_000),
        1,
        1,
    )
    .unwrap();
    let authorization = AccountAuthorizationSnapshot {
        tokens: TokenSet::new(
            "access-after",
            Some("refresh-after".into()),
            None,
            Some(120_000),
            2,
            2,
        )
        .unwrap(),
        auth_state: AccountAuthState::Active,
    };

    reconcile_registered_account_record(&state, &account_id, &attempted, &authorization).unwrap();
    let persisted = state
        .store()
        .unwrap()
        .account(&account_id)
        .cloned()
        .unwrap();
    assert_eq!(
        persisted.client_auth_status.as_deref(),
        Some("login_required")
    );
    assert_eq!(persisted.last_client_login_redirect_at_ms, Some(123));

    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}
#[tokio::test]
async fn prepared_credentials_debug_output_is_redacted() {
    use zenith_relay_core::accounts::{
        TokenAuthority, TokenRefresh, TokenRefreshAdapter, TokenRefreshFailure,
        TokenRefreshFailureKind,
    };

    struct NoRefresh;
    impl TokenRefreshAdapter for NoRefresh {
        fn refresh<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: u64,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = Result<TokenRefresh, TokenRefreshFailure>>
                    + Send
                    + 'a,
            >,
        > {
            Box::pin(async {
                Err(TokenRefreshFailure::new(
                    TokenRefreshFailureKind::Transient,
                    "unexpected_test_refresh",
                ))
            })
        }
    }
    let tokens = TokenSet::new(
        "access-private",
        Some("refresh-private".into()),
        None,
        Some(60_000),
        1,
        0,
    )
    .unwrap();
    let authority = TokenAuthority::new(1).unwrap();
    authority
        .register("test-account", tokens.clone(), AccountAuthState::Active)
        .await
        .unwrap();
    let authorization = authority
        .prepare("test-account", 2, 0, &NoRefresh)
        .await
        .unwrap();
    let prepared = PreparedAccountCredentials {
        oauth_client_kind: Default::default(),
        token_revision: authorization.dispatch_revision().clone(),
        tokens,
        provider_account_id: "provider-private".into(),
        proxy: None,
    };
    assert_eq!(prepared.tokens().access_token(), "access-private");
    let debug = format!("{prepared:?}");
    assert!(!debug.contains("access-private"));
    assert!(!debug.contains("refresh-private"));
    assert!(!debug.contains("provider-private"));
}
#[test]
fn session_and_item_responses_never_serialize_secret_material() {
    let parsed = parse_import(
            r#"{"account_id":"provider-private","access_token":"access-private","refresh_token":"refresh-private"}"#,
            None,
            &[],
        )
        .unwrap();
    let response = ImportSessionResponse {
        session_id: "session-safe".into(),
        created_at_ms: 1,
        prepared: false,
        preview: parsed.preview,
    };
    let serialized = serde_json::to_string(&response).unwrap();
    assert!(!serialized.contains("access-private"));
    assert!(!serialized.contains("refresh-private"));
    assert!(!serialized.contains("provider-private"));
    assert!(!serialized.contains("items"));

    let failed = ImportItemResult::failure(
        "import_0123456789abcdef".into(),
        ImportItemError::new("use_source_import", "use the source import flow"),
    );
    let serialized = serde_json::to_string(&failed).unwrap();
    assert!(!serialized.contains("access-private"));
}
