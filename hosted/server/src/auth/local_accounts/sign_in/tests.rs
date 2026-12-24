use super::super::{
    inventory,
    pool::{INITIAL_REFRESH_TIMEOUT, Pool, Probe},
    store::fixture_store,
};
use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::json;
use zenith_relay_core::{
    error_codes,
    providers::chatgpt::{connector::credentials::StoredCodexCredentials, parse_codex_usage},
    quota::{QuotaRefreshFailure, classify_quota_http_failure},
    scheduler::refresh::RefreshKind,
};

#[test]
fn disabled_issuers_disappear_from_both_sign_in_lists() {
    let auth = serde_json::from_value(json!({"siwc":false,"excel_bps":false})).unwrap();
    let mut view = json!({});
    advertise(&mut view, true, auth);
    assert_eq!(view["sign_in_methods"], json!(["codex"]));
    assert_eq!(view["account_connectors"].as_array().unwrap().len(), 1);
    assert_eq!(view["account_connectors"][0]["id"], "openai.codex");
}

#[test]
fn advertised_connectors_round_trip_without_crossing_issuers() {
    for server in [false, true] {
        let mut view = json!({});
        advertise(&mut view, server, Default::default());
        assert!(view.get("key_connectors").is_none());
        assert_eq!(
            view["sign_in_methods"][0],
            if server { "siwc" } else { "codex" }
        );
        for (i, connector) in view["account_connectors"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            let method = &connector["oauthClientKind"];
            assert_eq!(*method, view["sign_in_methods"][i]);
            let by_id = serde_json::from_value::<Start>(json!({ "connector_id": connector["id"] }))
                .unwrap();
            let legacy = serde_json::from_value::<Start>(json!({ "method": method })).unwrap();
            assert_eq!(by_id.issuer(), legacy.issuer());
            assert_eq!(by_id.issuer().unwrap().connector_id(), connector["id"]);
        }
    }
    assert_eq!(
        serde_json::from_value::<Start>(json!({})).unwrap().issuer(),
        Some(OAuthClientKind::Siwc)
    );
    let device = serde_json::from_value::<Start>(json!({
        "connector_id":"openai.codex", "sign_in_flow":"device_authorization"
    }))
    .unwrap();
    assert_eq!(device.issuer(), Some(OAuthClientKind::Codex));
    for value in [
        json!({"connector_id":"openai.siwc","sign_in_flow":"device_authorization"}),
        json!({"connector_id":"openai.codex","sign_in_flow":null}),
        json!({"connector_id":"openai.codex","sign_in_flow":"dynamic_client_pkce"}),
        json!({"connector_id":"huggingface.device","sign_in_flow":"device_authorization"}),
        json!({"connector_id": "google.codex", "method": "codex"}),
        json!({"connector_id": "openai.siwc", "method": "excel_bps"}),
        json!({"connector_id": "openai.unknown"}),
        json!({"connector_id": null}),
        json!({"connector_id": ""}),
        json!({"method": null}),
        json!({"connector_id": "openai.codex", "method": null}),
    ] {
        assert!(
            serde_json::from_value::<Start>(value)
                .ok()
                .and_then(|start| start.issuer())
                .is_none()
        );
    }
}

#[test]
fn personal_grants_are_not_static_hosted_credentials() {
    assert!(crate::outbound::valid_metered_key(b"synthetic-metered"));
    assert!(!crate::outbound::valid_metered_key(b"sk-kimi-personal"));
    assert!(!crate::outbound::valid_metered_key(b"sk-cp-personal"));
}

fn persist(store: &mut Store, target: Option<Uuid>, grant: SignedIn, now: u64) -> Option<Uuid> {
    let (accounts, id) = prepare_save(store, target, grant, now)?;
    store
        .save(&accounts)
        .expect("staged account must be serializable");
    store.accounts = accounts;
    Some(id)
}

