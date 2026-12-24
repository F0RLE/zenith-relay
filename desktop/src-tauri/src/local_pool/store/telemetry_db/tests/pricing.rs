use super::*;

#[test]
fn generic_cache_write_catalog_updates_reprice_history_without_a_ttl_migration() {
    let root = crate::files::test_temp_root("relay-generic-cache-price");
    let database = TelemetryDb::open(&root.join("usage.sqlite")).unwrap();
    for (id, ttl) in [
        ("unspecified", None),
        ("provider-window", Some("17m".into())),
    ] {
        database
            .record(&aggregate_test_event(id, 1, 100, 40, ttl, 10))
            .unwrap();
    }
    let context = PricingContext::default();
    for (write_rate, expected) in [(0.0000025, 640), (0.0000031, 688)] {
        let catalog = PricingCatalog::from_litellm_payload(
            &serde_json::json!({"model":{
                "litellm_provider":"openai", "input_cost_per_token":0.000002,
                "output_cost_per_token":0.00001, "cache_creation_input_token_cost":write_rate
            }}),
            Some(format!("synthetic-price-{write_rate}")),
            Some(1),
            false,
        )
        .unwrap();
        let equivalents = database
            .api_equivalents_with_pricing(&catalog, &context)
            .unwrap();
        let value = equivalents.sources.get("source").unwrap();
        assert_eq!(value.micro_usd, expected);
        assert_eq!(value.unpriced_tokens, 0);
    }
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cache_write_buckets_keep_exact_ttls_and_measurement_presence() {
    use zenith_relay_core::{
        ApiEquivalentUsage,
        usage::{
            API_EQUIVALENT_AGGREGATE_SQL, API_EQUIVALENT_ARCHIVE_AGGREGATE_SQL,
            PRICED_AGGREGATE_CACHE_WRITE_1H_TOKENS, PRICED_AGGREGATE_CACHE_WRITE_5M_TOKENS,
            PRICED_AGGREGATE_CACHE_WRITE_12H_TOKENS, PRICED_AGGREGATE_CACHE_WRITE_30M_TOKENS,
            PRICED_AGGREGATE_UNKNOWN_CACHE_WRITE_TOKENS,
        },
    };

    let connection = Connection::open_in_memory().unwrap();
    let read = |columns: &str, ttl: Option<&str>, tokens: Option<u64>| -> [Option<i64>; 5] {
        connection
            .query_row(
                &format!(
                    "SELECT {columns} FROM (
                        SELECT ?1 AS cache_write_ttl, ?2 AS cache_write_input_tokens,
                            NULL AS input_tokens, NULL AS cached_input_tokens,
                            NULL AS output_tokens, NULL AS total_tokens
                    )"
                ),
                params![ttl, tokens.map(sql_u64)],
                |row| {
                    Ok([
                        row.get(PRICED_AGGREGATE_CACHE_WRITE_5M_TOKENS)?,
                        row.get(PRICED_AGGREGATE_CACHE_WRITE_1H_TOKENS)?,
                        row.get(PRICED_AGGREGATE_CACHE_WRITE_30M_TOKENS)?,
                        row.get(PRICED_AGGREGATE_CACHE_WRITE_12H_TOKENS)?,
                        row.get(PRICED_AGGREGATE_UNKNOWN_CACHE_WRITE_TOKENS)?,
                    ])
                },
            )
            .unwrap()
    };
    for (ttl, tokens, expected) in [
        (
            Some("5m"),
            Some(7),
            [Some(7), Some(0), Some(0), Some(0), Some(0)],
        ),
        (
            Some("1h"),
            Some(8),
            [Some(0), Some(8), Some(0), Some(0), Some(0)],
        ),
        (
            Some("30m"),
            Some(6),
            [Some(0), Some(0), Some(6), Some(0), Some(0)],
        ),
        (
            Some("12h"),
            Some(5),
            [Some(0), Some(0), Some(0), Some(5), Some(0)],
        ),
        (
            Some("5m, 1h"),
            Some(9),
            [Some(0), Some(0), Some(0), Some(0), Some(9)],
        ),
        (
            Some("30m, 12h"),
            Some(9),
            [Some(0), Some(0), Some(0), Some(0), Some(9)],
        ),
        (
            None,
            Some(10),
            [Some(0), Some(0), Some(0), Some(0), Some(10)],
        ),
        (
            Some("5M"),
            Some(11),
            [Some(0), Some(0), Some(0), Some(0), Some(11)],
        ),
        (Some("5m"), Some(0), [Some(0); 5]),
        (Some("1h"), None, [Some(0), None, Some(0), Some(0), Some(0)]),
        (
            Some("12h"),
            None,
            [Some(0), Some(0), Some(0), None, Some(0)],
        ),
        (None, None, [Some(0), Some(0), Some(0), Some(0), None]),
    ] {
        let usage = ApiEquivalentUsage::from_reported_tokens(None, None, tokens, ttl, None, None);
        assert_eq!(
            [
                usage.cache_write_5m_tokens,
                usage.cache_write_1h_tokens,
                usage.cache_write_30m_tokens,
                usage.cache_write_12h_tokens,
                usage.unknown_cache_write_tokens
            ],
            expected,
            "{ttl:?} {tokens:?}"
        );
        let expected_sql = expected.map(|count| count.map(sql_u64));
        assert_eq!(
            read(API_EQUIVALENT_AGGREGATE_SQL, ttl, tokens),
            expected_sql
        );
        assert_eq!(
            read(API_EQUIVALENT_ARCHIVE_AGGREGATE_SQL, ttl, tokens),
            expected_sql.map(|count| count.or(Some(0)))
        );
    }
}

