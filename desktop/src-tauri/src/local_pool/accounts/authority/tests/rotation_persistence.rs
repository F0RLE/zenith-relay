use super::*;
use crate::local_pool::accounts::oauth::OAuthClientKind;
use zenith_relay_core::accounts::{ReauthReason, TokenRefreshStage, TokenSet};

struct BpsExchangeFailure {
    calls: AtomicUsize,
    failure: TokenRefreshFailure,
}

impl CodexRefreshClient for BpsExchangeFailure {
    fn refresh<'a>(
        &'a self,
        _: &'a str,
        _: Option<&'a str>,
        _: &'a str,
        _: u64,
        kind: OAuthClientKind,
    ) -> Pin<Box<dyn Future<Output = Result<CredentialRefresh, TokenRefreshFailure>> + Send + 'a>>
    {
        Box::pin(async move {
            assert_eq!(kind, OAuthClientKind::ExcelBps);
            assert_eq!(self.calls.fetch_add(1, Ordering::SeqCst), 0);
            Err(self.failure.clone())
        })
    }
}

#[tokio::test]
async fn bps_lost_reply_blocks_refresh_replay_across_restart_without_extending_access() {
    let root = temp_root("bps-lost-reply");
    let store = CredentialStore::from_backend(MemorySecrets::default());
    let mut before = expired_credentials().with_oauth_client_kind(OAuthClientKind::ExcelBps);
    before.expire_access_at(60_000);
    store.save(&before).unwrap();
    let id = before.local_account_id();
    let client = Arc::new(BpsExchangeFailure {
        calls: AtomicUsize::new(0),
        failure: TokenRefreshFailure::new(TokenRefreshFailureKind::Transient, "transport")
            .with_stage(TokenRefreshStage::Transport),
    });
    let metadata = Arc::new(CaptureMetadata::default());
    let persistence = credential_persistence(store.clone(), metadata.clone(), root.clone());
    for at in [1_000, 30_000, 60_000] {
        // Even a stale Active snapshot must rediscover the durable fence.
        let authority = TokenAuthority::new(1).unwrap();
        let current = store.require(id).unwrap();
        assert!(current.matches_snapshot(&before));
        authority
            .register(
                id,
                current.to_token_set().unwrap(),
                AccountAuthState::Active,
            )
            .await
            .unwrap();
        let adapter =
            default_refresh_adapter(root.clone(), store.clone(), client.clone(), 90_000).unwrap();
        let result = authority
            .prepare_and_persist(id, at, 90_000, &adapter, &persistence)
            .await;
        if at < 60_000 {
            assert_eq!(result.unwrap().tokens.expires_at_ms(), Some(60_000));
            assert_eq!(
                metadata.auth_states.lock().unwrap().last().unwrap().1,
                AccountAuthState::DegradedAccessOnly
            );
        } else {
            assert_eq!(
                result.unwrap_err(),
                TokenAuthorityError::RequiresReauth(ReauthReason::TokenRotationRecoveryRequired)
            );
        }
    }
    assert_eq!(client.calls.load(Ordering::SeqCst), 1);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn bps_bearer_rejection_cannot_reactivate_an_unresolved_grant() {
    let root = temp_root("bps-lost-reply-unauthorized");
    let store = CredentialStore::from_backend(MemorySecrets::default());
    let mut before = expired_credentials().with_oauth_client_kind(OAuthClientKind::ExcelBps);
    before.expire_access_at(60_000);
    let id = before.local_account_id();
    store.save(&before).unwrap();
    store.checkpoint_token_rotation(&before, None).unwrap();
    let persistence = credential_persistence(
        store.clone(),
        Arc::new(CaptureMetadata::default()),
        root.clone(),
    );
    let authority = TokenAuthority::new(1).unwrap();
    authority
        .register(
            id,
            before.to_token_set().unwrap(),
            AccountAuthState::DegradedAccessOnly,
        )
        .await
        .unwrap();
    authority
        .invalidate_access_and_persist(id, 2_000, &persistence)
        .await
        .unwrap();
    drop(authority);
    let rejected = store.require(id).unwrap();
    assert_eq!(rejected.expires_at_ms(), Some(2_000));
    assert_eq!(rejected.generation(), before.generation() + 1);
    let client = Arc::new(RetryRefresh {
        calls: AtomicUsize::new(0),
        failure_kind: TokenRefreshFailureKind::InvalidatedRefreshToken,
    });
    let adapter = default_refresh_adapter(root.clone(), store.clone(), client.clone(), 0).unwrap();
    let failure = adapter.refresh(id, "ignored", 3_000).await.unwrap_err();
    assert_eq!(
        failure.kind,
        TokenRefreshFailureKind::RotationOutcomeUnknown
    );
    assert_eq!(failure.stage, Some(TokenRefreshStage::Recovery));
    assert_eq!(client.calls.load(Ordering::SeqCst), 0);

    let login = TokenSet::new(
        "fresh-access",
        Some("fresh-refresh".into()),
        None,
        Some(90_000),
        4_000,
        rejected.generation() + 1,
    )
    .unwrap();
    store
        .save(&rejected.with_token_set(&login).unwrap())
        .unwrap();
    adapter.refresh(id, "ignored", 5_000).await.unwrap();
    assert!(!store.has_token_rotation(id).unwrap());
    assert_eq!(client.calls.load(Ordering::SeqCst), 0);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn late_bps_rejection_preserves_the_winning_rotation_even_before_primary_write() {
    for primary_written in [false, true] {
        let root = temp_root("bps-late-rejection");
        let store = CredentialStore::from_backend(MemorySecrets::default());
        let before = expired_credentials().with_oauth_client_kind(OAuthClientKind::ExcelBps);
        let id = before.local_account_id();
        let replacement = TokenSet::new(
            "rotated-access",
            Some("rotated-refresh".into()),
            None,
            Some(60_000),
            1_000,
            before.generation() + 1,
        )
        .unwrap();
        let after = before.with_token_set(&replacement).unwrap();
        store
            .save(if primary_written { &after } else { &before })
            .unwrap();
        if !primary_written {
            store
                .checkpoint_token_rotation(&before, Some(&after))
                .unwrap();
        }
        let persistence = credential_persistence(
            store.clone(),
            Arc::new(CaptureMetadata::default()),
            root.clone(),
        );
        let stale = TokenAuthority::new(1).unwrap();
        stale
            .register(id, before.to_token_set().unwrap(), AccountAuthState::Active)
            .await
            .unwrap();
        stale
            .invalidate_access_and_persist(id, 2_000, &persistence)
            .await
            .unwrap();
        assert!(store.require(id).unwrap().matches_snapshot(&after));
        assert!(!store.has_token_rotation(id).unwrap());
        fs::remove_dir_all(root).unwrap();
    }
}

#[tokio::test]
async fn bps_preflight_and_confirmed_denial_are_not_lost_replies() {
    let mut denial = TokenRefreshFailure::new(
        TokenRefreshFailureKind::InvalidatedRefreshToken,
        "refresh_token_invalidated",
    )
    .with_stage(TokenRefreshStage::ResponseStatus);
    denial.http_status = Some(401);
    for failure in [TokenRefreshFailure::before_send("transport"), denial] {
        let root = temp_root("bps-renewal-evidence");
        let store = CredentialStore::from_backend(MemorySecrets::default());
        let before = expired_credentials()
            .with_oauth_client_kind(OAuthClientKind::ExcelBps)
            .with_refresh_failure(1_000);
        store.save(&before).unwrap();
        let locks = Arc::new(ObservedLocks {
            locks: ProcessAccountLocks::with_config(root.clone(), fast_lock_config()).unwrap(),
            failures: Mutex::default(),
        });
        let client = Arc::new(BpsExchangeFailure {
            calls: AtomicUsize::new(0),
            failure: failure.clone(),
        });
        let adapter =
            StoredRefreshAdapter::new(store.clone(), client, locks.clone(), 0, |_, _| true);
        let id = before.local_account_id();
        let observed = adapter.refresh(id, "ignored", 10_000).await.unwrap_err();
        assert_eq!(observed, failure);
        locks.assert_reported_once(&before, &failure);
        let attempt = locks.failures.lock().unwrap()[0].0;
        assert_eq!(attempt.loaded_access_remaining_ms, Some(0));
        assert_eq!(attempt.prior_refresh_failures, 1);
        let saved = store.require(id).unwrap();
        assert!(store.recover_token_rotation(&saved).unwrap().is_none());
        assert_eq!(
            saved.refresh_is_paused(10_001),
            failure.stage == Some(TokenRefreshStage::Preflight)
        );
        fs::remove_dir_all(root).unwrap();
    }
}

#[derive(Clone, Copy)]
enum Outage {
    PrimaryWrite,
    AllWrites,
    Reads,
}

struct RotateThenFailStorage {
    backend: Arc<MemorySecrets>,
    calls: AtomicUsize,
    outage: Outage,
}

impl CodexRefreshClient for RotateThenFailStorage {
    fn refresh<'a>(
        &'a self,
        _local_account_id: &'a str,
        _provider_account_id: Option<&'a str>,
        refresh_token: &'a str,
        now_ms: u64,
        _kind: OAuthClientKind,
    ) -> Pin<Box<dyn Future<Output = Result<CredentialRefresh, TokenRefreshFailure>> + Send + 'a>>
    {
        Box::pin(async move {
            assert_eq!(refresh_token, "old-refresh-secret");
            assert_eq!(
                self.calls.fetch_add(1, Ordering::SeqCst),
                0,
                "old grant was replayed"
            );
            match self.outage {
                Outage::PrimaryWrite => {
                    self.backend.fail_primary_save.store(true, Ordering::SeqCst)
                }
                Outage::AllWrites => self.backend.fail_save.store(true, Ordering::SeqCst),
                Outage::Reads => self.backend.fail_load.store(true, Ordering::SeqCst),
            }
            Ok(CredentialRefresh::new(
                "rotated-access".into(),
                Some("rotated-refresh".into()),
                Some("rotated-id".into()),
                Some(now_ms + 600_000),
            )
            .unwrap())
        })
    }
}

fn restore_storage(backend: &MemorySecrets) {
    backend.fail_primary_save.store(false, Ordering::SeqCst);
    backend.fail_save.store(false, Ordering::SeqCst);
    backend.fail_load.store(false, Ordering::SeqCst);
}

#[tokio::test]
async fn persisted_tokens_keep_the_winning_version_even_after_a_clock_rollback() {
    let root = temp_root("token-persistence-version");
    let store = CredentialStore::new(Arc::new(MemorySecrets::default()));
    let metadata = Arc::new(CaptureMetadata::default());
    let persistence = credential_persistence(store.clone(), metadata.clone(), root.clone());
    let current = TokenSet::new("committed-access", None, None, None, 100, 7).unwrap();
    let initial = expired_credentials().with_token_set(&current).unwrap();
    let account_id = initial.local_account_id();

    for (generation, issued_at_ms, replace) in [
        (6, 900, false),
        (7, 99, false),
        (7, 100, false),
        (7, 101, true),
        (8, 50, true),
    ] {
        store.save(&initial).unwrap();
        let candidate = TokenSet::new(
            "candidate-access",
            None,
            None,
            None,
            issued_at_ms,
            generation,
        )
        .unwrap();
        persistence.persist(account_id, &candidate).await.unwrap();
        let expected = if replace { &candidate } else { &current };
        let saved = store.require(account_id).unwrap().to_token_set().unwrap();
        assert_eq!(saved.version(), expected.version());
        assert_eq!(saved.access_token(), expected.access_token());
        assert_eq!(
            metadata.generations.lock().unwrap().last(),
            Some(&(
                account_id.to_owned(),
                expected.generation(),
                expected.issued_at_ms(),
            ))
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn successful_native_rotation_is_retained_until_persistence_can_retry() {
    for kind in [OAuthClientKind::Codex, OAuthClientKind::ExcelBps] {
        for outage in [Outage::PrimaryWrite, Outage::AllWrites, Outage::Reads] {
            let root = temp_root("native-rotation-pending");
            let backend = Arc::new(MemorySecrets::default());
            let store = CredentialStore::new(backend.clone());
            let initial = expired_credentials().with_oauth_client_kind(kind);
            store.save(&initial).unwrap();
            let client = Arc::new(RotateThenFailStorage {
                backend: backend.clone(),
                calls: AtomicUsize::new(0),
                outage,
            });
            let adapter =
                default_refresh_adapter(root.clone(), store.clone(), client.clone(), 0).unwrap();
            let persistence = credential_persistence(
                store.clone(),
                Arc::new(CaptureMetadata::default()),
                root.clone(),
            );
            let authority = TokenAuthority::new(1).unwrap();
            authority
                .register(
                    "relay_account_1",
                    initial.to_token_set().unwrap(),
                    AccountAuthState::Active,
                )
                .await
                .unwrap();
            assert!(matches!(
                authority
                    .prepare_and_persist("relay_account_1", 10, 0, &adapter, &persistence)
                    .await,
                Err(TokenAuthorityError::PersistenceFailed(_))
            ));
            assert_eq!(
                authority
                    .tokens("relay_account_1")
                    .await
                    .unwrap()
                    .refresh_token(),
                Some("rotated-refresh")
            );

            restore_storage(&backend);
            authority
                .register_if_newer(
                    "relay_account_1",
                    initial.to_token_set().unwrap(),
                    AccountAuthState::Active,
                )
                .await
                .unwrap();
            // Request preparation creates new adapter instances. Pending tokens
            // belong to the shared authority, not the discarded adapter.
            drop(adapter);
            let adapter =
                default_refresh_adapter(root.clone(), store.clone(), client.clone(), 0).unwrap();
            let prepared = authority
                .prepare_and_persist("relay_account_1", 11, 0, &adapter, &persistence)
                .await
                .unwrap();
            assert_eq!(prepared.status, PrepareStatus::Ready);
            assert_eq!(prepared.tokens.refresh_token(), Some("rotated-refresh"));
            let saved = store.require("relay_account_1").unwrap();
            assert_eq!(saved.oauth_client_kind(), kind);
            assert_eq!(saved.generation(), initial.generation() + 1);
            assert_eq!(saved.to_token_set().unwrap(), prepared.tokens);
            assert!(store.recover_token_rotation(&saved).unwrap().is_none());
            assert_eq!(client.calls.load(Ordering::SeqCst), 1);
            fs::remove_dir_all(root).unwrap();
        }
    }
}

#[tokio::test]
async fn native_rotation_checkpoint_recovers_after_restart_without_exchanging_again() {
    for kind in [OAuthClientKind::Codex, OAuthClientKind::ExcelBps] {
        let root = temp_root("native-rotation-restart");
        let backend = Arc::new(MemorySecrets::default());
        let store = CredentialStore::new(backend.clone());
        let initial = expired_credentials().with_oauth_client_kind(kind);
        store.save(&initial).unwrap();
        let client = Arc::new(RotateThenFailStorage {
            backend: backend.clone(),
            calls: AtomicUsize::new(0),
            outage: Outage::PrimaryWrite,
        });
        let adapter =
            default_refresh_adapter(root.clone(), store.clone(), client.clone(), 0).unwrap();
        let authority = TokenAuthority::new(1).unwrap();
        authority
            .register(
                "relay_account_1",
                initial.to_token_set().unwrap(),
                AccountAuthState::Active,
            )
            .await
            .unwrap();
        let persistence = credential_persistence(
            store.clone(),
            Arc::new(CaptureMetadata::default()),
            root.clone(),
        );
        assert!(matches!(
            authority
                .prepare_and_persist("relay_account_1", 10, 0, &adapter, &persistence)
                .await,
            Err(TokenAuthorityError::PersistenceFailed(_))
        ));
        drop(authority);
        drop(adapter);
        restore_storage(&backend);

        let restarted = TokenAuthority::new(1).unwrap();
        restarted
            .register(
                "relay_account_1",
                initial.to_token_set().unwrap(),
                AccountAuthState::Active,
            )
            .await
            .unwrap();
        let adapter =
            default_refresh_adapter(root.clone(), store.clone(), client.clone(), 0).unwrap();
        let prepared = restarted
            .prepare_and_persist("relay_account_1", 11, 0, &adapter, &persistence)
            .await
            .unwrap();
        assert_eq!(prepared.tokens.refresh_token(), Some("rotated-refresh"));
        assert_eq!(client.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            store
                .require("relay_account_1")
                .unwrap()
                .to_token_set()
                .unwrap(),
            prepared.tokens
        );
        fs::remove_dir_all(root).unwrap();
    }
}

#[tokio::test]
async fn total_storage_outage_leaves_a_restart_barrier_instead_of_replaying_the_grant() {
    let root = temp_root("native-rotation-barrier");
    let backend = Arc::new(MemorySecrets::default());
    let store = CredentialStore::new(backend.clone());
    let initial = expired_credentials();
    store.save(&initial).unwrap();
    let client = Arc::new(RotateThenFailStorage {
        backend: backend.clone(),
        calls: AtomicUsize::new(0),
        outage: Outage::AllWrites,
    });
    let adapter = default_refresh_adapter(root.clone(), store.clone(), client.clone(), 0).unwrap();
    let authority = TokenAuthority::new(1).unwrap();
    authority
        .register(
            "relay_account_1",
            initial.to_token_set().unwrap(),
            AccountAuthState::Active,
        )
        .await
        .unwrap();
    let persistence = credential_persistence(
        store.clone(),
        Arc::new(CaptureMetadata::default()),
        root.clone(),
    );
    assert!(matches!(
        authority
            .prepare_and_persist("relay_account_1", 10, 0, &adapter, &persistence)
            .await,
        Err(TokenAuthorityError::PersistenceFailed(_))
    ));
    drop(authority);
    restore_storage(&backend);
    let restarted = TokenAuthority::new(1).unwrap();
    restarted
        .register(
            "relay_account_1",
            initial.to_token_set().unwrap(),
            AccountAuthState::Active,
        )
        .await
        .unwrap();
    assert_eq!(
        restarted
            .prepare_and_persist("relay_account_1", 11, 0, &adapter, &persistence)
            .await
            .unwrap_err(),
        TokenAuthorityError::RequiresReauth(ReauthReason::TokenRotationRecoveryRequired),
    );
    assert_eq!(client.calls.load(Ordering::SeqCst), 1);
    fs::remove_dir_all(root).unwrap();
}
