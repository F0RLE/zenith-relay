use super::*;

#[test]
fn cache_rate_uses_paired_physical_measurements_not_logical_requests() {
    let root = crate::files::test_temp_root("relay-observed-cache-rate");
    let database = TelemetryDb::open(&root.join("usage.sqlite")).unwrap();
    let cases = [
        ("retry", 1, Some(100), Some(25), false),
        ("retry", 2, Some(300), Some(225), true),
        ("unknown-cache", 1, Some(200), None, true),
        ("no-usage", 1, None, None, false),
        ("invalid-cache", 1, Some(10), Some(11), true),
        ("unpaired-cache", 1, None, Some(5), true),
        ("zero-cache", 1, Some(100), Some(0), true),
    ];
    for (id, attempt, input, cached, success) in cases {
        let mut event = aggregate_test_event(id, attempt, input.unwrap_or_default(), 0, None, 1);
        event.input_tokens = input;
        event.cached_input_tokens = cached;
        event.success = success;
        database.record(&event).unwrap();
        assert_cache_matches_scan(&database);
    }
    let page = database.usage_page(&UsageQuery::default()).unwrap();
    assert_eq!(page.totals.requests, 6);
    assert_eq!(page.totals.cached_input_samples, 5);
    assert_eq!(page.totals.input_tokens, 710);
    assert_eq!(page.totals.cache_rate_input_tokens, 500);
    assert_eq!(page.totals.cache_rate_cached_input_tokens, 250);

    let grouped = database
        .usage_page(&UsageQuery {
            from_ms: Some(0),
            bucket_ms: Some(86_400_000),
            ..UsageQuery::default()
        })
        .unwrap();
    for groups in [&grouped.models, &grouped.pool_members] {
        assert_eq!(
            groups
                .iter()
                .map(|g| g.totals.cache_rate_input_tokens)
                .sum::<u64>(),
            500
        );
        assert_eq!(
            groups
                .iter()
                .map(|g| g.totals.cache_rate_cached_input_tokens)
                .sum::<u64>(),
            250
        );
    }
    assert_eq!(
        grouped
            .buckets
            .iter()
            .map(|b| b.totals.cache_rate_input_tokens)
            .sum::<u64>(),
        500
    );
    assert_eq!(
        grouped
            .buckets
            .iter()
            .map(|b| b.totals.cache_rate_cached_input_tokens)
            .sum::<u64>(),
        250
    );

    // A corrected observation replaces the old pair rather than accumulating it.
    let mut correction = aggregate_test_event("retry", 1, 120, 0, None, 1);
    correction.cached_input_tokens = Some(60);
    correction.success = false;
    database.record(&correction).unwrap();
    database.record(&correction).unwrap();
    assert_cache_matches_scan(&database);
    let corrected = database.usage_page(&UsageQuery::default()).unwrap();
    assert_eq!(corrected.totals.cache_rate_input_tokens, 520);
    assert_eq!(corrected.totals.cache_rate_cached_input_tokens, 285);
    correction.cached_input_tokens = None;
    database.record(&correction).unwrap();
    assert_cache_matches_scan(&database);
    let unknown = database.usage_page(&UsageQuery::default()).unwrap();
    assert_eq!(unknown.totals.cache_rate_input_tokens, 400);
    assert_eq!(unknown.totals.cache_rate_cached_input_tokens, 225);
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}

pub(super) fn pre_dispatch_rejection(request_id: &str) -> UsageEvent {
    let mut event = aggregate_test_event(request_id, 0, 0, 0, None, 0);
    event.source_id = "relay".into();
    event.candidate_id = None;
    event.success = false;
    event.http_status = 400;
    event.error_category = Some("adapter_continuation_mismatch".into());
    event.input_tokens = None;
    event.output_tokens = None;
    event.total_tokens = None;
    event.cache_write_input_tokens = None;
    event
}

