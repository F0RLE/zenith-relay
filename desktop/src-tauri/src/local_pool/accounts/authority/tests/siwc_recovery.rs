use super::*;
use crate::local_pool::accounts::oauth::{
    CodexOAuthClient, OAuthClientKind,
    siwc::{PendingSiwcRefresh, SiwcRefreshGrant, SiwcRegistration},
};
use serde_json::json;

fn initial() -> StoredCodexCredentials {
    let registration = SiwcRegistration {
        client_id: "oaiapp_synthetic".into(),
        host_id: "urn:uuid:synthetic-host".into(),
        issuer: "https://auth.openai.com".into(),
        subject: "synthetic-subject".into(),
        scopes: vec!["resource.invoke".into(), "chatgpt.tokens.use.direct".into()],
        earliest_refresh_at_ms: None,
        requires_reauthentication: false,
    };
    StoredCodexCredentials::new(
        "siwc_recovery",
        "old-access".into(),
        Some("old-refresh".into()),
        None,
        Some(10),
        1,
        1,
        None,
        Some(registration.identity_key()),
        Some(registration.subject.clone()),
        None,
        None,
        false,
    )
    .unwrap()
    .with_oauth_client_kind(OAuthClientKind::Siwc)
    .with_siwc_registration(Some(registration))
    .unwrap()
}

fn pending(before: &StoredCodexCredentials, now_ms: u64) -> PendingSiwcRefresh {
    serde_json::from_value(json!({
        "registration": before.siwc_registration(), "access_token":"rotated-access",
        "refresh_token":"rotated-refresh", "id_token":null,
        "expires_at_ms":now_ms + 3_600_000, "received_at_ms":now_ms,
    }))
    .unwrap()
}

struct Client {
    store: CredentialStore<MemorySecrets>,
    received: AtomicUsize,
    verified: AtomicUsize,
    fail: AtomicBool,
    pause: AtomicBool,
    offline: AtomicBool,
    host_unready: AtomicBool,
    queued: AtomicBool,
    admit: tokio::sync::Notify,
    awaiting_reply: AtomicBool,
    reply: tokio::sync::Notify,
    lose_response: AtomicBool,
    verifying: tokio::sync::Notify,
}

fn client(store: &CredentialStore<MemorySecrets>, lose_response: bool) -> Arc<Client> {
    Arc::new(Client {
        store: store.clone(),
        received: AtomicUsize::new(0),
        verified: AtomicUsize::new(0),
        fail: AtomicBool::new(false),
        pause: AtomicBool::new(false),
        offline: AtomicBool::new(false),
        host_unready: AtomicBool::new(false),
        queued: AtomicBool::new(false),
        admit: tokio::sync::Notify::new(),
        awaiting_reply: AtomicBool::new(false),
        reply: tokio::sync::Notify::new(),
        lose_response: AtomicBool::new(lose_response),
        verifying: tokio::sync::Notify::new(),
    })
}

impl CodexRefreshClient for Client {
    fn siwc_refresh_delay(&self) -> Option<Duration> {
        self.host_unready
            .load(Ordering::SeqCst)
            .then_some(Duration::from_secs(15))
    }

