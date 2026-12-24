use super::*;
use zenith_relay_core::{
    ApiEquivalentUsage, ObservedUsageSums,
    pricing::PriceSource,
    usage::{API_EQUIVALENT_AGGREGATE_SQL, USAGE_CONTEXT_BAND_SQL, USAGE_PRICE_CLASS_SQL},
};

fn reference_totals(connection: &Connection, filter: &str, parameters: &[SqlValue]) -> UsageTotals {
    let read = |table| {
        connection
            .query_row(
                &format!(
                    "SELECT {} FROM {table}{filter}",
                    zenith_relay_core::usage_total_columns_sql!()
                ),
                params_from_iter(parameters.iter()),
                |row| UsageTotals::from_sql_counts(|column| row.get(column)),
            )
            .unwrap()
    };
    reference_merged_totals(read("request_logs"), read("usage_sends"))
}

fn reference_groups(
    connection: &Connection,
    query: &UsageQuery,
    key: &str,
    prices: &HashMap<String, ApiEquivalentSummary>,
) -> Vec<UsageGroup> {
    let mut groups: Vec<_> = super::performance::reference_full_view_groups(connection, query, key)
        .into_iter()
        .map(|(key, mut totals)| {
            totals.api_equivalent = prices.get(&key).copied().unwrap_or_default();
            UsageGroup {
                key,
                label: None,
                totals,
            }
        })
        .collect();
    groups.sort_by_key(|group| std::cmp::Reverse(group.totals.requests));
    groups
}

#[derive(Default)]
struct ReferencePrices {
    total: ApiEquivalentSummary,
    models: HashMap<String, ApiEquivalentSummary>,
    members: HashMap<String, ApiEquivalentSummary>,
    sources: Vec<PriceSource>,
}

// Independent view scan for the text-only report fixture.
fn reference_text_prices(
    connection: &Connection,
    filter: &str,
    parameters: &[SqlValue],
    resolver: &CatalogPriceResolver<'_>,
) -> ReferencePrices {
    let mut statement = connection
        .prepare(&format!(
            "SELECT CASE WHEN account_id IS NULL THEN 'source' ELSE 'account' END,
             COALESCE(account_id, source_id), COALESCE(resolved_model, requested_model, ''),
             {USAGE_PRICE_CLASS_SQL}, {USAGE_CONTEXT_BAND_SQL}, {API_EQUIVALENT_AGGREGATE_SQL}
             FROM usage_sends{filter} GROUP BY 1, 2, 3, 4, 5"
        ))
        .unwrap();
    let mut rows = statement.query(params_from_iter(parameters)).unwrap();
    let mut prices = ReferencePrices::default();
    while let Some(row) = rows.next().unwrap() {
        let kind: String = row.get(0).unwrap();
        let member: String = row.get(1).unwrap();
        let model: String = row.get(2).unwrap();
        let class: String = row.get(3).unwrap();
        let band: String = row.get(4).unwrap();
        let sums = ObservedUsageSums::from_priced_aggregate(
            |offset| row.get(5 + offset),
            |offset| row.get(5 + offset),
        )
        .unwrap();
        let usage =
            ApiEquivalentUsage::from_observed_sums(sums).with_aggregate_rates(&class, &band);
        let (price, source) = resolver.estimate_with_source(&kind, &member, Some(&model), usage);
        prices.total.merge(price);
        prices.models.entry(model).or_default().merge(price);
        prices.members.entry(member).or_default().merge(price);
        prices.sources.push(source);
    }
    prices
}