#[test]
fn pre_dispatch_rejections_persist_without_provider_sends_or_consumption() {
    let root = crate::files::test_temp_root("relay-local-rejection");
    let path = root.join("usage.sqlite");
    let database = TelemetryDb::open(&path).unwrap();
    for (id, transport, detailed) in [
        (
            "http-rejected",
            zenith_relay_core::UsageTransport::Http,
            false,
        ),
        (
            "ws-rejected",
            zenith_relay_core::UsageTransport::Websocket,
            false,
        ),
        (
            "http-detailed",
            zenith_relay_core::UsageTransport::Http,
            true,
        ),
        (
            "ws-detailed",
            zenith_relay_core::UsageTransport::Websocket,
            true,
        ),
    ] {
        let mut event = pre_dispatch_rejection(id);
        event.transport = transport;
        if detailed {
            event.upstream_error =
                Some(zenith_relay_core::usage::UpstreamErrorDetails::from_value(
                    Some(400),
                    &serde_json::json!({"error": {
                        "code": event.error_category,
                        "type": "relay_adapter",
                        "param": "previous_response_id",
                        "message": "Continuation is not available on this route"
                    }}),
                ));
        }
        database.record(&event).unwrap();
        database.record(&event).unwrap();
        assert_cache_matches_scan(&database);
        let diagnostics = database.request_diagnostics(id).unwrap();
        assert_eq!(diagnostics["availability"]["attemptHistoryMissing"], false);
        assert_eq!(diagnostics["summary"]["includedSends"], 0);
        assert_eq!(
            diagnostics["summary"]["finalSendAddedFromProjection"],
            false
        );
        assert_eq!(
            diagnostics["summary"]["attemptSequenceCompleteThroughLatest"],
            true
        );
        assert_eq!(diagnostics["summary"]["outcome"]["status"], "failed");
        assert!(diagnostics["attempts"].as_array().unwrap().is_empty());
    }
    let page = database.usage_page(&UsageQuery::default()).unwrap();
    assert_eq!(page.totals.requests, 4);
    assert_eq!(page.totals.successful_requests, 0);
    assert_eq!(page.totals.total_tokens, 0);
    assert_eq!(page.totals.cached_input_samples, 0);
    assert_eq!(page.totals.cache_write_input_samples, 0);
    let connection = database.lock_connection().unwrap();
    for table in ["request_attempts", "usage_candidate_rollups"] {
        let count: i64 = connection
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 0, "a local rejection must not invent {table}");
    }
    drop(connection);
    drop(database);

    let database = TelemetryDb::open(&path).unwrap();
    let rows = database.list(10).unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(
        rows.iter()
            .filter(|row| row.upstream_error.is_some())
            .count(),
        2
    );
    for row in rows {
        assert_eq!(row.attempt, 0);
        assert_eq!(row.error_origin, Some(ErrorOrigin::Relay));
        assert_eq!(
            row.error_category.as_deref(),
            Some("adapter_continuation_mismatch")
        );
        assert_eq!(
            serde_json::to_value(&row).unwrap()["categoryRecovery"],
            "history"
        );
        assert!(row.candidate_id.is_none());
        assert!(row.input_tokens.is_none());
        assert!(row.output_tokens.is_none());
        if let Some(details) = row.upstream_error {
            assert_eq!(details.http_status, Some(400));
            assert_eq!(details.error_type.as_deref(), Some("relay_adapter"));
            assert_eq!(details.code.as_deref(), row.error_category.as_deref());
            assert_eq!(details.parameter.as_deref(), Some("previous_response_id"));
            assert_eq!(
                details.message.as_deref(),
                Some("Continuation is not available on this route")
            );
        }
    }
    assert_cache_matches_scan(&database);
}

