use super::super::super::{
    ConfirmAccountImportInput, ImportItemStatus, confirm_local_account_import_inner,
};
use super::*;
use crate::local_pool::accounts::{
    credentials::StoredCodexCredentials, export_ops::build_local_account_export_document, records,
};
use zenith_relay_core::{
    accounts::{
        AccountAuthMode, AccountAuthState, AccountExportFormat, AccountLoginNotes,
        AccountRouteGroup, ReauthReason,
    },
    providers::chatgpt::{
        BasisPointsCapturedHeaders, OAuthClientKind, SIWC_ISSUER, SiwcRegistration,
    },
};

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
        false,
        &source,
    )
    .unwrap();
    let review = preview_account_import_documents(vec![document.content.clone()], &destination)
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
    let retry = confirm(&destination, &review, vec![ids[0].clone()]).await;
    assert_eq!(retry.unlinked_groups, 1);
    let excel_record = &retry.results[0];
    assert_eq!(excel_record.status, ImportItemStatus::Succeeded);
    let excel_record = excel_record.account.as_ref().unwrap();
    let siwc_record = siwc_record.account.as_ref().unwrap();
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
    let foreign = preview_account_import_documents(vec![wrong_grant.to_string()], &destination)
        .await
        .unwrap();
    assert_ne!(foreign.preview.rows[0].restore_notes, Some(true));

    let review = preview_account_import_documents(vec![document.content], &destination)
        .await
        .unwrap();
    assert_eq!(review.preview.rows[0].restore_notes, Some(true));
    assert!(review.preview.rows[0].default_selected);
    assert!(!review.preview.rows[1].default_selected);
    let result = confirm(&destination, &review, default_ids(&review)).await;
    assert_eq!(result.results.len(), 1);
    assert_eq!(result.results[0].status, ImportItemStatus::Succeeded);
    assert_eq!(result.results[0].created, Some(false));
    let expected = edited
        .replace_login_notes(AccountLoginNotes {
            email: Some("shared@example.test"),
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

async fn confirm(
    state: &DesktopState,
    review: &ImportSessionResponse,
    selected_item_ids: Vec<String>,
) -> crate::local_pool::accounts::quota_refresh::ConfirmAccountImportResponse {
    confirm_local_account_import_inner(
        ConfirmAccountImportInput {
            session_id: review.session_id.clone(),
            selected_item_ids,
            add_to_pool: true,
            use_bundle_proxies: None,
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