#[tokio::test]
async fn callback_and_exchange_can_only_be_claimed_once_and_cancel_fences_completion() {
    let key = hmac::Key::new(hmac::HMAC_SHA256, b"synthetic");
    let client = CodexOAuthClient::new_with_proxy_for_kind(OAuthClientKind::Siwc, None)
        .unwrap()
        .with_siwc_registration("urn:uuid:fixture".into(), None)
        .unwrap();
    let id = Uuid::new_v4();
    let login = id.to_string();
    let now = now_ms();
    let (snapshot, _listener) =
        flow::new_browser_attempt(&client, login.clone(), now, None, None, None)
            .await
            .unwrap();
    let start = snapshot.start();
    let mut callback = url::Url::parse(&start.redirect_uri).unwrap();
    let authorization = url::Url::parse(&start.authorization_url).unwrap();
    let state = authorization
        .query_pairs()
        .find(|(key, _)| key == "state")
        .unwrap()
        .1;
    callback
        .query_pairs_mut()
        .append_pair("state", &state)
        .append_pair("code", "fixture-code")
        .append_pair("client_id", "oaiapp_fixture");
    let (stop, mut stopped) = oneshot::channel();
    let attempt = Attempt::new(
        hmac::sign(&key, b"owner"),
        id,
        snapshot,
        client,
        stop,
        Scope::default(),
    );
    assert_eq!(attempt.status(), Status::Pending);
    assert!(!attempt.commit(|_| panic!("exchange was not claimed")));
    let wrong_state = format!("{}?state=wrong&code=fixture-code", start.redirect_uri);
    assert!(flow::accept_callback(&attempt, &login, &wrong_state, now).is_err());
    assert_eq!(attempt.status(), Status::Pending);
    flow::accept_callback(&attempt, &login, callback.as_str(), now).unwrap();
    assert_eq!(attempt.status(), Status::CallbackReceived);
    assert_eq!(
        flow::accept_callback(&attempt, &login, callback.as_str(), now)
            .unwrap_err()
            .code,
        OAuthFlowErrorCode::CallbackAlreadyReceived,
    );
    assert!(flow::exchange_material(&attempt, &login, now).is_ok());
    assert!(flow::exchange_material(&attempt, &login, now).is_err());
    flow::finish(&attempt, &login, Status::Canceled).unwrap();
    assert!(stopped.try_recv().is_ok());
    assert_eq!(attempt.status(), Status::Canceled);
    assert!(flow::accept_callback(&attempt, &login, callback.as_str(), now).is_err());
    assert!(flow::store_exchange_checkpoint(&attempt, &login, "fixture", now).is_err());
    assert!(!attempt.commit(|_| panic!("a cancelled attempt cannot save a grant")));
    flow::finish(&attempt, &login, Status::Completed).unwrap();
    assert_eq!(attempt.status(), Status::Canceled);
}

#[tokio::test]
async fn only_the_same_owner_session_can_replace_an_abandoned_attempt() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(Mutex::new(fixture_store(root.path())));
    let workspace = Workspace {
        pool: super::super::pool::Pool::new(store.clone()).unwrap(),
        store,
        work: Mutex::default(),
        proxy_vault: None,
    };
    let key = hmac::Key::new(hmac::HMAC_SHA256, b"fixture");
    let client = CodexOAuthClient::new_with_proxy_for_kind(OAuthClientKind::Siwc, None)
        .unwrap()
        .with_siwc_registration("urn:uuid:fixture".into(), None)
        .unwrap();
    async fn pending(
        client: &CodexOAuthClient,
        owner: hmac::Tag,
    ) -> (Attempt, oneshot::Receiver<()>) {
        let id = Uuid::new_v4();
        let (snapshot, _listener) =
            flow::new_browser_attempt(client, id.to_string(), now_ms(), None, None, None)
                .await
                .unwrap();
        let (stop, stopped) = oneshot::channel();
        (
            Attempt::new(owner, id, snapshot, client.clone(), stop, Scope::default()),
            stopped,
        )
    }

    let owner = hmac::sign(&key, b"owner");
    let (first, mut stopped) = pending(&client, owner).await;
    let (slow, _) = pending(&client, owner).await;
    begin_sign_in(&workspace, &owner, None, slow.id).unwrap();
    begin_sign_in(&workspace, &owner, None, first.id).unwrap();
    let first = reserve_attempt(&workspace, first).unwrap();
    assert!(reserve_attempt(&workspace, slow).is_err());
    let (other, _) = pending(&client, hmac::sign(&key, b"other")).await;
    assert_eq!(
        begin_sign_in(&workspace, &other.owner, None, other.id)
            .err()
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(first.status(), Status::Pending);
    let (replacement, _) = pending(&client, owner).await;
    begin_sign_in(&workspace, &owner, None, replacement.id).unwrap();
    let (mut independent, _) = pending(&client, owner).await;
    independent.scope.target = Some((Uuid::new_v4(), Uuid::new_v4()));
    begin_sign_in(&workspace, &owner, independent.scope.card(), independent.id).unwrap();
    let independent = reserve_attempt(&workspace, independent).unwrap();
    let replacement = reserve_attempt(&workspace, replacement).unwrap();
    assert_eq!(independent.status(), Status::Pending);
    assert_eq!(first.status(), Status::Canceled);
    assert!(stopped.try_recv().is_ok());
    assert_eq!(replacement.status(), Status::Pending);
    assert!(!first.commit(|_| panic!("replaced attempt cannot save")));
}