#[test]
fn pre_dispatch_records_do_not_accept_provider_usage_or_overwrite_a_send() {
    let root = crate::files::test_temp_root("relay-rejection-guards");
    let database = TelemetryDb::open(&root.join("usage.sqlite")).unwrap();
    let provider = aggregate_test_event("invalid-provider", 0, 10, 0, None, 1);
    assert!(database.record(&provider).is_err());
    let mut invalid_local = pre_dispatch_rejection("invalid-local");
    invalid_local.input_tokens = Some(10);
    assert!(database.record(&invalid_local).is_err());
    for (status, code, kind) in [
        (400, "adapter_continuation_mismatch", "provider_error"),
        (502, "adapter_continuation_mismatch", "relay_adapter"),
        (400, "upstream_invalid_request", "relay_adapter"),
    ] {
        let mut event = pre_dispatch_rejection("invalid-diagnostic");
        event.upstream_error = Some(zenith_relay_core::usage::UpstreamErrorDetails::from_value(
            Some(status),
            &serde_json::json!({"error": {"code": code, "type": kind}}),
        ));
        assert!(database.record(&event).is_err());
    }

    let rejection = pre_dispatch_rejection("request");
    database.record(&rejection).unwrap();
    let send = aggregate_test_event("request", 1, 100, 0, None, 10);
    database.record(&send).unwrap();
    database.record(&rejection).unwrap();
    let rows = database.list(10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].attempt, 1);
    assert!(rows[0].success);
    let page = database.usage_page(&UsageQuery::default()).unwrap();
    assert_eq!(page.totals.requests, 1);
    assert_eq!(page.totals.successful_requests, 1);
    assert_eq!(page.totals.total_tokens, 110);
    assert_cache_matches_scan(&database);
}

fn timed_routing(duration_ms: u64, projection_only: bool, outcome: &str) -> RoutingDiagnostics {
    serde_json::from_value(serde_json::json!({
        "reason":"only_eligible", "eligibleCandidates":1,
        "quotaRemainingBasisPoints":null, "inFlightBefore":0, "dispatchesBefore":0,
        "attemptOutcome":outcome,
        "requestTiming":{"durationMs":duration_ms,"ttftMs":null,"projectionOnly":projection_only}
    }))
    .unwrap()
}

#[test]
fn provider_backoff_roundtrips_as_scoped_measurement_without_credential_provenance() {
    let root = crate::files::test_temp_root("relay-provider-backoff");
    let path = root.join("usage.sqlite");
    let database = TelemetryDb::open(&path).unwrap();
    let provider = zenith_relay_core::ProviderBackoff {
        scope: "synthetic-model".into(),
        not_before_ms: 123_000,
        observed_at_ms: Some(1_000),
    };
    let mut event = aggregate_test_event("synthetic-provider-backoff", 1, 10, 0, None, 0);
    event.success = false;
    event.http_status = 429;
    event.error_category = Some("upstream_rate_limited".into());
    let mut routing = timed_routing(100, false, "returned_failure");
    routing.provider_backoff = Some(provider.clone());
    event.routing = Some(routing);
    database.record(&event).unwrap();
    drop(database);
    let database = TelemetryDb::open(&path).unwrap();
    let rows = database.list(10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].routing.as_ref().unwrap().provider_backoff.as_ref(),
        Some(&provider)
    );
    let encoded = serde_json::to_value(&event).unwrap();
    assert_eq!(
        encoded["routing"]["providerBackoff"]["notBeforeMs"],
        123_000
    );
    assert_eq!(encoded["routing"]["providerBackoff"]["observedAtMs"], 1_000);
    assert!(encoded.get("accountTokenGeneration").is_none());
    assert!(encoded.get("accountTokenRevision").is_none());
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn request_finalization_preserves_physical_sends_consumption_and_full_duration() {
    let root = crate::files::test_temp_root("relay-final-usage");
    let database = TelemetryDb::open(&root.join("usage.sqlite")).unwrap();
    let mut event = aggregate_test_event("request-final", 1, 100, 0, None, 0);
    event.success = false;
    event.http_status = 429;
    event.error_category = Some("upstream_rate_limited".into());
    event.latency_ms = 5_837;
    event.routing = Some(timed_routing(6_000, false, "retry_selection"));
    database.record(&event).unwrap();
    assert_cache_matches_scan(&database);
    let physical = event.clone();
    event.routing = Some(timed_routing(472_000, true, "returned_failure"));
    database.record(&event).unwrap();
    database.record(&event).unwrap();
    // A delayed physical observation cannot reopen the completed request.
    database.record(&physical).unwrap();
    let connection = database.lock_connection().unwrap();
    let send: (i64, i64, i64) = connection.query_row(
        "SELECT COUNT(*),latency_ms,total_tokens FROM request_attempts WHERE request_id='request-final'",
        [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).unwrap();
    assert_eq!(send, (1, 5_837, 100));
    let logical: (i64, String) = connection
        .query_row(
            "SELECT latency_ms,json_extract(COALESCE(routing_json,
            (SELECT data_json FROM usage_diagnostics WHERE id = routing_diagnostics_id)),
            '$.attemptOutcome') FROM request_logs WHERE request_id='request-final'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(logical, (472_000, "returned_failure".into()));
    drop(connection);
    let page = database.usage_page(&UsageQuery::default()).unwrap();
    assert_eq!(page.totals.requests, 1);
    assert_eq!(page.totals.total_tokens, 100);
    assert_eq!(page.totals.latency_ms, 472_000);
    assert_cache_matches_scan(&database);
    database.clear().unwrap();
    database.record(&event).unwrap();
    assert_eq!(
        database
            .usage_page(&UsageQuery::default())
            .unwrap()
            .totals
            .requests,
        0
    );
}

