use super::*;
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

#[test]
fn persisted_usage_views_do_not_queue_behind_the_affinity_writer() {
    let root = crate::files::test_temp_root("relay-writer-independent-reads");
    let database = Arc::new(TelemetryDb::open(&root.join("usage.sqlite")).unwrap());
    let mut event = aggregate_test_event("before", 1, 100, 10, None, 1);
    event.client_context_id = Some("synthetic_context".into());
    database.record(&event).unwrap();
    let writer = database.lock_connection().unwrap();
    let reader = database.clone();
    let (tx, rx) = mpsc::channel();
    let task = std::thread::spawn(move || {
        let sessions = reader.cache_sessions(&UsageQuery::default(), None).unwrap();
        reader.request_diagnostics("before").unwrap();
        reader.api_equivalents().unwrap();
        tx.send(sessions.len()).unwrap();
    });
    let result = rx.recv_timeout(Duration::from_secs(5));
    drop(writer);
    task.join().unwrap();
    assert_eq!(result.expect("committed reads waited on writer"), 1);
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn sql_snapshot_keeps_committed_rows_stable_and_releases_after_errors() {
    let root = crate::files::test_temp_root("relay-sql-reader");
    let database = TelemetryDb::open(&root.join("usage.sqlite")).unwrap();
    database
        .record(&aggregate_test_event("before", 1, 10, 0, None, 1))
        .unwrap();
    {
        let read = database.lock_snapshot_connection().unwrap();
        let count = || {
            read.query_row("SELECT COUNT(*) FROM request_logs", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
        };
        assert_eq!(count(), 1);
        database
            .record(&aggregate_test_event("during", 1, 20, 0, None, 2))
            .unwrap();
        assert_eq!(count(), 1);
        assert!(read.execute("DELETE FROM request_logs", []).is_err());
        assert!(
            read.prepare("SELECT * FROM synthetic_missing_table")
                .is_err()
        );
    }
    let read = database.lock_snapshot_connection().unwrap();
    assert_eq!(
        read.query_row("SELECT COUNT(*) FROM request_logs", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        2
    );
    drop(read);
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn report_snapshot_does_not_block_recording_and_keeps_one_revision() {
    let root = crate::files::test_temp_root("relay-reader");
    let database = Arc::new(TelemetryDb::open(&root.join("usage.sqlite")).unwrap());
    database
        .record(&aggregate_test_event("before", 1, 10, 0, None, 1))
        .unwrap();
    // Seed the incrementally maintained all-time totals too.
    assert_eq!(
        database
            .usage_page(&UsageQuery::default())
            .unwrap()
            .totals
            .requests,
        1
    );
    let read = database.lock_report_connection().unwrap();
    let revision = read.revision;
    let (sent, received) = mpsc::channel();
    let writer = database.clone();
    let task = std::thread::spawn(move || {
        sent.send(writer.record(&aggregate_test_event("during", 1, 20, 0, None, 2)))
            .unwrap();
    });
    let written = received.recv_timeout(Duration::from_secs(5));
    let count: i64 = read
        .query_row("SELECT COUNT(*) FROM request_logs", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 1);
    assert_eq!(read.totals.as_ref().unwrap().requests, 1);
    // Releasing the read even on timeout allows the worker to finish cleanly.
    drop(read);
    task.join().unwrap();
    written
        .expect("recording waited for the report snapshot")
        .unwrap();
    let next = database.lock_report_connection().unwrap();
    assert!(next.revision > revision);
    assert_eq!(next.totals.as_ref().unwrap().requests, 2);
    assert_eq!(
        next.query_row("SELECT COUNT(*) FROM request_logs", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert!(next.execute("DELETE FROM request_logs", []).is_err());
    drop(next);
    assert_eq!(database.memory_cache_budget(), Some(32 * 1024 * 1024));
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn failed_report_releases_read_transaction() {
    let root = crate::files::test_temp_root("relay-reader-error");
    let database = TelemetryDb::open(&root.join("usage.sqlite")).unwrap();
    {
        let read = database.lock_report_connection().unwrap();
        assert!(
            read.prepare("SELECT * FROM synthetic_missing_table")
                .is_err()
        );
    }
    database
        .record(&aggregate_test_event("after-error", 1, 10, 0, None, 1))
        .unwrap();
    assert_eq!(
        database
            .usage_page(&UsageQuery::default())
            .unwrap()
            .totals
            .requests,
        1
    );
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cold_report_does_not_publish_totals_after_a_concurrent_write() {
    let root = crate::files::test_temp_root("relay-reader-cold");
    let database = TelemetryDb::open(&root.join("usage.sqlite")).unwrap();
    database
        .record(&aggregate_test_event("before", 1, 10, 0, None, 1))
        .unwrap();
    let read = database.lock_report_connection().unwrap();
    assert!(read.totals.is_none());
    database
        .record(&aggregate_test_event("during", 1, 20, 0, None, 2))
        .unwrap();
    let catalog = test_pricing_catalog();
    let context = PricingContext::default();
    let summary = database
        .all_time_report_summary(
            &read,
            &UsageQuery::default(),
            &CatalogPriceResolver::new(&catalog, &context),
        )
        .unwrap();
    assert_eq!(summary.totals.requests, 1);
    assert!(database.usage_totals_cache.lock().unwrap().is_none());
    drop(read);
    assert_eq!(
        database
            .usage_page(&UsageQuery::default())
            .unwrap()
            .totals
            .requests,
        2
    );
    assert_eq!(
        database
            .usage_totals_cache
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .requests,
        2
    );
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}
