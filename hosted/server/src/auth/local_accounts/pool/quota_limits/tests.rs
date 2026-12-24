use super::{
    super::{
        Pool, Store,
        tests::{account, native_account},
    },
    *,
};
use crate::auth::local_accounts::store::fixture_store;
use std::sync::{Arc, Mutex};
use zenith_relay_core::{
    accounts::AccountRouteGroup,
    providers::chatgpt::OAuthClientKind,
    quota::{FULL_QUOTA_BASIS_POINTS, QuotaWindow, QuotaWindowInput, QuotaWindowKind, ResetTime},
};

#[tokio::test]
async fn linked_quota_limit_is_durable_and_blocks_new_dispatch_until_removed() {
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let now = now_ms();
    let mut selected = account(&store);
    selected.operating.in_pool = true;
    let target = Target::from(&selected);
    let build_reader = |method, used: u16| {
        let mut reader =
            native_account(&store, method, "fixture", "http://proxy.example.test:8080");
        reader.operating.quota.updated_at_ms = Some(now);
        reader.operating.quota.secondary = Some(
            QuotaWindow::normalize(
                QuotaWindowInput {
                    kind: QuotaWindowKind::Secondary,
                    available_percent: Some(f64::from(100 - used)),
                    explicitly_full: None,
                    reset: Some(ResetTime::AbsoluteUnixMilliseconds(now + 3_600_000)),
                    window_minutes: Some(10_080),
                    provider_cycle_id: None,
                    observed_at_ms: now,
                },
                None,
            )
            .unwrap(),
        );
        reader
    };
    let excel = build_reader(OAuthClientKind::ExcelBps, 72);
    let codex = build_reader(OAuthClientKind::Codex, 12);
    let reader = excel.operating.binding;
    let wrong_reader = codex.operating.binding;
    store.routes.push(AccountRouteGroup {
        account_ids: [&selected, &excel, &codex]
            .map(|row| row.id.to_string())
            .into(),
        selected_account_id: target.id.to_string(),
        notes_account_id: None,
    });
    store.accounts = vec![selected, excel, codex];
    let build = |store: Store| {
        let store = Arc::new(Mutex::new(store));
        Workspace {
            pool: Pool::new(store.clone()).unwrap(),
            store,
            work: Mutex::default(),
            proxy_vault: None,
        }
    };
    let workspace = build(store);
    let update =
        |workspace: &Workspace, basis_points, expected_basis_points, expected_quota_source| {
            apply(
                workspace,
                target.id,
                Update {
                    revision: target.revision,
                    window: AccountQuotaWindow::Week,
                    basis_points,
                    expected_basis_points,
                    expected_quota_source,
                },
            )
        };
    let snapshot =
        |workspace: &Workspace| workspace.pool.runtime().candidate_runtime_order().remove(0);
    {
        let store = workspace.store.lock().unwrap();
        let displayed = controls(&store.accounts[0], store.accounts.iter().skip(1), now);
        let source = displayed.quota_limit_source.unwrap();
        assert_eq!(source.id, reader.to_string());
        assert_eq!(
            source.method,
            AccountMethod::from(OAuthClientKind::ExcelBps)
        );
        assert_eq!(serde_json::to_value(source).unwrap()["method"], "excel_bps");
        let alternate = controls(&store.accounts[0], store.accounts.iter().skip(2), now);
        let alternate = alternate.quota_limit_source.unwrap();
        assert_eq!(alternate.id, wrong_reader.to_string());
        assert_eq!(
            alternate.method,
            AccountMethod::from(store.accounts[2].method)
        );
        assert_eq!(
            displayed.quota_limit_controls[0].window,
            AccountQuotaWindow::Week
        );
    }
    assert!(snapshot(&workspace).available);
    assert_eq!(
        update(&workspace, 7000, 10_000, Some(wrong_reader))
            .unwrap_err()
            .status(),
        StatusCode::CONFLICT
    );
    update(&workspace, 8000, 10_000, Some(reader)).unwrap();
    assert!(snapshot(&workspace).available);
    assert!(update(&workspace, 7000, 10_000, Some(reader)).is_err());
    update(&workspace, 7000, 8000, Some(reader)).unwrap();
    assert!(!snapshot(&workspace).available && snapshot(&workspace).quota_wait);
    drop(workspace);

    let workspace = build(fixture_store(root.path()));
    assert!(!snapshot(&workspace).available);
    {
        let mut store = workspace.store.lock().unwrap();
        let mut next = store.accounts.clone();
        for row in &mut next[1..] {
            row.operating.quota = Default::default();
        }
        workspace.pool.commit(&mut store, next, &[], false).unwrap();
        let displayed = controls(&store.accounts[0], store.accounts.iter().skip(1), now);
        assert!(displayed.quota_limit_source.is_none());
        assert_eq!(displayed.quota_limit_controls[0].basis_points, 7000);
        assert!(
            displayed.quota_limit_controls[0]
                .confirmed_until_ms
                .is_none()
        );
    }
    assert!(!snapshot(&workspace).available);
    update(&workspace, 7000, 7000, Some(reader)).unwrap();
    assert_eq!(
        update(&workspace, 6000, 7000, None).unwrap_err().status(),
        StatusCode::CONFLICT
    );
    update(&workspace, FULL_QUOTA_BASIS_POINTS, 7000, None).unwrap();
    assert!(snapshot(&workspace).available);
    let store = workspace.store.lock().unwrap();
    assert!(
        store
            .accounts
            .iter()
            .all(|row| row.operating.quota_limits.is_unlimited())
    );
    assert!(store.is_selected(target.id));
}