fn assert_cache_matches_scan(database: &TelemetryDb) {
    let cached = database.usage_page(&UsageQuery::default()).unwrap();
    let scanned = database
        .usage_page(&UsageQuery {
            from_ms: Some(0),
            ..UsageQuery::default()
        })
        .unwrap();
    assert_eq!(
        serde_json::to_value(cached.totals).unwrap(),
        serde_json::to_value(scanned.totals).unwrap()
    );
}

#[test]
fn successful_logical_timing_keeps_send_timings_and_cached_totals_consistent() {
    let root = crate::files::test_temp_root("relay-timed-usage");
    let database = TelemetryDb::open(&root.join("usage.sqlite")).unwrap();
    let mut event = aggregate_test_event("timed-success", 1, 100, 0, None, 10);
    event.latency_ms = 6_000;
    event.ttft_ms = Some(1_000);
    event.routing = Some(timed_routing(14_000, false, "completed"));
    event
        .routing
        .as_mut()
        .unwrap()
        .request_timing
        .as_mut()
        .unwrap()
        .ttft_ms = Some(9_000);
    database.record(&event).unwrap();
    let page = database.usage_page(&UsageQuery::default()).unwrap();
    assert_eq!(
        (page.totals.latency_ms, page.totals.ttft_ms),
        (14_000, 9_000)
    );
    assert_eq!(
        (page.events[0].latency_ms, page.events[0].ttft_ms),
        (6_000, Some(1_000))
    );
    assert_cache_matches_scan(&database);

    event.routing = Some(timed_routing(15_000, true, "completed"));
    database.record(&event).unwrap();
    let page = database.usage_page(&UsageQuery::default()).unwrap();
    assert_eq!(page.totals.latency_ms, 15_000);
    assert_eq!(page.totals.ttft_samples, 0);
    assert_eq!(page.totals.total_tokens, 110);
    assert_eq!(page.events[0].ttft_ms, Some(1_000));
    assert_cache_matches_scan(&database);
}

