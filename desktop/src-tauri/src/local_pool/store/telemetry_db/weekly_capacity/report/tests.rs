use super::*;

const NOW: u64 = 2_000_000_000_000;

fn measurement(ledger: &str, cost: u64, at: u64) -> Measurement {
    Measurement {
        ledger: ledger.into(),
        account_ids: vec![ledger.into()],
        at_ms: at,
        from_ms: at - 60_000,
        reset_at_ms: NOW + 6 * DAY_MS,
        plan: "plus".into(),
        pricing_revision: "v1".into(),
        consumed: 500,
        micro_usd: Some(cost),
        pricing_coverage_basis_points: 10_000,
        event: None,
        usage_fingerprint: None,
        workload: Some(workload::Workload {
            key: "model-default".into(),
            label: "model".into(),
            models: vec!["model".into()],
            cache_band: 75,
            output_band: 10,
        }),
    }
}

fn observed(
    rows: &[Measurement],
    from: u64,
    to: u64,
    bucket: u64,
    now: u64,
) -> WeeklyCapacityReport {
    build_report(rows, rows, from, to, bucket, now)
}

#[test]
fn medians_have_one_vote_per_ledger_not_one_vote_per_request() {
    let rows = vec![
        measurement("a", 900, NOW - 2000),
        measurement("a", 100, NOW - 1000),
        measurement("b", 200, NOW),
        measurement("c", 300, NOW),
    ];
    let report = observed(&rows, NOW - HOUR_MS, NOW, HOUR_MS, NOW);
    let point = report.groups[0].current.as_ref().unwrap();
    assert_eq!(point.account_count, 3);
    assert_eq!(point.median_micro_usd, 200);
    assert_eq!((point.low_micro_usd, point.high_micro_usd), (100, 300));
    assert_eq!(point.consumed_basis_points, 1500);
    assert_eq!(report.groups[0].points[0].account_count, 1);
    assert_eq!(report.groups[0].points[0].median_micro_usd, 100);
}

#[test]
fn all_models_deduplicates_ledgers_before_taking_the_median() {
    let mut rows = vec![
        measurement("a", 1_000, NOW - 5_000),
        measurement("d", 400, NOW - 1_000),
    ];
    for (ledger, cost, at) in [
        ("a", 100, NOW - 4_000),
        ("b", 200, NOW - 3_000),
        ("c", 300, NOW - 2_000),
    ] {
        let mut value = measurement(ledger, cost, at);
        value.workload.as_mut().unwrap().key = "another-model".into();
        rows.push(value);
    }
    let report = observed(&rows, NOW - HOUR_MS, NOW, HOUR_MS, NOW);
    assert_eq!(report.groups.len(), 2);
    assert_eq!(report.summaries.len(), 1);
    let summary = &report.summaries[0];
    let point = summary.current.as_ref().unwrap();
    assert_eq!(point.account_count, 4);
    assert_eq!(point.consumed_basis_points, 2_000);
    assert_eq!(point.median_micro_usd, 250);
    assert_eq!(summary.points[0].account_count, 4);
    assert_eq!(summary.points[0].median_micro_usd, 250);
    // A mean of the two model medians would be 450, not this ledger median.
    let json = serde_json::to_value(report).unwrap();
    assert!(json["summaries"][0].get("pricingRevision").is_none());
    assert_eq!(json["groups"][0]["pricingRevision"], "v1");
    assert_eq!(json["summaries"][0]["current"]["medianMicroUsd"], 250);
    assert_eq!(json["models"][0]["model"], "model");
    assert_eq!(json["models"][0]["plan"], "plus");
    assert_eq!(json["models"][0]["current"]["medianMicroUsd"], 250);
    assert_eq!(json["models"][0]["current"]["accountCount"], 4);
    assert!(json["models"][0].get("summary").is_none());
}