    fn refresh_siwc<'a>(
        &'a self,
        account: &'a str,
        _: &'a SiwcRegistration,
        grant: SiwcRefreshGrant<'a>,
        now_ms: u64,
    ) -> Pin<Box<dyn Future<Output = Result<PendingSiwcRefresh, TokenRefreshFailure>> + Send + 'a>>
    {
        Box::pin(async move {
            if self.queued.load(Ordering::SeqCst) {
                self.admit.notified().await;
            }
            assert_eq!(grant.claim()?, "old-refresh");
            assert!(self.store.has_token_rotation(account).unwrap());
            if self.offline.load(Ordering::SeqCst) {
                return Err(TokenRefreshFailure::before_send(
                    "siwc_refresh_connect_failed",
                ));
            }
            assert_eq!(
                self.received.fetch_add(1, Ordering::SeqCst),
                0,
                "consumed grant was resent"
            );
            if self.awaiting_reply.load(Ordering::SeqCst) {
                self.reply.notified().await;
            }
            if self.lose_response.load(Ordering::SeqCst) {
                return Err(TokenRefreshFailure::new(
                    TokenRefreshFailureKind::Transient,
                    "transport",
                )
                .with_stage(zenith_relay_core::accounts::TokenRefreshStage::ResponseRead)
                .with_request_id(Some("req_synthetic-lost-response")));
            }
            Ok(pending(&self.store.require(account).unwrap(), now_ms))
        })
    }
    fn verify_siwc_refresh<'a>(
        &'a self,
        account: &'a str,
        pending: PendingSiwcRefresh,
        now_ms: u64,
    ) -> Pin<Box<dyn Future<Output = Result<CredentialRefresh, TokenRefreshFailure>> + Send + 'a>>
    {
        Box::pin(async move {
            self.verified.fetch_add(1, Ordering::SeqCst);
            let current = self.store.require(account).unwrap();
            assert_eq!(current.access_token(), "old-access");
            assert!(
                self.store
                    .pending_siwc_rotation(&current)
                    .unwrap()
                    .is_some()
            );
            self.verifying.notify_one();
            if self.pause.load(Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
            if self.fail.load(Ordering::SeqCst) {
                return Err(TokenRefreshFailure::new(
                    TokenRefreshFailureKind::Transient,
                    "siwc_identity_verification_unavailable",
                ));
            }
            let tokens = CodexOAuthClient::new()
                .unwrap()
                .verify_pending_siwc_refresh(pending, now_ms)
                .await?;
            Ok(CredentialRefresh::from_oauth(tokens).unwrap())
        })
    }
    fn refresh<'a>(
        &'a self,
        _: &'a str,
        _: Option<&'a str>,
        _: &'a str,
        _: u64,
        _: OAuthClientKind,
    ) -> Pin<Box<dyn Future<Output = Result<CredentialRefresh, TokenRefreshFailure>> + Send + 'a>>
    {
        Box::pin(async { panic!("SIWC must not use native OAuth") })
    }
}

mod exit;

#[tokio::test]
async fn siwc_received_rotation_survives_verification_outage_and_restart() {
    exercise_recovery(false).await;
}

#[tokio::test]
async fn siwc_invalid_received_identity_requires_reauthentication_without_a_request() {
    let mut value = serde_json::to_value(pending(&initial(), 1000)).unwrap();
    value["id_token"] = json!("synthetic-invalid-jwt");
    let received = serde_json::from_value(value).unwrap();
    let error = CodexOAuthClient::new()
        .unwrap()
        .verify_pending_siwc_refresh(received, 1001)
        .await
        .unwrap_err();
    assert_eq!(
        error.kind,
        TokenRefreshFailureKind::RotationRecoveryRequired
    );
    assert_eq!(error.code, "siwc_rotation_identity_invalid");
    assert!(!format!("{error:?}").contains("synthetic-invalid-jwt"));
}

#[test]
fn siwc_received_rotation_cannot_change_registration_or_subject() {
    let store = CredentialStore::from_backend(MemorySecrets::default());
    let before = initial();
    store.save(&before).unwrap();
    let original = serde_json::to_value(pending(&before, 1000)).unwrap();
    for (field, value) in [
        ("clientId", "oaiapp_foreign"),
        ("hostId", "urn:uuid:foreign-host"),
        ("subject", "foreign-subject"),
        ("issuer", "https://foreign.invalid"),
    ] {
        let mut changed = original.clone();
        changed["registration"][field] = json!(value);
        let received = serde_json::from_value(changed).unwrap();
        assert!(
            store
                .checkpoint_pending_siwc_rotation(&before, &received)
                .is_err()
        );
        assert!(
            store
                .require("siwc_recovery")
                .unwrap()
                .matches_snapshot(&before)
        );
    }
}