#[test]
fn whole_request_speed_survives_batched_text_and_tool_output() {
    let root = crate::files::test_temp_root("relay-output-speed");
    let database = TelemetryDb::open(&root.join("usage.sqlite")).unwrap();
    for (id, count, last, calls) in [
        ("stream", 81, 2_600, 0),
        ("single", 1, 1_000, 0),
        ("same-tick", 81, 1_000, 0),
        ("burst", 81, 1_005, 0),
        ("mixed", 81, 2_600, 1),
    ] {
        let mut event = aggregate_test_event(id, 1, 10, 0, None, 100);
        event.reasoning_tokens = Some(19);
        event.latency_ms = 3_000;
        event.ttft_ms = Some(1_000);
        event.generation_ms = Some(2_000);
        event.tool_use.tool_call_count = calls;
        let mut routing = timed_routing(4_000, false, "completed");
        routing.transport = Some(
            serde_json::from_value(serde_json::json!({
                "upstream": "websocket", "mode": "native",
                "websocketReads": {
                    "eventCount": count + 2, "textDeltaCount": count, "textDeltaBytes": 243,
                    "largestTextDeltaBytes": 243 / count, "firstTextMs": 1_000,
                    "lastTextMs": last, "maxReadWaitMs": 1_000
                }
            }))
            .unwrap(),
        );
        event.routing = Some(routing);
        database.record(&event).unwrap();
        assert_cache_matches_scan(&database);
    }
    let report = database
        .usage_page(&UsageQuery {
            from_ms: Some(0),
            bucket_ms: Some(86_400_000),
            ..UsageQuery::default()
        })
        .unwrap();
    let totals = report.totals;
    assert_eq!(totals.speed_output_tokens, 500);
    assert_eq!(totals.speed_duration_ms, 20_000);
    assert_eq!(totals.generation_samples, 1);
    assert_eq!(totals.generation_output_tokens, 80);
    assert_eq!(totals.generation_ms, 1_600);
    let buckets = report.buckets.iter().map(|b| &b.totals);
    assert_eq!(
        buckets.clone().map(|b| b.speed_output_tokens).sum::<u64>(),
        500
    );
    assert_eq!(
        buckets.clone().map(|b| b.speed_duration_ms).sum::<u64>(),
        20_000
    );
    assert_eq!(buckets.map(|b| b.generation_ms).sum::<u64>(), 1_600);
    assert_eq!(report.events.len(), 5);
    assert!(report.events.iter().all(|e| e.generation_ms == Some(2_000)));
    for event in &report.events {
        let expected = (event.request_id == "stream").then_some(50.0);
        assert_eq!(event.text_output_speed, expected, "{}", event.request_id);
    }
}