#[test]
fn model_choice_limit_does_not_truncate_all_model_evidence() {
    let rows = (1..=33)
        .map(|index| {
            let mut value = measurement(&format!("ledger-{index}"), index, NOW - 1_000);
            value.workload.as_mut().unwrap().key = format!("model-{index}");
            value
        })
        .collect::<Vec<_>>();
    let report = observed(&rows, NOW - HOUR_MS, NOW, HOUR_MS, NOW);
    assert_eq!(report.groups.len(), 32);
    let point = report.summaries[0].current.as_ref().unwrap();
    assert_eq!(point.account_count, 33);
    assert_eq!(point.median_micro_usd, 17);
    assert_eq!(report.models.len(), 1);
    assert_eq!(
        report.models[0]
            .summary
            .current
            .as_ref()
            .unwrap()
            .account_count,
        33
    );
}

#[test]
fn plan_and_model_history_use_each_buckets_own_prices() {
    let original = measurement("a", 100, NOW - DAY_MS);
    let mut plan = measurement("b", 200, NOW - 1_000);
    plan.plan = "pro".into();
    let mut workload = measurement("c", 300, NOW - 2_000);
    workload.workload.as_mut().unwrap().key = "other-model".into();
    let mut price = measurement("d", 400, NOW - 1_000);
    price.pricing_revision = "v2".into();
    let current = [price.clone(), plan.clone()];
    let report = build_report(
        &[original, plan, workload, price],
        &current,
        NOW - 2 * DAY_MS,
        NOW,
        HOUR_MS,
        NOW,
    );
    assert_eq!(report.groups.len(), 4);
    assert_eq!(report.summaries.len(), 2);
    assert_eq!(report.models.len(), 2);
    let plus = report.summaries.iter().find(|s| s.plan == "plus").unwrap();
    let model = report
        .models
        .iter()
        .find(|m| m.summary.plan == "plus")
        .unwrap();
    for series in [plus, &model.summary] {
        assert_eq!(series.points.len(), 2);
        assert_eq!(series.points[0].median_micro_usd, 100);
        assert_eq!(series.points[1].median_micro_usd, 400);
        assert_eq!(series.points[1].account_count, 1);
        assert_eq!(series.current.as_ref().unwrap().median_micro_usd, 400);
    }
    let pro = report.summaries.iter().find(|s| s.plan == "pro").unwrap();
    assert_eq!(pro.points.len(), 1);
    assert_eq!(pro.points[0].median_micro_usd, 200);
}

#[test]
fn month_keeps_daily_history_and_gaps_beyond_the_detail_limit() {
    let from = NOW - 30 * DAY_MS;
    let mut rows = Vec::new();
    for day in (0..30).filter(|&day| day != 13) {
        for change in 1..=3 {
            let cost = 100 + day * 3 + change;
            let mut value = measurement("a", cost, from + day * DAY_MS + change * HOUR_MS);
            value.pricing_revision = format!("price-{cost}");
            rows.push(value);
        }
    }
    rows.reverse();
    let report = build_report(&rows, &[], from, NOW, DAY_MS, NOW);
    assert_eq!(report.groups.len(), 32);
    assert_eq!(report.summaries.len(), 1);
    assert_eq!(report.models.len(), 1);
    for series in [&report.summaries[0], &report.models[0].summary] {
        let points: Vec<_> = series
            .points
            .iter()
            .map(|p| (p.at_ms, p.median_micro_usd))
            .collect();
        let expected: Vec<_> = (0..30)
            .filter(|&d| d != 13)
            .map(|d| (from + d * DAY_MS, 103 + d * 3))
            .collect();
        assert_eq!(points, expected);
        assert!(series.current.is_none());
    }
}

#[test]
fn simultaneous_price_revisions_choose_one_regardless_of_row_order() {
    let a = measurement("a", 100, NOW);
    let mut b = measurement("b", 900, NOW);
    b.pricing_revision = "v2".into();
    for rows in [[&a, &b], [&b, &a]] {
        let point = comparable_point(NOW, &rows).unwrap();
        assert_eq!(point.account_count, 1);
        assert_eq!(point.median_micro_usd, 900);
    }
}

