use super::*;
use axum::http::{HeaderMap, header::AUTHORIZATION};
use axum::{Json, Router, routing::get};
use std::fs;
use tokio::net::TcpListener;
use url::Url;
use zenith_relay_core::accounts::AccountProxyHint;
use zenith_relay_core::providers::chatgpt::parse_subscription_timestamp_text;

mod bundle_transfer;
mod proxy_transfer;

#[tokio::test]
async fn siwc_import_round_trip_is_inactive_preserves_registration_and_never_probes_codex() {
    let root = crate::files::test_temp_root("relay-siwc-import");
    let mut state = DesktopState::open(root.clone()).unwrap();
    state.set_account_check_url_for_test(Url::parse("http://127.0.0.1:9/accounts/check").unwrap());
    let auth = serde_json::json!({
        "type": "oauth",
        "accessToken": "synthetic-siwc-access",
        "refreshToken": "synthetic-siwc-refresh",
        "idToken": "synthetic-siwc-id",
        "issuedAt": "2024-01-01T00:00:00.123Z",
        "expiresAt": "2024-01-01T01:00:00.456Z"
    });
    let input = serde_json::json!({
        "format": "zenith", "version": 1,
        "accounts": [{
            "oauth_client_kind": "siwc",
            "client_id": "oaiapp_synthetic_import",
            "auth": auth,
            "siwc": {
                "clientId": "oaiapp_synthetic_import", "hostId": "urn:uuid:source-host",
                "issuer": "https://auth.openai.com", "subject": "synthetic-siwc-subject",
                "scopes": ["resource.invoke", "chatgpt.tokens.use.direct"],
                "earliestRefreshAtMs": 1_704_069_900_000_u64,
                "requiresReauthentication": false
            }
        }]
    })
    .to_string();
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let review = preview_account_import(&state, ImportPreviewSource::Text(input), true)
        .await
        .unwrap();
    assert!(review.prepared);
    assert_eq!(review.preview.rows.len(), 1);
    let row = &review.preview.rows[0];
    assert!(row.selectable);
    assert_eq!(row.quota_status, ImportQuotaStatus::Skipped);
    let result = super::super::confirmation::confirm_local_account_import_inner(
        super::super::ConfirmAccountImportInput {
            session_id: review.session_id,
            use_bundle_proxies: None,
            link_bundle_methods: false,
            link_saved_item_ids: Default::default(),
            selected_item_ids: vec![row.item_id.clone()],
            add_to_pool: true,
            discover_models: true,
            probe_quota: true,
            models: Vec::new(),
        },
        &state,
        None,
    )
    .await
    .unwrap();
    assert_eq!(result.results.len(), 1);
    assert!(matches!(
        result.results[0].status,
        super::super::ImportItemStatus::Succeeded
    ));
    let account = state.store().unwrap().accounts()[0].clone();
    assert!(!account.account.in_pool);
    assert!(account.discovered_models.is_none());
    let stored = credentials.require(&account.account.id).unwrap();
    let registration = stored.siwc_registration().unwrap();
    assert_eq!(registration.client_id, "oaiapp_synthetic_import");
    assert!(registration.requires_reauthentication);
    assert_eq!(stored.access_token(), "synthetic-siwc-access");
    assert_eq!(stored.refresh_token(), Some("synthetic-siwc-refresh"));
    assert!(stored.authorization(current_time_ms()).is_err());
    assert!(crate::local_pool::accounts::records::require_plan_permission(&stored).is_err());
    let document = crate::local_pool::accounts::export_ops::build_local_account_export_document(
        std::slice::from_ref(&account.account.id),
        zenith_relay_core::accounts::AccountExportFormat::Zenith,
        None,
        Default::default(),
        &state,
    )
    .unwrap();
    let exported: serde_json::Value = serde_json::from_str(&document.content).unwrap();
    let parsed = zenith_relay_core::accounts::parse_import(&document.content, None, &[]).unwrap();
    assert_eq!(
        parsed.items[0].secrets().siwc_registration(),
        Some(registration)
    );
    // Filtered batches are staged as flat rows before confirmation.
    let prepared = serde_json::to_string(&PreparedImportItem {
        original: &parsed.items[0],
        auth_mode: row.auth_mode,
        resolved: None,
    })
    .unwrap();
    let reparsed = zenith_relay_core::accounts::parse_import(&prepared, None, &[]).unwrap();
    let sessions = ImportSessionStore::new(state.transient_root(), NativeSecretBackend);
    let duplicate = sessions.start_documents(&[document.content]).unwrap();
    let result = super::super::confirmation::confirm_local_account_import_inner(
        super::super::ConfirmAccountImportInput {
            session_id: duplicate.session_id,
            use_bundle_proxies: None,
            link_bundle_methods: false,
            link_saved_item_ids: Default::default(),
            selected_item_ids: vec![duplicate.items[0].item_id.clone()],
            add_to_pool: true,
            discover_models: true,
            probe_quota: true,
            models: Vec::new(),
        },
        &state,
        None,
    )
    .await
    .unwrap();
    assert!(matches!(
        result.results[0].status,
        super::super::ImportItemStatus::Failed
    ));
    assert!(
        credentials
            .require(&account.account.id)
            .unwrap()
            .matches_snapshot(&stored)
    );
    credentials.delete(&account.account.id).unwrap();
    drop(state);
    fs::remove_dir_all(root).unwrap();
    assert_eq!(
        row.expires_at
            .as_deref()
            .and_then(parse_subscription_timestamp_text),
        Some(1_704_070_800_456)
    );
    assert_eq!(stored.expires_at_ms(), Some(1_704_070_800_456));
    assert_eq!(stored.issued_at_ms(), 1_704_067_200_123);
    assert_eq!(registration.earliest_refresh_at_ms, Some(1_704_069_900_000));
    assert_eq!(exported["accounts"][0]["auth"], auth);
    assert_eq!(reparsed.items[0].expires_at_ms, stored.expires_at_ms());
    assert_eq!(
        reparsed.items[0].secrets().siwc_issued_at_ms(),
        Some(stored.issued_at_ms())
    );
}