#[test]
fn trashed_account_survives_restart_and_stale_removal_cannot_delete_it() {
    use super::super::store::{Disposition, DispositionError};
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let now = now_ms();
    let grant = || SignedIn {
        completed: Instant::now(),
        method: OAuthClientKind::Codex,
        identity: "fixture-owner".into(),
        registration: None,
        label: "Fixture".into(),
        plan: None,
        credential: Credential {
            access: "fixture-access".into(),
            refresh: None,
            id: None,
            expires_ms: Some(now + 60_000),
        },
    };
    let id = persist(&mut store, None, grant(), now).unwrap();
    let stale = store.trash_revision(id).unwrap();
    assert_eq!(persist(&mut store, Some(id), grant(), now), Some(id));
    let revision = store.trash_revision(id).unwrap();
    assert_ne!(stale, revision);
    assert!(matches!(
        store.change_disposition(id, Disposition::Trash { revision: stale }, now),
        Err(DispositionError::Changed)
    ));
    assert_eq!(store.removal_epoch, 0);
    assert_eq!(store.active_account(id).unwrap().state(now), "connected");
    store
        .change_disposition(id, Disposition::Trash { revision }, now)
        .unwrap();
    assert_eq!(store.removal_epoch, 1);
    assert!(persist(&mut store, None, grant(), now).is_none());
    assert!(persist(&mut store, Some(id), grant(), now).is_none());
    let first = store.accounts[0].trash.unwrap().id;
    drop(store);

    let mut store = fixture_store(root.path());
    assert_eq!(store.accounts[0].trash.unwrap().id, first);
    store
        .change_disposition(id, Disposition::Restore { trash_id: first }, now)
        .unwrap();
    assert_eq!(store.accounts[0].state(now), "connected");
    assert!(matches!(
        store.change_disposition(id, Disposition::Trash { revision }, now),
        Err(DispositionError::Changed)
    ));
    let revision = store.trash_revision(id).unwrap();
    store
        .change_disposition(id, Disposition::Trash { revision }, now)
        .unwrap();
    let latest = store.accounts[0].trash.unwrap().id;
    assert_ne!(latest, first);
    assert!(matches!(
        store.change_disposition(id, Disposition::Purge { trash_id: first }, now),
        Err(DispositionError::Changed)
    ));
    store
        .change_disposition(id, Disposition::Purge { trash_id: latest }, now)
        .unwrap();
    assert_eq!(store.removal_epoch, 2);
    drop(store);
    assert!(fixture_store(root.path()).accounts.is_empty());
}