#[test]
fn split_totals_projections_preserve_counts_nulls_and_speed_guards() {
    let connection = Connection::open_in_memory().unwrap();
    let read = |columns: &str, filter: &str| {
        connection
            .query_row(
                &format!(
                    "WITH samples(success, latency_ms, ttft_ms, generation_ms,
             input_tokens, cached_input_tokens, cache_write_input_tokens,
             reasoning_tokens, output_tokens, total_tokens, is_image_usage) AS (VALUES
             (1, 100, 10, 50, 100, 50, 10, 1, 20, 120, 0),
             (0, 200, NULL, 100, 50, NULL, NULL, NULL, 5, 55, 0),
             (1, 0, NULL, 0, NULL, 0, 0, 0, 0, 0, 0),
             (1, 10, 0, 1, 10, 5, 0, 20, 5, 15, 0),
             (1, 1, 0, 1, 1, 0, 0, 0, 1000, 1001, 0),
             (1, 100, 20, 20, 0, NULL, 1, NULL, 1, NULL, 0),
             (1, 10000, 20, 5000, 10, NULL, 0, 0, 1000, 1010, 1))
             SELECT {columns} FROM samples{filter}"
                ),
                [],
                |row| UsageTotals::from_sql_counts(|column| row.get(column)),
            )
            .unwrap()
    };
    for filter in [
        "",
        " WHERE success = 0",
        " WHERE input_tokens IS NULL",
        " WHERE 0",
    ] {
        let full = read(zenith_relay_core::usage_total_columns_sql!(), filter);
        let request = read(zenith_relay_core::usage_total_columns_sql!(logical), filter);
        let send = read(
            zenith_relay_core::usage_total_columns_sql!(physical),
            filter,
        );
        assert_eq!(
            request,
            reference_merged_totals(full.clone(), UsageTotals::default()),
            "{filter}"
        );
        assert_eq!(
            send,
            reference_merged_totals(
                UsageTotals {
                    requests: full.requests,
                    ..UsageTotals::default()
                },
                full.clone(),
            ),
            "{filter}"
        );
        assert_eq!(usage::combine_totals(request, send), full, "{filter}");
    }
}

#[test]
fn generation_timing_matches_between_the_write_cache_and_sql_reports() {
    use super::super::usage::{RollupTokenSample, UsageTotalsSample};

    let connection = Connection::open_in_memory().unwrap();
    let mut query = connection
        .prepare(&format!(
            "SELECT {} FROM (SELECT ?1 AS success, ?2 AS is_image_usage, 100 AS latency_ms,
             NULL AS ttft_ms, ?3 AS generation_ms, ?4 AS output_tokens,
             ?5 AS reasoning_tokens)",
            zenith_relay_core::usage_total_columns_sql!(logical)
        ))
        .unwrap();
    let timing = |totals: UsageTotals| {
        [
            totals.generation_ms,
            totals.generation_samples,
            totals.generation_output_tokens,
        ]
    };
    for (output, reasoning, ms, success, image, expected) in [
        (Some(61), Some(10), Some(50), true, false, [50, 1, 50]),
        (Some(62), Some(10), Some(50), true, false, [0, 0, 0]),
        (Some(51), None, Some(50), true, false, [50, 1, 50]),
        (Some(11), Some(10), Some(50), true, false, [0, 0, 0]),
        (Some(5), Some(10), Some(50), true, false, [0, 0, 0]),
        (None, Some(10), Some(50), true, false, [0, 0, 0]),
        (Some(61), Some(10), None, true, false, [0, 0, 0]),
        (Some(61), Some(10), Some(50), false, false, [0, 0, 0]),
        (Some(61), Some(10), Some(50), true, true, [0, 0, 0]),
    ] {
        let stored = query
            .query_row(
                params![
                    success,
                    image,
                    ms.map(sql_u64),
                    output.map(sql_u64),
                    reasoning.map(sql_u64)
                ],
                |row| UsageTotals::from_sql_counts(|column| row.get(column)),
            )
            .unwrap();
        let cached = UsageTotalsSample {
            success,
            is_image: image,
            latency_ms: 100,
            generation_ms: ms,
            reasoning_tokens: reasoning,
            tokens: RollupTokenSample {
                output,
                ..Default::default()
            },
            ..Default::default()
        }
        .request_totals();
        assert_eq!(timing(stored), expected);
        assert_eq!(timing(cached), expected);
    }
}

