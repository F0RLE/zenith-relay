use super::super::super::{
    ConfirmAccountImportInput, ImportItemStatus, confirm_local_account_import_inner,
};
use super::*;
use crate::local_pool::accounts::{
    credentials::StoredCodexCredentials,
    export_ops::{AccountExportOptions, build_local_account_export_document},
    records,
};
use base64::Engine;
use zenith_relay_core::{
    accounts::{
        AccountAuthMode, AccountAuthState, AccountExportFormat, AccountLoginNotes,
        AccountRouteGroup, ReauthReason, TokenSet,
    },
    error_codes,
    providers::chatgpt::{
        BasisPointsCapturedHeaders, OAuthClientKind, SIWC_ISSUER, SiwcRegistration,
    },
};

#[tokio::test]
async fn zenith_bundle_links_only_matching_new_grants_and_keeps_selection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/accounts/check",
        get(|| async {
            Json(serde_json::json!({
                "accounts": [{"account": {"id": "workspace", "plan_type": "plus"}}]
            }))
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let keys = CredentialStore::from_backend(NativeSecretBackend);
    for (user, linked) in [("owner", true), ("other", false)] {
        let root = crate::files::test_temp_root("relay-bundle-card");
        let mut state = DesktopState::open(root.clone()).unwrap();
        state.set_account_check_url_for_test(
            Url::parse(&format!("http://{address}/accounts/check")).unwrap(),
        );
        let method = |kind: &str, user: &str| {
            serde_json::json!({
                "oauth_client_kind": kind, "email": "same@example.test",
                "account_id": "workspace", "user_id": user, "plan_type": "plus",
                "access_token": format!("synthetic-{kind}"),
                "refresh_token": format!("synthetic-refresh-{kind}")
            })
        };
        let bundle = serde_json::json!({
            "format": "zenith", "version": 1,
            "routes": [{"members": [0, 1], "selected": 1}],
            "accounts": [method("codex", "owner"), method("excel_bps", user)]
        });
        let review =
            preview_account_import(&state, ImportPreviewSource::Text(bundle.to_string()), false)
                .await
                .unwrap();
        let result = confirm(&state, &review, default_ids(&review)).await;
        assert_eq!(result.results.len(), 2);
        let ids = result
            .results
            .iter()
            .map(|item| item.account.as_ref().unwrap().account.id.clone())
            .collect::<Vec<_>>();
        assert_eq!(result.unlinked_groups, usize::from(!linked));
        {
            let store = state.store().unwrap();
            let groups = &store.gateway().account_routes;
            assert_eq!(groups.len(), usize::from(linked));
            if linked {
                assert_eq!(groups[0].selected_account_id, ids[1]);
                assert_eq!(groups[0].account_ids, ids);
            }
            let cards = &store.gateway().account_cards;
            assert_eq!(
                cards.id(&ids[0]).unwrap() == cards.id(&ids[1]).unwrap(),
                linked
            );
        }
        if linked {
            let original = state.store().unwrap().gateway().account_cards.clone();
            let mut reversed = bundle;
            reversed["accounts"].as_array_mut().unwrap().reverse();
            reversed["routes"][0]["selected"] = 0.into();
            let repeat = preview_account_import(
                &state,
                ImportPreviewSource::Text(reversed.to_string()),
                false,
            )
            .await
            .unwrap();
            assert_eq!(repeat.preview.rows.len(), 2);
            assert!(default_ids(&repeat).is_empty());
            let all = repeat
                .preview
                .rows
                .iter()
                .map(|row| row.item_id.clone())
                .collect();
            let repeated = confirm(&state, &repeat, all).await;
            assert!(repeated.results.iter().all(|row| row.created != Some(true)));
            let store = state.store().unwrap();
            assert_eq!(store.accounts().len(), 2);
            assert_eq!(store.gateway().account_cards, original);
            assert_eq!(store.gateway().account_routes.len(), 1);
            assert_eq!(
                store.gateway().account_routes[0].selected_account_id,
                ids[1]
            );
        }
        for id in ids {
            keys.delete(&id).unwrap();
        }
        drop(state);
        fs::remove_dir_all(root).unwrap();
    }
    server.abort();
}

#[tokio::test]
async fn extending_a_saved_card_requires_consent_and_exact_grant_and_keeps_local_selection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/check",
        get(|| async { Json(serde_json::json!({"accounts": [{"account": {"id": "workspace"}}]})) }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let keys = CredentialStore::from_backend(NativeSecretBackend);
    for (consent, exact, owner) in [
        (true, true, "owner"),
        (false, true, "owner"),
        (true, false, "owner"),
        (true, true, "other"),
    ] {
        let root = crate::files::test_temp_root("relay-existing-method");
        let mut state = DesktopState::open(root.clone()).unwrap();
        state.set_account_check_url_for_test(
            Url::parse(&format!("http://{address}/check")).unwrap(),
        );
        let mut bundle = serde_json::json!({
            "format": "zenith", "version": 1,
            "routes": [{"members": [0, 1], "selected": 1}],
            "accounts": [
                {"oauth_client_kind": "codex", "email": "same@example.test", "account_id": "workspace",
                    "user_id": "owner", "access_token": "synthetic-local"},
                {"oauth_client_kind": "excel_bps", "email": "same@example.test", "account_id": "workspace",
                    "user_id": owner, "access_token": "synthetic-excel"}
            ]
        });
        let review =
            preview_account_import(&state, ImportPreviewSource::Text(bundle.to_string()), false)
                .await
                .unwrap();
        let first = confirm(&state, &review, default_ids(&review)[..1].to_vec()).await;
        let local = &first.results[0].account.as_ref().unwrap().account.id;
        let card = state
            .store()
            .unwrap()
            .gateway()
            .account_cards
            .id(local)
            .unwrap()
            .to_owned();
        if !exact {
            bundle["accounts"][0]["access_token"] = "synthetic-other-grant".into();
        }
        let review =
            preview_account_import(&state, ImportPreviewSource::Text(bundle.to_string()), false)
                .await
                .unwrap();
        assert!(review.preview.rows[0].existing);
        let saved = consent.then(|| review.preview.rows[0].item_id.clone());
        let result =
            confirm_with_saved(&state, &review, default_ids(&review), saved.as_slice()).await;
        assert_eq!(result.results.len(), 1);
        let excel = &result.results[0].account.as_ref().unwrap().account;
        let linked = consent && exact && owner == "owner";
        assert_eq!(result.unlinked_groups, usize::from(!linked));
        {
            let store = state.store().unwrap();
            let gateway = store.gateway();
            assert_eq!(gateway.account_routes.len(), usize::from(linked));
            assert_eq!(gateway.account_cards.id(local), Some(card.as_str()));
            if linked {
                assert_eq!(&gateway.account_routes[0].selected_account_id, local);
                assert_eq!(gateway.account_cards.id(&excel.id), Some(card.as_str()));
                assert!(!excel.in_pool);
            }
        }
        keys.delete(local).unwrap();
        keys.delete(&excel.id).unwrap();
        drop(state);
        fs::remove_dir_all(root).unwrap();
    }
    server.abort();
}

#[tokio::test]
async fn zenith_bundle_preserves_shared_notes_and_each_grant_on_retry() {
    let source_root = crate::files::test_temp_root("relay-bundle-source");
    let import_root = crate::files::test_temp_root("relay-bundle-destination");
    let source = DesktopState::open(source_root.clone()).unwrap();
    let mut destination = DesktopState::open(import_root.clone()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new()
        .route(
            "/accounts/check",
            get(|headers: HeaderMap| async move {
                if headers[AUTHORIZATION] != "Bearer synthetic-excel-access" {
                    return Json(serde_json::json!({
                        "accounts": [{"account": {"id": "different-workspace"}}]
                    }));
                }
                Json(serde_json::json!({
                    "accounts": [{"account": {"id": "synthetic-workspace", "plan_type": "plus"}}]
                }))
            }),
        )
        .route(
            "/wrong-workspace",
            get(|| async {
                Json(serde_json::json!({
                    "accounts": [{"account": {"id": "different-workspace"}}]
                }))
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    destination.set_account_check_url_for_test(
        Url::parse(&format!("http://{address}/accounts/check")).unwrap(),
    );

    let keys = CredentialStore::from_backend(NativeSecretBackend);
    let suffix = uuid::Uuid::new_v4().simple();
    let excel_id = format!("account_excel_{suffix}");
    let siwc_id = format!("account_siwc_{suffix}");
    let shared_password = format!("shared-fixture-{suffix}");
    let local_password = format!("local-fixture-{suffix}");
    let excel_headers = BasisPointsCapturedHeaders::from_json_values(
        Some(&serde_json::json!({"user-agent": "Synthetic Excel/BPS"})),
        None,
    )
    .unwrap();
    let excel = StoredCodexCredentials::new(
        &excel_id,
        "synthetic-excel-access".into(),
        Some("synthetic-excel-refresh".into()),
        None,
        None,
        1,
        1,
        Some("shared@example.test".into()),
        Some("synthetic-workspace".into()),
        Some("synthetic-excel-user".into()),
        None,
        Some("plus".into()),
        false,
    )
    .unwrap()
    .with_oauth_client_kind(OAuthClientKind::ExcelBps)
    .with_basis_points_headers(Some(excel_headers.clone()))
    .unwrap()
    .replace_login_notes(AccountLoginNotes {
        email: Some("shared@example.test"),
        email_link: None,
        phone: Some("+15550000123"),
        password: Some(shared_password.as_str()),
        totp_secret: Some("GEZDGNBVGY3TQOJQ"),
    })
    .unwrap();
    let registration = SiwcRegistration {
        client_id: "oaiapp_synthetic_bundle".into(),
        host_id: "urn:uuid:source-host".into(),
        issuer: SIWC_ISSUER.into(),
        subject: "synthetic-siwc-subject".into(),
        scopes: vec!["openid".into(), "profile".into(), "email".into()],
        earliest_refresh_at_ms: None,
        requires_reauthentication: false,
    };
    let siwc = StoredCodexCredentials::new_siwc_identity(
        &siwc_id,
        registration.clone(),
        "synthetic-siwc-id-token".into(),
        Some("provider@example.test".into()),
        1,
        1,
    )
    .unwrap();
    let account_ids = vec![excel_id, siwc_id];
    {
        let mut store = source.store().unwrap();
        let mut gateway = store.gateway().clone();
        gateway.account_routes = vec![AccountRouteGroup {
            account_ids: account_ids.clone(),
            selected_account_id: account_ids[0].clone(),
            notes_account_id: Some(account_ids[0].clone()),
        }];
        let records = [&excel, &siwc]
            .into_iter()
            .map(|stored| {
                keys.save(stored).unwrap();
                let mut record =
                    records::new_account_record(stored, AccountAuthMode::OAuth, vec![], 0, 1)
                        .unwrap();
                record.account.label = "Synthetic account".into();
                record
            })
            .collect();
        let automations = store.automations().clone();
        store
            .replace_account_routes(records, gateway, automations)
            .unwrap();
    }
    let document = build_local_account_export_document(
        &account_ids,
        AccountExportFormat::Zenith,
        None,
        AccountExportOptions {
            include_notes: true,
            ..Default::default()
        },
        &source,
    )
    .unwrap();
    let source_card = source
        .store()
        .unwrap()
        .gateway()
        .account_cards
        .id(&account_ids[0])
        .unwrap()
        .to_owned();
    assert!(!document.content.contains(&source_card));
    assert!(!document.content.contains("\"cardId\""));
    let review = preview_account_import(
        &destination,
        ImportPreviewSource::Documents(vec![document.content.clone()]),
        false,
    )
    .await
    .unwrap();
    assert_eq!(review.preview.rows.len(), 2);
    let bundle = review.preview.rows[0].bundle_route.unwrap();
    assert!(bundle.selected);
    assert_eq!(
        review.preview.rows[1].bundle_route.unwrap().group,
        bundle.group
    );
    assert!(!review.preview.rows[1].bundle_route.unwrap().selected);
    let redacted = serde_json::to_string(&review).unwrap();
    for secret in [
        "shared@example.test",
        "+15550000123",
        &shared_password,
        "GEZDGNBVGY3TQOJQ",
        "synthetic-excel-access",
        "synthetic-siwc-id-token",
    ] {
        assert!(!redacted.contains(secret));
    }
    let ids = default_ids(&review);
    destination.set_account_check_url_for_test(
        Url::parse(&format!("http://{address}/wrong-workspace")).unwrap(),
    );
    let first = confirm(&destination, &review, ids.clone()).await;
    let [failed, siwc_record] = first.results.as_slice() else {
        panic!("expected two import results");
    };
    assert_eq!(failed.status, ImportItemStatus::Failed);
    assert_eq!(siwc_record.status, ImportItemStatus::Succeeded);
    assert_eq!(first.unlinked_groups, 0);
    destination.set_account_check_url_for_test(
        Url::parse(&format!("http://{address}/accounts/check")).unwrap(),
    );
    let retry = confirm_with_saved(&destination, &review, vec![ids[0].clone()], &ids[1..]).await;
    assert_eq!(retry.unlinked_groups, 1);
    let excel_record = &retry.results[0];
    assert_eq!(excel_record.status, ImportItemStatus::Succeeded);
    let excel_record = excel_record.account.as_ref().unwrap();
    let siwc_record = siwc_record.account.as_ref().unwrap();
    let imported_card = destination
        .store()
        .unwrap()
        .gateway()
        .account_cards
        .id(&excel_record.account.id)
        .unwrap()
        .to_owned();
    assert_ne!(source_card, imported_card);
    assert!(excel_record.account.in_pool);
    assert!(!siwc_record.account.in_pool);
    assert_eq!(
        siwc_record.account.auth_state,
        AccountAuthState::RequiresReauth(ReauthReason::ImportedConnection)
    );
    assert!(
        destination
            .store()
            .unwrap()
            .gateway()
            .account_routes
            .is_empty()
    );
    let excel = keys.require(&excel_record.account.id).unwrap();
    let siwc = keys.require(&siwc_record.account.id).unwrap();
    assert_eq!(excel.access_token(), "synthetic-excel-access");
    assert_eq!(excel.refresh_token(), Some("synthetic-excel-refresh"));
    assert_eq!(excel.basis_points_headers(), Some(&excel_headers));
    assert!(!excel_headers.is_empty());
    assert!(siwc.is_siwc_identity_only());
    assert_eq!(siwc.issued_at_ms(), 1);
    assert_eq!(siwc.expires_at_ms(), None);
    assert_eq!(
        siwc.siwc_registration().unwrap().client_id,
        registration.client_id
    );
    assert!(siwc.authorization(current_time_ms()).is_err());
    for stored in [&excel, &siwc] {
        assert_eq!(stored.email(), Some("shared@example.test"));
        assert_eq!(stored.phone(), Some("+15550000123"));
        assert_eq!(stored.password(), Some(shared_password.as_str()));
        assert_eq!(stored.totp_secret(), Some("GEZDGNBVGY3TQOJQ"));
    }

    let edited = excel
        .clone()
        .replace_login_notes(AccountLoginNotes {
            password: Some(local_password.as_str()),
            ..Default::default()
        })
        .unwrap();
    keys.save(&edited).unwrap();
    let mut wrong_grant: serde_json::Value = serde_json::from_str(&document.content).unwrap();
    wrong_grant["accounts"][0]["auth"]["accessToken"] = "synthetic-different-access".into();
    wrong_grant["accounts"][0]["auth"]["refreshToken"] = "synthetic-different-refresh".into();
    let foreign = preview_account_import(
        &destination,
        ImportPreviewSource::Text(wrong_grant.to_string()),
        false,
    )
    .await
    .unwrap();
    assert_ne!(foreign.preview.rows[0].restore_notes, Some(true));

    let review = preview_account_import(
        &destination,
        ImportPreviewSource::Text(document.content),
        false,
    )
    .await
    .unwrap();
    assert_eq!(review.preview.rows[0].restore_notes, Some(true));
    assert!(review.preview.rows[0].default_selected);
    assert!(!review.preview.rows[1].default_selected);
    let newer = edited
        .with_token_set(
            &TokenSet::new(
                "synthetic-new-access",
                Some("synthetic-new-refresh".into()),
                None,
                None,
                2,
                2,
            )
            .unwrap(),
        )
        .unwrap();
    keys.save(&newer).unwrap();
    let stale = confirm(&destination, &review, default_ids(&review)).await;
    assert_eq!(stale.results[0].status, ImportItemStatus::Failed);
    assert_eq!(
        stale.results[0].error.as_ref().unwrap().code,
        error_codes::ACCOUNT_CHANGED
    );
    assert!(
        keys.require(&excel_record.account.id)
            .unwrap()
            .matches_snapshot(&newer)
    );
    keys.save(&edited).unwrap();
    let result = confirm(&destination, &review, default_ids(&review)).await;
    assert_eq!(result.results.len(), 1);
    assert_eq!(result.results[0].status, ImportItemStatus::Succeeded);
    assert_eq!(result.results[0].created, Some(false));
    assert_eq!(
        destination
            .store()
            .unwrap()
            .gateway()
            .account_cards
            .id(&excel_record.account.id),
        Some(imported_card.as_str())
    );
    let expected = edited
        .replace_login_notes(AccountLoginNotes {
            email: Some("shared@example.test"),
            email_link: None,
            phone: Some("+15550000123"),
            password: Some(local_password.as_str()),
            totp_secret: Some("GEZDGNBVGY3TQOJQ"),
        })
        .unwrap();
    assert!(
        keys.require(&excel_record.account.id)
            .unwrap()
            .matches_snapshot(&expected)
    );
    assert!(
        keys.require(&siwc_record.account.id)
            .unwrap()
            .matches_snapshot(&siwc)
    );

    for id in account_ids
        .iter()
        .chain([&excel_record.account.id, &siwc_record.account.id])
    {
        keys.delete(id).unwrap();
    }
    ImportSessionStore::new(destination.transient_root(), NativeSecretBackend)
        .cancel(&foreign.session_id)
        .unwrap();
    server.abort();
    drop(destination);
    drop(source);
    fs::remove_dir_all(import_root).unwrap();
    fs::remove_dir_all(source_root).unwrap();
}

fn matching_grant(kind: OAuthClientKind, id: &str) -> StoredCodexCredentials {
    let email = "owner@example.test";
    let mut claims = serde_json::json!({
        "iss": SIWC_ISSUER, "email_verified": true,
        "https://api.openai.com/auth": {"chatgpt_account_id": "workspace", "chatgpt_user_id": "owner"}
    });
    if kind == OAuthClientKind::ExcelBps {
        claims["https://api.openai.com/profile"] = serde_json::json!({"email": email});
    } else {
        claims["email"] = email.into();
    }
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
    let token = format!("e30.{payload}.synthetic");
    if kind == OAuthClientKind::Siwc {
        return StoredCodexCredentials::new_siwc_identity(
            id,
            SiwcRegistration {
                client_id: "oaiapp_synthetic_roundtrip".into(),
                host_id: "urn:uuid:source-host".into(),
                issuer: SIWC_ISSUER.into(),
                subject: "pairwise-subject".into(),
                scopes: vec!["openid".into(), "profile".into(), "email".into()],
                earliest_refresh_at_ms: None,
                requires_reauthentication: false,
            },
            token,
            Some(email.into()),
            1,
            1,
        )
        .unwrap();
    }
    StoredCodexCredentials::new(
        id,
        format!("synthetic-{kind:?}"),
        Some(format!("synthetic-refresh-{kind:?}")),
        Some(token),
        None,
        1,
        1,
        Some(email.into()),
        Some("workspace".into()),
        Some("owner".into()),
        None,
        Some("plus".into()),
        false,
    )
    .unwrap()
    .with_oauth_client_kind(kind)
}

fn export_methods<const N: usize>(
    keys: &CredentialStore<NativeSecretBackend>,
    kinds: [OAuthClientKind; N],
) -> String {
    let root = crate::files::test_temp_root("relay-linked-method-source");
    let state = DesktopState::open(root.clone()).unwrap();
    let ids: Vec<_> = kinds
        .iter()
        .map(|_| format!("account_{}", uuid::Uuid::new_v4().simple()))
        .collect();
    let records = kinds
        .into_iter()
        .zip(&ids)
        .map(|(kind, id)| {
            let stored = matching_grant(kind, id);
            keys.save(&stored).unwrap();
            records::new_account_record(&stored, AccountAuthMode::OAuth, vec![], 0, 1).unwrap()
        })
        .collect();
    {
        let mut store = state.store().unwrap();
        let mut gateway = store.gateway().clone();
        gateway.account_routes.push(AccountRouteGroup {
            account_ids: ids.clone(),
            selected_account_id: ids[0].clone(),
            notes_account_id: Some(ids[0].clone()),
        });
        let automations = store.automations().clone();
        store
            .replace_account_routes(records, gateway, automations)
            .unwrap();
    }
    let document = build_local_account_export_document(
        &ids,
        AccountExportFormat::Zenith,
        None,
        Default::default(),
        &state,
    )
    .unwrap();
    for id in ids {
        keys.delete(&id).unwrap();
    }
    drop(state);
    fs::remove_dir_all(root).unwrap();
    assert_eq!(document.account_count, 1);
    document.content
}

#[tokio::test]
async fn linked_export_with_profile_email_imports_as_one_card() {
    let keys = CredentialStore::from_backend(NativeSecretBackend);
    let bundle = export_methods(&keys, [OAuthClientKind::ExcelBps, OAuthClientKind::Siwc]);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/check",
        get(|| async { Json(serde_json::json!({"accounts": [{"account": {"id": "workspace"}}]})) }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let root = crate::files::test_temp_root("relay-profile-email");
    let mut state = DesktopState::open(root.clone()).unwrap();
    state.set_account_check_url_for_test(Url::parse(&format!("http://{address}/check")).unwrap());
    let review =
        preview_account_import(&state, ImportPreviewSource::Documents(vec![bundle]), false)
            .await
            .unwrap();
    let result = confirm(&state, &review, default_ids(&review)).await;
    let store = state.store().unwrap();
    assert_eq!(store.accounts().len(), 2);
    for record in store.accounts() {
        keys.delete(&record.account.id).unwrap();
    }
    let groups = store.gateway().account_routes.len();
    drop(store);
    drop(state);
    fs::remove_dir_all(root).unwrap();
    server.abort();
    assert_eq!(result.unlinked_groups, 0);
    assert_eq!(groups, 1);
}

#[tokio::test]
async fn three_methods_round_trip_and_retry_keep_one_card_after_restart() {
    let keys = CredentialStore::from_backend(NativeSecretBackend);
    let document = export_methods(
        &keys,
        [
            OAuthClientKind::ExcelBps,
            OAuthClientKind::Siwc,
            OAuthClientKind::Codex,
        ],
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/{workspace}",
        get(
            |axum::extract::Path(mut id): axum::extract::Path<String>, headers: HeaderMap| async move {
                if headers[AUTHORIZATION] == "Bearer synthetic-Codex" {
                    id = "workspace".into();
                }
                Json(
                    serde_json::json!({"accounts": [{"account": {"id": id, "plan_type": "plus"}}]}),
                )
            },
        ),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let endpoint = Url::parse(&format!("http://{address}/workspace")).unwrap();
    for first_count in [0, 2, 3] {
        let root = crate::files::test_temp_root("relay-three-method-import");
        let mut state = DesktopState::open(root.clone()).unwrap();
        state.set_account_check_url_for_test(endpoint.clone());
        let preview = || ImportPreviewSource::Text(document.clone());
        let review = preview_account_import(&state, preview(), false)
            .await
            .unwrap();
        let ids = default_ids(&review);
        assert_eq!(ids.len(), 3);
        let original = if first_count > 0 {
            state.set_account_check_url_for_test(endpoint.join("/wrong").unwrap());
            let first = confirm(&state, &review, ids[..first_count].to_vec()).await;
            assert_eq!(first.results[0].status, ImportItemStatus::Failed);
            assert_eq!(first.unlinked_groups, 0);
            assert!(
                first.results[1..]
                    .iter()
                    .all(|item| item.created == Some(true))
            );
            let siwc = &first.results[1].account.as_ref().unwrap().account;
            let card = state
                .store()
                .unwrap()
                .gateway()
                .account_cards
                .id(&siwc.id)
                .unwrap()
                .to_owned();
            state.set_account_check_url_for_test(endpoint.clone());
            let second =
                confirm_with_saved(&state, &review, ids[..1].to_vec(), &ids[1..first_count]).await;
            assert_eq!(second.results[0].status, ImportItemStatus::Succeeded);
            assert_eq!(second.unlinked_groups, 0);
            let before = state.store().unwrap().gateway().account_routes[0].clone();
            assert_eq!(
                before.selected_account_id,
                second.results[0].account.as_ref().unwrap().account.id
            );
            card
        } else {
            let result = confirm(&state, &review, ids).await;
            assert_eq!(result.unlinked_groups, 0);
            let store = state.store().unwrap();
            store
                .gateway()
                .account_cards
                .id(&store.accounts()[0].account.id)
                .unwrap()
                .to_owned()
        };
        if first_count == 2 {
            // A later preview sees the two saved grants. Only Codex is imported.
            let before = state.store().unwrap().gateway().account_routes[0].clone();
            let reopened = preview_account_import(&state, preview(), false)
                .await
                .unwrap();
            let saved: Vec<_> = reopened
                .preview
                .rows
                .iter()
                .filter(|row| row.existing)
                .map(|row| row.item_id.clone())
                .collect();
            assert_eq!(saved.len(), 2);
            let third = confirm_with_saved(&state, &reopened, default_ids(&reopened), &saved).await;
            assert_eq!(third.results.len(), 1);
            assert_eq!(third.unlinked_groups, 0);
            let store = state.store().unwrap();
            let after = &store.gateway().account_routes[0];
            assert_eq!(after.selected_account_id, before.selected_account_id);
            assert_eq!(after.notes_account_id, before.notes_account_id);
        }
        drop(state);
        let reopened = DesktopState::open(root.clone()).unwrap();
        {
            let store = reopened.store().unwrap();
            assert_eq!(store.accounts().len(), 3);
            assert_eq!(store.gateway().account_routes.len(), 1);
            let route = &store.gateway().account_routes[0];
            assert_eq!(route.account_ids.len(), 3);
            assert_eq!(
                keys.require(&route.selected_account_id)
                    .unwrap()
                    .oauth_client_kind(),
                OAuthClientKind::ExcelBps
            );
            for record in store.accounts() {
                let id = &record.account.id;
                assert_eq!(
                    store.gateway().account_cards.id(id),
                    Some(original.as_str())
                );
                assert_eq!(record.account.in_pool, *id == route.selected_account_id);
                let grant = keys.require(id).unwrap();
                if grant.oauth_client_kind() == OAuthClientKind::Siwc {
                    assert!(grant.authorization(current_time_ms()).is_err());
                }
                keys.delete(id).unwrap();
            }
        }
        drop(reopened);
        fs::remove_dir_all(root).unwrap();
    }
    server.abort();
}

async fn confirm(
    state: &DesktopState,
    review: &ImportSessionResponse,
    selected_item_ids: Vec<String>,
) -> crate::local_pool::accounts::quota_refresh::ConfirmAccountImportResponse {
    confirm_with_saved(state, review, selected_item_ids, &[]).await
}

async fn confirm_with_saved(
    state: &DesktopState,
    review: &ImportSessionResponse,
    selected_item_ids: Vec<String>,
    saved: &[String],
) -> crate::local_pool::accounts::quota_refresh::ConfirmAccountImportResponse {
    confirm_local_account_import_inner(
        ConfirmAccountImportInput {
            session_id: review.session_id.clone(),
            selected_item_ids,
            add_to_pool: true,
            use_bundle_proxies: None,
            link_bundle_methods: true,
            link_saved_item_ids: saved.iter().cloned().collect(),
            discover_models: false,
            probe_quota: false,
            models: Vec::new(),
        },
        state,
        None,
    )
    .await
    .unwrap()
}

fn default_ids(review: &ImportSessionResponse) -> Vec<String> {
    review
        .preview
        .rows
        .iter()
        .filter(|row| row.default_selected)
        .map(|row| row.item_id.clone())
        .collect()
}