#[test]
fn saved_grant_matches_both_the_principal_and_the_issuing_client() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let host = store.host_id.clone();
    let now = now_ms();
    let grant = |client: &str, subject: &str, access: &str| {
        let registration = SiwcRegistration {
            client_id: client.into(),
            host_id: host.clone(),
            issuer: "https://auth.openai.com".into(),
            subject: subject.into(),
            scopes: vec!["resource.invoke".into(), "chatgpt.tokens.use.direct".into()],
            earliest_refresh_at_ms: None,
            requires_reauthentication: false,
        };
        SignedIn {
            completed: Instant::now(),
            method: OAuthClientKind::Siwc,
            identity: registration.identity_key(),
            registration: Some(registration),
            label: "Fixture".into(),
            plan: None,
            credential: Credential {
                access: access.into(),
                refresh: None,
                id: None,
                expires_ms: Some(now + 60_000),
            },
        }
    };
    let id = persist(
        &mut store,
        None,
        grant("oaiapp_first", "owner", "first-fixture"),
        now,
    )
    .unwrap();
    let account_host = zenith_relay_core::providers::chatgpt::AccountDeviceIdentity::new(
        &scope_device_profile(&store, Some(id)).unwrap(),
    )
    .siwc_host_id();
    let original = store.accounts[0].registration.clone().unwrap();
    let notes = serde_json::from_value(serde_json::json!({
        "email": "fixture@example.test",
        "emailLink": "https://mail.example.test/key?orderNo=fixture"
    }))
    .unwrap();
    store.accounts[0].login_notes.apply(&notes).unwrap();
    let target = Some(id);
    let mut foreign = grant("oaiapp_first", "owner", "foreign-host-fixture");
    foreign.registration.as_mut().unwrap().host_id = "urn:uuid:foreign-host".into();
    assert!(persist(&mut store, target, foreign, now + 1).is_none());
    for wrong in [
        grant("oaiapp_first", "other", "wrong-principal-fixture"),
        grant("oaiapp_second", "owner", "wrong-client-fixture"),
    ] {
        assert!(persist(&mut store, target, wrong, now + 1).is_none());
        assert_eq!(store.accounts.len(), 1);
        assert_eq!(
            store.accounts[0].credential.as_ref().unwrap().access,
            "first-fixture"
        );
    }
    let mut updated = grant("oaiapp_first", "owner", "updated-fixture");
    updated.registration.as_mut().unwrap().host_id = account_host.clone();
    assert_eq!(persist(&mut store, target, updated, now + 2), target);
    let rebound = store.accounts[0].registration.as_ref().unwrap();
    assert_eq!(rebound.host_id, account_host);
    for (before, after) in [
        (&original.client_id, &rebound.client_id),
        (&original.issuer, &rebound.issuer),
        (&original.subject, &rebound.subject),
    ] {
        assert_eq!(before, after);
    }
    assert_eq!(original.scopes, rebound.scopes);
    assert!(
        persist(
            &mut store,
            None,
            grant("oaiapp_second", "owner", "second-fixture"),
            now + 3
        )
        .is_some()
    );
    drop(store);

    let store = fixture_store(root.path());
    assert_eq!(store.accounts.len(), 2);
    let saved = &store.accounts[0];
    assert_eq!(Some(saved.id), target);
    assert_eq!(saved.authorized_ms, Some(now + 2));
    assert_eq!(saved.state(now + 3), "connected");
    assert_eq!(saved.credential.as_ref().unwrap().access, "updated-fixture");
    let notes = serde_json::to_value(&saved.login_notes).unwrap();
    assert_eq!(notes["email"], "fixture@example.test");
    assert_eq!(
        notes["emailLink"],
        "https://mail.example.test/key?orderNo=fixture"
    );
    let rebound = saved.registration.as_ref().unwrap();
    assert_eq!(rebound.host_id, account_host);
    assert_eq!(rebound.client_id, original.client_id);
    assert_eq!(rebound.subject, original.subject);
    assert_eq!(rebound.scopes, original.scopes);
    assert_ne!(saved.identity, store.accounts[1].identity);
    let second = &store.accounts[1];
    assert_ne!(
        second.registration.as_ref().unwrap().host_id,
        rebound.host_id
    );
    assert_eq!(
        second.registration.as_ref().unwrap().host_id,
        zenith_relay_core::providers::chatgpt::AccountDeviceIdentity::new(
            &scope_device_profile(&store, Some(second.id)).unwrap(),
        )
        .siwc_host_id()
    );
}

#[test]
fn imported_fixed_client_only_accepts_the_same_principal_and_method() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let now = now_ms();
    let method = OAuthClientKind::ExcelBps;
    let identity = |method, user, email| {
        fixed_client_identity(method, Some("test-workspace"), Some(user), Some(email)).unwrap()
    };
    let id = Uuid::new_v4();
    store.accounts.push(Account {
        id,
        method,
        identity: identity(method, "test-user", "old@example.test"),
        label: "Imported Excel".into(),
        plan: None,
        registration: None,
        credential: None,
        note: String::new(),
        imported_proxy_endpoint: Some("http://proxy.example.test:8888".into()),
        login_notes: Default::default(),
        created_ms: now,
        authorized_ms: None,
        trash: None,
        operating: Default::default(),
    });
    let grant = |method, user| SignedIn {
        completed: Instant::now(),
        method,
        identity: identity(method, user, "new@example.test"),
        registration: None,
        label: "New label".into(),
        plan: None,
        credential: Credential {
            access: "synthetic-only-access".into(),
            refresh: None,
            id: None,
            expires_ms: Some(now + 60_000),
        },
    };
    for refused in [
        grant(method, "another-user"),
        grant(OAuthClientKind::Codex, "test-user"),
    ] {
        assert!(persist(&mut store, Some(id), refused, now).is_none());
        assert_eq!(store.accounts.len(), 1);
        assert_eq!(store.accounts[0].state(now), "sign_in_required");
    }
    assert_eq!(
        persist(&mut store, Some(id), grant(method, "test-user"), now),
        Some(id)
    );
    let saved = &store.accounts[0];
    assert_eq!(saved.state(now), "connected");
    assert_eq!(saved.label, "Imported Excel");
    assert_eq!(
        saved.imported_proxy_endpoint.as_deref(),
        Some("http://proxy.example.test:8888")
    );
}

