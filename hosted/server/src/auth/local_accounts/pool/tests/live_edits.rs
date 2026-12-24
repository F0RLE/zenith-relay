use super::*;
use crate::auth::local_accounts::account_routes;
use std::time::Duration;
use tokio::sync::Notify;

// Hold a real gateway reservation at authorization, before any outbound I/O.
#[derive(Default)]
struct PausedRenewal(Notify);

impl TokenRefreshAdapter for PausedRenewal {
    fn refresh<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: u64,
    ) -> BoxFuture<'a, Result<TokenRefresh, TokenRefreshFailure>> {
        self.0.notify_one();
        Box::pin(std::future::pending())
    }
}

fn member(store: &Store, subject: &str) -> Account {
    let mut row = account(store);
    let registration = row.registration.as_mut().unwrap();
    registration.subject = subject.into();
    row.identity = registration.identity_key();
    row.operating.in_pool = true;
    row.operating.proxy = Some(Secret("http://127.0.0.1:1".into()));
    let credential = row.credential.as_mut().unwrap();
    credential.refresh = Some("fixture-renewal".into());
    credential.expires_ms = Some(now_ms() + 10_000);
    row
}

#[tokio::test]
async fn editing_another_member_does_not_stop_an_admitted_turn() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    store.model_order.enabled_models = Some([MODEL.into()].into());
    let store = Arc::new(Mutex::new(store));
    let paused = Arc::new(PausedRenewal::default());
    let mut pool = Pool::new(store.clone()).unwrap();
    pool.auth.refresh = paused.clone();
    let workspace = Arc::new(Workspace {
        store: store.clone(),
        pool,
        work: Mutex::default(),
        proxy_vault: None,
    });
    let pool = &workspace.pool;
    let active = {
        let mut store = store.lock().unwrap();
        let a = member(&store, "a");
        let active = account_member_key(&a.id.to_string());
        let id = a.id;
        assert!(pool.commit(&mut store, vec![a], &[id], false).is_ok());
        active
    };
    let old = Arc::downgrade(&pool.runtime());
    {
        let turn = call(
            pool.router(),
            "/v1/responses",
            Some(&pool.key),
            Some(json!({"model":MODEL, "input":"test", "stream":false})),
        );
        tokio::pin!(turn);
        tokio::select! {
            (status, _) = &mut turn => panic!("expected a pending renewal, got {status}"),
            result = tokio::time::timeout(Duration::from_secs(5), paused.0.notified()) => result.unwrap(),
        }
        let check = || {
            let runtime = pool.runtime();
            let keys = runtime.active_member_keys(now_ms(), 0);
            assert_eq!(keys.len(), 1);
            assert!(keys.contains(&active));
        };
        check();
        let mut store = store.lock().unwrap();
        let mut next = store.accounts.clone();
        let b = member(&store, "b");
        let id = b.id;
        next.push(b);
        assert!(
            pool.commit(&mut store, next, &[id], false).is_ok(),
            "adding B was blocked by A"
        );
        check();
        let mut next = store.accounts.clone();
        let prior = next[1].operating.binding;
        next[1].operating.binding = Uuid::new_v4();
        next[1].operating.revision = Uuid::new_v4();
        assert!(pool.commit(&mut store, next, &[id], false).is_ok());
        // Same cleanup as the sign-in controller after a successful save.
        assert!(pool.auth.authority.remove(&prior.to_string()));
        check();
        let alternative = native_account(
            &store,
            OAuthClientKind::Codex,
            "fixture-route",
            "http://127.0.0.1:1",
        );
        let other = alternative.id;
        let mut next = store.accounts.clone();
        next.push(alternative);
        pool.commit(&mut store, next, &[other], false).unwrap();
        let mut current = id;
        for selected in [other, id] {
            let next = store.accounts.clone();
            let group = AccountRouteGroup {
                account_ids: vec![id.to_string(), other.to_string()],
                selected_account_id: selected.to_string(),
                notes_account_id: None,
            };
            let previous = Arc::downgrade(&pool.runtime());
            current = account_routes::commit(&workspace, &mut store, next, current, group).unwrap();
            assert_eq!(current, selected);
            assert!(previous.upgrade().is_none());
            check();
        }
        let mut next = store.accounts.clone();
        next[1].operating.in_pool = false;
        assert!(pool.commit(&mut store, next, &[id], false).is_ok());
        check();
    }
    assert!(pool.runtime().active_member_keys(now_ms(), 0).is_empty());
    assert!(old.upgrade().is_none());
}

#[test]
fn repeated_publication_drops_intermediate_graphs_and_never_allocates_a_second_grant() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    store.accounts = vec![member(&store, "anchor"), member(&store, "changing")];
    let store = Arc::new(Mutex::new(store));
    let pool = Pool::new(store.clone()).unwrap();
    let mut store = store.lock().unwrap();
    let id = store.accounts[1].id;
    let pinned = pool.runtime();
    for round in 0..64 {
        let previous = Arc::downgrade(&pool.runtime());
        let mut next = store.accounts.clone();
        next[1].operating.in_pool = round % 2 != 0;
        pool.commit(&mut store, next, &[id], false)
            .unwrap_or_else(|error| panic!("publication {round}: {error:?}"));
        assert_eq!(previous.strong_count(), usize::from(round == 0));
        assert_eq!(pool.auth.authority.len(), 2);
        assert_eq!(pool.member_statuses().len(), 1 + round % 2);
        assert!(pool.runtime().active_member_keys(now_ms(), 0).is_empty());
    }
    let weak = Arc::downgrade(&pinned);
    drop(pinned);
    assert!(weak.upgrade().is_none());
}

#[cfg(windows)]
#[test]
fn locked_inventory_rejects_publication_without_replacing_the_runtime_or_slots() {
    use std::os::windows::fs::OpenOptionsExt;
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut anchor = member(&store, "anchor");
    // Expiry alone does not retire a renewable grant.
    anchor.credential.as_mut().unwrap().expires_ms = Some(now_ms() - 1);
    store.accounts = vec![anchor];
    store.save(&store.accounts).unwrap();
    let store = Arc::new(Mutex::new(store));
    let pool = Pool::new(store.clone()).unwrap();
    let mut store = store.lock().unwrap();
    let prior = pool.runtime();
    let epoch = store.inventory_epoch();
    let path = root.path().join("private").join("accounts.zhv");
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1) // FILE_SHARE_READ, deny atomic replacement
        .open(path)
        .unwrap();
    let b = member(&store, "temporary");
    let id = b.id;
    let mut next = store.accounts.clone();
    next.push(b);
    let error = pool.commit(&mut store, next, &[id], false).unwrap_err();
    assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(Arc::ptr_eq(&prior, &pool.runtime()));
    assert_eq!(store.inventory_epoch(), epoch);
    assert_eq!(store.accounts.len(), 1);
    assert_eq!(pool.auth.authority.len(), 1);
    drop(lock);
    assert_eq!(store.saved_membership(id), None);
    let mut next = store.accounts.clone();
    let anchor_id = next[0].id;
    next[0].operating.in_pool = false;
    pool.commit(&mut store, next, &[anchor_id], false).unwrap();
    assert_eq!(store.saved_membership(anchor_id), Some(false));
    assert!(!Arc::ptr_eq(&prior, &pool.runtime()));
}
