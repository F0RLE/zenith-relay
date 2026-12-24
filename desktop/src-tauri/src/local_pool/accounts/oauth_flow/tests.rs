use super::super::import_session::SecretBackendError;
use super::super::oauth::CODEX_OAUTH_CALLBACK_PORTS;
use super::callback::MAX_REQUEST_HEADER_BYTES;
use super::callback::render_callback_success_html;
use super::snapshot::validate_snapshot;
use super::snapshot::{ensure_pending_directory, pending_directory};
use super::*;
use crate::local_pool::accounts::oauth::OAuthClientKind;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use url::Url;

static TEST_OAUTH_PORT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn card_profiles_survive_draft_reopen_and_explicit_method_linking() {
    let root = test_root("card-profile-reopen");
    let secrets = MemorySecrets::default();
    let manager = OAuthFlowManager::new(root.clone(), secrets.clone(), Events::default());
    let oauth = CodexOAuthClient::new().unwrap();
    let scope = |device_profile_id| SignInScope {
        target_account_id: None,
        sign_in_proxy_id: None,
        notes_account_id: None,
        route_digest: [0; 32],
        quota_owner: None,
        device_profile_id,
    };
    let draft = |device_profile_id| manager.start_scoped(&oauth, scope(device_profile_id));
    let first = draft(Some("account_reserved")).await.unwrap();
    let reopened = draft(Some("account_reserved")).await.unwrap();
    assert_eq!(first.device_profile_id.as_deref(), Some("account_reserved"));
    assert_eq!(reopened.device_profile_id, first.device_profile_id);
    let changed = draft(Some("account_other")).await.unwrap();
    assert_eq!(changed.login_id, first.login_id);
    assert_eq!(
        changed.device_profile_id.as_deref(),
        Some("account_reserved")
    );
    assert!(manager.allows_login_draft(&first.login_id).unwrap());
    manager.cancel(&first.login_id).await.unwrap();

    for scoped in [
        SignInScope {
            target_account_id: Some("account_card"),
            ..scope(None)
        },
        SignInScope {
            notes_account_id: Some("account_card"),
            quota_owner: Some("account_card"),
            ..scope(None)
        },
        SignInScope {
            target_account_id: Some("account_reader"),
            quota_owner: Some("account_card"),
            ..scope(None)
        },
    ] {
        let attempt = manager.start_scoped(&oauth, scoped).await.unwrap();
        assert!(!manager.allows_login_draft(&attempt.login_id).unwrap());
        manager.cancel(&attempt.login_id).await.unwrap();
    }

    let oauth = CodexOAuthClient::new_with_proxy_for_kind(OAuthClientKind::Siwc, None)
        .unwrap()
        .with_siwc_registration("urn:uuid:synthetic-card".into(), None)
        .unwrap();
    let linked_scope = |device_profile_id| SignInScope {
        target_account_id: None,
        sign_in_proxy_id: None,
        notes_account_id: Some("account_card"),
        route_digest: [0; 32],
        quota_owner: None,
        device_profile_id,
    };
    let linked = manager
        .start_scoped(&oauth, linked_scope(Some("account_card")))
        .await
        .unwrap();
    let reopened = manager
        .start_scoped(&oauth, linked_scope(Some("account_card")))
        .await
        .unwrap();
    assert_eq!(linked.device_profile_id.as_deref(), Some("account_card"));
    assert_eq!(reopened.device_profile_id, linked.device_profile_id);
    assert_eq!(reopened.notes_account_id.as_deref(), Some("account_card"));
    assert!(!manager.allows_login_draft(&linked.login_id).unwrap());
    manager.cancel(&linked.login_id).await.unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn partner_loopback_consumes_only_the_registered_return_and_releases_the_port() {
    use zenith_relay_core::providers::partner::{Access, Challenge, Login};
    let occupied = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = occupied.local_addr().unwrap();
    let redirect = format!("http://{address}/partner/return");
    let app = serde_json::from_value(serde_json::json!({
        "provider":"claude", "client_id":"fixture", "access":"sign_in", "redirect_uri":redirect
    }))
    .unwrap();
    let (login, challenge) = Login::start(app, Access::Desktop, "fixture", &reqwest::Client::new())
        .await
        .unwrap();
    let Challenge::Browser {
        authorization_url, ..
    } = challenge
    else {
        panic!()
    };
    let url = Url::parse(&authorization_url).unwrap();
    let state = url.query_pairs().find(|(k, _)| k == "state").unwrap().1;
    let (callback, deadline) = login.browser_callback().unwrap();
    assert!(partner_listener(callback.clone(), deadline).await.is_err());
    drop(occupied);
    let start = || partner_listener(callback.clone(), deadline);
    let mut rx = start().await.unwrap();
    assert!(start().await.is_err());
    let target = format!("/partner/return?state={state}&code=synthetic");
    let get = format!("GET {target} HTTP/1.1\r\nHost: {address}\r\n\r\n");
    for bad in [
        get.replace("127.0.0.1", "example.invalid"),
        get.replace("Host:", &format!("Host: {address}\r\nHost:")),
        get.replace("/partner/", "/other/"),
        get.replace(state.as_ref(), "foreign"),
        get.replace("code=synthetic", "code=a&code=b"),
    ] {
        let result = send_raw(&redirect, &bad).await;
        assert!(result.starts_with("HTTP/1.1 400"));
        assert!(!result.contains(state.as_ref()));
        assert!(matches!(
            rx.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
    }
    let result = send_raw(&redirect, &get).await;
    assert!(result.starts_with("HTTP/1.1 200") && result.contains("Cache-Control: no-store"));
    assert!(!result.contains("synthetic") && !result.contains(state.as_ref()));
    assert_eq!(
        rx.await.unwrap().as_str(),
        format!("http://{address}{target}")
    );
    let cancelled = start().await.unwrap();
    let _partial = TcpStream::connect(address).await.unwrap();
    drop(cancelled);
    let expired = partner_listener(callback, std::time::Instant::now())
        .await
        .unwrap();
    assert!(expired.await.is_err());
    assert!(TcpListener::bind(address).await.is_ok());
}

fn device_snapshot() -> PendingSnapshot {
    let id = Uuid::new_v4().to_string();
    serde_json::from_value(serde_json::json!({
        "version": SNAPSHOT_VERSION,
        "loginId": id,
        "callbackSecretRef": callback_secret_ref(&id),
        "authorizationUrl": "https://auth.openai.com/codex/device",
        "status": "pending",
        "pending": {
            "redirectUri": "https://auth.openai.com/deviceauth/callback",
            "state": "", "codeVerifier": "", "createdAtMs": now_ms()
        }
    }))
    .unwrap()
}

#[tokio::test]
async fn device_sign_in_cancels_the_poller_and_resumes_only_a_saved_checkpoint() {
    let root = test_root("device-checkpoint");
    let secrets = MemorySecrets::default();
    let manager = OAuthFlowManager::new(root.clone(), secrets.clone(), Events::default());
    let starting = manager.claim_device_start().unwrap();
    assert!(manager.clone().claim_device_start().is_none());
    drop(starting);
    assert!(manager.claim_device_start().is_some());
    let first = device_snapshot();
    let id = first.login_id.clone();
    let (finish, reply) = oneshot::channel::<String>();
    manager
        .start_device_poll(first, async { reply.await.ok() })
        .await
        .unwrap();
    assert_eq!(
        manager.device_status(&id).unwrap(),
        OAuthFlowStatus::Pending
    );
    assert!(manager.resume(&id).await.is_err());
    let second = device_snapshot();
    let next = second.login_id.clone();
    manager
        .start_device_poll(second, async { Some("synthetic-checkpoint".into()) })
        .await
        .unwrap();
    assert!(finish.send("late".into()).is_err());
    assert!(manager.status(&id).is_err());
    tokio::time::timeout(Duration::from_secs(5), async {
        while manager.device_status(&next).unwrap() == OAuthFlowStatus::Pending {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    manager.shutdown().await;
    let restored = OAuthFlowManager::new(root.clone(), secrets.clone(), Events::default());
    assert_eq!(
        restored.device_status(&next).unwrap(),
        OAuthFlowStatus::CallbackReceived
    );
    let file = fs::read(snapshot_path(&root, &next).unwrap()).unwrap();
    assert!(!String::from_utf8_lossy(&file).contains("synthetic-checkpoint"));
    assert!(restored.exchange_material(&next).is_err());
    restored.complete(&next).await.unwrap();
    assert!(lock(&secrets.0).is_empty());
    remove_root(&root);
}

#[tokio::test]
async fn diagnostic_events_have_closed_fields_and_stop_after_cancellation() {
    let root = test_root("safe-stage-diagnostics");
    let events = Events::default();
    let manager = OAuthFlowManager::new(root.clone(), MemorySecrets::default(), events.clone());
    let oauth = CodexOAuthClient::new_with_proxy_for_kind(OAuthClientKind::ExcelBps, None).unwrap();
    let start = manager.start_for_account(&oauth, None, None).await.unwrap();
    let mut progress = OAuthFlowProgress::new();
    manager.advance_diagnostic(
        &start.login_id,
        &mut progress,
        OAuthFlowStage::TokenExchange,
    );
    tokio::time::sleep(Duration::from_millis(2)).await;
    manager.report_diagnostic(
        &start.login_id,
        progress.diagnostic(Some(OAuthFlowFailureReason::TokenExchangeFailed)),
    );
    let event = lock(&events.0).last().unwrap().clone();
    assert_eq!(event.status, OAuthFlowStatus::Pending);
    assert!(event.diagnostic.as_ref().unwrap().elapsed_ms >= 2);
    let encoded = serde_json::to_value(&event).unwrap();
    assert_eq!(encoded["diagnostic"]["stage"], "token_exchange");
    assert_eq!(encoded["diagnostic"]["reason"], "token_exchange_failed");
    assert_eq!(encoded.as_object().unwrap().len(), 3);
    assert_eq!(encoded["diagnostic"].as_object().unwrap().len(), 3);
    manager.cancel(&start.login_id).await.unwrap();
    let event_count = lock(&events.0).len();
    manager.report_diagnostic(&start.login_id, progress.diagnostic(None));
    assert_eq!(lock(&events.0).len(), event_count);
    remove_root(&root);
}

#[tokio::test]
async fn route_notes_context_is_not_a_reauthentication_target_and_survives_resume() {
    let root = test_root("route-notes-context");
    let manager = OAuthFlowManager::new(root.clone(), MemorySecrets::default(), Events::default());
    let oauth = CodexOAuthClient::new_with_proxy_for_kind(
        super::super::oauth::OAuthClientKind::ExcelBps,
        None,
    )
    .unwrap();
    let first = manager
        .start_for_account_on_route(&oauth, None, None, Some("source_one"), [1; 32])
        .await
        .unwrap();
    assert_eq!(first.notes_account_id.as_deref(), Some("source_one"));
    assert!(first.target_account_id.is_none());
    let same = manager
        .start_for_account_on_route(&oauth, None, None, Some("source_one"), [1; 32])
        .await
        .unwrap();
    assert_eq!(first.login_id, same.login_id);
    let other = manager
        .start_for_account_on_route(&oauth, None, None, Some("source_two"), [2; 32])
        .await
        .unwrap();
    let ordinary = manager.start_for_account(&oauth, None, None).await.unwrap();
    assert_ne!(first.login_id, other.login_id);
    assert_ne!(first.login_id, ordinary.login_id);
    let resumed = manager.resume(&first.login_id).await.unwrap();
    assert_eq!(resumed.notes_account_id, first.notes_account_id);
    assert!(resumed.target_account_id.is_none());
    assert_eq!(
        manager.sign_in_route(&first.login_id).unwrap().1,
        Some([1; 32])
    );
    assert!(
        !serde_json::to_string(&resumed)
            .unwrap()
            .contains("signInRouteDigest")
    );
    let mut snapshot = read_snapshot(&root, &first.login_id).unwrap();
    snapshot.target_account_id = Some("foreign_target".into());
    assert!(validate_snapshot(&snapshot, &first.login_id).is_err());
    snapshot.target_account_id = None;
    snapshot.notes_account_id = Some(" ".into());
    assert!(validate_snapshot(&snapshot, &first.login_id).is_err());
    let changed = manager
        .start_for_account_on_route(&oauth, None, None, Some("source_one"), [3; 32])
        .await
        .unwrap();
    assert_ne!(first.login_id, changed.login_id);
    assert!(manager.status(&first.login_id).is_err());
    for started in [changed, other, ordinary] {
        manager.cancel(&started.login_id).await.unwrap();
    }
    remove_root(&root);
}

#[derive(Clone, Default)]
struct MemorySecrets(Arc<Mutex<BTreeMap<String, String>>>);

impl SecretBackend for MemorySecrets {
    fn save(&self, secret_ref: &str, secret_value: &str) -> Result<(), SecretBackendError> {
        lock(&self.0).insert(secret_ref.to_string(), secret_value.to_string());
        Ok(())
    }

    fn load(&self, secret_ref: &str) -> Result<Option<String>, SecretBackendError> {
        Ok(lock(&self.0).get(secret_ref).cloned())
    }

    fn delete(&self, secret_ref: &str) -> Result<(), SecretBackendError> {
        lock(&self.0).remove(secret_ref);
        Ok(())
    }
}

impl MemorySecrets {
    fn contains(&self, secret_ref: &str) -> bool {
        lock(&self.0).contains_key(secret_ref)
    }
}

#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<OAuthFlowEvent>>>);

impl OAuthFlowEventSink for Events {
    fn emit(&self, event: OAuthFlowEvent) {
        lock(&self.0).push(event);
    }
}

impl Events {
    fn has(&self, login_id: &str, status: OAuthFlowStatus) -> bool {
        lock(&self.0)
            .iter()
            .any(|event| event.login_id == login_id && event.status == status)
    }
}

#[tokio::test]
async fn loopback_callback_validates_state_and_stores_only_secret_material() {
    let _port_guard = TEST_OAUTH_PORT_LOCK.lock().await;
    let root = test_root("callback-success");
    let secrets = MemorySecrets::default();
    let events = Events::default();
    let manager = OAuthFlowManager::new(root.clone(), secrets.clone(), events.clone());
    let start = manager
        .start_for_account(&CodexOAuthClient::new().unwrap(), None, None)
        .await
        .unwrap();
    assert!(
        CODEX_OAUTH_CALLBACK_PORTS
            .contains(&Url::parse(&start.redirect_uri).unwrap().port().unwrap())
    );
    let callback = callback_url_for(&start, "authorization-code", None);

    let response = send_callback(&start.redirect_uri, &request_target(&callback)).await;
    assert!(response.starts_with("HTTP/1.1 200"));
    assert!(response.contains("Content-Type: text/html; charset=utf-8"));
    assert!(response.contains("text-align:center"));
    assert!(response.contains("You can close this window now."));
    assert!(response.contains("user-select:none"));
    assert!(response.contains("-webkit-user-select:none"));
    assert!(!response.contains("<button"));
    assert!(!response.contains("<script"));
    assert!(!response.contains("authorization-code"));
    wait_until(|| events.has(&start.login_id, OAuthFlowStatus::CallbackReceived)).await;
    assert!(secrets.contains(&callback_secret_ref(&start.login_id)));
    let material = manager.exchange_material(&start.login_id).unwrap();
    assert!(!format!("{material:?}").contains("authorization-code"));
    let (pending, callback) = material.into_parts();
    assert_eq!(pending.redirect_uri(), start.redirect_uri);
    assert!(!format!("{pending:?} {callback:?}").contains("authorization-code"));
    let bytes = fs::read(snapshot_path(&root, &start.login_id).unwrap()).unwrap();
    let snapshot = String::from_utf8_lossy(&bytes);
    assert!(!snapshot.contains("codeVerifier"));
    assert!(!snapshot.contains("authorizationUrl"));
    assert!(!snapshot.contains("state="));
    assert!(!snapshot.contains("authorization-code"));
    assert!(!snapshot.contains("access-token"));
    assert!(!format!("{manager:?} {start:?}").contains("authorization-code"));
    manager.complete(&start.login_id).await.unwrap();
    remove_root(&root);
}

#[tokio::test]
async fn codex_loopback_uses_only_the_matching_proxied_window_navigation() {
    let _port_guard = TEST_OAUTH_PORT_LOCK.lock().await;
    let root = test_root("callback-proxy-hint");
    let manager = OAuthFlowManager::new(root.clone(), MemorySecrets::default(), Events::default());
    let oauth = CodexOAuthClient::new().unwrap();
    for observed_code in ["synthetic-browser", "synthetic-accepted"] {
        let start = manager.start_for_account(&oauth, None, None).await.unwrap();
        let hint = AccountProxyHint::LastSignIn {
            country_code: Some("DE".into()),
        };
        let observed = callback_url_for(&start, observed_code, None);
        manager.observe_window_callback(&start.login_id, observed.as_str(), hint.clone());
        let callback = callback_url_for(&start, "synthetic-accepted", None);
        let response = send_callback(&start.redirect_uri, &request_target(&callback)).await;
        assert!(response.starts_with("HTTP/1.1 200"));
        assert_eq!(
            manager.callback_proxy_hint(&start.login_id).unwrap(),
            (observed == callback).then_some(hint)
        );
        assert!(lock(&manager.inner.window_callback).is_none());
        manager.complete(&start.login_id).await.unwrap();
    }
    remove_root(&root);
}

#[test]
fn callback_success_page_has_an_independent_english_fallback() {
    let html = render_callback_success_html(None);
    assert!(html.contains("You can close this window now."));
    assert!(html.contains("lang=\"en\" dir=\"ltr\""));
}

#[test]
fn callback_success_page_escapes_copy_without_replacing_translation_content() {
    use crate::platform::localization::{NativeMessages, Presentation};
    let presentation = Presentation {
        language: "ar".into(),
        direction: "rtl",
        messages: NativeMessages {
            open: "Open".into(),
            quit: "Quit".into(),
            start_pool: "Start".into(),
            stop_pool: "Stop".into(),
            pool_running: "Running".into(),
            pool_stopped: "Stopped".into(),
            sign_in: "Sign in".into(),
            connected: "You can close this window now. <script>\"&'".into(),
            close_window: "Account connected & ready".into(),
        },
    };
    let html = render_callback_success_html(Some(&presentation));
    assert!(html.contains("lang=\"ar\" dir=\"rtl\""));
    assert!(
        html.contains("<h1>You can close this window now. &lt;script&gt;&quot;&amp;&#39;</h1>")
    );
    assert!(html.contains("<p>Account connected &amp; ready</p>"));
    assert!(!html.contains("<script>"));
}

#[tokio::test]
async fn siwc_start_resume_and_loopback_callback_preserve_the_issuing_client() {
    let root = test_root("siwc-callback");
    let secrets = MemorySecrets::default();
    let events = Events::default();
    let oauth = CodexOAuthClient::new_with_proxy_for_kind(OAuthClientKind::Siwc, None)
        .unwrap()
        .with_siwc_registration("urn:uuid:synthetic-flow-host".into(), None)
        .unwrap();
    let first = OAuthFlowManager::new(root.clone(), secrets.clone(), events.clone());
    let start = first.start_for_account(&oauth, None, None).await.unwrap();
    assert_eq!(start.client_kind, OAuthClientKind::Siwc);
    assert_eq!(
        Url::parse(&start.redirect_uri).unwrap().host_str(),
        Some("127.0.0.1")
    );
    assert_eq!(
        first
            .start_for_account(&oauth, None, None)
            .await
            .unwrap()
            .login_id,
        start.login_id
    );
    first.shutdown().await;

    let second = OAuthFlowManager::new(root.clone(), secrets.clone(), events.clone());
    let resumed = second.resume(&start.login_id).await.unwrap();
    assert_eq!(resumed.redirect_uri, start.redirect_uri);
    let mut callback = callback_url_for(&resumed, "synthetic-siwc-code", None);
    callback
        .query_pairs_mut()
        .append_pair("client_id", "oaiapp_synthetic_flow");
    let mut foreign_host = callback.clone();
    foreign_host.set_host(Some("localhost")).unwrap();
    assert_eq!(
        second
            .submit_window_callback(&start.login_id, foreign_host.as_str(), None)
            .await
            .unwrap_err()
            .code,
        OAuthFlowErrorCode::CallbackInvalid
    );
    let redirect = Url::parse(&resumed.redirect_uri).unwrap();
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        request_target(&callback),
        redirect.port().unwrap()
    );
    let response = send_raw(&resumed.redirect_uri, &request).await;
    assert!(response.starts_with("HTTP/1.1 200"));
    wait_until(|| events.has(&start.login_id, OAuthFlowStatus::CallbackReceived)).await;
    assert!(secrets.contains(&callback_secret_ref(&start.login_id)));
    let (pending, _) = second
        .exchange_material(&start.login_id)
        .unwrap()
        .into_parts();
    assert_eq!(pending.client_kind(), OAuthClientKind::Siwc);
    second.complete(&start.login_id).await.unwrap();
    assert!(!secrets.contains(&callback_secret_ref(&start.login_id)));
    remove_root(&root);
}

#[tokio::test]
async fn siwc_webview_callback_keeps_state_validation_and_cancellation_fences() {
    let root = test_root("siwc-webview-callback");
    let secrets = MemorySecrets::default();
    let events = Events::default();
    let oauth = CodexOAuthClient::new_with_proxy_for_kind(OAuthClientKind::Siwc, None)
        .unwrap()
        .with_siwc_registration("urn:uuid:synthetic-webview-host".into(), None)
        .unwrap();
    let manager = OAuthFlowManager::new(root.clone(), secrets.clone(), events.clone());
    for cancel in [false, true] {
        let start = manager.start_for_account(&oauth, None, None).await.unwrap();
        let wrong_state = callback_url_for(&start, "synthetic-code", Some("wrong-state"));
        assert_eq!(
            manager
                .submit_window_callback(&start.login_id, wrong_state.as_str(), None)
                .await
                .unwrap_err()
                .code,
            OAuthFlowErrorCode::CallbackInvalid
        );
        assert!(!secrets.contains(&callback_secret_ref(&start.login_id)));
        let mut callback = callback_url_for(&start, "synthetic-code", None);
        callback
            .query_pairs_mut()
            .append_pair("client_id", "oaiapp_synthetic_webview");
        if cancel {
            manager.cancel(&start.login_id).await.unwrap();
            assert!(
                manager
                    .submit_window_callback(&start.login_id, callback.as_str(), None)
                    .await
                    .is_err()
            );
            assert!(!secrets.contains(&callback_secret_ref(&start.login_id)));
        } else {
            manager
                .submit_window_callback(&start.login_id, callback.as_str(), None)
                .await
                .unwrap();
            assert!(events.has(&start.login_id, OAuthFlowStatus::CallbackReceived));
            let (pending, _) = manager
                .exchange_material(&start.login_id)
                .unwrap()
                .into_parts();
            assert_eq!(pending.client_kind(), OAuthClientKind::Siwc);
            assert!(
                manager
                    .submit_window_callback(&start.login_id, callback.as_str(), None)
                    .await
                    .is_err()
            );
            manager.complete(&start.login_id).await.unwrap();
        }
        assert!(!secrets.contains(&callback_secret_ref(&start.login_id)));
    }
    remove_root(&root);
}

#[tokio::test]
async fn state_mismatch_is_rejected_and_listener_remains_cancelable() {
    let _port_guard = TEST_OAUTH_PORT_LOCK.lock().await;
    let root = test_root("state-mismatch");
    let secrets = MemorySecrets::default();
    let events = Events::default();
    let manager = OAuthFlowManager::new(root.clone(), secrets.clone(), events.clone());
    let start = manager
        .start_for_account(&CodexOAuthClient::new().unwrap(), None, None)
        .await
        .unwrap();
    let callback = callback_url_for(&start, "authorization-code", Some("wrong-state"));

    let response = send_callback(&start.redirect_uri, &request_target(&callback)).await;
    assert!(response.starts_with("HTTP/1.1 400"));
    wait_until(|| events.has(&start.login_id, OAuthFlowStatus::CallbackRejected)).await;
    assert!(!secrets.contains(&callback_secret_ref(&start.login_id)));
    assert_eq!(
        manager.status(&start.login_id).unwrap().status,
        OAuthFlowStatus::Pending
    );
    manager.cancel(&start.login_id).await.unwrap();
    remove_root(&root);
}

#[tokio::test]
async fn manual_callback_and_restart_resume_use_the_known_pending_session() {
    let _port_guard = TEST_OAUTH_PORT_LOCK.lock().await;
    let root = test_root("manual-restart");
    let secrets = MemorySecrets::default();
    let first_events = Events::default();
    let first = OAuthFlowManager::new(root.clone(), secrets.clone(), first_events);
    let start = first
        .start_for_account(&CodexOAuthClient::new().unwrap(), None, None)
        .await
        .unwrap();
    first.shutdown().await;

    let second_events = Events::default();
    let second = OAuthFlowManager::new(root.clone(), secrets.clone(), second_events.clone());
    let resumed = second.resume(&start.login_id).await.unwrap();
    assert_eq!(resumed.redirect_uri, start.redirect_uri);
    let callback = callback_url_for(&resumed, "manual-code", None);
    second
        .submit_window_callback(&resumed.login_id, callback.as_str(), None)
        .await
        .unwrap();
    assert_eq!(
        second.status(&resumed.login_id).unwrap().status,
        OAuthFlowStatus::CallbackReceived
    );
    assert!(second_events.has(&resumed.login_id, OAuthFlowStatus::CallbackReceived));
    second.complete(&resumed.login_id).await.unwrap();
    remove_root(&root);
}

#[tokio::test]
async fn targeted_reauth_survives_oauth_flow_resume() {
    let _port_guard = TEST_OAUTH_PORT_LOCK.lock().await;
    let root = test_root("targeted-reauth");
    let manager = OAuthFlowManager::new(root.clone(), MemorySecrets::default(), Events::default());
    let start = manager
        .start_for_account(
            &CodexOAuthClient::new().unwrap(),
            Some("account_local"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(start.target_account_id.as_deref(), Some("account_local"));
    manager.shutdown().await;

    let resumed = manager.resume(&start.login_id).await.unwrap();
    assert_eq!(resumed.target_account_id.as_deref(), Some("account_local"));
    manager.cancel(&start.login_id).await.unwrap();
    remove_root(&root);
}

#[tokio::test]
async fn cancel_removes_snapshot_and_releases_callback_port() {
    let _port_guard = TEST_OAUTH_PORT_LOCK.lock().await;
    let root = test_root("cancel");
    let manager = OAuthFlowManager::new(root.clone(), MemorySecrets::default(), Events::default());
    let start = manager
        .start_for_account(&CodexOAuthClient::new().unwrap(), None, None)
        .await
        .unwrap();
    let port = Url::parse(&start.redirect_uri).unwrap().port().unwrap();
    manager.cancel(&start.login_id).await.unwrap();

    assert!(!snapshot_path(&root, &start.login_id).unwrap().exists());
    let rebound = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    drop(rebound);
    remove_root(&root);
}

#[tokio::test]
async fn traversal_oversized_requests_and_corrupt_snapshots_fail_safely() {
    let _port_guard = TEST_OAUTH_PORT_LOCK.lock().await;
    let root = test_root("unsafe");
    let manager = OAuthFlowManager::new(root.clone(), MemorySecrets::default(), Events::default());
    assert_eq!(
        manager.resume("../oauth.json").await.unwrap_err().code,
        OAuthFlowErrorCode::InvalidLoginId
    );

    let start = manager
        .start_for_account(&CodexOAuthClient::new().unwrap(), None, None)
        .await
        .unwrap();
    let oversized = format!(
        "GET /auth/callback?{} HTTP/1.1\r\nHost: localhost\r\n\r\n",
        "x".repeat(MAX_REQUEST_HEADER_BYTES)
    );
    let response = send_raw(&start.redirect_uri, &oversized).await;
    assert!(response.starts_with("HTTP/1.1 413"));
    assert_eq!(
        manager.status(&start.login_id).unwrap().status,
        OAuthFlowStatus::Pending
    );
    manager.cancel(&start.login_id).await.unwrap();

    let corrupt_id = Uuid::new_v4().hyphenated().to_string();
    ensure_pending_directory(&pending_directory(&root)).unwrap();
    fs::write(
        snapshot_path(&root, &corrupt_id).unwrap(),
        r#"{"version":1,"authorizationCode":"raw-code"}"#,
    )
    .unwrap();
    let error = manager.resume(&corrupt_id).await.unwrap_err();
    assert_eq!(error.code, OAuthFlowErrorCode::RecoveryRequired);
    assert!(!format!("{error:?} {error}").contains("raw-code"));
    remove_root(&root);
}

#[test]
fn persisted_authorization_url_is_strictly_validated() {
    let login_id = Uuid::new_v4().hyphenated().to_string();
    let oauth_start = CodexOAuthClient::new()
        .unwrap()
        .begin(1455, 10_000)
        .unwrap();
    let authorization_url = oauth_start.authorization_url().to_string();
    let pending = oauth_start.into_pending();
    let snapshot = PendingSnapshot {
        version: SNAPSHOT_VERSION,
        login_id: login_id.clone(),
        authorization_url,
        callback_secret_ref: callback_secret_ref(&login_id),
        status: OAuthFlowStatus::Pending,
        exchange_started: false,
        target_account_id: None,
        notes_account_id: None,
        device_profile_id: None,
        sign_in_proxy_id: None,
        sign_in_route_digest: None,
        quota_owner: None,
        callback_proxy_hint: None,
        pending,
    };
    validate_snapshot(&snapshot, &login_id).unwrap();
    let root = test_root("authenticated-snapshot");
    write_snapshot(&root, &snapshot).unwrap();
    let path = snapshot_path(&root, &login_id).unwrap();
    assert_eq!(
        read_snapshot(&root, &login_id).unwrap().authorization_url,
        snapshot.authorization_url
    );
    let mut bytes = fs::read(&path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&path, bytes).unwrap();
    assert!(read_snapshot(&root, &login_id).is_err());
    let plaintext = serde_json::to_vec(&snapshot).unwrap();
    fs::write(&path, &plaintext).unwrap();
    assert!(read_snapshot(&root, &login_id).is_err());
    fs::write(path.with_extension("json"), plaintext).unwrap();
    retire_legacy(&root).unwrap();
    assert!(!path.with_extension("json").exists());
    assert!(path.exists());
    remove_root(&root);
    let mut bad_proxy = snapshot.clone();
    bad_proxy.sign_in_proxy_id = Some("not a proxy".to_string());
    assert_eq!(
        validate_snapshot(&bad_proxy, &login_id).unwrap_err().code,
        OAuthFlowErrorCode::RecoveryRequired
    );

    let authorization = Url::parse(&snapshot.authorization_url).unwrap();
    let mut wrong_host = authorization.clone();
    wrong_host.set_host(Some("attacker.invalid")).unwrap();
    let mut credentials = authorization.clone();
    credentials.set_username("user").unwrap();
    credentials.set_password(Some("pass")).unwrap();
    let mut fragment = authorization.clone();
    fragment.set_fragment(Some("callback"));
    let mut sensitive = authorization.clone();
    sensitive
        .query_pairs_mut()
        .append_pair("access_token", "secret");
    let mut wrong_redirect = authorization.clone();
    wrong_redirect.set_query(None);
    for (key, value) in authorization.query_pairs() {
        wrong_redirect.query_pairs_mut().append_pair(
            &key,
            if key == "redirect_uri" {
                "http://localhost:9999/auth/callback"
            } else {
                &value
            },
        );
    }
    let mut duplicate_redirect = authorization;
    duplicate_redirect
        .query_pairs_mut()
        .append_pair("redirect_uri", snapshot.pending.redirect_uri());

    for authorization_url in [
        wrong_host,
        credentials,
        fragment,
        sensitive,
        wrong_redirect,
        duplicate_redirect,
    ] {
        let mut tampered = snapshot.clone();
        tampered.authorization_url = authorization_url.to_string();
        assert_eq!(
            validate_snapshot(&tampered, &login_id).unwrap_err().code,
            OAuthFlowErrorCode::RecoveryRequired
        );
    }
}

#[tokio::test]
async fn exchange_material_requires_received_callback_and_redacts_all_secrets() {
    let _port_guard = TEST_OAUTH_PORT_LOCK.lock().await;
    let root = test_root("exchange-material");
    let manager = OAuthFlowManager::new(root.clone(), MemorySecrets::default(), Events::default());
    let start = manager
        .start_for_account(&CodexOAuthClient::new().unwrap(), None, None)
        .await
        .unwrap();
    assert_eq!(
        manager.exchange_material(&start.login_id).unwrap_err().code,
        OAuthFlowErrorCode::SecretMissing
    );
    let callback = callback_url_for(&start, "exchange-secret", None);
    manager
        .submit_window_callback(&start.login_id, callback.as_str(), None)
        .await
        .unwrap();

    let material = manager.exchange_material(&start.login_id).unwrap();
    assert_eq!(
        format!("{material:?}"),
        "OAuthExchangeMaterial { pending: \"[redacted]\", callback: \"[redacted]\" }"
    );
    let (pending, callback) = material.into_parts();
    assert_eq!(pending.redirect_uri(), start.redirect_uri);
    assert!(!format!("{pending:?} {callback:?}").contains("exchange-secret"));

    manager.complete(&start.login_id).await.unwrap();
    remove_root(&root);
}

#[tokio::test]
async fn changing_the_proxy_retires_the_previous_login_and_callback() {
    let _port_guard = TEST_OAUTH_PORT_LOCK.lock().await;
    let root = test_root("sign-in-proxy");
    let manager = OAuthFlowManager::new(root.clone(), MemorySecrets::default(), Events::default());
    let oauth = CodexOAuthClient::new().unwrap();
    let start = manager
        .start_for_account_on_route(&oauth, None, Some("proxy_one"), None, [1; 32])
        .await
        .unwrap();
    assert_eq!(
        manager.sign_in_route(&start.login_id).unwrap(),
        (Some("proxy_one".into()), Some([1; 32]))
    );

    let again = manager
        .start_for_account_on_route(&oauth, None, Some("proxy_two"), None, [2; 32])
        .await
        .unwrap();
    assert_ne!(again.login_id, start.login_id);
    assert!(manager.status(&start.login_id).is_err());
    assert_eq!(
        manager.sign_in_route(&again.login_id).unwrap(),
        (Some("proxy_two".into()), Some([2; 32]))
    );

    let callback = callback_url_for(&again, "proxy-code", None);
    manager
        .submit_window_callback(&again.login_id, callback.as_str(), None)
        .await
        .unwrap();
    let locked = manager
        .start_for_account_on_route(&oauth, None, Some("proxy_three"), None, [3; 32])
        .await
        .unwrap();
    assert_ne!(locked.login_id, again.login_id);
    assert_eq!(locked.status, OAuthFlowStatus::Pending);
    assert!(manager.status(&again.login_id).is_err());
    assert_eq!(
        manager.sign_in_route(&locked.login_id).unwrap(),
        (Some("proxy_three".into()), Some([3; 32]))
    );

    manager.cancel(&locked.login_id).await.unwrap();
    remove_root(&root);
}

fn callback_url_for(start: &OAuthFlowStart, code: &str, state_override: Option<&str>) -> Url {
    let authorization = Url::parse(&start.authorization_url).unwrap();
    let state = state_override
        .map(str::to_string)
        .or_else(|| {
            authorization
                .query_pairs()
                .find_map(|(key, value)| (key == "state").then(|| value.into_owned()))
        })
        .unwrap();
    let mut callback = Url::parse(&start.redirect_uri).unwrap();
    callback
        .query_pairs_mut()
        .append_pair("code", code)
        .append_pair("state", &state);
    callback
}

fn request_target(url: &Url) -> String {
    url.query().map_or_else(
        || url.path().to_string(),
        |query| format!("{}?{query}", url.path()),
    )
}

async fn send_callback(redirect_uri: &str, path_and_query: &str) -> String {
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        path_and_query
    );
    send_raw(redirect_uri, &request).await
}

async fn send_raw(redirect_uri: &str, request: &str) -> String {
    let port = Url::parse(redirect_uri).unwrap().port().unwrap();
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    String::from_utf8(response).unwrap()
}

async fn wait_until(condition: impl Fn() -> bool) {
    for _ in 0..100 {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("condition was not reached");
}

fn test_root(label: &str) -> PathBuf {
    crate::files::test_temp_root(&format!("oauth-flow-{label}"))
}

fn remove_root(root: &Path) {
    let _ = fs::remove_dir_all(root);
}