// Only the disposable HTTP owner fixture substitutes the two provider calls.
// The signed callback, exchange claim, session lease and save run normally.
pub(in crate::auth::local_accounts) fn authorization_workspace(
    root: &std::path::Path,
) -> Arc<Workspace> {
    let store = Arc::new(Mutex::new(fixture_store(root)));
    Arc::new(Workspace {
        pool: Pool::new(store.clone())
            .unwrap()
            .with_probe_reader(fixture_quota_probe),
        store,
        work: Mutex::new(super::super::Work {
            fixture_exchange: true,
            ..Default::default()
        }),
        proxy_vault: None,
    })
}

pub(super) async fn exchange_fixture(
    app: &App,
    workspace: &Arc<Workspace>,
    attempt: &Attempt,
) -> Completion {
    assert_eq!(attempt.client.kind(), OAuthClientKind::ExcelBps);
    let grant = fixture_grant(attempt.client.kind(), "", "fixture-access", now_ms());
    if commit_grant(app, workspace, attempt, grant).await {
        Completion::Completed
    } else {
        Completion::Failed
    }
}

fn fixture_grant(method: OAuthClientKind, host: &str, access: &str, now: u64) -> SignedIn {
    let registration = (method == OAuthClientKind::Siwc).then(|| SiwcRegistration {
        client_id: "oaiapp_import_fixture".into(),
        host_id: host.into(),
        issuer: "https://auth.openai.com".into(),
        subject: "fixture-subject".into(),
        scopes: vec!["resource.invoke".into(), "chatgpt.tokens.use.direct".into()],
        earliest_refresh_at_ms: None,
        requires_reauthentication: false,
    });
    let claims = json!({
        "iss": "https://auth.openai.com",
        "email": "fixture@example.test",
        "https://api.openai.com/auth": {
            "chatgpt_account_id": "fixture-workspace", "chatgpt_user_id": "fixture-user",
        },
    });
    SignedIn {
        completed: Instant::now(),
        method,
        identity: registration.as_ref().map_or_else(
            || {
                fixed_client_identity(
                    method,
                    Some("fixture-workspace"),
                    Some("fixture-user"),
                    None,
                )
                .unwrap()
            },
            SiwcRegistration::identity_key,
        ),
        registration,
        label: "f***@e***.test".into(),
        plan: Some("plus".into()),
        credential: Credential {
            access: access.into(),
            refresh: None,
            id: Some(format!(
                "e30.{}.fixture",
                URL_SAFE_NO_PAD.encode(claims.to_string())
            )),
            expires_ms: Some(now + 60_000),
        },
    }
}

fn fixture_quota_probe(
    account: &Account,
    credential: &StoredCodexCredentials,
    token: &str,
    kind: RefreshKind,
) -> Probe {
    assert_eq!(kind, RefreshKind::Quota);
    assert_ne!(account.method, OAuthClientKind::Siwc);
    assert_eq!(credential.oauth_client_kind(), account.method);
    assert_eq!(credential.provider_account_id(), Some("fixture-workspace"));
    let quota = match token {
        "fixture-access" => parse_codex_usage(
            br#"{"rate_limit":{
                "primary_window":{"used_percent":25,"limit_window_seconds":18000},
                "secondary_window":{"used_percent":40,"limit_window_seconds":604800}
            }}"#,
            now_ms(),
        ),
        "fixture-unreported" => parse_codex_usage(b"{}", now_ms()),
        "fixture-timeout" => Err(QuotaRefreshFailure::new(error_codes::QUOTA_TIMEOUT, true)),
        "fixture-rejected" => Err(classify_quota_http_failure(401, b"{}")),
        _ => panic!("unexpected fixture token"),
    };
    Probe::quota(quota)
}

async fn wait_for_quota(workspace: &Workspace, id: Uuid) {
    let mut progress = workspace.pool.refresh_progress();
    tokio::time::timeout(INITIAL_REFRESH_TIMEOUT, async {
        loop {
            let observed = workspace
                .store
                .lock()
                .unwrap()
                .active_account(id)
                .is_some_and(|row| {
                    row.operating.quota.updated_at_ms.is_some()
                        || row.operating.quota.error.is_some()
                });
            if observed {
                break;
            }
            progress.changed().await.unwrap();
        }
    })
    .await
    .expect("background account refresh did not finish");
}

