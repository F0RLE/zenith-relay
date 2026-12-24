use super::*;
use crate::local_pool::accounts::{credentials::StoredCodexCredentials, records};
use serde_json::json;
use zenith_relay_core::{
    accounts::{AccountAuthMode, AccountRouteGroup},
    quota::{FULL_QUOTA_BASIS_POINTS, QuotaWindow, QuotaWindowInput, QuotaWindowKind, ResetTime},
};

#[test]
fn quota_limit_persists_across_refresh_and_can_be_removed_after_reset() {
    let root = crate::files::test_temp_root("account-quota-limit");
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let credentials = StoredCodexCredentials::new(
        "quota-example",
        "synthetic-access".into(),
        Some("synthetic-refresh".into()),
        None,
        None,
        1,
        1,
        None,
        Some("synthetic-provider".into()),
        None,
        None,
        None,
        false,
    )
    .unwrap();
    let mut account =
        records::new_account_record(&credentials, AccountAuthMode::OAuth, Vec::new(), 0, 1)
            .unwrap();
    let input: UpdateAccountQuotaLimitInput = serde_json::from_value(json!({
        "accountId": "quota-example",
        "window": "week",
        "basisPoints": 4250,
        "expectedBasisPoints": 10000
    }))
    .unwrap();
    let facts = AccountCredentialFacts::from_stored(&credentials);
    let plan_use = |_: &LocalPoolStore| Ok(HashMap::from([("quota-example".into(), Some(facts))]));
    store.upsert_account(account.clone()).unwrap();
    assert_eq!(
        write_quota_limit(&mut store, &input, 100, plan_use)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );

    account.account.quota.primary = Some(
        QuotaWindow::normalize(
            QuotaWindowInput {
                kind: QuotaWindowKind::Primary,
                available_percent: Some(0.0),
                explicitly_full: None,
                reset: Some(ResetTime::AbsoluteUnixMilliseconds(200)),
                window_minutes: Some(10_080),
                provider_cycle_id: None,
                observed_at_ms: 1,
            },
            None,
        )
        .unwrap(),
    );
    store.upsert_account(account.clone()).unwrap();
    assert_eq!(
        write_quota_limit(&mut store, &input, 200, plan_use)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert_eq!(
        write_quota_limit(&mut store, &input, 100, |_| Ok(HashMap::new()))
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let (_, refresh_fence) = store.account_refresh_scope("quota-example").unwrap();
    let limits = write_quota_limit(&mut store, &input, 100, plan_use).unwrap();
    assert_eq!(limits.basis_points(AccountQuotaWindow::Week), 4_250);
    assert_eq!(
        limits.basis_points(AccountQuotaWindow::FiveHours),
        FULL_QUOTA_BASIS_POINTS
    );
    assert_eq!(
        write_quota_limit(&mut store, &input, 100, plan_use)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    store
        .apply_account_refresh(&refresh_fence, |_, refreshed| {
            refreshed.account.quota.updated_at_ms = Some(101);
            Ok(())
        })
        .unwrap();
    drop(store);

    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let saved = store.account("quota-example").unwrap().clone();
    account.account.quota.updated_at_ms = Some(101);
    account.quota_limits = limits;
    assert_eq!(saved, account);
    let input = UpdateAccountQuotaLimitInput {
        basis_points: FULL_QUOTA_BASIS_POINTS,
        expected_basis_points: 4_250,
        ..input
    };
    let mut gateway = store.gateway().clone();
    gateway.account_routes = vec![AccountRouteGroup {
        account_ids: vec!["quota-example".into(), "other-client".into()],
        selected_account_id: "other-client".into(),
        notes_account_id: None,
    }];
    let unchanged_gateway = store.gateway().clone();
    store.replace_gateway(gateway).unwrap();
    assert_eq!(
        write_quota_limit(&mut store, &input, 100, plan_use)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    store.replace_gateway(unchanged_gateway).unwrap();
    let no_plan_read = |_: &LocalPoolStore| panic!("removing a cap needs no credential");
    let removed = write_quota_limit(&mut store, &input, 200, no_plan_read).unwrap();
    assert!(removed.is_unlimited());
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn siwc_cap_uses_the_current_linked_reader_but_is_saved_only_on_siwc() {
    use crate::local_pool::refresh::tests::account;
    use zenith_relay_core::providers::chatgpt::OAuthClientKind;

    let root = crate::files::test_temp_root("siwc-account-quota-limit");
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let window = |kind, minutes, reset| {
        QuotaWindow::normalize(
            QuotaWindowInput {
                kind,
                available_percent: Some(72.0),
                explicitly_full: None,
                reset: Some(ResetTime::AbsoluteUnixMilliseconds(reset)),
                window_minutes: Some(minutes),
                provider_cycle_id: None,
                observed_at_ms: 90,
            },
            None,
        )
        .unwrap()
    };
    let mut siwc = account();
    siwc.account.id = "siwc".into();
    siwc.oauth_client_kind = Some(OAuthClientKind::Siwc);
    siwc.account.quota = Default::default();
    let mut bps = siwc.clone();
    bps.account.id = "excel".into();
    bps.oauth_client_kind = Some(OAuthClientKind::ExcelBps);
    // The weekly window is primary here. Its reset must not invalidate the 5h window.
    bps.account.quota.primary = Some(window(QuotaWindowKind::Primary, 10_080, 110));
    bps.account.quota.secondary = Some(window(QuotaWindowKind::Secondary, 300, 200));
    bps.account.quota.updated_at_ms = Some(90);
    let group = AccountRouteGroup {
        account_ids: vec![siwc.account.id.clone(), bps.account.id.clone()],
        selected_account_id: siwc.account.id.clone(),
        notes_account_id: None,
    };
    let mut gateway = store.gateway().clone();
    gateway.account_routes = vec![group];
    store.upsert_account(siwc.clone()).unwrap();
    store.upsert_account(bps.clone()).unwrap();
    store.replace_gateway(gateway.clone()).unwrap();
    let mut facts =
        crate::local_pool::accounts::pool_resources::tests::native_facts(store.accounts());
    for (id, kind) in [
        ("siwc", OAuthClientKind::Siwc),
        ("excel", OAuthClientKind::ExcelBps),
    ] {
        facts
            .get_mut(id)
            .unwrap()
            .as_mut()
            .unwrap()
            .oauth_client_kind = kind;
    }
    let read_facts = |_: &LocalPoolStore| Ok(facts.clone());
    let mut input: UpdateAccountQuotaLimitInput = serde_json::from_value(json!({
        "accountId": "siwc",
        "window": "week",
        "basisPoints": 4250,
        "expectedBasisPoints": 10000,
        "expectedQuotaSourceAccountId": "other"
    }))
    .unwrap();
    for (source, now) in [(Some("other"), 100), (None, 100), (Some("excel"), 110)] {
        input.expected_quota_source_account_id = source.map(str::to_owned);
        assert_eq!(
            write_quota_limit(&mut store, &input, now, read_facts)
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
    }

    input.window = AccountQuotaWindow::FiveHours;
    let limits = write_quota_limit(&mut store, &input, 110, read_facts).unwrap();
    siwc.quota_limits = limits;
    assert_eq!(limits.basis_points(AccountQuotaWindow::FiveHours), 4_250);
    assert_eq!(limits.basis_points(AccountQuotaWindow::Week), 10_000);
    assert_eq!(store.account("siwc"), Some(&siwc));
    assert_eq!(store.account("excel"), Some(&bps));
    assert_eq!(store.gateway().account_routes, gateway.account_routes);

    // Removal remains possible even if the reader was detached and no facts can be loaded.
    gateway.account_routes.clear();
    store.replace_gateway(gateway).unwrap();
    input.basis_points = 10_000;
    input.expected_basis_points = 4_250;
    let no_reader = |_: &LocalPoolStore| panic!("unsetting needs no reader");
    assert!(
        write_quota_limit(&mut store, &input, 200, no_reader)
            .unwrap()
            .is_unlimited()
    );
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}
