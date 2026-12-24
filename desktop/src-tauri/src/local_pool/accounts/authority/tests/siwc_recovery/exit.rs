use super::*;
use zenith_relay_core::accounts::{ReauthReason, RenewalOrigin};

#[tokio::test]
async fn dropped_host_waiter_finishes_only_admitted_work_and_never_resends() {
    for (origin, lost) in [
        (RenewalOrigin::Gateway, false),
        (RenewalOrigin::Management, false),
        (RenewalOrigin::Gateway, true),
    ] {
        let root = temp_root("dropped-renewal-waiter");
        let store = CredentialStore::from_backend(MemorySecrets::default());
        let before = initial();
        let id = before.local_account_id();
        store.save(&before).unwrap();
        let client = client(&store, lost);
        let adapter = Arc::new(
            default_refresh_adapter(root.clone(), store.clone(), client.clone(), 0).unwrap(),
        );
        let metadata = Arc::new(CaptureMetadata::default());
        let persistence = Arc::new(credential_persistence(
            store.clone(),
            metadata.clone(),
            root.clone(),
        ));
        let exit = Arc::new(RenewalShutdown::default());
        let authority = Arc::new(
            TokenAuthority::new(1)
                .unwrap()
                .with_renewal_monitor(exit.clone()),
        );
        authority
            .register(id, before.to_token_set().unwrap(), AccountAuthState::Active)
            .await
            .unwrap();
        let prepare = || {
            Box::pin(authority.prepare_for_host(
                id,
                1_000,
                0,
                adapter.clone(),
                persistence.clone(),
                origin,
            ))
        };
        client.queued.store(true, Ordering::SeqCst);
        let mut queued = prepare();
        assert!(futures_util::poll!(&mut queued).is_pending());
        drop(queued);
        assert!(!store.has_token_rotation(id).unwrap());
        assert_eq!(
            authority
                .authorization_snapshot(id)
                .await
                .unwrap()
                .auth_state,
            AccountAuthState::Active
        );
        client.queued.store(false, Ordering::SeqCst);
        client.awaiting_reply.store(true, Ordering::SeqCst);
        metadata.pause_generation.store(true, Ordering::SeqCst);
        let mut admitted = prepare();
        assert!(futures_util::poll!(&mut admitted).is_pending());
        assert_eq!(client.received.load(Ordering::SeqCst), 1);
        assert!(store.has_token_rotation(id).unwrap());
        if origin == RenewalOrigin::Management {
            client.reply.notify_one();
            assert!(futures_util::poll!(&mut admitted).is_pending());
            assert_eq!(metadata.generation_calls.load(Ordering::SeqCst), 1);
        }
        drop(admitted);
        assert_eq!(exit.request_exit(), ExitAction::Wait);
        let mut follower = prepare();
        assert!(futures_util::poll!(&mut follower).is_pending());
        client.reply.notify_one();
        metadata.resume_generation.notify_one();
        let result = tokio::time::timeout(Duration::from_secs(3), follower)
            .await
            .unwrap();
        assert!(exit.wait(Duration::ZERO));
        assert_eq!(exit.request_exit(), ExitAction::Proceed);
        assert_eq!(client.received.load(Ordering::SeqCst), 1);
        if lost {
            assert_eq!(
                result.unwrap_err().error,
                TokenAuthorityError::RequiresReauth(ReauthReason::TokenRotationRecoveryRequired)
            );
            assert!(store.has_token_rotation(id).unwrap());
            assert_eq!(store.require(id).unwrap().generation(), 1);
            fs::remove_dir_all(root).unwrap();
            continue;
        }
        let prepared = result.unwrap();
        assert_eq!(prepared.status, PrepareStatus::Ready);
        assert_eq!(prepared.tokens.generation(), 2);
        assert_eq!(metadata.generation_calls.load(Ordering::SeqCst), 1);
        assert_eq!(store.require(id).unwrap().generation(), 2);
        assert!(!store.has_token_rotation(id).unwrap());
        fs::remove_dir_all(root).unwrap();
    }
}