#[tokio::test(start_paused = true)]
async fn native_sign_in_reads_quota_without_pool_admission() {
    for (method, access) in [
        (OAuthClientKind::ExcelBps, "fixture-access"),
        (OAuthClientKind::Codex, "fixture-access"),
        (OAuthClientKind::ExcelBps, "fixture-unreported"),
        (OAuthClientKind::ExcelBps, "fixture-timeout"),
        (OAuthClientKind::ExcelBps, "fixture-rejected"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(fixture_store(root.path())));
        let workspace = Arc::new(Workspace {
            pool: Pool::new(store.clone())
                .unwrap()
                .with_probe_reader(fixture_quota_probe),
            store,
            work: Mutex::default(),
            proxy_vault: None,
        });
        let id = {
            let mut store = workspace.store.lock().unwrap();
            let now = now_ms();
            let grant = fixture_grant(method, &store.host_id, access, now);
            persist_signed_in(&workspace, &mut store, None, None, grant, now).unwrap()
        };
        wait_for_quota(&workspace, id).await;
        let view = inventory(&workspace.store.lock().unwrap(), now_ms());
        let card = &view["items"][0];
        assert_eq!(card["id"], json!(id));
        assert_eq!(card["method"], json!(method));
        assert_eq!(card["in_pool"], false);
        assert_eq!(card["models_ready"], false);
        assert!(
            workspace
                .pool
                .runtime()
                .candidate_runtime_order()
                .is_empty()
        );
        let quota = &card["quota"];
        if access == "fixture-access" {
            assert_eq!(quota["primary"]["availableBasisPoints"], 7500);
            assert_eq!(quota["secondary"]["availableBasisPoints"], 6000);
        } else {
            assert!(quota["primary"].is_null() && quota["secondary"].is_null());
            assert_eq!(quota["limitReached"], false);
            if access == "fixture-timeout" {
                assert_eq!(quota["error"]["code"], error_codes::QUOTA_TIMEOUT);
            }
            if access == "fixture-unreported" {
                assert!(quota["updatedAtMs"].is_u64());
                assert!(quota["error"].is_null());
            }
        }
        assert_eq!(
            card["state"],
            if access == "fixture-rejected" {
                "sign_in_required"
            } else {
                "connected"
            }
        );
        drop(workspace);
        let reopened = fixture_store(root.path());
        assert_eq!(inventory(&reopened, now_ms())["items"][0]["quota"], *quota);
    }
}

