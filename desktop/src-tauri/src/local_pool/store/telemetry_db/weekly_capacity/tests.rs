pub(super) use super::super::record_test_weekly_send as usage;
use super::*;
use zenith_relay_core::{
    pricing::{PricingCatalog, PricingContext},
    quota::QuotaWindowKind,
};

pub(super) const NOW: u64 = 2_000_000_000_000;

pub(super) fn window(at: u64, remaining: u16) -> QuotaWindow {
    serde_json::from_value(serde_json::json!({
        "kind":"secondary", "windowStartMs":NOW - DAY_MS, "resetAtMs":NOW + 6 * DAY_MS,
        "availableBasisPoints":remaining, "windowMinutes":10080, "observedAtMs":at,
    }))
    .unwrap()
}

fn catalog() -> PricingCatalog {
    PricingCatalog::from_litellm_payload(
        &serde_json::json!({"model":{
            "litellm_provider":"openai", "input_cost_per_token":0.000002,
            "cache_read_input_token_cost":0.0000005, "output_cost_per_token":0.00001,
        }}),
        Some("synthetic-v1".into()),
        Some(1),
        false,
    )
    .unwrap()
}

pub(super) fn database() -> (std::path::PathBuf, TelemetryDb) {
    let root = crate::files::test_temp_root("capacity");
    let database = TelemetryDb::open(&root.join("test.sqlite")).unwrap();
    (root, database)
}

fn observe(database: &TelemetryDb, at: u64, remaining: u16, plan: &str, revision: &str) {
    database
        .observe_weekly_capacity(
            CapacityObservation {
                ledger: "synthetic-ledger",
                account_ids: &["a".into(), "b".into()],
                plan,
                window: &window(at, remaining),
                pricing_revision: revision,
                now_ms: at,
                relay_only_since_ms: 0,
            },
            &catalog(),
            &PricingContext::default(),
        )
        .unwrap();
}

fn report(database: &TelemetryDb, now: u64) -> serde_json::Value {
    serde_json::to_value(
        database
            .weekly_capacity_report(
                WeeklyCapacityQuery::default(),
                now,
                &[CapacityObservation {
                    ledger: "synthetic-ledger",
                    account_ids: &["a".into(), "b".into()],
                    plan: "plus",
                    window: &window(now, 9_500),
                    pricing_revision: "v1",
                    now_ms: now,
                    relay_only_since_ms: 0,
                }],
                &WeeklyCapacityCoverage::default(),
            )
            .unwrap(),
    )
    .unwrap()
}

