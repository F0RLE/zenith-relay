use super::*;

#[tokio::test]
async fn disabled_or_misbound_grant_never_enters_the_authority() {
    // Desktop caches its installation policy. Never mutate it in the parent test process.
    if std::env::var_os("RELAY_TEST_ACCOUNT_ACCESS").is_none() {
        let mut failures = Vec::new();
        for mode in [
            "disabled",
            "different-client",
            "legacy-disabled",
            "native-off",
        ] {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                // A forbidden profile observation would panic resolving this path.
                .env("CODEX_HOME", std::env::current_exe().unwrap())
                .env("RELAY_TEST_ACCOUNT_ACCESS", mode)
                .env(
                    "RELAY_AUTH",
                    match mode {
                        "different-client" => "{}",
                        "native-off" => r#"{"codex":false}"#,
                        _ => r#"{"siwc":false}"#,
                    },
                )
                .status()
                .unwrap();
            if !status.success() {
                failures.push(mode);
            }
        }
        assert!(failures.is_empty(), "unexpected effects for {failures:?}");
        return;
    }
    let mode = std::env::var("RELAY_TEST_ACCOUNT_ACCESS").unwrap();
    let mut fixture = Fixture::new(
        &["resource.invoke", "chatgpt.tokens.use.direct"],
        current_time_ms(),
    );
    if mode == "native-off" {
        fixture.replace_client(OAuthClientKind::Codex);
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    fixture.saved = fixture
        .saved
        .with_proxy_url(Some(format!("http://{}", listener.local_addr().unwrap())))
        .unwrap();
    fixture.store.save(&fixture.saved).unwrap();
    let id = fixture.saved.local_account_id();
    if matches!(mode.as_str(), "different-client" | "legacy-disabled") {
        let mut store = fixture.state.store().unwrap();
        let mut account = store.account(id).unwrap().clone();
        account.oauth_client_kind = (mode == "different-client").then_some(OAuthClientKind::Codex);
        store.upsert_account(account).unwrap();
    }
    let state = &fixture.state;
    let result = prepare_account_credentials(state, id).await;
    assert!(
        prepare_account_request_authorization(state, id)
            .await
            .is_err()
    );
    assert!(refresh_account_models_once(state, id).await.is_err());
    assert!(refresh_manual_account_quota(state, id).await.is_err());
    if mode != "native-off" {
        tokio::time::timeout(Duration::from_secs(5), assert_no_linked_read(&fixture))
            .await
            .expect("denied reads must not queue behind provider retry delays");
    }
    for action in [AccountAction::NativeProfile, AccountAction::GatewayBinding] {
        assert!(NativeProfile::prepare(state, id, action).await.is_err());
    }
    assert!(!sync_managed_account_profile(state, id).await.unwrap());
    {
        let mut store = fixture.state.store().unwrap();
        let account = store.account(id).unwrap();
        assert!(records::AccountPoolMembership::requested(account, true).is_err());
        assert!(
            !records::AccountPoolMembership::requested(account, false)
                .unwrap()
                .in_pool
        );
        let fence = store.account_refresh_fence(id).unwrap();
        store
            .trash_accounts(&[id.to_owned()], Default::default(), current_time_ms())
            .unwrap();
        let trash_id = store.account_trash()[0].trash_id.clone();
        store.restore_trashed_accounts(&[trash_id]).unwrap();
        assert!(store.ensure_account_refresh_current(&fence).is_err());
        let restored = store.account(id).unwrap();
        assert!(!restored.account.in_pool && !restored.account.enabled);
        assert!(records::AccountPoolMembership::requested(restored, true).is_err());
    }
    let registered = fixture.state.token_authority().tokens(id).await.is_some();
    let unchanged = fixture
        .store
        .require(id)
        .unwrap()
        .matches_snapshot(&fixture.saved);
    if mode == "disabled" {
        use crate::local_pool::accounts::mutations::delete::delete_records;
        assert!(
            fixture
                .store
                .siwc_revocation_token(&fixture.saved)
                .unwrap()
                .is_some()
        );
        delete_records(state, vec![id.to_owned()]).await.unwrap();
        assert!(fixture.store.load(id).unwrap().is_none());
        assert!(state.store().unwrap().account(id).is_none());
    }
    fixture.state.refresh.shutdown().await;
    fixture.close();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert!(!registered, "a denied grant entered the token authority");
    assert!(result.is_err());
    assert!(unchanged);
}

async fn assert_no_linked_read(fixture: &Fixture) {
    let id = fixture.saved.local_account_id();
    let state = &fixture.state;
    let (reader_id, selected) = fixture.link_expired_reader(OAuthClientKind::ExcelBps);
    assert!(refresh_manual_account_quota(state, id).await.is_err());
    assert!(state.token_authority().tokens(&reader_id).await.is_none());
    let mut store = state.store().unwrap();
    let mut settings = store.gateway().clone();
    settings.account_routes.clear();
    let automations = store.automations().clone();
    store
        .replace_account_routes(vec![selected], settings, automations)
        .unwrap();
    fixture.store.delete(&reader_id).unwrap();
}

impl Fixture {
    fn replace_client(&mut self, kind: OAuthClientKind) {
        let now = current_time_ms();
        self.saved = StoredCodexCredentials::new(
            self.saved.local_account_id(),
            "synthetic-native".into(),
            Some("synthetic-refresh".into()),
            Some("synthetic-id".into()),
            Some(now + 3_600_000),
            now,
            1,
            None,
            Some("synthetic-subject".into()),
            None,
            None,
            None,
            false,
        )
        .unwrap()
        .with_oauth_client_kind(kind);
        self.store.save(&self.saved).unwrap();
        let row = records::new_account_record(&self.saved, AccountAuthMode::OAuth, vec![], 0, now)
            .unwrap();
        self.state.store().unwrap().upsert_account(row).unwrap();
    }
}

#[tokio::test]
async fn non_native_grants_cannot_start_profile_preparation() {
    let mut fixture = Fixture::new(
        &["resource.invoke", "chatgpt.tokens.use.direct"],
        current_time_ms(),
    );
    for kind in [OAuthClientKind::Siwc, OAuthClientKind::ExcelBps] {
        if kind != OAuthClientKind::Siwc {
            fixture.replace_client(kind);
        }
        let id = fixture.saved.local_account_id();
        let state = &fixture.state;
        for action in [AccountAction::NativeProfile, AccountAction::GatewayBinding] {
            assert!(NativeProfile::prepare(state, id, action).await.is_err());
            assert!(state.token_authority().tokens(id).await.is_none());
            let stored = fixture.store.require(id).unwrap();
            assert!(stored.matches_snapshot(&fixture.saved));
        }
    }
    fixture.close();
}

#[tokio::test]
async fn native_attach_rechecks_the_login_and_token_incarnation_under_the_write_lock() {
    let mut fixture = Fixture::new(
        &["resource.invoke", "chatgpt.tokens.use.direct"],
        current_time_ms(),
    );
    fixture.replace_client(OAuthClientKind::Codex);
    let state = &fixture.state;
    let id = fixture.saved.local_account_id();
    let writes = std::cell::Cell::new(0);
    for action in [AccountAction::NativeProfile, AccountAction::GatewayBinding] {
        let profile = NativeProfile::prepare(state, id, action).await.unwrap();
        let write = |actual: &str, _: &PreparedAccountCredentials| {
            assert_eq!(actual, id);
            writes.set(writes.get() + 1);
            Ok(())
        };
        profile.attach(state, write).await.unwrap();
        let locks =
            ProcessAccountLocks::with_config(state.transient_root(), Default::default()).unwrap();
        let held = locks.acquire(id).await.unwrap();
        let mut pending = Box::pin(profile.attach(state, write));
        assert!(futures_util::poll!(&mut pending).is_pending());
        if action == AccountAction::NativeProfile {
            state
                .store()
                .unwrap()
                .invalidate_account_refresh(&[id])
                .unwrap();
        } else {
            state
                .token_authority()
                .register(
                    id,
                    fixture.saved.to_token_set().unwrap(),
                    AccountAuthState::Active,
                )
                .await
                .unwrap();
        }
        drop(held);
        assert!(pending.await.is_err());
    }
    assert_eq!(writes.get(), 2);
    fixture.close();
}