#[tokio::test(start_paused = true)]
async fn scoped_siwc_link_requires_current_card_and_fresh_consistent_exchange() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let now = now_ms();
    let token = |auth: serde_json::Value| {
        let claims = json!({
            "iss": "https://auth.openai.com", "email": "fixture@example.test",
            "email_verified": true, "https://api.openai.com/auth": auth
        });
        Some(format!(
            "e30.{}.fixture",
            URL_SAFE_NO_PAD.encode(claims.to_string())
        ))
    };
    let mut owner = fixture_grant(OAuthClientKind::Siwc, &store.host_id, "fixture-access", now);
    owner.credential.id = token(json!({}));
    let id = persist(&mut store, None, owner, now).unwrap();
    let target = LinkTarget {
        id,
        revision: store.active_account(id).unwrap().operating.revision,
        quota_only: true,
    };
    let host = store.host_id.clone();
    let grant = || {
        let mut excel = fixture_grant(OAuthClientKind::ExcelBps, &host, "fixture-access", now);
        excel.credential.id = token(json!({
            "chatgpt_account_id": "fixture-workspace", "chatgpt_user_id": "fixture-user"
        }));
        excel
    };
    let (accounts, next, group) = prepare_link(&store, target, grant(), now).unwrap();
    assert_eq!(group.account_ids, [id.to_string(), next.to_string()]);
    assert!(account_routes::reconcile_first_sign_in(&store, &accounts, next, now).is_none());
    let mut expired = grant();
    expired.completed -= Duration::from_secs(60);
    assert!(prepare_link(&store, target, expired, now).is_none());
    let stale = LinkTarget {
        revision: Uuid::new_v4(),
        ..target
    };
    assert!(prepare_link(&store, stale, grant(), now).is_none());
    for mismatch in [
        json!({"chatgpt_account_id": "different"}),
        json!({"chatgpt_user_id": "different"}),
    ] {
        store.accounts[0].credential.as_mut().unwrap().id = token(mismatch);
        assert!(prepare_link(&store, target, grant(), now).is_none());
    }
    assert_eq!(store.accounts.len(), 1);
    assert!(store.routes.is_empty());
    store.accounts[0].credential.as_mut().unwrap().id = token(json!({}));
    let existing = persist(&mut store, None, grant(), now).unwrap();
    let mut scope = Scope {
        link_to: Some(target),
        ..Default::default()
    };
    assert!(!scope.permits_destination(&store, &grant()));
    let saved = store.active_account(existing).unwrap();
    scope
        .candidates
        .push((existing, saved.operating.revision, saved.operating.binding));
    assert!(scope.permits_destination(&store, &grant()));
    assert_eq!(
        prepare_link(&store, target, grant(), now).unwrap().1,
        existing
    );
    store.accounts[1].operating.revision = Uuid::new_v4();
    assert!(!scope.permits_destination(&store, &grant()));
    store.accounts[1].operating.in_pool = true;
    assert!(prepare_link(&store, target, grant(), now).is_none());
    store.accounts[1].operating.in_pool = false;
    let store = Arc::new(Mutex::new(store));
    let workspace = Arc::new(Workspace {
        pool: Pool::new(store.clone())
            .unwrap()
            .with_probe_reader(fixture_quota_probe),
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    {
        let mut store = workspace.store.lock().unwrap();
        assert_eq!(
            persist_signed_in(&workspace, &mut store, None, Some(target), grant(), now),
            Some(existing)
        );
        assert!(
            persist_signed_in(&workspace, &mut store, None, Some(target), grant(), now).is_none()
        );
    }
    wait_for_quota(&workspace, existing).await;
    drop(workspace);
    let reopened = fixture_store(root.path());
    assert_eq!(reopened.accounts.len(), 2);
    assert_eq!(reopened.routes.len(), 1);
    assert!(reopened.is_selected(id));
    assert!(reopened.route_ids(id).any(|reader| reader == existing));
}

#[tokio::test(start_paused = true)]
async fn quota_sign_in_preserves_siwc_and_reauthenticates_only_the_expired_reader() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(Mutex::new(fixture_store(root.path())));
    let workspace = Arc::new(Workspace {
        pool: Pool::new(store.clone())
            .unwrap()
            .with_probe_reader(fixture_quota_probe),
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    let now = now_ms();
    let method = OAuthClientKind::ExcelBps;
    let (siwc, excel) = {
        let mut store = workspace.store.lock().unwrap();
        let mut grant = fixture_grant(OAuthClientKind::Siwc, &store.host_id, "fixture-access", now);
        grant.credential.expires_ms = Some(now + 600_000);
        let siwc = persist_signed_in(&workspace, &mut store, None, None, grant, now).unwrap();
        let anchor = store.active_account(siwc).unwrap();
        assert!(matches!(
            quota_target(&store, anchor, method, now),
            Ok(None)
        ));
        let scope = Scope {
            candidates: Vec::new(),
            binding: Binding::default(),
            removal_epoch: store.removal_epoch,
            target: None,
            link_to: Some(LinkTarget {
                id: siwc,
                revision: anchor.operating.revision,
                quota_only: true,
            }),
        };
        assert!(scope.current(&store));
        let grant = fixture_grant(method, &store.host_id, "fixture-timeout", now);
        let excel =
            persist_signed_in(&workspace, &mut store, None, scope.link_to, grant, now).unwrap();
        assert!(!scope.current(&store));
        (siwc, excel)
    };
    wait_for_quota(&workspace, excel).await;
    {
        let mut store = workspace.store.lock().unwrap();
        let anchor = store.active_account(siwc).unwrap();
        assert!(store.is_selected(siwc));
        assert!(quota_target(&store, anchor, method, now).is_err());
        let card = &inventory(&store, now)["items"][0];
        assert!(card.get("quota_sign_in_methods").is_none());
        assert_eq!(
            card["linked_quota_readers"][0]["quota"]["error"]["code"],
            error_codes::QUOTA_TIMEOUT
        );
        let later = now + 61_000;
        let reader = quota_target(&store, anchor, method, later)
            .unwrap()
            .unwrap();
        assert_eq!(reader.id, excel);
        let view = inventory(&store, later);
        assert!(
            view["items"][0]["quota_sign_in_methods"]
                .as_array()
                .unwrap()
                .contains(&json!("excel_bps"))
        );
        let scope = Scope {
            candidates: Vec::new(),
            binding: Binding::default(),
            removal_epoch: store.removal_epoch,
            target: Some((excel, reader.operating.revision)),
            link_to: Some(LinkTarget {
                id: siwc,
                revision: anchor.operating.revision,
                quota_only: true,
            }),
        };
        assert!(scope.current(&store));
        let grant = fixture_grant(method, &store.host_id, "fixture-access", later);
        assert_eq!(
            persist_signed_in(
                &workspace,
                &mut store,
                Some(excel),
                scope.link_to,
                grant,
                later,
            ),
            Some(excel)
        );
        assert!(!scope.current(&store));
        assert_eq!(store.accounts.len(), 2);
        let view = inventory(&store, later);
        let cards = view["items"].as_array().unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0]["id"], json!(siwc));
        assert_eq!(cards[0]["method"], "siwc");
    }
    wait_for_quota(&workspace, excel).await;
}

