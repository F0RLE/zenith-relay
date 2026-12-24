use super::*;

fn isolated(store: Store, reads: Arc<AtomicUsize>) -> Arc<Workspace> {
    let store = Arc::new(Mutex::new(store));
    let probes = reads.clone();
    let mut pool = Pool::new(store.clone())
        .unwrap()
        .with_probe_reader(move |_, _, _, _| {
            probes.fetch_add(1, Ordering::SeqCst);
            Probe::Models(Ok(vec!["unexpected".into()]))
        });
    pool.subscription_reader = Some(Box::new(move |_, _, _, _| {
        reads.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected subscription request")
    }));
    Arc::new(Workspace {
        pool,
        store,
        work: Mutex::default(),
        proxy_vault: None,
    })
}

#[tokio::test(start_paused = true)]
async fn disabled_logins_are_manageable_but_never_scheduled_registered_or_probed() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    store.auth = serde_json::from_str(r#"{"codex":false,"siwc":false,"excel_bps":false}"#).unwrap();
    let proxy = "http://fixture.example.test:8080";
    store.accounts = vec![
        account(&store),
        native_account(&store, OAuthClientKind::Codex, "native", proxy),
        native_account(&store, OAuthClientKind::ExcelBps, "excel", proxy),
    ];
    for row in &mut store.accounts {
        row.operating.in_pool = true;
    }
    let rows = store.accounts.clone();
    let reads = Arc::new(AtomicUsize::new(0));
    let workspace = isolated(store, reads.clone());
    reconcile_refresh(&workspace, &workspace.store.lock().unwrap());
    tokio::time::advance(std::time::Duration::from_secs(1800)).await;
    for row in rows {
        let target = Target::from(&row);
        let grant = row.stored_credential().unwrap();
        assert!(workspace.pool.auth.register(&row, &grant).is_err());
        assert!(refresh::card(&workspace, target).await.is_err());
        for kind in [RefreshKind::Auth, RefreshKind::Quota, RefreshKind::Models] {
            assert!(
                refresh::request(&workspace, &target, target, kind)
                    .await
                    .is_err()
            );
            let key = refresh::identity(target.revision);
            assert!(!workspace.pool.refresh.schedule_after(&key, kind, 0));
        }
        let authority = &workspace.pool.auth.authority;
        assert!(authority.tokens(grant.local_account_id()).await.is_none());
        let mut store = workspace.store.lock().unwrap();
        let trash = |store: &mut Store| {
            let revision = store.trash_revision(row.id).unwrap();
            store
                .change_disposition(row.id, Disposition::Trash { revision }, now_ms())
                .unwrap();
            store
                .accounts
                .iter()
                .find(|a| a.id == row.id)
                .unwrap()
                .trash
                .unwrap()
                .id
        };
        let trash_id = trash(&mut store);
        store
            .change_disposition(row.id, Disposition::Restore { trash_id }, now_ms())
            .unwrap();
        let restored = store.active_account(row.id).unwrap();
        assert!(!restored.operating.enabled && !restored.operating.in_pool);
        assert!(
            restored
                .stored_credential()
                .unwrap()
                .matches_snapshot(&grant)
        );
        assert!(workspace.pool.auth.register(restored, &grant).is_err());
        let trash_id = trash(&mut store);
        store
            .change_disposition(row.id, Disposition::Purge { trash_id }, now_ms())
            .unwrap();
    }
    assert!(workspace.store.lock().unwrap().accounts.is_empty());
    assert_eq!(reads.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn disabled_owner_cannot_trigger_an_enabled_linked_reader() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    store.auth = serde_json::from_str(r#"{"siwc":false}"#).unwrap();
    let selected = account(&store);
    let reader = native_account(
        &store,
        OAuthClientKind::Codex,
        "native",
        "http://fixture.test:80",
    );
    let card = Target::from(&selected);
    let target = Target::from(&reader);
    store.routes.push(AccountRouteGroup {
        account_ids: vec![card.id.to_string(), target.id.to_string()],
        selected_account_id: card.id.to_string(),
        notes_account_id: None,
    });
    store.accounts = vec![selected, reader];
    let reads = Arc::new(AtomicUsize::new(0));
    let workspace = isolated(store, reads.clone());
    assert!(refresh::card(&workspace, card).await.is_err());
    assert!(
        refresh::request(&workspace, &card, target, RefreshKind::Quota)
            .await
            .is_err()
    );
    assert_eq!(reads.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn replacing_a_grant_during_the_probe_lock_wait_prevents_sending() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let row = account(&store);
    let target = Target::from(&row);
    let binding = row.operating.binding.to_string();
    store.accounts = vec![row];
    let reads = Arc::new(AtomicUsize::new(0));
    let workspace = isolated(store, reads.clone());
    let guard = workspace.pool.auth.host.lock_account(target.id).await;
    let mut pending = Box::pin(refresh::card(&workspace, target));
    assert!(futures_util::poll!(&mut pending).is_pending());
    let authority = &workspace.pool.auth.authority;
    for _ in 0..20 {
        if authority.tokens(&binding).await.is_some() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(authority.tokens(&binding).await.is_some());
    {
        let mut store = workspace.store.lock().unwrap();
        let row = &mut store.accounts[0];
        row.credential.as_mut().unwrap().access = "replacement".into();
        assert_eq!(row.operating.revision, target.revision);
    }
    drop(guard);
    assert!(pending.await.is_err());
    assert_eq!(reads.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn completed_probe_waits_for_the_owner_decision_then_revalidates_the_grant() {
    for replace in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let mut store = fixture_store(root.path());
        let row = account(&store);
        let target = Target::from(&row);
        store.accounts = vec![row];
        let store = Arc::new(Mutex::new(store));
        let probed = Arc::new(tokio::sync::Notify::new());
        let signal = probed.clone();
        let pool = Pool::new(store.clone())
            .unwrap()
            .with_probe_reader(move |_, _, _, kind| {
                assert_eq!(kind, RefreshKind::Models);
                signal.notify_one();
                Probe::Models(Ok(vec!["new-catalog".into()]))
            });
        let workspace = Arc::new(Workspace {
            pool,
            store,
            work: Mutex::default(),
            proxy_vault: None,
        });
        let edit = workspace.pool.edits.lock().await;
        let epoch = workspace.store.lock().unwrap().inventory_epoch();
        let mut pending = Box::pin(refresh::card(&workspace, target));
        assert!(futures_util::poll!(&mut pending).is_pending());
        tokio::time::timeout(std::time::Duration::from_secs(5), probed.notified())
            .await
            .unwrap();
        assert_eq!(workspace.store.lock().unwrap().inventory_epoch(), epoch);
        let route = workspace
            .pool
            .auth
            .host
            .try_lock_account(target.id)
            .unwrap();
        if replace {
            let mut store = workspace.store.lock().unwrap();
            store.accounts[0].credential.as_mut().unwrap().access = "replacement".into();
        }
        drop(route);
        drop(edit);
        assert_eq!(pending.await.is_err(), replace);
        let store = workspace.store.lock().unwrap();
        let expected = if replace { MODEL } else { "new-catalog" };
        assert_eq!(
            store.accounts[0].operating.models.as_ref().unwrap(),
            &[expected]
        );
    }
}