#[test]
fn all_time_report_keeps_retained_groups_and_archived_prices_separate() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    let mut first = aggregate_test_event("retry", 1, 10, 0, None, 2);
    first.resolved_model = Some("alpha".into());
    let mut second = aggregate_test_event("retry", 2, 20, 0, None, 3);
    second.source_id = "second".into();
    let mut legacy = aggregate_test_event("legacy", 1, 5, 0, None, 1);
    legacy.source_id = "second".into();
    legacy.requested_model = Some("alpha".into());
    legacy.resolved_model = None;
    legacy.reasoning_tokens = Some(3);
    let mut archived = aggregate_test_event("archived", 1, 40, 0, None, 5);
    archived.source_id = "archive-source".into();
    archived.resolved_model = Some("archive-model".into());
    for event in [first, second, legacy, archived] {
        database.record(&event).unwrap();
    }

    let price = ApiModelPriceOverride {
        input_micro_usd_per_million: 1_000_000,
        output_micro_usd_per_million: 1_000_000,
        ..Default::default()
    };
    let catalog = test_pricing_catalog();
    let context = test_pricing_context(
        &BTreeMap::from([
            ("alpha".into(), price),
            ("model".into(), price),
            ("archive-model".into(), price),
        ]),
        &BTreeMap::new(),
    );
    let value = |tokens| ApiEquivalentSummary {
        micro_usd: tokens,
        priced_tokens: tokens,
        unpriced_tokens: 0,
    };
    let query = UsageQuery {
        include_events: Some(false),
        ..Default::default()
    };
    let connection = database.lock_connection().unwrap();
    connection
        .execute_batch(
            "DELETE FROM request_attempts WHERE request_id IN ('legacy', 'archived');
             DELETE FROM request_logs WHERE request_id = 'archived';
             UPDATE request_attempts SET reasoning_tokens = -1
             WHERE request_id = 'retry' AND attempt = 1;",
        )
        .unwrap();
    let mut totals = reference_totals(&connection, "", &[]);
    totals.api_equivalent = value(86);
    let models = reference_groups(
        &connection,
        &query,
        "COALESCE(resolved_model, requested_model, '')",
        &HashMap::from([("alpha".into(), value(18)), ("model".into(), value(23))]),
    );
    let members = reference_groups(
        &connection,
        &query,
        "COALESCE(account_id, source_id, '')",
        &HashMap::from([("source".into(), value(12)), ("second".into(), value(29))]),
    );
    drop(connection);

    // Cold grouped read first; the other views reuse the same retained totals.
    for (include_models, include_members) in
        [(true, true), (true, false), (false, true), (false, false)]
    {
        let page = database
            .usage_page_with_pricing(
                &UsageQuery {
                    include_models: Some(include_models),
                    include_pool_members: Some(include_members),
                    ..query.clone()
                },
                &catalog,
                &context,
            )
            .unwrap();
        assert_eq!(page.total, 3);
        assert_eq!(page.totals, totals);
        assert_eq!(
            page.models.as_slice(),
            if include_models { &models[..] } else { &[] }
        );
        assert_eq!(
            page.pool_members.as_slice(),
            if include_members { &members[..] } else { &[] }
        );
    }
    for scoped in [
        UsageQuery {
            success: Some(true),
            ..query.clone()
        },
        UsageQuery {
            range: Some(zenith_relay_core::protocol::UsageRange::Custom),
            ..query.clone()
        },
        UsageQuery {
            bucket_ms: Some(60_000),
            ..query
        },
    ] {
        let page = database
            .usage_page_with_pricing(&scoped, &catalog, &context)
            .unwrap();
        assert_eq!(page.total, 3);
        assert_eq!(page.totals.api_equivalent, value(41), "{scoped:?}");
    }
}

#[test]
fn all_time_report_and_pool_keep_their_legacy_pricing_rules() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    let archived = aggregate_test_event("archived", 1, 10, 0, None, 2);
    let mut attempt = aggregate_test_event("unrecorded-attempt", 1, 20, 0, None, 3);
    let mut legacy = aggregate_test_event("unrecorded-legacy", 1, 5, 0, None, 1);
    attempt.source_id = "unrecorded".into();
    legacy.source_id = "unrecorded".into();
    for event in [archived, attempt, legacy] {
        database.record(&event).unwrap();
    }
    database
        .lock_connection()
        .unwrap()
        .execute_batch(
            "DELETE FROM request_attempts WHERE request_id IN ('archived', 'unrecorded-legacy');
             DELETE FROM request_logs WHERE request_id = 'archived';
             UPDATE usage_candidate_rollups SET output_samples = 0, total_samples = 0;
             DELETE FROM usage_candidate_rollups WHERE candidate_id = 'unrecorded';
             UPDATE request_logs SET usage_aggregate_recorded = 0 WHERE source_id = 'unrecorded';
             UPDATE request_attempts SET usage_aggregate_recorded = 0 WHERE source_id = 'unrecorded';",
        )
        .unwrap();
    let catalog = test_pricing_catalog();
    let context = test_pricing_context(
        &BTreeMap::from([(
            "model".into(),
            ApiModelPriceOverride {
                input_micro_usd_per_million: 1_000_000,
                output_micro_usd_per_million: 1_000_000,
                ..Default::default()
            },
        )]),
        &BTreeMap::new(),
    );
    let report = database
        .usage_page_with_pricing(
            &UsageQuery {
                include_events: Some(false),
                ..Default::default()
            },
            &catalog,
            &context,
        )
        .unwrap();
    assert_eq!(report.totals.api_equivalent.micro_usd, 39);
    assert_eq!(report.models[0].totals.api_equivalent.micro_usd, 39);
    assert_eq!(report.pool_members[0].totals.api_equivalent.micro_usd, 29);

    let pool = database
        .api_equivalents_with_pricing(&catalog, &context)
        .unwrap();
    assert_eq!(pool.sources.len(), 1);
    assert_eq!(pool.sources["source"].micro_usd, 12);
}