#[tokio::test]
async fn confirmed_imports_share_one_card_without_replacing_a_pool_route() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let now = now_ms();
    let host = store.host_id.clone();
    let grant = |method| fixture_grant(method, &host, "fixture-access", now);
    let [excel, siwc] = [OAuthClientKind::ExcelBps, OAuthClientKind::Siwc].map(|method| {
        let (mut accounts, id) = prepare_save(&store, None, grant(method), now).unwrap();
        let mut row = accounts.pop().unwrap();
        row.authorized_ms = None;
        row.credential = None;
        row.plan = None;
        row.operating = Default::default();
        if let Some(registration) = row.registration.as_mut() {
            registration.requires_reauthentication = true;
            registration.host_id = "urn:uuid:previous-host".into();
            registration.scopes.clear();
        }
        store.accounts.push(row);
        id
    });
    let store = Arc::new(Mutex::new(store));
    let workspace = Arc::new(Workspace {
        pool: Pool::new(store.clone())
            .unwrap()
            .with_probe_reader(fixture_quota_probe),
        store,
        work: Mutex::default(),
        proxy_vault: None,
    });
    {
        let mut store = workspace.store.lock().unwrap();
        assert!(
            inventory(&store, now)["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["state"] == "sign_in_required")
        );
        assert_eq!(
            persist_signed_in(
                &workspace,
                &mut store,
                Some(excel),
                None,
                grant(OAuthClientKind::ExcelBps),
                now
            ),
            Some(excel),
        );
        assert!(store.routes.is_empty());
        assert!(store.is_selected(excel));
        assert!(store.is_selected(siwc));
        let mut admitted = store.accounts.clone();
        let op = &mut admitted[0].operating;
        op.in_pool = true;
        op.enabled = false;
        op.models = Some(vec!["gpt-local-fixture".into()]);
        let revision = op.revision;
        workspace
            .pool
            .commit(&mut store, admitted, &[excel], true)
            .unwrap();
        let runtime = workspace.pool.runtime();
        let profile = scope_device_profile(&store, Some(siwc)).unwrap();
        assert_eq!(
            persist_signed_in(
                &workspace,
                &mut store,
                Some(siwc),
                None,
                fixture_grant(
                    OAuthClientKind::Siwc,
                    &zenith_relay_core::providers::chatgpt::AccountDeviceIdentity::new(&profile)
                        .siwc_host_id(),
                    "fixture-access",
                    now,
                ),
                now
            ),
            Some(siwc),
        );
        assert!(Arc::ptr_eq(&runtime, &workspace.pool.runtime()));
        let view = inventory(&store, now);
        let items = view["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], json!(excel));
        assert_eq!(items[0]["revision"], json!(revision));
        assert_eq!(items[0]["methods"], json!(["excel_bps", "siwc"]));
        assert_eq!(items[0]["in_pool"], true);
        assert_eq!(items[0]["enabled"], false);
        let siwc = store.active_account(siwc).unwrap();
        assert_eq!(
            siwc.registration.as_ref().unwrap().client_id,
            "oaiapp_import_fixture"
        );
        assert_eq!(siwc.state(now), "connected");
        assert!(!siwc.operating.in_pool);
    }
    drop(workspace);
    let store = fixture_store(root.path());
    assert_eq!(inventory(&store, now)["items"].as_array().unwrap().len(), 1);
    assert!(store.is_selected(excel));
    assert!(!store.is_selected(siwc));
}