#[tokio::test]
async fn exit_while_queued_leaves_neither_a_checkpoint_nor_backoff() {
    let root = temp_root("exit-queued");
    let store = CredentialStore::from_backend(MemorySecrets::default());
    let before = initial();
    let id = before.local_account_id();
    store.save(&before).unwrap();
    let client = client(&store, false);
    client.queued.store(true, Ordering::SeqCst);
    let adapter = default_refresh_adapter(root.clone(), store.clone(), client.clone(), 0).unwrap();
    let exit = Arc::new(RenewalShutdown::default());
    let authority = TokenAuthority::new(1)
        .unwrap()
        .with_renewal_monitor(exit.clone());
    authority
        .register(id, before.to_token_set().unwrap(), AccountAuthState::Active)
        .await
        .unwrap();

    let task = authority.prepare(id, 1_000, 0, &adapter);
    tokio::pin!(task);
    assert!(futures_util::poll!(&mut task).is_pending());
    assert_eq!(exit.request_exit(), ExitAction::Proceed);
    client.admit.notify_one();
    assert_eq!(
        task.await.unwrap_err(),
        TokenAuthorityError::RefreshFailed("renewal_stopping".into())
    );
    assert!(!store.has_token_rotation(id).unwrap());
    let current = store.require(id).unwrap();
    assert!(current.matches_snapshot(&before));
    assert!(!current.refresh_is_paused(1_001));
    assert_eq!(client.received.load(Ordering::SeqCst), 0);
    assert_eq!(
        authority
            .authorization_snapshot(id)
            .await
            .unwrap()
            .auth_state,
        AccountAuthState::Active
    );
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn exit_waits_through_metadata_then_restart_uses_the_saved_generation() {
    let root = temp_root("exit-reply");
    let store = CredentialStore::from_backend(MemorySecrets::default());
    let before = initial();
    let id = before.local_account_id();
    store.save(&before).unwrap();
    let client = client(&store, false);
    client.awaiting_reply.store(true, Ordering::SeqCst);
    let adapter = default_refresh_adapter(root.clone(), store.clone(), client.clone(), 0).unwrap();
    let metadata = Arc::new(CaptureMetadata::default());
    metadata.pause_generation.store(true, Ordering::SeqCst);
    let persistence = credential_persistence(store.clone(), metadata.clone(), root.clone());
    let exit = Arc::new(RenewalShutdown::default());
    let authority = TokenAuthority::new(1)
        .unwrap()
        .with_renewal_monitor(exit.clone());
    authority
        .register(id, before.to_token_set().unwrap(), AccountAuthState::Active)
        .await
        .unwrap();
    let task = authority.prepare_and_persist(id, 1_000, 0, &adapter, &persistence);
    tokio::pin!(task);
    assert!(futures_util::poll!(&mut task).is_pending());
    assert_eq!(client.received.load(Ordering::SeqCst), 1);
    assert_eq!(exit.request_exit(), ExitAction::Wait);
    let waiter = tokio::task::spawn_blocking({
        let exit = exit.clone();
        move || exit.wait_for_exit()
    });
    client.reply.notify_one();
    assert!(futures_util::poll!(&mut task).is_pending());
    assert_eq!(metadata.generation_calls.load(Ordering::SeqCst), 1);
    assert_eq!(exit.request_exit(), ExitAction::AlreadyWaiting);
    assert!(!waiter.is_finished());
    metadata.resume_generation.notify_one();
    assert_eq!(task.await.unwrap().status, PrepareStatus::Refreshed);
    let resumed = tokio::time::timeout(Duration::from_secs(3), waiter)
        .await
        .unwrap()
        .unwrap();
    assert!(resumed);
    assert_eq!(exit.request_exit(), ExitAction::Proceed);
    assert_eq!(metadata.generations.lock().unwrap()[0].1, 2);
    assert!(!store.has_token_rotation(id).unwrap());

    let restarted = TokenAuthority::new(1).unwrap();
    let saved = store.require(id).unwrap();
    restarted
        .register(id, saved.to_token_set().unwrap(), AccountAuthState::Active)
        .await
        .unwrap();
    let prepared = restarted.prepare(id, 2_000, 0, &adapter).await.unwrap();
    assert_eq!(prepared.status, PrepareStatus::Ready);
    assert_eq!(prepared.tokens.generation(), 2);
    assert_eq!(client.received.load(Ordering::SeqCst), 1);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn interrupted_or_timed_out_exchange_survives_restart_without_replay() {
    for timed_out in [false, true] {
        let root = temp_root("exit-no-reply");
        let store = CredentialStore::from_backend(MemorySecrets::default());
        let before = initial();
        let id = before.local_account_id();
        store.save(&before).unwrap();
        let client = client(&store, false);
        client.awaiting_reply.store(true, Ordering::SeqCst);
        let adapter =
            default_refresh_adapter(root.clone(), store.clone(), client.clone(), 0).unwrap();
        let exit = Arc::new(RenewalShutdown::default());
        let authority = TokenAuthority::new(1)
            .unwrap()
            .with_renewal_monitor(exit.clone());
        authority
            .register(id, before.to_token_set().unwrap(), AccountAuthState::Active)
            .await
            .unwrap();
        {
            let task = authority.prepare(id, 1_000, 0, &adapter);
            tokio::pin!(task);
            assert!(futures_util::poll!(&mut task).is_pending());
            assert_eq!(client.received.load(Ordering::SeqCst), 1);
            assert_eq!(exit.request_exit(), ExitAction::Wait);
            if timed_out {
                assert!(exit.wait(Duration::ZERO));
            }
        }
        assert_eq!(exit.wait(Duration::ZERO), !timed_out);
        assert_eq!(exit.request_exit(), ExitAction::Proceed);
        assert!(store.has_token_rotation(id).unwrap());
        assert!(store.require(id).unwrap().matches_snapshot(&before));
        client.awaiting_reply.store(false, Ordering::SeqCst);
        let restarted = default_refresh_adapter(root.clone(), store, client.clone(), 0).unwrap();
        let failure = restarted
            .refresh(id, "old-refresh", 2_000)
            .await
            .unwrap_err();
        assert_eq!(
            failure.kind,
            TokenRefreshFailureKind::RotationOutcomeUnknown
        );
        assert_eq!(client.received.load(Ordering::SeqCst), 1);
        fs::remove_dir_all(root).unwrap();
    }
}

#[tokio::test]
async fn closed_authority_cannot_start_native_oauth_either() {
    let root = temp_root("exit-native");
    let store = CredentialStore::from_backend(MemorySecrets::default());
    let before = expired_credentials();
    let id = before.local_account_id();
    store.save(&before).unwrap();
    let client = Arc::new(RefreshOnce {
        calls: AtomicUsize::new(0),
    });
    let adapter = default_refresh_adapter(root.clone(), store.clone(), client.clone(), 0).unwrap();
    let exit = Arc::new(RenewalShutdown::default());
    let authority = TokenAuthority::new(1)
        .unwrap()
        .with_renewal_monitor(exit.clone());
    authority
        .register(id, before.to_token_set().unwrap(), AccountAuthState::Active)
        .await
        .unwrap();
    assert_eq!(exit.request_exit(), ExitAction::Proceed);
    assert_eq!(
        authority.prepare(id, 1_000, 0, &adapter).await.unwrap_err(),
        TokenAuthorityError::RefreshFailed("renewal_stopping".into())
    );
    assert_eq!(client.calls.load(Ordering::SeqCst), 0);
    assert!(!store.has_token_rotation(id).unwrap());
    fs::remove_dir_all(root).unwrap();
}