#[test]
fn report_aggregates_match_independent_scans_with_retries_filters_and_price_rounding() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    for index in 0..36 {
        let mut event = aggregate_test_event(
            &format!("synthetic-summary-{index}"),
            1,
            1 + index * 7,
            3,
            Some("5m".into()),
            2 + index,
        );
        event.source_id = format!("source-{}", index % 3);
        event.account_id = (index % 2 == 0).then(|| format!("account-{}", index % 4));
        event.resolved_model = Some(
            if index % 5 == 0 {
                "unknown-model"
            } else {
                "gpt-5.4"
            }
            .into(),
        );
        event.cached_input_tokens = (index % 3 == 0).then_some(1);
        event.reasoning_tokens = (index % 4 == 0).then_some(2);
        event.applied_service_tier =
            Some(["standard", "priority", "flex", "future_tier"][index as usize % 4].into());
        if index % 13 == 0 {
            event.input_tokens = Some(300_000);
            event.total_tokens = Some(300_000 + 2 + index);
        }
        event.ttft_ms = Some(10);
        event.latency_ms = 100;
        database.record(&event).unwrap();
        if index % 3 == 0 {
            event.attempt = 2;
            event.success = false;
            event.http_status = 503;
            event.source_id = "retried-source".into();
            event.account_id = None;
            database.record(&event).unwrap();
        }
    }
    let catalog = test_pricing_catalog();
    let context = test_pricing_context(&BTreeMap::new(), &BTreeMap::new());
    let resolver = CatalogPriceResolver::new(&catalog, &context);
    let connection = database.connection.lock().unwrap();
    connection.execute_batch(
        "UPDATE request_logs SET created_at = datetime('2026-01-01', '+' || (id % 4) || ' hours');
         UPDATE request_attempts SET created_at = (SELECT created_at FROM request_logs WHERE request_logs.request_id = request_attempts.request_id);
         UPDATE request_attempts SET created_at = datetime(created_at, '-1 hour')
         WHERE attempt = 1 AND request_id IN (SELECT request_id FROM request_logs WHERE attempt = 2);
         DELETE FROM request_attempts WHERE request_id = 'synthetic-summary-1';
         DELETE FROM request_attempts WHERE request_id = 'synthetic-summary-0' AND attempt = 2;",
    ).unwrap();
    let start_ms = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
        .unwrap()
        .timestamp_millis() as u64;
    for mut query in [
        UsageQuery {
            from_ms: Some(1),
            ..Default::default()
        },
        UsageQuery {
            source_or_account_query: Some("account".into()),
            ..Default::default()
        },
        UsageQuery {
            model_query: Some("gpt".into()),
            ..Default::default()
        },
        UsageQuery {
            success: Some(false),
            ..Default::default()
        },
        UsageQuery {
            request_id_query: Some("absent".into()),
            ..Default::default()
        },
        UsageQuery {
            from_ms: Some(start_ms + 123_456),
            to_ms: Some(start_ms + 7_200_000),
            ..Default::default()
        },
    ] {
        let filter = usage_filter(&query);
        let where_sql = filter.where_sql();
        let parameters = filter.parameters();
        let equivalents = reference_text_prices(&connection, where_sql, parameters, &resolver);
        let mut totals = reference_totals(&connection, where_sql, parameters);
        totals.api_equivalent = equivalents.total;
        let models = reference_groups(
            &connection,
            &query,
            "COALESCE(resolved_model, requested_model, '')",
            &equivalents.models,
        );
        let members = reference_groups(
            &connection,
            &query,
            "COALESCE(account_id, source_id, '')",
            &equivalents.members,
        );
        let expected_count: i64 = connection
            .query_row(
                &format!("SELECT COUNT(*) FROM usage_sends{where_sql}"),
                params_from_iter(parameters),
                |row| row.get(0),
            )
            .unwrap();
        for bucket_ms in [None, Some(3_600_000), Some(900_000)] {
            query.bucket_ms = bucket_ms;
            let buckets = independent_windows(&connection, &query, &resolver);
            for (include_models, include_members) in
                [(true, true), (false, false), (true, false), (false, true)]
            {
                query.include_models = Some(include_models);
                query.include_pool_members = Some(include_members);
                let actual =
                    usage::scoped_report_summary(&connection, &query, &filter, &resolver).unwrap();
                assert_eq!(actual.totals, totals, "{query:?}");
                assert_eq!(actual.buckets, buckets, "{query:?}");
                assert_eq!(actual.sends, expected_count as u64);
                assert_eq!(
                    actual.models.as_slice(),
                    if include_models { &models[..] } else { &[] }
                );
                assert_eq!(
                    actual.members.as_slice(),
                    if include_members { &members[..] } else { &[] }
                );
                assert_eq!(
                    actual.price_source,
                    resolver
                        .pricing_metadata(totals.api_equivalent, &equivalents.sources)
                        .price_source
                );
            }
        }
    }
}