#[tokio::test]
async fn authenticated_free_plan_keeps_bps_and_native_import_previews_selectable() {
    let root = crate::files::test_temp_root("zenith-relay-import-free-bps");
    let mut state = DesktopState::open(root.clone()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/accounts/check",
        get(|headers: HeaderMap| async move {
            let account_id = if headers[AUTHORIZATION] == "Bearer synthetic-bps-paid" {
                "synthetic-free-known"
            } else {
                "synthetic-free"
            };
            Json(serde_json::json!({
                "accounts": [{
                    "account": {"id": account_id, "plan_type": "free"}
                }]
            }))
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    state.set_account_check_url_for_test(
        Url::parse(&format!("http://{address}/accounts/check")).unwrap(),
    );
    let sessions = ImportSessionStore::new(state.transient_root(), NativeSecretBackend);
    let session = sessions
        .start(
            r#"[
                {"oauth_client_kind":"excel_bps","access_token":"synthetic-bps-unknown"},
                {"oauth_client_kind":"excel_bps","account_id":"synthetic-free-known","access_token":"synthetic-bps-paid","plan_type":"plus"},
                {"oauth_client_kind":"codex","account_id":"synthetic-free","access_token":"synthetic-native","plan_type":"plus"}
            ]"#,
            None,
        )
        .unwrap();
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let prepared = prepare_import_session(&state, &credentials, &sessions, session, false)
        .await
        .unwrap();
    assert_eq!(prepared.preview.rows.len(), 3);
    for row in &prepared.preview.rows {
        assert!(row.selectable);
        assert!(row.error.is_none());
        assert_eq!(row.plan.as_deref(), Some("free"));
    }
    assert_eq!(prepared.items.len(), 3);
    assert!(state.store().unwrap().accounts().is_empty());
    sessions.cancel(&prepared.session_id).unwrap();
    server.abort();
    drop(state);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn preparation_persists_only_credentials_for_selectable_rows() {
    const BOUND_PROXY: &str = "http://fixture:synthetic-proxy-secret@127.0.0.1:8123/";
    let root = crate::files::test_temp_root("zenith-relay-import-preview");
    let mut state = DesktopState::open(root.clone()).unwrap();
    let (endpoint, server) = spawn_account_check_server().await;
    state.set_account_check_url_for_test(endpoint);

    let sessions = ImportSessionStore::new(state.transient_root(), NativeSecretBackend);
    let session = sessions
        .start(
            &serde_json::json!([
                {"auth_mode":"oauth","account_id":"synthetic-provider-ok","access_token":"synthetic-access-ok","refresh_token":"synthetic-refresh-ok"},
                {"auth_mode":"oauth","access_token":"synthetic-access-rejected","refresh_token":"synthetic-refresh-rejected"},
                {
                    "format": "zenith",
                    "version": 2,
                    "proxies": [BOUND_PROXY],
                    "accounts": [{
                        "account_id": "synthetic-bound",
                        "access_token": "synthetic-access-bound",
                        "proxyIndex": 0,
                        "proxyHint": {"kind": "last_sign_in", "countryCode": "DE"}
                    }]
                }
            ])
            .to_string(),
            None,
        )
        .unwrap();
    let session_id = session.session_id.clone();
    let credentials = CredentialStore::from_backend(NativeSecretBackend);

    let prepared = prepare_import_session(&state, &credentials, &sessions, session, false)
        .await
        .unwrap();
    let resumed = sessions.resume(&session_id).unwrap();
    assert_eq!(resumed.preview, prepared.preview);
    assert_eq!(resumed.items.len(), 2);
    assert_eq!(
        resumed.items[0].secrets().access_token(),
        Some("synthetic-access-ok")
    );
    assert_eq!(resumed.items[1].bundle_proxy_url(), Some(BOUND_PROXY));
    assert_eq!(
        resumed.items[1].bundle_proxy_hint,
        Some(AccountProxyHint::LastSignIn {
            country_code: Some("DE".into()),
        })
    );
    assert_eq!(resumed.items[1].item_id, resumed.preview.rows[2].item_id);
    assert_eq!(resumed.preview.rows.len(), 3);
    assert!(resumed.preview.rows[0].selectable);
    assert!(!resumed.preview.rows[1].selectable);
    assert!(resumed.preview.rows[2].selectable);

    sessions.cancel(&session_id).unwrap();
    server.abort();
    drop(state);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn preparation_keeps_a_rejected_token_when_the_account_id_is_known() {
    let root = crate::files::test_temp_root("zenith-relay-import-rejected-token");
    let mut state = DesktopState::open(root.clone()).unwrap();
    let (endpoint, server) = spawn_rejected_account_check_server().await;
    state.set_account_check_url_for_test(endpoint);

    let sessions = ImportSessionStore::new(state.transient_root(), NativeSecretBackend);
    let mut session = sessions
        .start(
            r#"{"auth_mode":"oauth","account_id":"synthetic-provider-rejected","access_token":"synthetic-access-rejected","refresh_token":"synthetic-refresh-rejected"}"#,
            None,
        )
        .unwrap();
    let credentials = CredentialStore::from_backend(NativeSecretBackend);

    let prepared_content = prepare_import_preview(&state, &credentials, &mut session, false)
        .await
        .unwrap();

    assert!(prepared_content.is_none());
    assert_eq!(session.preview.rows.len(), 1);
    assert!(session.preview.rows[0].selectable);
    assert!(session.preview.rows[0].error.is_none());
    assert_eq!(session.preview.rows[0].identity, "Account ****cted");

    sessions.cancel(&session.session_id).unwrap();
    server.abort();
    drop(state);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn preparation_filters_duplicates_found_by_authenticated_identity() {
    let root = crate::files::test_temp_root("zenith-relay-import-duplicate-preview");
    let mut state = DesktopState::open(root.clone()).unwrap();
    let (endpoint, server) = spawn_duplicate_account_check_server().await;
    state.set_account_check_url_for_test(endpoint);

    let sessions = ImportSessionStore::new(state.transient_root(), NativeSecretBackend);
    let session = sessions
        .start(
            r#"[
                {"auth_mode":"oauth","access_token":"synthetic-access-one"},
                {"auth_mode":"oauth","access_token":"synthetic-access-two"}
            ]"#,
            None,
        )
        .unwrap();
    let session_id = session.session_id.clone();
    let credentials = CredentialStore::from_backend(NativeSecretBackend);

    let prepared = prepare_import_session(&state, &credentials, &sessions, session, false)
        .await
        .unwrap();
    let resumed = sessions.resume(&session_id).unwrap();
    assert_eq!(resumed.preview, prepared.preview);
    assert_eq!(resumed.items.len(), 1);

    let rows = &resumed.preview.rows;
    assert_eq!(rows.len(), 2);
    assert!(rows[0].selectable);
    assert!(!rows[1].selectable);
    assert_eq!(
        rows[1].error.as_ref().map(|error| error.code),
        Some(ImportIssueCode::DuplicateItem)
    );

    sessions.cancel(&session_id).unwrap();
    server.abort();
    drop(state);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn prepared_import_keeps_resolved_values_fallbacks_and_expiries() {
    let (endpoint, server) = spawn_account_check_server().await;
    let parsed = zenith_relay_core::accounts::parse_import(
        r#"{
            "access_token": "synthetic-access-ok",
            "refresh_token": "synthetic-refresh",
            "email": "fixture@example.test",
            "user_id": "synthetic-user-original",
            "expires_at": "2026-10-19T14:17:45Z"
        }"#,
        None,
        &[],
    )
    .unwrap();
    let mut material = build_import_credential_material(
        &parsed.items[0],
        1,
        Some("plus"),
        Some(1_792_419_465_000),
        None,
        2,
        &endpoint,
    )
    .await
    .unwrap();
    material.access_token = "synthetic-access-exchanged".into();
    material.provider_user_id = Some("synthetic-user-resolved".into());
    material.refresh_token = None;
    material.email = Some("  ".into());
    let subscription_expiry = material.subscription_active_until_ms;
    let mut prepared = PreparedImportItem {
        original: &parsed.items[0],
        auth_mode: parsed.preview.rows[0].auth_mode,
        resolved: Some(Box::new(material)),
    };
    for expiry in [Some(1_792_419_465_000), None] {
        prepared.resolved.as_mut().unwrap().expires_at_ms = expiry;
        let document = serde_json::to_string(&prepared).unwrap();
        let reparsed = zenith_relay_core::accounts::parse_import(&document, None, &[]).unwrap();
        let item = &reparsed.items[0];
        assert_eq!(
            item.secrets().access_token(),
            Some("synthetic-access-exchanged")
        );
        assert_eq!(item.secrets().refresh_token(), Some("synthetic-refresh"));
        assert_eq!(
            item.chatgpt_user_id.as_deref(),
            Some("synthetic-user-resolved")
        );
        assert_eq!(item.email(), Some("fixture@example.test"));
        assert_eq!(item.expires_at_ms, expiry);
        assert_eq!(
            reparsed.preview.rows[0]
                .subscription_expires_at
                .as_deref()
                .and_then(parse_subscription_timestamp_text),
            subscription_expiry,
        );
    }
    server.abort();
}

async fn spawn_account_check_server() -> (Url, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/accounts/check",
        get(|headers: HeaderMap| async move {
            let valid = headers
                .get(AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value == "Bearer synthetic-access-ok");
            let payload = if valid {
                serde_json::json!({
                    "accounts": [{"account": {"id": "synthetic-provider-ok"}}]
                })
            } else {
                serde_json::json!({"accounts": []})
            };
            Json(payload)
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (
        Url::parse(&format!("http://{address}/accounts/check")).unwrap(),
        server,
    )
}

async fn spawn_rejected_account_check_server() -> (Url, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/accounts/check",
        get(|| async { axum::http::StatusCode::UNAUTHORIZED }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (
        Url::parse(&format!("http://{address}/accounts/check")).unwrap(),
        server,
    )
}

async fn spawn_duplicate_account_check_server() -> (Url, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/accounts/check",
        get(|headers: HeaderMap| async move {
            let valid = headers
                .get(AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| {
                    matches!(
                        value,
                        "Bearer synthetic-access-one" | "Bearer synthetic-access-two"
                    )
                });
            let payload = if valid {
                serde_json::json!({
                    "accounts": [{"account": {"id": "synthetic-shared-account"}}]
                })
            } else {
                serde_json::json!({"accounts": []})
            };
            Json(payload)
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (
        Url::parse(&format!("http://{address}/accounts/check")).unwrap(),
        server,
    )
}