#[test]
fn model_choices_do_not_attribute_mixed_intervals_to_one_model() {
    let single = measurement("a", 100, NOW - 2_000);
    let mut mixed = measurement("b", 9_000, NOW - 1_000);
    let workload = mixed.workload.as_mut().unwrap();
    workload.key = "mixed".into();
    workload.label = "model · standard · short · high + other · standard · short · high".into();
    workload.models = vec!["model".into(), "other".into()];
    let mut other = measurement("c", 300, NOW);
    let workload = other.workload.as_mut().unwrap();
    workload.key = "other".into();
    workload.label = "other · standard · short · high".into();
    workload.models = vec!["other".into()];
    let report = observed(&[single, mixed, other], NOW - HOUR_MS, NOW, HOUR_MS, NOW);
    assert_eq!(
        report.summaries[0].current.as_ref().unwrap().account_count,
        3
    );
    assert_eq!(report.models.len(), 2);
    assert_eq!(report.models[0].model, "other");
    for model in &report.models {
        let current = model.summary.current.as_ref().unwrap();
        assert_eq!(current.account_count, 1);
        assert_eq!(
            current.median_micro_usd,
            if model.model == "model" { 100 } else { 300 }
        );
    }
}

#[test]
fn legacy_workloads_keep_single_model_history_without_inventing_mixed_splits() {
    for (label, expected) in [
        ("model · standard · short · high", Some("model")),
        (
            "model · standard · short · high + model · priority · long · low",
            Some("model"),
        ),
        (
            "model · standard · short · high + other · priority · long · low",
            None,
        ),
        ("", None),
    ] {
        let workload: workload::Workload = serde_json::from_value(serde_json::json!({
            "key":"legacy", "label":label, "cache_band":75, "output_band":10
        }))
        .unwrap();
        assert_eq!(workload.single_model(), expected);
    }
}

#[test]
fn prefers_fresh_evidence_then_expires_stale_values_and_resets() {
    let stale = measurement("a", 900, NOW - 2 * DAY_MS);
    let fresh = measurement("b", 100, NOW);
    let report = observed(
        &[stale.clone(), fresh.clone()],
        NOW - 30 * DAY_MS,
        NOW,
        DAY_MS,
        NOW,
    );
    assert_eq!(
        report.groups[0].current.as_ref().unwrap().median_micro_usd,
        100
    );
    assert!(!report.groups[0].stale);
    assert_eq!(
        report.summaries[0]
            .current
            .as_ref()
            .unwrap()
            .median_micro_usd,
        100
    );
    assert!(!report.summaries[0].stale);
    let report = observed(
        std::slice::from_ref(&stale),
        NOW - 30 * DAY_MS,
        NOW,
        DAY_MS,
        NOW,
    );
    assert!(report.groups[0].stale);
    assert_eq!(
        report.groups[0].current.as_ref().unwrap().median_micro_usd,
        900
    );
    assert!(report.summaries[0].stale);
    assert_eq!(
        report.summaries[0]
            .current
            .as_ref()
            .unwrap()
            .median_micro_usd,
        900
    );
    let report = observed(&[stale], NOW - 30 * DAY_MS, NOW, DAY_MS, NOW + 2 * DAY_MS);
    assert!(report.groups[0].current.is_none());
    assert!(report.summaries[0].current.is_none());
    let mut reset = fresh.clone();
    reset.at_ms += 1;
    reset.event = Some(CapacityEventKind::Reset);
    reset.micro_usd = None;
    reset.workload = None;
    let report = build_report(
        &[fresh, reset.clone(), reset],
        &[],
        NOW - DAY_MS,
        NOW + 1,
        HOUR_MS,
        NOW + 1,
    );
    assert!(report.groups[0].current.is_none());
    assert_eq!(report.events[0].count, 1);
    assert_eq!(report.groups[0].points.len(), 1);
    assert!(report.summaries[0].current.is_none());
    assert_eq!(report.summaries[0].points.len(), 1);
}