#[test]
fn period_price_rounds_before_comparing_with_individually_priced_buckets() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    let mut event = aggregate_test_event("rounding-first", 1, 1, 0, None, 0);
    event.requested_model = Some("gpt-rounding-test".into());
    event.resolved_model = event.requested_model.clone();
    database.record(&event).unwrap();
    event.request_id = "rounding-second".into();
    database.record(&event).unwrap();
    database.lock_connection().unwrap().execute_batch(
        "UPDATE request_logs SET created_at = CASE request_id WHEN 'rounding-first'
            THEN '1970-01-01 00:00:00' ELSE '1970-01-01 01:00:00' END;
         UPDATE request_attempts SET created_at =
            (SELECT created_at FROM request_logs WHERE request_logs.request_id = request_attempts.request_id);",
    ).unwrap();
    let catalog = PricingCatalog::from_litellm_json(
        r#"{"gpt-rounding-test":{"litellm_provider":"openai","input_cost_per_token":0.0000004,"output_cost_per_token":0.0000004}}"#,
    )
    .unwrap();
    let page = database
        .usage_page_with_pricing(
            &UsageQuery {
                from_ms: Some(0),
                bucket_ms: Some(3_600_000),
                ..Default::default()
            },
            &catalog,
            &PricingContext::default(),
        )
        .unwrap();
    assert_eq!(page.totals.api_equivalent.micro_usd, 1);
    assert_eq!(page.totals.api_equivalent.priced_tokens, 2);
    assert_eq!(page.buckets.len(), 2);
    for bucket in page.buckets {
        assert_eq!(bucket.totals.api_equivalent.micro_usd, 0);
        assert_eq!(bucket.totals.api_equivalent.priced_tokens, 1);
    }
}

fn independent_windows(
    connection: &Connection,
    query: &UsageQuery,
    resolver: &CatalogPriceResolver<'_>,
) -> Vec<UsageBucket> {
    let Some(bucket_ms) = query.bucket_ms else {
        return Vec::new();
    };
    let filter = usage_filter(query);
    let where_sql = filter.where_sql();
    let parameters = filter.parameters();
    let start = SqlValue::Integer(query.from_ms.unwrap_or_default() as i64);
    let bucket = SqlValue::Integer(bucket_ms as i64);
    let bucket_parameters = [start.clone(), start, bucket.clone(), bucket];
    let bucket_sql = "? + ((CAST(strftime('%s', created_at) AS INTEGER) * 1000 - ?) / ?) * ?";
    let keys = connection
        .prepare(&format!(
            "SELECT DISTINCT {bucket_sql} FROM usage_sends{where_sql} ORDER BY 1"
        ))
        .unwrap()
        .query_map(
            params_from_iter(bucket_parameters.iter().chain(parameters.iter())),
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    let mut expected = Vec::new();
    for key in keys {
        let conjunction = if where_sql.is_empty() {
            " WHERE"
        } else {
            " AND"
        };
        let bucket_filter = format!("{where_sql}{conjunction} {bucket_sql} = ?");
        let mut window_parameters = parameters.to_vec();
        window_parameters.extend_from_slice(&bucket_parameters);
        window_parameters.push(SqlValue::Integer(key));
        let mut totals = reference_totals(connection, &bucket_filter, &window_parameters);
        totals.api_equivalent =
            reference_text_prices(connection, &bucket_filter, &window_parameters, resolver).total;
        expected.push(zenith_relay_core::protocol::UsageBucket {
            start_ms: key as u64,
            totals,
        });
    }
    expected
}
