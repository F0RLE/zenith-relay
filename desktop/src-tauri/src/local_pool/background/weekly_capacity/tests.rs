use crate::local_pool::{
    models::{AccountRouteGroup, LocalAccountRecord, WeeklyCapacityCoverage},
    state::AccountCredentialFacts,
    store::telemetry_db::{TelemetryDb, WeeklyCapacityQuery, record_test_weekly_send},
    weekly_capacity::{WeeklyCapacityInputs, subscription_ledgers},
};
use std::collections::HashMap;
use zenith_relay_core::{pricing::PricingCatalog, providers::chatgpt::OAuthClientKind};

const NOW: u64 = 2_000_000_000_000;

fn facts(kind: OAuthClientKind) -> Option<AccountCredentialFacts> {
    Some(AccountCredentialFacts {
        credit_balance_key: Some([7; 32]),
        oauth_client_kind: kind,
        has_oauth: true,
        has_refresh_token: true,
        gateway_binding_available: false,
        plan_use_enabled: true,
        expires_at_ms: None,
        agent_identity: false,
        has_provider_account_id: true,
        has_account_proxy: false,
        account_proxy_valid: false,
        bypass_common_proxy: false,
    })
}

fn account(id: &str) -> LocalAccountRecord {
    let mut record = super::super::tests::account_record();
    record.account.id = id.into();
    record
}

fn native_reader(id: &str, at: u64) -> LocalAccountRecord {
    let mut record = account(id);
    record.account.subscription.plan_type = Some("plus".into());
    record.account.quota.secondary = Some(
        serde_json::from_value(serde_json::json!({
            "kind":"secondary", "windowStartMs":NOW - 86_400_000, "resetAtMs":NOW + 6 * 86_400_000,
            "availableBasisPoints":9000, "windowMinutes":10080, "observedAtMs":at,
        }))
        .unwrap(),
    );
    record
}

fn catalog() -> PricingCatalog {
    PricingCatalog::from_litellm_payload(
        &serde_json::json!({"model":{
            "litellm_provider":"openai", "input_cost_per_token":0.000002,
            "output_cost_per_token":0.00001,
        }}),
        Some("synthetic".into()),
        Some(1),
        false,
    )
    .unwrap()
}

fn linked_routes(ids: &[&str]) -> [AccountRouteGroup; 1] {
    [AccountRouteGroup {
        account_ids: ids.iter().map(|id| (*id).to_owned()).collect(),
        selected_account_id: "siwc".into(),
        notes_account_id: None,
    }]
}