#[test]
fn response_cache_windows_migrate_only_retained_writes() {
    let root = crate::files::test_temp_root("relay-response-cache-windows");
    let path = root.join("usage.sqlite");
    let database = TelemetryDb::open(&path).unwrap();
    for (id, ttl, count) in [
        ("short", "30m", 20),
        ("long", "12h", 30),
        ("mixed", "30m, 12h", 10),
    ] {
        database
            .record(&aggregate_test_event(
                id,
                1,
                1000,
                count,
                Some(ttl.into()),
                5,
            ))
            .unwrap();
    }
    let read = |db: &TelemetryDb| -> (i64, i64, i64) {
        db.lock_connection().unwrap().query_row(
            "SELECT sum(cache_write_30m_tokens), sum(cache_write_12h_tokens), sum(unknown_cache_write_tokens)
             FROM usage_candidate_rollups", [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        ).unwrap()
    };
    assert_eq!(read(&database), (20, 30, 10));
    downgrade_seeded_fixture(
        &database.lock_connection().unwrap(),
        48,
        "UPDATE usage_candidate_rollups SET unknown_cache_write_tokens=cache_write_input_tokens;
         DELETE FROM request_logs WHERE request_id='short';
         DELETE FROM request_attempts WHERE request_id='short';
         ALTER TABLE usage_candidate_rollups DROP COLUMN cache_write_30m_tokens;
         ALTER TABLE usage_candidate_rollups DROP COLUMN cache_write_12h_tokens;",
    );
    drop(database);
    let migrated = TelemetryDb::open(&path).unwrap();
    assert_eq!(read(&migrated), (0, 30, 30));
}

#[test]
fn context_band_sql_matches_request_boundaries() {
    use zenith_relay_core::usage::{USAGE_CONTEXT_BAND_SQL, UsageContextBand};
    let connection = Connection::open_in_memory().unwrap();
    let query = format!("SELECT {USAGE_CONTEXT_BAND_SQL} FROM (SELECT ?1 AS input_tokens)");
    for (tokens, expected_label) in [
        (None, "base"),
        (Some(0), "base"),
        (Some(99_999), "base"),
        (Some(100_000), "at_100000"),
        (Some(100_001), "above_100k"),
        (Some(127_999), "above_100k"),
        (Some(128_000), "at_128000"),
        (Some(128_001), "above_128k"),
        (Some(199_999), "above_128k"),
        (Some(200_000), "at_200000"),
        (Some(200_001), "above_200k"),
        (Some(271_999), "above_200k"),
        (Some(272_000), "at_272000"),
        (Some(272_001), "above_272k"),
        (Some(511_999), "above_272k"),
        (Some(512_000), "at_512000"),
        (Some(512_001), "above_512k"),
    ] {
        let label: String = connection
            .query_row(&query, [tokens.map(sql_u64)], |row| row.get(0))
            .unwrap();
        let band = UsageContextBand::from_input_tokens(tokens);
        assert_eq!(label, expected_label);
        assert_eq!(band.as_label(), expected_label);
        assert_eq!(UsageContextBand::from_label(&label), band);
        if label.starts_with("at_") {
            assert_eq!(
                band.legacy(),
                UsageContextBand::from_input_tokens(tokens.map(|n| n - 1))
            );
        } else {
            assert_eq!(band.legacy(), band);
        }
    }
}

#[test]
fn exact_context_migration_preserves_archives_writes_and_svg_subrequests() {
    use zenith_relay_core::usage::{ImageUsage, SvgUsage};
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("usage.sqlite");
    let database = TelemetryDb::open(&path).unwrap();
    let retained = aggregate_test_event("retained", 1, 128_000, 18, Some("30m".into()), 22);
    database.record(&retained).unwrap();
    database
        .record(&aggregate_test_event("archived", 1, 128_000, 0, None, 11))
        .unwrap();
    let mut svg = aggregate_test_event("svg", 1, 200_100, 0, None, 14);
    svg.image_usage = Some(ImageUsage {
        svg_usage: Some(SvgUsage {
            model: Some("svg-author".into()),
            input_tokens: Some(200_000),
            output_tokens: Some(11),
            reasoning_tokens: None,
            total_tokens: Some(200_011),
        }),
        generated_images: 1,
        ..Default::default()
    });
    database.record(&svg).unwrap();
    downgrade_seeded_fixture(
        &database.lock_connection().unwrap(),
        48,
        "UPDATE usage_candidate_rollups SET context_band='above_100k'
             WHERE context_band='at_128000';
         UPDATE usage_image_price_rollups SET context_band='above_128k'
             WHERE context_band='at_200000';
         DELETE FROM request_attempts WHERE request_id='archived';
         DELETE FROM request_logs WHERE request_id='archived';
         UPDATE usage_candidate_rollups SET unknown_cache_write_tokens=cache_write_input_tokens;
         ALTER TABLE usage_candidate_rollups DROP COLUMN cache_write_30m_tokens;
         ALTER TABLE usage_candidate_rollups DROP COLUMN cache_write_12h_tokens;",
    );
    drop(database);
    for _ in 0..2 {
        let db = TelemetryDb::open(&path).unwrap();
        db.record(&retained).unwrap();
        db.record(&svg).unwrap();
        let conn = db.lock_connection().unwrap();
        let totals = |band| -> (i64, i64, i64, i64) {
            conn.query_row(
                "SELECT input_tokens,output_tokens,cache_write_30m_tokens,unknown_cache_write_tokens
                 FROM usage_candidate_rollups WHERE context_band=?1", [band],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            ).unwrap()
        };
        assert_eq!(totals("above_100k"), (128_000, 11, 0, 0));
        assert_eq!(totals("at_128000"), (128_000, 22, 18, 0));
        assert_eq!(totals("above_200k"), (200_100, 14, 0, 0));
        let svg_totals: (i64, i64) = conn
            .query_row(
                "SELECT sum(tokens),sum(CASE WHEN context_band='at_200000' THEN tokens ELSE 0 END)
             FROM usage_image_price_rollups WHERE price_model='svg-author'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(svg_totals, (200_011, 200_011));
    }
}

#[test]
fn context_band_migration_reclassifies_retained_usage_and_preserves_archives() {
    let root = crate::files::test_temp_root("relay-context-bands");
    let path = root.join("usage.sqlite");
    let database = TelemetryDb::open(&path).unwrap();
    for id in ["retained", "archived"] {
        database
            .record(&aggregate_test_event(
                id,
                1,
                110_000,
                20,
                Some("5m".into()),
                50,
            ))
            .unwrap();
    }
    // Recreate schema 31's single base bucket for both requests; one raw log
    // has already been removed by retention and cannot be reclassified.
    downgrade_seeded_fixture(
        &database.lock_connection().unwrap(),
        31,
        "DROP VIEW usage_sends;
         ALTER TABLE request_logs DROP COLUMN image_usage_json;
         DROP TABLE request_attempts;
         DROP TRIGGER request_attempts_retention;
         DELETE FROM request_logs WHERE request_id = 'archived';
         UPDATE usage_candidate_rollups SET context_band = 'base';",
    );
    drop(database);
    type Bands = Vec<(String, i64, i64)>;
    let read_bands = |database: &TelemetryDb| -> Bands {
        let connection = database.lock_connection().unwrap();
        let mut statement = connection
            .prepare(
                "SELECT context_band, input_tokens, cache_write_5m_tokens
             FROM usage_candidate_rollups WHERE input_samples > 0 ORDER BY context_band",
            )
            .unwrap();
        statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    let database = TelemetryDb::open(&path).unwrap();
    assert_eq!(
        read_bands(&database),
        vec![
            ("above_100k".into(), 110_000, 20),
            ("base".into(), 110_000, 20)
        ]
    );
    database
        .record(&aggregate_test_event(
            "retained",
            2,
            130_000,
            30,
            Some("5m".into()),
            50,
        ))
        .unwrap();
    let expected = vec![
        ("above_100k".into(), 110_000, 20),
        ("above_128k".into(), 130_000, 30),
        ("base".into(), 110_000, 20),
    ];
    assert_eq!(read_bands(&database), expected);
    drop(database);
    let database = TelemetryDb::open(&path).unwrap();
    assert_eq!(read_bands(&database), expected);
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn api_equivalents_group_priced_and_unknown_usage_by_candidate() {
    let root = crate::files::test_temp_root("zenith-relay-usage-equivalent");
    let database = TelemetryDb::open(&root.join("usage.sqlite")).unwrap();
    let event = UsageEvent {
        request_id: "req_equivalent".into(),
        attempt: 1,
        local_key_id: "key_1".into(),
        source_id: "source_1".into(),
        candidate_id: Some("account_1".into()),
        account_id: Some("account_1".into()),
        account_token_generation: None,
        account_token_revision: None,
        client_context_id: None,
        routing: None,
        requested_model: Some("gpt-5.4".into()),
        resolved_model: Some("gpt-5.4".into()),
        requested_reasoning_effort: None,
        effective_reasoning_effort: None,
        wire_api: WireApi::Responses,
        transport: zenith_relay_core::UsageTransport::Http,
        service_tier: DefaultServiceTier::Standard,
        applied_service_tier: None,
        success: true,
        http_status: 200,
        error_category: None,
        tool_use: ToolUseDiagnostics::default(),
        cooldown_scope: None,
        retry_at_ms: None,
        consecutive_failures: Some(0),
        latency_ms: 12,
        ttft_ms: None,
        generation_ms: None,
        input_tokens: Some(20),
        cached_input_tokens: Some(10),
        cache_write_input_tokens: None,
        cache_write_ttl: None,
        reasoning_tokens: Some(3),
        output_tokens: Some(8),
        total_tokens: Some(28),
        upstream_error: None,
        quota_snapshot: None,
        image_usage: None,
    };
    database.record(&event).unwrap();
    let report = database.usage_page(&UsageQuery::default()).unwrap();
    let row = &report.events[0];
    assert_eq!(row.api_equivalent.micro_usd, 148);
    assert_eq!(
        row.api_equivalent_breakdown
            .uncached_input
            .unwrap()
            .micro_usd,
        25
    );
    assert_eq!(
        row.api_equivalent_breakdown.cache_read.unwrap().micro_usd,
        3
    );
    assert_eq!(row.api_equivalent_breakdown.input.unwrap().micro_usd, 28);
    assert_eq!(row.api_equivalent_breakdown.output.unwrap().micro_usd, 120);
    let serialized = serde_json::to_value(row).unwrap();
    assert_eq!(
        serialized["apiEquivalentBreakdown"]["cacheRead"]["microUsd"],
        3
    );
    let equivalents = database.api_equivalents().unwrap();
    assert_eq!(
        equivalents.accounts.get("account_1"),
        Some(&ApiEquivalentSummary {
            micro_usd: 148,
            priced_tokens: 28,
            unpriced_tokens: 0,
        })
    );
    assert!(equivalents.sources.is_empty());
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn custom_price_revalues_existing_unknown_model_usage() {
    let root = crate::files::test_temp_root("zenith-relay-usage-custom-price");
    let database = TelemetryDb::open(&root.join("usage.sqlite")).unwrap();
    let event = private_model_source_event("req_custom_price", "source_1");
    database.record(&event).unwrap();

    assert_eq!(
        database
            .usage_page(&UsageQuery::default())
            .unwrap()
            .totals
            .api_equivalent
            .unpriced_tokens,
        1_100_000
    );
    let prices = BTreeMap::from([(
        "private-model".into(),
        ApiModelPriceOverride {
            input_micro_usd_per_million: 2_000_000,
            cached_input_micro_usd_per_million: Some(200_000),
            cache_write_5m_micro_usd_per_million: None,
            cache_write_1h_micro_usd_per_million: None,
            output_micro_usd_per_million: 10_000_000,
            ..Default::default()
        },
    )]);
    let page = database
        .usage_page_with_price_overrides(&UsageQuery::default(), &prices, &BTreeMap::new())
        .unwrap();
    assert_eq!(page.totals.api_equivalent.micro_usd, 3_000_000);
    assert_eq!(page.totals.api_equivalent.priced_tokens, 1_100_000);
    assert_eq!(page.totals.api_equivalent.unpriced_tokens, 0);
    assert_eq!(page.events[0].api_equivalent, page.totals.api_equivalent);
    assert_eq!(
        database
            .api_equivalents_with_price_overrides(&prices, &BTreeMap::new())
            .unwrap()
            .sources
            .get("source_1")
            .map(|summary| summary.micro_usd),
        Some(3_000_000)
    );
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn source_prices_are_applied_before_same_model_usage_is_merged() {
    let root = crate::files::test_temp_root("zenith-relay-usage-source-prices");
    let database = TelemetryDb::open(&root.join("usage.sqlite")).unwrap();
    let mut event = private_model_source_event("req_source_cheap", "source_cheap");
    database.record(&event).unwrap();
    event.request_id = "req_source_expensive".into();
    event.source_id = "source_expensive".into();
    event.candidate_id = Some("source_expensive".into());
    database.record(&event).unwrap();
    event.request_id = "req_account".into();
    event.source_id = "codex".into();
    event.candidate_id = Some("account_1".into());
    event.account_id = Some("account_1".into());
    database.record(&event).unwrap();

    let price = |input, output| ApiModelPriceOverride {
        input_micro_usd_per_million: input,
        cached_input_micro_usd_per_million: Some(input / 10),
        cache_write_5m_micro_usd_per_million: None,
        cache_write_1h_micro_usd_per_million: None,
        output_micro_usd_per_million: output,
        ..Default::default()
    };
    let source_prices = BTreeMap::from([
        (
            "source_cheap".into(),
            BTreeMap::from([("private-model".into(), price(1_000_000, 2_000_000))]),
        ),
        (
            "source_expensive".into(),
            BTreeMap::from([("private-model".into(), price(2_000_000, 4_000_000))]),
        ),
    ]);
    let page = database
        .usage_page_with_price_overrides(&UsageQuery::default(), &BTreeMap::new(), &source_prices)
        .unwrap();
    assert_eq!(page.totals.api_equivalent.micro_usd, 3_600_000);
    assert_eq!(page.totals.api_equivalent.unpriced_tokens, 1_100_000);
    assert_eq!(page.models[0].totals.api_equivalent.micro_usd, 3_600_000);
    let event_value = |request_id: &str| {
        page.events
            .iter()
            .find(|event| event.request_id == request_id)
            .unwrap()
            .api_equivalent
    };
    assert_eq!(event_value("req_source_cheap").micro_usd, 1_200_000);
    assert_eq!(event_value("req_source_expensive").micro_usd, 2_400_000);
    assert_eq!(event_value("req_account").unpriced_tokens, 1_100_000);

    let equivalents = database
        .api_equivalents_with_price_overrides(&BTreeMap::new(), &source_prices)
        .unwrap();
    assert_eq!(equivalents.sources["source_cheap"].micro_usd, 1_200_000);
    assert_eq!(equivalents.sources["source_expensive"].micro_usd, 2_400_000);
    assert_eq!(equivalents.accounts["account_1"].micro_usd, 0);
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn usage_speed_rollup_ignores_buffered_outliers() {
    let outlier = usage::UsageTotalsSample {
        success: true,
        latency_ms: 50,
        generation_ms: Some(10),
        tokens: usage::RollupTokenSample {
            output: Some(52),
            ..Default::default()
        },
        ..usage::UsageTotalsSample::default()
    }
    .request_totals();
    assert_eq!(outlier.generation_output_tokens, 0);
    assert_eq!(outlier.generation_samples, 0);
    assert_eq!(outlier.speed_output_tokens, 0);
    assert_eq!(outlier.speed_duration_ms, 0);

    let valid = usage::UsageTotalsSample {
        success: true,
        latency_ms: 100,
        generation_ms: Some(100),
        tokens: usage::RollupTokenSample {
            output: Some(11),
            ..Default::default()
        },
        ..usage::UsageTotalsSample::default()
    }
    .request_totals();
    assert_eq!(valid.generation_output_tokens, 10);
    assert_eq!(valid.generation_samples, 1);
    assert_eq!(valid.speed_output_tokens, 11);
    assert_eq!(valid.speed_duration_ms, 100);
}
#[test]
fn account_purchase_cost_migration_preserves_direct_values_and_removes_legacy_economics() {
    let root = crate::files::test_temp_root("zenith-relay-account-purchase-cost");
    let path = root.join("usage.sqlite");
    let database = TelemetryDb::open(&path).unwrap();
    database
        .replace_state_json(&[(
            "accounts",
            r#"[
                    {
                        "account": { "id": "account_direct" },
                        "purchaseCostMicroUsd": 42000000,
                        "economics": { "purchaseCostMicroUsd": 13000000, "sampleCount": 8 }
                    },
                    {
                        "account": { "id": "account_legacy" },
                        "economics": { "purchaseCostMicroUsd": 21000000, "sampleCount": 3 }
                    },
                    {
                        "account": { "id": "account_null_direct" },
                        "purchaseCostMicroUsd": null,
                        "economics": { "purchaseCostMicroUsd": 25000000, "sampleCount": 4 }
                    },
                    {
                        "account": { "id": "account_without_cost" },
                        "economics": { "sampleCount": 1 }
                    }
                ]"#
            .to_string(),
        )])
        .unwrap();
    downgrade_seeded_fixture(
        &database.lock_connection().unwrap(),
        23,
        "DROP VIEW usage_sends;
         DROP INDEX request_logs_usage_reads;
         DROP INDEX request_attempts_usage_reads;
         DROP INDEX request_logs_account_usage_reads;
         DROP INDEX request_attempts_account_usage_reads;
         CREATE INDEX request_logs_account_created_idx ON request_logs(account_id, created_at);
         ALTER TABLE request_logs DROP COLUMN image_usage_json;
         DROP INDEX request_logs_unaggregated;
         ALTER TABLE request_logs DROP COLUMN cache_write_ttl;
         ALTER TABLE request_logs DROP COLUMN usage_aggregate_recorded;
         ALTER TABLE request_logs DROP COLUMN client_context_id;
         ALTER TABLE request_logs DROP COLUMN upstream_error_json;
         ALTER TABLE request_logs DROP COLUMN transport;
         DROP TABLE usage_candidate_rollups;
         CREATE TABLE usage_candidate_rollups (
             candidate_kind TEXT NOT NULL,
             candidate_id TEXT NOT NULL,
             model TEXT NOT NULL,
             input_tokens INTEGER NOT NULL DEFAULT 0,
             input_samples INTEGER NOT NULL DEFAULT 0,
             cached_input_tokens INTEGER NOT NULL DEFAULT 0,
             cached_input_samples INTEGER NOT NULL DEFAULT 0,
             cache_write_input_tokens INTEGER NOT NULL DEFAULT 0,
             cache_write_input_samples INTEGER NOT NULL DEFAULT 0,
             output_tokens INTEGER NOT NULL DEFAULT 0,
             output_samples INTEGER NOT NULL DEFAULT 0,
             total_tokens INTEGER NOT NULL DEFAULT 0,
             total_samples INTEGER NOT NULL DEFAULT 0,
             PRIMARY KEY(candidate_kind, candidate_id, model)
         ) WITHOUT ROWID;
         DROP TABLE request_attempts;
         DROP TRIGGER request_attempts_retention;",
    );
    drop(database);

    let database = TelemetryDb::open(&path).unwrap();
    let accounts: serde_json::Value =
        serde_json::from_str(database.state_json("accounts").unwrap().as_deref().unwrap()).unwrap();
    let accounts = accounts.as_array().unwrap();
    assert_eq!(
        accounts
            .iter()
            .map(|account| account["account"]["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec![
            "account_direct",
            "account_legacy",
            "account_null_direct",
            "account_without_cost",
        ]
    );
    assert_eq!(accounts[0]["purchaseCostMicroUsd"], 42_000_000);
    assert_eq!(accounts[1]["purchaseCostMicroUsd"], 21_000_000);
    assert_eq!(accounts[2]["purchaseCostMicroUsd"], 25_000_000);
    assert!(accounts[3].get("purchaseCostMicroUsd").is_none());
    assert!(
        accounts
            .iter()
            .all(|account| account.get("economics").is_none())
    );
    let version: u32 = database
        .connection
        .lock()
        .unwrap()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, LOCAL_DATABASE_SCHEMA_VERSION);
    drop(database);

    let reopened = TelemetryDb::open(&path).unwrap();
    let accounts: serde_json::Value =
        serde_json::from_str(reopened.state_json("accounts").unwrap().as_deref().unwrap()).unwrap();
    assert_eq!(accounts[0]["purchaseCostMicroUsd"], 42_000_000);
    assert_eq!(accounts[1]["purchaseCostMicroUsd"], 21_000_000);
    assert_eq!(accounts[2]["purchaseCostMicroUsd"], 25_000_000);
    assert!(
        accounts
            .as_array()
            .unwrap()
            .iter()
            .all(|account| account.get("economics").is_none())
    );
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}