#[tokio::test]
async fn siwc_received_rotation_survives_cancellation_before_verification() {
    exercise_recovery(true).await;
}

async fn exercise_recovery(cancel: bool) {
    let root = temp_root("siwc-pending");
    let backend = Arc::new(MemorySecrets::default());
    let store = CredentialStore::new(backend.clone());
    let before = initial();
    store.save(&before).unwrap();
    let client = client(&store, false);
    client.fail.store(!cancel, Ordering::SeqCst);
    client.pause.store(cancel, Ordering::SeqCst);
    let adapter = Arc::new(
        refresh_adapter_with_config(
            root.clone(),
            store.clone(),
            client.clone(),
            0,
            fast_lock_config(),
        )
        .unwrap(),
    );
    if cancel {
        let active = adapter.clone();
        let task =
            tokio::spawn(async move { active.refresh("siwc_recovery", "old-refresh", 1000).await });
        tokio::time::timeout(Duration::from_secs(5), client.verifying.notified())
            .await
            .unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
    } else {
        assert_eq!(
            adapter
                .refresh("siwc_recovery", "old-refresh", 1000)
                .await
                .unwrap_err()
                .code,
            "siwc_identity_verification_unavailable"
        );
    }
    drop(adapter);
    assert_eq!(
        store.require("siwc_recovery").unwrap().access_token(),
        "old-access"
    );
    client.fail.store(false, Ordering::SeqCst);
    client.pause.store(false, Ordering::SeqCst);
    let restarted = refresh_adapter_with_config(
        root.clone(),
        CredentialStore::new(backend),
        client.clone(),
        0,
        fast_lock_config(),
    )
    .unwrap();
    restarted
        .refresh("siwc_recovery", "old-refresh", 10_000)
        .await
        .unwrap();
    let saved = store.require("siwc_recovery").unwrap();
    assert_eq!(saved.access_token(), "rotated-access");
    assert_eq!(saved.refresh_token(), Some("rotated-refresh"));
    assert_eq!(saved.generation(), 2);
    assert_eq!(saved.expires_at_ms(), Some(3_601_000));
    assert!(store.pending_siwc_rotation(&saved).unwrap().is_none());
    assert_eq!(client.received.load(Ordering::SeqCst), 1);
    assert_eq!(client.verified.load(Ordering::SeqCst), 2);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn siwc_pending_checkpoint_is_not_authorization_and_new_login_wins() {
    let store = CredentialStore::from_backend(MemorySecrets::default());
    let before = initial();
    store.save(&before).unwrap();
    let pending = pending(&before, 1000);
    assert!(!format!("{pending:?}").contains("rotated-refresh"));
    store
        .checkpoint_pending_siwc_rotation(&before, &pending)
        .unwrap();
    assert!(store.recover_token_rotation(&before).is_err());
    let tokens = zenith_relay_core::accounts::TokenSet::new(
        "new-login",
        Some("new-login-refresh".into()),
        None,
        Some(60_000),
        2000,
        2,
    )
    .unwrap();
    let newer = before.with_token_set(&tokens).unwrap();
    store.save(&newer).unwrap();
    assert!(store.pending_siwc_rotation(&newer).unwrap().is_none());
    assert!(
        store
            .require("siwc_recovery")
            .unwrap()
            .matches_snapshot(&newer)
    );
}

#[tokio::test]
async fn siwc_renewal_window_does_not_claim_a_grant_or_increment_failure_backoff() {
    let root = temp_root("siwc-window");
    let store = CredentialStore::from_backend(MemorySecrets::default());
    let mut registration = initial().siwc_registration().unwrap().clone();
    registration.earliest_refresh_at_ms = Some(5_000);
    let before = initial()
        .with_siwc_registration(Some(registration))
        .unwrap();
    store.save(&before).unwrap();
    let client = client(&store, false);
    let adapter = refresh_adapter_with_config(
        root.clone(),
        store.clone(),
        client.clone(),
        0,
        fast_lock_config(),
    )
    .unwrap();
    for now_ms in [1_000, 2_000, 4_999] {
        let failure = adapter
            .refresh("siwc_recovery", "old-refresh", now_ms)
            .await
            .unwrap_err();
        assert_eq!(failure.kind, TokenRefreshFailureKind::Deferred);
        assert_eq!(failure.retry_at_ms, Some(5_000));
        assert!(store.recover_token_rotation(&before).unwrap().is_none());
        let current = store.require("siwc_recovery").unwrap();
        assert!(current.matches_snapshot(&before));
        assert!(!current.refresh_is_paused(now_ms));
    }
    assert_eq!(client.received.load(Ordering::SeqCst), 0);
    adapter
        .refresh("siwc_recovery", "old-refresh", 5_000)
        .await
        .unwrap();
    assert_eq!(client.received.load(Ordering::SeqCst), 1);
    assert_eq!(
        store.require("siwc_recovery").unwrap().access_token(),
        "rotated-access"
    );
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn siwc_unready_host_defers_a_new_grant_but_allows_pending_verification() {
    let root = temp_root("siwc-host-unready");
    let store = CredentialStore::from_backend(MemorySecrets::default());
    let before = initial();
    let id = before.local_account_id();
    store.save(&before).unwrap();
    let client = client(&store, false);
    client.host_unready.store(true, Ordering::SeqCst);
    let adapter = refresh_adapter_with_config(
        root.clone(),
        store.clone(),
        client.clone(),
        0,
        fast_lock_config(),
    )
    .unwrap();
    let failure = adapter.refresh(id, "old-refresh", 1_000).await.unwrap_err();
    assert_eq!(failure.kind, TokenRefreshFailureKind::Deferred);
    assert_eq!(failure.code, "siwc_refresh_host_not_ready");
    assert_eq!(client.received.load(Ordering::SeqCst), 0);
    assert!(store.recover_token_rotation(&before).unwrap().is_none());

    store
        .checkpoint_pending_siwc_rotation(&before, &pending(&before, 2_000))
        .unwrap();
    adapter.refresh(id, "old-refresh", 2_000).await.unwrap();
    assert_eq!(client.received.load(Ordering::SeqCst), 0);
    assert_eq!(client.verified.load(Ordering::SeqCst), 1);
    assert_eq!(store.require(id).unwrap().access_token(), "rotated-access");
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn siwc_checkpoint_failure_is_reported_once_after_unlocking() {
    let root = temp_root("siwc-recovery-diagnostics");
    let store = CredentialStore::from_backend(MemorySecrets::default());
    let before = initial();
    store.save(&before).unwrap();
    store.checkpoint_token_rotation(&before, None).unwrap();
    let locks = Arc::new(ObservedLocks {
        locks: ProcessAccountLocks::with_config(root.clone(), fast_lock_config()).unwrap(),
        failures: Mutex::default(),
    });
    let client = client(&store, false);
    let adapter = StoredRefreshAdapter::new(store, client.clone(), locks.clone(), 0, |_, _| true);
    let failure = adapter
        .refresh(before.local_account_id(), "old-refresh", 1_000)
        .await
        .unwrap_err();
    assert_eq!(failure.code, "siwc_rotation_outcome_unknown");
    assert_eq!(
        failure.stage,
        Some(zenith_relay_core::accounts::TokenRefreshStage::Recovery)
    );
    assert_eq!(failure.http_status, None);
    locks.assert_reported_once(&before, &failure);
    assert_eq!(client.received.load(Ordering::SeqCst), 0);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn siwc_retired_while_queued_cannot_claim_or_send() {
    let root = temp_root("siwc-retired-in-queue");
    let store = CredentialStore::from_backend(MemorySecrets::default());
    let before = initial();
    let id = before.local_account_id();
    store.save(&before).unwrap();
    let client = client(&store, false);
    client.queued.store(true, Ordering::SeqCst);
    let adapter = default_refresh_adapter(root.clone(), store.clone(), client.clone(), 0).unwrap();
    let authority = TokenAuthority::new(1).unwrap();
    authority
        .register(id, before.to_token_set().unwrap(), AccountAuthState::Active)
        .await
        .unwrap();
    let waiting = authority.prepare(id, 1_000, 0, &adapter);
    tokio::pin!(waiting);
    assert!(futures_util::poll!(&mut waiting).is_pending());
    assert!(authority.remove(id));
    client.admit.notify_one();
    assert_eq!(
        waiting.await.unwrap_err(),
        TokenAuthorityError::AccountNotFound
    );
    assert!(!store.has_token_rotation(id).unwrap());
    assert!(store.require(id).unwrap().matches_snapshot(&before));
    assert_eq!(client.received.load(Ordering::SeqCst), 0);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn siwc_cancellation_only_fences_an_exchange_that_passed_admission() {
    let root = temp_root("siwc-admission");
    let store = CredentialStore::from_backend(MemorySecrets::default());
    let before = initial();
    let id = before.local_account_id();
    store.save(&before).unwrap();
    let client = client(&store, false);
    let restart = || {
        refresh_adapter_with_config(
            root.clone(),
            store.clone(),
            client.clone(),
            0,
            fast_lock_config(),
        )
        .unwrap()
    };
    for admitted in [false, true] {
        client.queued.store(!admitted, Ordering::SeqCst);
        client.awaiting_reply.store(admitted, Ordering::SeqCst);
        let adapter = restart();
        let mut exchange = adapter.refresh(id, "old-refresh", 1_000);
        assert!(futures_util::poll!(&mut exchange).is_pending());
        drop(exchange);
        assert_eq!(store.has_token_rotation(id).unwrap(), admitted);
        assert_eq!(
            client.received.load(Ordering::SeqCst),
            usize::from(admitted)
        );
        assert!(store.require(id).unwrap().matches_snapshot(&before));
    }
    client.awaiting_reply.store(false, Ordering::SeqCst);
    let failure = restart()
        .refresh(id, "old-refresh", 2_000)
        .await
        .unwrap_err();
    assert_eq!(
        failure.kind,
        TokenRefreshFailureKind::RotationOutcomeUnknown
    );
    assert_eq!(failure.code, "siwc_rotation_outcome_unknown");
    assert_eq!(client.received.load(Ordering::SeqCst), 1);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn siwc_offline_before_send_retries_after_restart_without_a_new_login() {
    let root = temp_root("siwc-offline");
    let store = CredentialStore::from_backend(MemorySecrets::default());
    let before = initial();
    let id = before.local_account_id();
    store.save(&before).unwrap();
    let client = client(&store, false);
    client.offline.store(true, Ordering::SeqCst);
    let adapter = refresh_adapter_with_config(
        root.clone(),
        store.clone(),
        client.clone(),
        0,
        fast_lock_config(),
    )
    .unwrap();
    let metadata = Arc::new(CaptureMetadata::default());
    let persistence = credential_persistence(store.clone(), metadata.clone(), root.clone());
    let authority = TokenAuthority::new(1).unwrap();
    authority
        .register(id, before.to_token_set().unwrap(), AccountAuthState::Active)
        .await
        .unwrap();

    for (now_ms, code) in [
        (1_000, "siwc_refresh_connect_failed"),
        (2_000, "token_refresh_backoff"),
        (10_000, "siwc_refresh_connect_failed"),
    ] {
        let failure = authority
            .prepare_and_persist(id, now_ms, 0, &adapter, &persistence)
            .await
            .unwrap_err();
        assert_eq!(failure, TokenAuthorityError::RefreshFailed(code.into()));
        let current = store.require(id).unwrap();
        assert!(current.matches_siwc_grant(&before));
        assert!(store.recover_token_rotation(&current).unwrap().is_none());
        assert_eq!(
            authority
                .authorization_snapshot(id)
                .await
                .unwrap()
                .auth_state,
            AccountAuthState::Active
        );
    }
    assert!(metadata.auth_states.lock().unwrap().is_empty());
    assert_eq!(client.received.load(Ordering::SeqCst), 0);
    drop((adapter, authority));

    client.offline.store(false, Ordering::SeqCst);
    let restarted = TokenAuthority::new(1).unwrap();
    restarted
        .register(
            id,
            store.require(id).unwrap().to_token_set().unwrap(),
            AccountAuthState::Active,
        )
        .await
        .unwrap();
    let adapter = refresh_adapter_with_config(
        root.clone(),
        store.clone(),
        client.clone(),
        0,
        fast_lock_config(),
    )
    .unwrap();
    assert_eq!(
        restarted
            .prepare_and_persist(id, 12_000, 0, &adapter, &persistence)
            .await
            .unwrap_err(),
        TokenAuthorityError::RefreshFailed("token_refresh_backoff".into())
    );
    let prepared = restarted
        .prepare_and_persist(id, 25_000, 0, &adapter, &persistence)
        .await
        .unwrap();
    assert_eq!(prepared.status, PrepareStatus::Refreshed);
    let saved = store.require(id).unwrap();
    assert_eq!(saved.generation(), 2);
    assert_eq!(saved.refresh_token(), Some("rotated-refresh"));
    assert!(!saved.refresh_is_paused(25_000));
    assert!(store.recover_token_rotation(&saved).unwrap().is_none());
    assert_eq!(client.received.load(Ordering::SeqCst), 1);
    assert_eq!(client.verified.load(Ordering::SeqCst), 1);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn siwc_lost_reply_preserves_live_access_after_restart_without_resending_the_grant() {
    use zenith_relay_core::accounts::ReauthReason;
    let root = temp_root("siwc-lost-reply");
    let store = CredentialStore::from_backend(MemorySecrets::default());
    let mut before = initial();
    before.expire_access_at(10_000);
    store.save(&before).unwrap();
    let client = client(&store, true);
    let adapter = refresh_adapter_with_config(
        root.clone(),
        store.clone(),
        client.clone(),
        20_000,
        fast_lock_config(),
    )
    .unwrap();
    let metadata = Arc::new(CaptureMetadata::default());
    let persistence = credential_persistence(store.clone(), metadata.clone(), root.clone());
    let authority = TokenAuthority::new(1).unwrap();
    authority
        .register(
            "siwc_recovery",
            before.to_token_set().unwrap(),
            AccountAuthState::Active,
        )
        .await
        .unwrap();
    let prepared = authority
        .prepare_and_persist("siwc_recovery", 1_000, 20_000, &adapter, &persistence)
        .await
        .unwrap();
    assert_eq!(prepared.tokens.access_token(), "old-access");
    assert_eq!(
        metadata.auth_states.lock().unwrap().last().unwrap().1,
        AccountAuthState::DegradedAccessOnly
    );
    let restarted = TokenAuthority::new(1).unwrap();
    restarted
        .register(
            "siwc_recovery",
            before.to_token_set().unwrap(),
            AccountAuthState::DegradedAccessOnly,
        )
        .await
        .unwrap();
    for now_ms in [2_000, 9_999] {
        assert!(
            restarted
                .prepare_and_persist("siwc_recovery", now_ms, 20_000, &adapter, &persistence)
                .await
                .is_ok()
        );
    }
    assert_eq!(
        restarted
            .prepare_and_persist("siwc_recovery", 10_000, 0, &adapter, &persistence)
            .await
            .unwrap_err(),
        TokenAuthorityError::RequiresReauth(ReauthReason::TokenRotationRecoveryRequired)
    );
    assert_eq!(client.received.load(Ordering::SeqCst), 1);
    assert_eq!(client.verified.load(Ordering::SeqCst), 0);
    assert!(
        store
            .require("siwc_recovery")
            .unwrap()
            .matches_snapshot(&before)
    );
    assert!(store.recover_token_rotation(&before).is_err());
    fs::remove_dir_all(root).unwrap();
}
