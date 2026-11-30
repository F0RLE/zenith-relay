use super::*;

#[test]
fn retention_is_bounded_oldest_first_and_preserves_all_send_totals() {
    let root = crate::files::test_temp_root("relay-retention-batch");
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("usage.sqlite");
    let database = TelemetryDb::open(&path).unwrap();
    for index in 0..600 {
        database
            .record(&aggregate_test_event(
                &format!("old-{index}"),
                1,
                10,
                0,
                None,
                2,
            ))
            .unwrap();
    }
    {
        let connection = database.connection.lock().unwrap();
        connection
            .execute(
                "UPDATE request_logs SET created_at = datetime('now', '-31 days')",
                [],
            )
            .unwrap();
        connection.execute("UPDATE request_logs SET created_at = datetime('now', '-32 days') WHERE request_id = 'old-599'", []).unwrap();
    }
    drop(database);
    let database = TelemetryDb::open(&path).unwrap();
    {
        let connection = database.connection.lock().unwrap();
        assert_eq!(count(&connection, "SELECT COUNT(*) FROM request_logs"), 344);
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM request_logs WHERE request_id = 'old-599'",
            ),
            0
        );
        // Maintenance must not wait on the writer's lock.
        assert_eq!(database.maintain_usage().unwrap(), 0);
    }
    assert_eq!(database.maintain_usage().unwrap(), 256);
    assert_eq!(database.maintain_usage().unwrap(), 88);
    assert_eq!(database.maintain_usage().unwrap(), 0);
    {
        let connection = database.connection.lock().unwrap();
        assert_eq!(count(&connection, "SELECT COUNT(*) FROM request_logs"), 0);
        assert_eq!(
            count(
                &connection,
                "SELECT SUM(input_tokens) FROM usage_candidate_rollups"
            ),
            6000
        );
        assert_eq!(
            count(
                &connection,
                "SELECT SUM(output_tokens) FROM usage_candidate_rollups"
            ),
            1200
        );
    }
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}

fn count(connection: &Connection, sql: &str) -> i64 {
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}

#[test]
fn retention_defers_while_another_sqlite_connection_holds_the_writer() {
    super::performance_samples::with_database(|database| {
        database
            .record(&aggregate_test_event("synthetic", 1, 10, 0, None, 2))
            .unwrap();
        let path = {
            let connection = database.lock_connection().unwrap();
            connection
                .execute_batch("UPDATE request_logs SET created_at = datetime('now', '-31 days');")
                .unwrap();
            connection.path().unwrap().to_owned()
        };
        let mut writer = Connection::open(&path).unwrap();
        let transaction = writer
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        assert_eq!(database.maintain_usage().unwrap(), 0);
        assert_eq!(count(&transaction, "SELECT COUNT(*) FROM request_logs"), 1);
        {
            let connection = database.lock_connection().unwrap();
            assert_eq!(count(&connection, "PRAGMA busy_timeout"), 5_000);
        }
        transaction.commit().unwrap();

        assert_eq!(database.maintain_usage().unwrap(), 1);
        assert_eq!(count(&writer, "SELECT COUNT(*) FROM request_logs"), 0);
        assert_eq!(
            count(
                &writer,
                "SELECT SUM(input_tokens) FROM usage_candidate_rollups"
            ),
            10
        );
    });
}