#[test]
fn collector_uses_native_workspace_evidence_not_siwc_registration() {
    let root = crate::files::test_temp_root("capacity-collector");
    let telemetry = TelemetryDb::open(&root.join("test.sqlite")).unwrap();
    let mut codex = native_reader("codex", NOW);
    codex.account.quota.primary = Some(
        serde_json::from_value(serde_json::json!({
            "kind":"primary", "windowStartMs":NOW - 17_970_000,
            "resetAtMs":NOW + 30_000, "availableBasisPoints":0,
            "windowMinutes":300, "observedAtMs":NOW,
        }))
        .unwrap(),
    );
    let mut bps = codex.clone();
    bps.account.id = "bps".into();
    bps.account.quota.secondary.as_mut().unwrap().observed_at_ms += 1000;
    let mut siwc = codex.clone();
    siwc.account.id = "siwc".into();
    siwc.account.subscription.plan_type = Some("not-shared".into());
    siwc.account
        .quota
        .secondary
        .as_mut()
        .unwrap()
        .observed_at_ms += 2000;
    let mut inventory = vec![codex, bps, siwc];
    let facts = HashMap::from([
        ("codex".into(), facts(OAuthClientKind::Codex)),
        ("bps".into(), facts(OAuthClientKind::ExcelBps)),
        ("siwc".into(), facts(OAuthClientKind::Siwc)),
    ]);
    let ledgers = subscription_ledgers(&inventory, &[], &facts, NOW + 2000);
    assert_eq!(ledgers.len(), 1);
    assert_eq!(ledgers[0].account_ids, ["bps", "codex"]);
    assert_eq!(ledgers[0].source.unwrap().0, "plus");
    assert_eq!(ledgers[0].source.unwrap().1.observed_at_ms, NOW + 1000);
    assert!(subscription_ledgers(&inventory[2..], &[], &facts, NOW + 2000).is_empty());
    let routes = linked_routes(&["siwc", "codex", "bps"]);
    let linked = subscription_ledgers(&inventory, &routes, &facts, NOW + 2000);
    assert_eq!(linked[0].account_ids, ["bps", "codex", "siwc"]);
    assert_eq!(linked[0].source.unwrap().0, "plus");
    assert_eq!(linked[0].source.unwrap().1.observed_at_ms, NOW + 1000);
    assert!(subscription_ledgers(&inventory[2..], &routes, &facts, NOW + 2000).is_empty());
    let plan = inventory[1].account.subscription.plan_type.take();
    assert_eq!(
        subscription_ledgers(&inventory, &routes, &facts, NOW + 2000)[0]
            .source
            .unwrap()
            .1
            .observed_at_ms,
        NOW,
        "a newer reader without a known plan must not hide Codex evidence"
    );
    inventory[1].account.subscription.plan_type = plan;
    let newer = inventory[1].account.quota.secondary.as_mut().unwrap();
    let reset = newer.reset_at_ms.replace(NOW + 1500);
    assert_eq!(
        subscription_ledgers(&inventory, &routes, &facts, NOW + 2000)[0]
            .source
            .unwrap()
            .1
            .observed_at_ms,
        NOW,
        "an expired weekly window must not hide a valid reader"
    );
    inventory[1]
        .account
        .quota
        .secondary
        .as_mut()
        .unwrap()
        .reset_at_ms = reset;
    let catalog = catalog();
    let coverage = WeeklyCapacityCoverage::default();
    let observe = |inventory: &[LocalAccountRecord], now| {
        WeeklyCapacityInputs::new(inventory, &[], &facts, &coverage, &catalog, now)
            .record(&telemetry)
            .unwrap()
    };
    observe(&inventory, NOW + 2000);
    let revision_before_reset = telemetry.weekly_capacity_revision();
    let weekly_before_reset = subscription_ledgers(&inventory, &[], &facts, NOW + 2000)[0]
        .source
        .unwrap()
        .1
        .clone();
    let burst = inventory[1].account.quota.primary.as_mut().unwrap();
    burst.window_start_ms = Some(NOW + 30_000);
    burst.reset_at_ms = Some(NOW + 18_030_000);
    burst.available_basis_points = Some(10_000);
    burst.explicitly_full = Some(true);
    burst.observed_at_ms = NOW + 30_000;
    observe(&inventory, NOW + 30_000);
    assert_eq!(
        subscription_ledgers(&inventory, &[], &facts, NOW + 30_000)[0]
            .source
            .unwrap()
            .1,
        &weekly_before_reset
    );
    assert_eq!(telemetry.weekly_capacity_revision(), revision_before_reset);
    inventory[1].account.subscription.plan_type = Some("pro".into());
    inventory[1]
        .account
        .quota
        .secondary
        .as_mut()
        .unwrap()
        .observed_at_ms = NOW + 60_000;
    observe(&inventory, NOW + 60_000);
    let report = telemetry
        .weekly_capacity_report(WeeklyCapacityQuery::default(), NOW + 60_000, &[], &coverage)
        .unwrap();
    assert_eq!(report.events.len(), 1);
    assert_eq!(report.events[0].plan, "pro");
    assert_eq!(report.events[0].count, 1);
    let mut credits_only = facts.clone();
    credits_only
        .get_mut("siwc")
        .unwrap()
        .as_mut()
        .unwrap()
        .plan_use_enabled = false;
    assert_eq!(
        subscription_ledgers(&inventory, &routes, &credits_only, NOW + 60_000)[0].account_ids,
        ["bps", "codex"]
    );
    WeeklyCapacityInputs::new(
        &inventory,
        &routes,
        &credits_only,
        &coverage,
        &catalog,
        NOW + 60_000,
    )
    .record(&telemetry)
    .unwrap();
    let scoped = telemetry
        .weekly_capacity_report(
            WeeklyCapacityQuery {
                account_id: Some("siwc".into()),
                ..Default::default()
            },
            NOW + 60_000,
            &[],
            &coverage,
        )
        .unwrap();
    assert!(
        scoped.events.is_empty(),
        "linking a grant without plan usage does not attribute weekly consumption"
    );
    telemetry.clear().unwrap();
    observe(&inventory[2..], NOW + 60_000);
    inventory[2].account.subscription.plan_type = Some("pro".into());
    inventory[2]
        .account
        .quota
        .secondary
        .as_mut()
        .unwrap()
        .observed_at_ms = NOW + 120_000;
    observe(&inventory[2..], NOW + 120_000);
    assert!(
        telemetry
            .weekly_capacity_report(
                WeeklyCapacityQuery::default(),
                NOW + 120_000,
                &[],
                &coverage
            )
            .unwrap()
            .events
            .is_empty()
    );
    drop(telemetry);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn collector_does_not_bridge_distinct_native_workspaces_through_siwc() {
    let inventory = [
        native_reader("codex", NOW),
        native_reader("bps", NOW),
        account("siwc"),
    ];
    let mut bps = facts(OAuthClientKind::ExcelBps).unwrap();
    bps.credit_balance_key = Some([8; 32]);
    let facts = HashMap::from([
        ("codex".into(), facts(OAuthClientKind::Codex)),
        ("bps".into(), Some(bps)),
        ("siwc".into(), facts(OAuthClientKind::Siwc)),
    ]);
    let routes = linked_routes(&["siwc", "codex", "bps"]);
    let ledgers = subscription_ledgers(&inventory, &routes, &facts, NOW);
    assert_eq!(ledgers.len(), 2);
    assert_eq!(ledgers[0].account_ids, ["codex"]);
    assert_eq!(ledgers[1].account_ids, ["bps"]);
}

#[test]
fn weekly_capacity_counts_linked_siwc_sends_once_with_two_native_readers() {
    let root = crate::files::test_temp_root("linked-siwc-capacity");
    let telemetry = TelemetryDb::open(&root.join("test.sqlite")).unwrap();
    let mut inventory = [
        native_reader("codex", NOW),
        native_reader("bps", NOW),
        account("siwc"),
        account("unlinked"),
    ];
    let mut siwc = facts(OAuthClientKind::Siwc).unwrap();
    siwc.credit_balance_key = Some([9; 32]);
    let facts = HashMap::from([
        ("codex".into(), facts(OAuthClientKind::Codex)),
        ("bps".into(), facts(OAuthClientKind::ExcelBps)),
        ("siwc".into(), Some(siwc)),
        ("unlinked".into(), Some(siwc)),
    ]);
    let routes = linked_routes(&["siwc", "codex", "bps"]);
    let catalog = catalog();
    let coverage = WeeklyCapacityCoverage::default();
    let observe = |inventory: &[LocalAccountRecord], routes: &[AccountRouteGroup], now| {
        WeeklyCapacityInputs::new(inventory, routes, &facts, &coverage, &catalog, now)
            .record(&telemetry)
            .unwrap();
    };
    observe(&inventory, &routes, NOW);
    record_test_weekly_send(&telemetry, "linked-send", "siwc", NOW + 15_000, Some(0));
    record_test_weekly_send(&telemetry, "other-send", "unlinked", NOW + 15_000, Some(0));
    let now = NOW + 60_000;
    for reader in &mut inventory[..2] {
        let window = reader.account.quota.secondary.as_mut().unwrap();
        window.observed_at_ms = now;
        window.available_basis_points = Some(8500);
    }
    observe(&inventory, &routes, now);

    let capacity = WeeklyCapacityInputs::new(&inventory, &routes, &facts, &coverage, &catalog, now);
    let observations = capacity.observations().collect::<Vec<_>>();
    assert_eq!(observations.len(), 1);
    let report = telemetry
        .weekly_capacity_report(
            WeeklyCapacityQuery {
                account_id: Some("siwc".into()),
                ..Default::default()
            },
            now,
            &observations,
            &coverage,
        )
        .unwrap();
    let point = report.summaries[0].current.as_ref().unwrap();
    assert_eq!(point.consumed_basis_points, 500);
    assert_eq!(point.account_count, 1);
    // One physical send with 100 input and 20 output costs 400 microUSD.
    assert_eq!(point.median_micro_usd, 8_000);
    assert_eq!(report.summaries[0].points.len(), 1);
    let projection = telemetry.weekly_value_projections(&observations).unwrap();
    let siwc = &projection["siwc"];
    assert_eq!(siwc.available_basis_points, 8500);
    assert_eq!(
        siwc.reset_at_ms,
        observations[0].window.reset_at_ms.unwrap()
    );
    assert_eq!(*siwc, projection["bps"]);
    assert_eq!(*siwc, projection["codex"]);
    assert!(!projection.contains_key("unlinked"));
    let coverage_by_account = capacity.into_coverage_by_account();
    assert_eq!(
        coverage_by_account["siwc"].ledger_key,
        coverage_by_account["codex"].ledger_key,
    );
    assert!(!coverage_by_account["siwc"].mixed_usage);
    assert!(!coverage_by_account.contains_key("unlinked"));

    // Detaching before another provider update retires the calibration but
    // leaves the previously measured history intact.
    observe(&inventory, &[], now);
    let detached = WeeklyCapacityInputs::new(&inventory, &[], &facts, &coverage, &catalog, now);
    let observations = detached.observations().collect::<Vec<_>>();
    assert!(
        telemetry
            .weekly_value_projections(&observations)
            .unwrap()
            .is_empty()
    );
    let report = telemetry
        .weekly_capacity_report(
            WeeklyCapacityQuery::default(),
            now,
            &observations,
            &coverage,
        )
        .unwrap();
    assert_eq!(report.summaries[0].points.len(), 1);
    assert!(report.summaries[0].current.is_none());
    drop(telemetry);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn legacy_weekly_coverage_restarts_linked_routes_with_a_fresh_baseline() {
    let root = crate::files::test_temp_root("weekly-capacity-coverage");
    let telemetry = TelemetryDb::open(&root.join("test.sqlite")).unwrap();
    let mut inventory = [
        native_reader("codex", NOW),
        native_reader("bps", NOW),
        account("siwc"),
        native_reader("other", NOW),
    ];
    let mut other = facts(OAuthClientKind::Codex).unwrap();
    other.credit_balance_key = Some([8; 32]);
    let facts = HashMap::from([
        ("codex".into(), facts(OAuthClientKind::Codex)),
        ("bps".into(), facts(OAuthClientKind::ExcelBps)),
        ("siwc".into(), facts(OAuthClientKind::Siwc)),
        ("other".into(), Some(other)),
    ]);
    let routes = linked_routes(&["codex", "bps", "siwc"]);
    let catalog = catalog();
    let observe = |inventory: &[LocalAccountRecord], coverage: &WeeklyCapacityCoverage, now| {
        WeeklyCapacityInputs::new(inventory, &routes, &facts, coverage, &catalog, now)
            .record(&telemetry)
            .unwrap();
    };
    let report =
        |inventory: &[LocalAccountRecord], coverage: &WeeklyCapacityCoverage, now, account_id| {
            let capacity =
                WeeklyCapacityInputs::new(inventory, &routes, &facts, coverage, &catalog, now);
            let observations = capacity.observations().collect::<Vec<_>>();
            let query = WeeklyCapacityQuery {
                account_id,
                ..Default::default()
            };
            let report = telemetry
                .weekly_capacity_report(query, now, &observations, coverage)
                .unwrap();
            (
                report,
                telemetry.weekly_value_projections(&observations).unwrap(),
            )
        };
    fn readings(inventory: &mut [LocalAccountRecord], at: u64, remaining: u16) {
        for reader in inventory
            .iter_mut()
            .filter_map(|record| record.account.quota.secondary.as_mut())
        {
            reader.available_basis_points = Some(remaining);
            reader.observed_at_ms = at;
        }
    }

    let coverage = WeeklyCapacityCoverage::default();
    observe(&inventory, &coverage, NOW);
    record_test_weekly_send(&telemetry, "first", "siwc", NOW + 15_000, Some(0));
    record_test_weekly_send(&telemetry, "other", "other", NOW + 15_000, Some(0));
    readings(&mut inventory, NOW + 60_000, 8_500);
    observe(&inventory, &coverage, NOW + 60_000);
    let (initial, cards) = report(&inventory, &coverage, NOW + 60_000, None);
    assert_eq!(initial.summaries[0].points[0].account_count, 2);
    assert_eq!(cards.len(), 4);

    let ledger = hex::encode([7; 32]);
    let mut coverage: WeeklyCapacityCoverage =
        serde_json::from_value(serde_json::json!({ (ledger): "mixed" })).unwrap();
    record_test_weekly_send(&telemetry, "while-mixed", "siwc", NOW + 80_000, Some(0));
    readings(&mut inventory[..2], NOW + 120_000, 8_000);
    observe(&inventory, &coverage, NOW + 120_000);
    let (mixed, cards) = report(&inventory, &coverage, NOW + 120_000, None);
    assert_eq!(mixed.summaries[0].points[0].account_count, 1);
    assert_eq!(cards.keys().collect::<Vec<_>>(), ["other"]);
    let coverage_by_account = WeeklyCapacityInputs::new(
        &inventory,
        &routes,
        &facts,
        &coverage,
        &catalog,
        NOW + 120_000,
    )
    .into_coverage_by_account();
    for account in ["siwc", "codex", "bps"] {
        assert!(coverage_by_account[account].mixed_usage);
    }
    assert!(!coverage_by_account["other"].mixed_usage);

    assert!(coverage.resume_legacy_measurements(NOW + 130_000));
    let (resumed, cards) = report(&inventory, &coverage, NOW + 130_000, None);
    assert_eq!(resumed.summaries[0].points[0].account_count, 1);
    assert!(!cards.contains_key("siwc"));

    // A large drop spanning outside traffic establishes a baseline, not a sample.
    readings(&mut inventory[..2], NOW + 180_000, 7_000);
    observe(&inventory, &coverage, NOW + 180_000);
    let (before_pair, cards) = report(&inventory, &coverage, NOW + 180_000, None);
    assert_eq!(before_pair.summaries[0].points[0].account_count, 1);
    assert_eq!(cards.keys().collect::<Vec<_>>(), ["other"]);
    record_test_weekly_send(&telemetry, "fresh", "siwc", NOW + 195_000, Some(0));
    readings(&mut inventory[..2], NOW + 240_000, 6_500);
    observe(&inventory, &coverage, NOW + 240_000);
    let (fresh, cards) = report(&inventory, &coverage, NOW + 240_000, Some("siwc".into()));
    let point = fresh.summaries[0].current.as_ref().unwrap();
    assert_eq!(point.sample_start_ms, NOW + 180_000);
    assert_eq!(point.median_micro_usd, 8_000);
    assert_eq!(cards["siwc"], cards["bps"]);
    assert_eq!(cards["siwc"].available_basis_points, 6_500);
    drop(telemetry);
    std::fs::remove_dir_all(root).unwrap();
}