#[test]
fn weekly_capacity_does_not_treat_image_usage_as_text_quota_evidence() {
    for (flag, payload) in [
        (1, None),
        (0, Some(r#"{"generatedImages":1,"outputImageTokens":20}"#)),
    ] {
        let (root, database) = database();
        observe(&database, NOW, 10_000, "plus", "v1");
        usage(&database, "text", "a", NOW + 20_000, Some(80));
        usage(&database, "image", "b", NOW + 30_000, Some(0));
        {
            let connection = database.lock_connection().unwrap();
            for table in ["request_logs", "request_attempts"] {
                connection
                    .execute(
                        &format!("UPDATE {table} SET is_image_usage = ?1, image_usage_json = ?2 WHERE request_id = 'image'"),
                        params![flag, payload],
                    )
                    .unwrap();
            }
        }
        observe(&database, NOW + 60_000, 9_500, "plus", "v1");
        assert!(
            report(&database, NOW + 60_000)["groups"]
                .as_array()
                .unwrap()
                .is_empty(),
            "complete token counters do not prove images consumed the text quota window"
        );
        usage(&database, "later-text", "a", NOW + 90_000, Some(80));
        observe(&database, NOW + 120_000, 9_000, "plus", "v1");
        assert_eq!(
            report(&database, NOW + 120_000)["groups"]
                .as_array()
                .unwrap()
                .len(),
            1,
            "the next text-only interval can establish fresh evidence"
        );
        drop(database);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn weekly_workload_uses_reported_input_cache_and_output_counts() {
    let database = TelemetryDb::open(std::path::Path::new(":memory:")).unwrap();
    usage(&database, "complete", "a", NOW + 10_000, Some(80));
    usage(&database, "partial", "a", NOW + 20_000, Some(80));
    let connection = database.lock_connection().unwrap();
    let catalog = catalog();
    let pricing = PricingContext::default();
    let measure = || {
        workload::measure(
            &connection,
            &["a".into()],
            NOW,
            NOW + 30_000,
            &catalog,
            &pricing,
        )
        .unwrap()
    };

    assert_eq!(measure().unwrap().cost, 560);
    for (column, value) in [
        ("input_tokens", 100),
        ("cached_input_tokens", 80),
        ("output_tokens", 20),
    ] {
        connection
            .execute(
                &format!(
                    "UPDATE request_attempts SET {column} = NULL WHERE request_id = 'partial'"
                ),
                [],
            )
            .unwrap();
        assert!(measure().is_none(), "{column}");
        connection
            .execute(
                &format!("UPDATE request_attempts SET {column} = ?1 WHERE request_id = 'partial'"),
                [value],
            )
            .unwrap();
    }
    connection
        .execute(
            "UPDATE request_attempts SET total_tokens = NULL WHERE request_id = 'partial'",
            [],
        )
        .unwrap();
    assert_eq!(measure().unwrap().cost, 560);
}

#[test]
fn weekly_projection_reads_committed_capacity_without_waiting_for_the_writer() {
    use std::{
        sync::{Arc, mpsc},
        time::Duration,
    };

    let (root, database) = database();
    observe(&database, NOW, 10_000, "plus", "v1");
    usage(&database, "known", "a", NOW + 30_000, Some(80));
    observe(&database, NOW + 60_000, 9_500, "plus", "v1");
    let database = Arc::new(database);
    let project = |database: &TelemetryDb| {
        database
            .weekly_value_projections(&[CapacityObservation {
                ledger: "synthetic-ledger",
                account_ids: &["a".into(), "b".into()],
                plan: "plus",
                window: &window(NOW + 60_000, 9_500),
                pricing_revision: "v1",
                now_ms: NOW + 60_000,
                relay_only_since_ms: 0,
            }])
            .map(|projection| (projection, report(database, NOW + 60_000)))
    };
    let expected = project(&database).unwrap();
    assert!(!expected.0.is_empty());
    assert!(!expected.1["groups"].as_array().unwrap().is_empty());
    let writer = database.lock_connection().unwrap();
    writer
        .execute_batch("BEGIN IMMEDIATE; DELETE FROM weekly_capacity_anchors; DELETE FROM weekly_capacity_history")
        .unwrap();
    let (sent, received) = mpsc::channel();
    let reader = database.clone();
    let task = std::thread::spawn(move || sent.send(project(&reader)).unwrap());
    let sampled = received.recv_timeout(Duration::from_secs(5));
    // Release the writer and join even if the old locking path timed out.
    writer.execute_batch("ROLLBACK").unwrap();
    drop(writer);
    task.join().unwrap();
    assert_eq!(
        sampled
            .expect("capacity projection waited for the writer")
            .unwrap(),
        expected
    );
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn weekly_capacity_persists_anchors_and_counts_linked_routes_as_one_ledger() {
    let (root, database) = database();
    observe(&database, NOW, 10_000, "plus", "v1");
    drop(database);
    let database = TelemetryDb::open(&root.join("test.sqlite")).unwrap();
    usage(&database, "first", "a", NOW + 30_000, Some(80));
    usage(&database, "linked", "b", NOW + 40_000, Some(80));
    observe(&database, NOW + 60_000, 9_500, "plus", "v1");
    let value = report(&database, NOW + 60_000);
    assert_eq!(value["groups"].as_array().unwrap().len(), 1);
    assert_eq!(value["groups"][0]["current"]["accountCount"], 1);
    assert_eq!(value["groups"][0]["current"]["medianMicroUsd"], 11_200);
    let ids = vec!["a".into(), "b".into()];
    let current = window(NOW + 60_000, 9_500);
    let projected = |database: &TelemetryDb| {
        database
            .weekly_value_projections(&[CapacityObservation {
                ledger: "synthetic-ledger",
                account_ids: &ids,
                plan: "plus",
                window: &current,
                pricing_revision: "v1",
                now_ms: NOW + 60_000,
                relay_only_since_ms: 0,
            }])
            .unwrap()
    };
    let before_restart = projected(&database);
    assert_eq!(before_restart.len(), 2);
    assert_eq!(
        before_restart["a"].calibration.median_micro_usd,
        Some(11_200)
    );
    assert_eq!(before_restart["a"], before_restart["b"]);
    let scoped = |id: &str, linked_ids: Vec<String>| {
        database
            .weekly_capacity_report(
                WeeklyCapacityQuery {
                    account_id: Some(id.into()),
                    linked_ids,
                    ..Default::default()
                },
                NOW + 60_000,
                &[CapacityObservation {
                    ledger: "synthetic-ledger",
                    account_ids: &ids,
                    plan: "plus",
                    window: &current,
                    pricing_revision: "v1",
                    now_ms: NOW + 60_000,
                    relay_only_since_ms: 0,
                }],
                &WeeklyCapacityCoverage::default(),
            )
            .unwrap()
    };
    assert_eq!(scoped("b", vec![]).groups.len(), 1);
    assert!(scoped("unrelated", vec![]).groups.is_empty());
    // The selected method was added after the sample was recorded.
    let card = scoped("new", vec!["new".into(), "a".into(), "b".into()]);
    assert_eq!(card.groups.len(), 1);
    assert_eq!(card.groups[0].points.len(), 1);
    assert_eq!(card.groups[0].current.as_ref().unwrap().account_count, 1);
    let revision = database.weekly_capacity_revision();
    observe(&database, NOW + 60_000, 9_500, "plus", "v1");
    assert_eq!(database.weekly_capacity_revision(), revision);
    drop(database);
    let database = TelemetryDb::open(&root.join("test.sqlite")).unwrap();
    assert_eq!(projected(&database), before_restart);
    assert_eq!(
        report(&database, NOW + 60_000)["groups"][0]["current"]["medianMicroUsd"],
        11_200
    );
    database.clear().unwrap();
    assert!(projected(&database).is_empty());
    assert!(
        report(&database, NOW + 60_000)["groups"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cards_keep_eighty_percent_price_coverage_without_changing_overview_measurements() {
    for known in [3, 4] {
        let (root, database) = database();
        observe(&database, NOW, 10_000, "plus", "v1");
        for index in 0..known {
            usage(
                &database,
                &format!("priced-{index}"),
                "a",
                NOW + 30_000 + index * 1_000,
                Some(80),
            );
        }
        usage(&database, "unpriced", "a", NOW + 40_000, Some(80));
        {
            let connection = database.lock_connection().unwrap();
            for table in ["request_logs", "request_attempts"] {
                connection.execute(&format!("UPDATE {table} SET resolved_model = 'unpriced-model' WHERE request_id = 'unpriced'"), []).unwrap();
            }
        }
        observe(&database, NOW + 60_000, 9_500, "plus", "v1");
        let ids = vec!["a".into(), "b".into()];
        let quota = window(NOW + 60_000, 9_500);
        let values = database
            .weekly_value_projections(&[CapacityObservation {
                ledger: "synthetic-ledger",
                account_ids: &ids,
                plan: "plus",
                window: &quota,
                pricing_revision: "v1",
                now_ms: NOW + 60_000,
                relay_only_since_ms: 0,
            }])
            .unwrap();
        if known == 4 {
            assert_eq!(values["a"].calibration.pricing_coverage_basis_points, 8_000);
            // Four priced requests cost 1,120 microUSD over 5% consumption;
            // the unpriced fifth request must not inflate this to 28,000.
            assert_eq!(values["a"].calibration.median_micro_usd, Some(22_400));
        } else {
            assert!(values.is_empty());
        }
        // Overview still requires fully priced measurements. The card policy
        // cannot silently widen chart evidence or turn unknown prices into zero.
        assert!(
            report(&database, NOW + 60_000)["groups"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        drop(database);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn weekly_capacity_rejects_small_incomplete_expired_or_reversed_observations() {
    let (root, database) = database();
    observe(&database, NOW, 10_000, "plus", "v1");
    usage(&database, "unknown-cache", "a", NOW + 30_000, None);
    observe(&database, NOW + 60_000, 9_600, "plus", "v1");
    assert!(
        report(&database, NOW + 60_000)["groups"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    observe(&database, NOW + 120_000, 9_500, "plus", "v1");
    assert!(
        report(&database, NOW + 120_000)["groups"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    usage(&database, "known", "a", NOW + 150_000, Some(80));
    observe(&database, NOW + 180_000, 9_000, "plus", "v1");
    assert_eq!(
        report(&database, NOW + 180_000)["groups"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let revision = database.weekly_capacity_revision();
    observe(&database, NOW + 60_000, 8_000, "plus", "v1");
    assert_eq!(database.weekly_capacity_revision(), revision);
    assert!(report(&database, NOW + 4 * DAY_MS)["groups"][0]["current"].is_null());
    let mut expired = window(NOW + 200_000, 8_000);
    expired.reset_at_ms = Some(NOW + 100_000);
    database
        .observe_weekly_capacity(
            CapacityObservation {
                ledger: "synthetic-ledger",
                account_ids: &["a".into()],
                plan: "plus",
                window: &expired,
                pricing_revision: "v1",
                now_ms: NOW + 200_000,
                relay_only_since_ms: 0,
            },
            &catalog(),
            &PricingContext::default(),
        )
        .unwrap();
    assert_eq!(database.weekly_capacity_revision(), revision);
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn weekly_capacity_resets_and_plan_changes_are_events_but_catalog_refreshes_are_not() {
    let (root, database) = database();
    observe(&database, NOW, 10_000, "plus", "v1");
    usage(&database, "known", "a", NOW + 30_000, Some(80));
    observe(&database, NOW + 60_000, 9_500, "plus", "v1");
    observe(&database, NOW + 120_000, 10_000, "plus", "v1");
    assert!(report(&database, NOW + 120_000)["groups"][0]["current"].is_null());
    observe(&database, NOW + 180_000, 9_000, "pro", "v1");
    observe(&database, NOW + 240_000, 8_000, "pro", "v2");
    let value = report(&database, NOW + 240_000);
    let kinds = value["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["kind"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(kinds.contains(&"discontinuity"));
    assert!(kinds.contains(&"plan_changed"));
    assert!(!kinds.contains(&"pricing_changed"));
    assert_eq!(value["groups"].as_array().unwrap().len(), 1);
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn weekly_capacity_window_identity_does_not_confuse_burst_and_weekly_limits() {
    let anchor = Anchor {
        account_ids: vec!["a".into()],
        plan: "plus".into(),
        pricing_revision: "v1".into(),
        members: "a".into(),
        window: window(NOW, 9000),
        from_ms: NOW,
        remaining: 9000,
        calibration: None,
    };
    let mut next = anchor.clone();
    next.window.observed_at_ms += 60_000;
    next.window.kind = QuotaWindowKind::Primary;
    assert!(discontinuity(&anchor, &next) == Some(CapacityEventKind::Discontinuity));
    next = anchor.clone();
    next.window.window_start_ms = anchor.window.reset_at_ms;
    assert!(discontinuity(&anchor, &next) == Some(CapacityEventKind::Reset));
    next = anchor.clone();
    next.plan = "prolite".into();
    assert!(discontinuity(&anchor, &next) == Some(CapacityEventKind::PlanChanged));
}

#[test]
fn weekly_capacity_same_timestamp_corrections_invalidate_old_evidence() {
    let (root, database) = database();
    observe(&database, NOW, 10_000, "plus", "v1");
    usage(&database, "known", "a", NOW + 30_000, Some(80));
    observe(&database, NOW + 60_000, 9_500, "plus", "v1");
    observe(&database, NOW + 60_000, 9_600, "plus", "v1");
    let value = report(&database, NOW + 60_000);
    assert!(value["groups"].as_array().unwrap().is_empty());
    assert_eq!(value["events"][0]["kind"], "discontinuity");
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn weekly_capacity_maintenance_prunes_history_without_new_measurements() {
    let (root, database) = database();
    let now = zenith_relay_core::unix_time_ms();
    let connection = database.lock_connection().unwrap();
    connection
        .execute(
            "INSERT INTO weekly_capacity_history VALUES ('old', ?1, '{}')",
            [sql_u64(now - 31 * DAY_MS)],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO weekly_capacity_anchors VALUES ('old', ?1, '{}')",
            [sql_u64(now - 4 * DAY_MS)],
        )
        .unwrap();
    drop(connection);
    assert_eq!(database.maintain_usage().unwrap(), 1);
    assert!(
        report(&database, now)["groups"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(database.weekly_capacity_revision(), 1);
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn weekly_capacity_account_purge_removes_derived_shared_ledger_history() {
    let (root, database) = database();
    observe(&database, NOW, 10_000, "plus", "v1");
    usage(&database, "known", "a", NOW + 30_000, Some(80));
    observe(&database, NOW + 60_000, 9_500, "plus", "v1");
    database
        .replace_state_json_and_delete_account_data(&[], "a")
        .unwrap();
    assert!(
        report(&database, NOW + 60_000)["groups"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(database.capacity_seen.lock().unwrap().is_empty());
    assert_eq!(
        database
            .lock_connection()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM weekly_capacity_anchors", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap(),
        0
    );
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}