#[test]
fn retention_matches_live_rollups_for_missing_counts_and_cache_windows() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    for (id, ttl, cached, writes) in [
        ("short", Some("5m"), Some(3), 11),
        ("long", Some("1h"), None, 13),
        ("generic", Some("17m"), Some(0), 17),
        ("missing", None, None, 0),
    ] {
        let mut event = aggregate_test_event(id, 1, 100, writes, ttl.map(str::to_owned), 7);
        event.requested_model = Some("gpt-5.4".into());
        event.resolved_model = None;
        event.cached_input_tokens = cached;
        if id == "short" {
            let mut before_correction = event.clone();
            before_correction.cached_input_tokens = None;
            before_correction.cache_write_input_tokens = Some(23);
            before_correction.cache_write_ttl = Some("1h".into());
            database.record(&before_correction).unwrap();
        }
        if id == "missing" {
            event.account_id = Some("legacy-account".into());
            event.applied_service_tier = Some("fast".into());
            event.input_tokens = None;
            event.cache_write_input_tokens = None;
            event.output_tokens = None;
            event.total_tokens = None;
        }
        database.record(&event).unwrap();
    }
    let mut current = aggregate_test_event("current", 1, 200, 0, None, 11);
    current.resolved_model = Some("gpt-5.4".into());
    current.cached_input_tokens = Some(19);
    database.record(&current).unwrap();

    let rollups = || {
        let connection = database.lock_connection().unwrap();
        let mut statement = connection
            .prepare("SELECT * FROM usage_candidate_rollups ORDER BY 1, 2, 3, 4, 5")
            .unwrap();
        let columns = statement.column_count();
        statement
            .query_map([], |row| {
                (0..columns)
                    .map(|column| row.get::<_, SqlValue>(column))
                    .collect()
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<Vec<_>>>>()
            .unwrap()
    };
    let price = || {
        database
            .usage_page(&UsageQuery {
                include_events: Some(false),
                ..Default::default()
            })
            .unwrap()
            .totals
            .api_equivalent
    };
    let expected = rollups();
    let expected_price = price();
    database
        .lock_connection()
        .unwrap()
        .execute_batch(
            "DELETE FROM usage_candidate_rollups;
             UPDATE request_logs SET usage_aggregate_recorded = 0;
             UPDATE request_attempts SET usage_aggregate_recorded = 0;
             UPDATE request_logs SET created_at = datetime('now', '-31 days') WHERE request_id != 'current';",
        )
        .unwrap();
    // Replay the retained send so archive insertion has to merge into its bucket.
    database.record(&current).unwrap();
    assert_eq!(price(), expected_price);
    assert_eq!(database.maintain_usage().unwrap(), 4);
    assert_eq!(rollups(), expected);
    assert_eq!(price(), expected_price);
    assert_eq!(database.list(10).unwrap()[0].request_id, "current");
}

#[test]
fn retention_failure_rolls_back_before_the_next_batch() {
    let root = crate::files::test_temp_root("relay-retention-rollback");
    std::fs::create_dir_all(&root).unwrap();
    let database = TelemetryDb::open(&root.join("usage.sqlite")).unwrap();
    database
        .record(&aggregate_test_event("synthetic", 1, 10, 0, None, 2))
        .unwrap();
    {
        let connection = database.connection.lock().unwrap();
        // Simulate retained legacy sends not yet included in aggregates.
        connection
            .execute_batch(
                "UPDATE request_logs SET created_at = datetime('now', '-31 days'), usage_aggregate_recorded = 0;
                 UPDATE request_attempts SET usage_aggregate_recorded = 0;
                 DELETE FROM usage_candidate_rollups;
                 CREATE TEMP TRIGGER reject_retention BEFORE DELETE ON request_logs
                 BEGIN SELECT RAISE(ABORT, 'synthetic retention failure'); END;",
            )
            .unwrap();
    }
    assert_eq!(
        database.maintain_usage().unwrap_err().sqlite_code,
        Some(rusqlite::ffi::SQLITE_CONSTRAINT_TRIGGER)
    );
    {
        let connection = database.connection.lock().unwrap();
        assert_eq!(count(&connection, "SELECT COUNT(*) FROM request_logs"), 1);
        assert_eq!(
            count(&connection, "SELECT COUNT(*) FROM usage_candidate_rollups"),
            0
        );
        connection
            .execute_batch("DROP TRIGGER reject_retention;")
            .unwrap();
    }
    assert_eq!(database.maintain_usage().unwrap(), 1);
    assert_eq!(database.maintain_usage().unwrap(), 0);
    {
        let connection = database.connection.lock().unwrap();
        assert_eq!(
            count(
                &connection,
                "SELECT SUM(input_tokens) FROM usage_candidate_rollups"
            ),
            10
        );
    }
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}