#[test]
fn every_send_contributes_once_but_only_final_outcome_counts_as_request() {
    let root = crate::files::test_temp_root("relay-send-usage");
    let database = TelemetryDb::open(&root.join("usage.sqlite")).unwrap();
    let mut first = aggregate_test_event("request", 1, 100, 5, Some("5m".into()), 10);
    first.success = false;
    first.source_id = "lookup-source".into();
    first.resolved_model = Some("lookup-model".into());
    first.cached_input_tokens = Some(40);
    first.latency_ms = 3_000;
    database.record(&first).unwrap();
    assert_cache_matches_scan(&database);
    let mut last = aggregate_test_event("request", 2, 200, 7, Some("1h".into()), 20);
    last.source_id = "answer-source".into();
    last.latency_ms = 8_000;
    last.ttft_ms = Some(7_000);
    database.record(&last).unwrap();
    let page = database.usage_page(&UsageQuery::default()).unwrap();
    assert_eq!(
        (
            page.total,
            page.totals.requests,
            page.totals.successful_requests
        ),
        (2, 1, 1)
    );
    assert_eq!(
        (
            page.totals.input_tokens,
            page.totals.output_tokens,
            page.totals.total_tokens
        ),
        (300, 30, 330)
    );
    assert_eq!(
        (page.totals.latency_ms, page.totals.ttft_ms),
        (8_000, 7_000)
    );
    assert_eq!(
        page.models
            .iter()
            .map(|group| group.totals.total_tokens)
            .sum::<u64>(),
        330
    );
    assert_eq!(
        page.pool_members
            .iter()
            .find(|group| group.key == "lookup-source")
            .unwrap()
            .totals
            .total_tokens,
        110
    );
    assert_eq!(
        page.pool_members
            .iter()
            .find(|group| group.key == "lookup-source")
            .unwrap()
            .totals
            .requests,
        0
    );
    assert_cache_matches_scan(&database);

    // A late correction changes consumption, not the successful logical result.
    first.input_tokens = Some(120);
    first.total_tokens = Some(130);
    database.record(&first).unwrap();
    database.record(&first).unwrap();
    database.record(&last).unwrap();
    let page = database.usage_page(&UsageQuery::default()).unwrap();
    assert_eq!(
        (
            page.total,
            page.totals.requests,
            page.totals.successful_requests
        ),
        (2, 1, 1)
    );
    assert_eq!(page.totals.total_tokens, 350);
    assert_cache_matches_scan(&database);
    let filtered = database
        .usage_page(&UsageQuery {
            source_or_account_query: Some("lookup-source".into()),
            include_filter_options: true,
            bucket_ms: Some(86_400_000),
            from_ms: Some(0),
            ..UsageQuery::default()
        })
        .unwrap();
    assert_eq!((filtered.total, filtered.totals.total_tokens), (1, 130));
    assert_eq!(
        filtered
            .buckets
            .iter()
            .map(|bucket| bucket.totals.total_tokens)
            .sum::<u64>(),
        130
    );
    assert!(
        filtered
            .filter_options
            .unwrap()
            .pool_members
            .contains(&"lookup-source".to_string())
    );

    let unknown = failed_fallback_test_event("unknown");
    database.record(&unknown).unwrap();
    let page = database.usage_page(&UsageQuery::default()).unwrap();
    assert_eq!(
        page.events
            .iter()
            .find(|event| event.request_id == "unknown")
            .unwrap()
            .total_tokens,
        None
    );
    assert_eq!(
        (page.total, page.totals.requests, page.totals.total_tokens),
        (3, 2, 350)
    );
    assert_cache_matches_scan(&database);
    database.clear().unwrap();
    assert_eq!(
        database.usage_page(&UsageQuery::default()).unwrap().total,
        0
    );
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn migration_backfills_retained_sends_once_and_retention_preserves_their_rollups() {
    let root = crate::files::test_temp_root("relay-send-migration");
    let path = root.join("usage.sqlite");
    let database = TelemetryDb::open(&path).unwrap();
    database
        .record(&aggregate_test_event("request", 1, 10, 0, None, 4))
        .unwrap();
    database
        .record(&aggregate_test_event("request", 2, 20, 0, None, 8))
        .unwrap();
    // Synthetic v35: only the final send plus a previously archived 100 tokens.
    downgrade_seeded_fixture(
        &database.lock_connection().unwrap(),
        35,
        "UPDATE usage_candidate_rollups SET input_tokens = 120, input_samples = 2,
            output_tokens = 8, output_samples = 2, total_tokens = 128, total_samples = 2,
            cache_write_input_samples = 2;
         DROP VIEW usage_sends;
         ALTER TABLE request_logs DROP COLUMN image_usage_json;
         ALTER TABLE request_attempts DROP COLUMN image_usage_json;
         DROP INDEX request_attempts_usage_reads;
         DROP INDEX request_logs_usage_reads;
         DROP INDEX request_attempts_account_usage_reads;
         DROP INDEX request_logs_account_usage_reads;
         CREATE INDEX request_logs_account_created_idx ON request_logs(account_id, created_at);",
    );
    drop(database);
    for _ in 0..2 {
        let database = TelemetryDb::open(&path).unwrap();
        let (input, output, total): (i64, i64, i64) = database.connection.lock().unwrap().query_row(
            "SELECT SUM(input_tokens), SUM(output_tokens), SUM(total_tokens) FROM usage_candidate_rollups", [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).unwrap();
        assert_eq!((input, output, total), (130, 12, 142));
        assert_eq!(
            database
                .usage_page(&UsageQuery::default())
                .unwrap()
                .totals
                .total_tokens,
            42
        );
    }
    let database = TelemetryDb::open(&path).unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("UPDATE request_logs SET created_at = datetime('now', '-31 days')")
        .unwrap();
    drop(database);
    let database = TelemetryDb::open(&path).unwrap();
    assert_eq!(
        database.usage_page(&UsageQuery::default()).unwrap().total,
        0
    );
    let total: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT SUM(total_tokens) FROM usage_candidate_rollups",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(total, 142);
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn discovery_and_retries_keep_their_own_prices_members_and_quota_windows() {
    let root = crate::files::test_temp_root("relay-send-prices");
    let database = TelemetryDb::open(&root.join("usage.sqlite")).unwrap();
    let mut lookup = aggregate_test_event("request", 1, 100, 0, None, 10);
    lookup.success = false;
    lookup.account_id = Some("lookup-account".into());
    lookup.cached_input_tokens = Some(0);
    lookup.routing = Some(
        serde_json::from_value(serde_json::json!({
            "reason": "quota_headroom", "eligibleCandidates": 1,
            "quotaRemainingBasisPoints": null, "inFlightBefore": 0, "dispatchesBefore": 0,
            "attemptOutcome": "tool_discovery"
        }))
        .unwrap(),
    );
    database.record(&lookup).unwrap();
    let mut failed = lookup.clone();
    failed.attempt = 2;
    failed.http_status = 503;
    failed.error_category = Some("upstream_failure".into());
    database.record(&failed).unwrap();
    let mut answer = aggregate_test_event("request", 3, 200, 0, None, 20);
    answer.account_id = Some("answer-account".into());
    answer.cached_input_tokens = Some(0);
    database.record(&answer).unwrap();
    let errors = database
        .usage_page(&UsageQuery {
            success: Some(false),
            ..UsageQuery::default()
        })
        .unwrap();
    assert_eq!(errors.total, 1);
    assert_eq!(errors.events[0].attempt, 2);
    assert_eq!(errors.totals.total_tokens, 110);
    assert_eq!(errors.totals.requests, 0); // The client's final result succeeded.
    let context = PricingContext::default();
    for multiplier in [1, 2] {
        let catalog = PricingCatalog::from_litellm_payload(
            &serde_json::json!({"model": {
                "litellm_provider": "openai",
                "input_cost_per_token": 0.000002 * multiplier as f64,
                "output_cost_per_token": 0.000010 * multiplier as f64
            }}),
            Some(format!("synthetic-send-prices-{multiplier}")),
            Some(1),
            false,
        )
        .unwrap();
        let page = database
            .usage_page_with_pricing(&UsageQuery::default(), &catalog, &context)
            .unwrap();
        assert_eq!(page.totals.api_equivalent.micro_usd, 1200 * multiplier);
        assert_eq!(
            page.events
                .iter()
                .map(|event| event.api_equivalent.micro_usd)
                .sum::<u64>(),
            1200 * multiplier
        );
        assert_eq!(
            page.pool_members
                .iter()
                .find(|group| group.key == "lookup-account")
                .unwrap()
                .totals
                .api_equivalent
                .micro_usd,
            600 * multiplier
        );
        let accounts = database
            .api_equivalents_with_pricing(&catalog, &context)
            .unwrap()
            .accounts;
        assert_eq!(accounts["lookup-account"].micro_usd, 600 * multiplier);
        assert_eq!(accounts["answer-account"].micro_usd, 600 * multiplier);
    }
    // Corrections invalidate account usage even for earlier sends.
    lookup.input_tokens = Some(120);
    lookup.total_tokens = Some(130);
    database.record(&lookup).unwrap();
    assert!(database.api_equivalent_cache.lock().unwrap().is_none());
    assert_cache_matches_scan(&database);
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}
