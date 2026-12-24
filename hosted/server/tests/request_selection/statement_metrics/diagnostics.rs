use super::*;

pub(super) struct Control {
    used_pct: u8,
    pub(super) dialog: bool,
}

#[cfg(all(feature = "storage-fixture-tests", any(target_os = "linux", windows)))]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements and RELAY_TEST_DISK; run alone"]
async fn funded_json_dialog_control() {
    let used_pct = match std::env::var("RELAY_TEST_DISK").as_deref() {
        Ok("79:4096") => 79,
        Ok("80:4096") => 80,
        _ => panic!("compare RELAY_TEST_DISK=79:4096 and 80:4096"),
    };
    json_control(Some(Control {
        used_pct,
        dialog: true,
    }))
    .await;
}

#[cfg(all(feature = "storage-fixture-tests", any(target_os = "linux", windows)))]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pg_stat_statements and RELAY_TEST_DISK; run alone"]
async fn funded_json_no_dialog_control() {
    assert_eq!(std::env::var("RELAY_TEST_DISK").as_deref(), Ok("79:4096"));
    // Without an explicit dialog, the normal JSON path creates no turn
    // observation at all. This differs from collecting one but skipping I/O.
    json_control(Some(Control {
        used_pct: 79,
        dialog: false,
    }))
    .await;
}

impl Control {
    // The observer uses the fixture admin role. Keep worker metrics scrapes
    // outside the SQL snapshots and the drain outside the client clock.
    pub(super) async fn drain_writes(&self, f: &Fixture, count: usize) {
        if self.dialog && self.used_pct < 80 {
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let rows: i64 = sqlx::query_scalar(
                        "SELECT count(*) FROM relay_hosted.conversation_samples",
                    )
                    .fetch_one(&f.admin)
                    .await
                    .unwrap();
                    if rows >= count as i64 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("missing dialog observation");
        }
    }

    pub(super) async fn check(&self, f: &Fixture, count: usize) -> i64 {
        let paused = self.used_pct >= 80;
        let expected = if self.dialog { count } else { 0 };
        let skipped = if paused { expected } else { 0 };
        if paused {
            worker_metrics_cases::wait_incomplete(f, &f.server.url, "paused", skipped as u64).await;
        }
        let metrics = worker_metrics_cases::scrape(f, &f.server.url).await;
        assert!(metrics.contains(&format!(
            "relay_hosted_disk_used_percent {}\n",
            self.used_pct
        )));
        assert_eq!(worker_metrics_cases::writes_paused(&metrics), paused);
        for (reason, n) in [("paused", skipped), ("queue", 0), ("unconfirmed", 0)] {
            assert!(metrics.contains(&format!(
                "relay_hosted_text_optional_incomplete_total{{reason=\"{reason}\"}} {n}\n"
            )));
        }
        let (rows, linked, bytes): (i64, i64, i64) = sqlx::query_as(
            "SELECT count(*),count(r.id),pg_total_relation_size('relay_hosted.conversation_samples')
             FROM relay_hosted.conversation_samples s LEFT JOIN relay_hosted.text_requests r
             ON r.id=s.request_id AND r.workspace_id=$1 AND r.charged=800",
        )
        .bind(f.space)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert_eq!(rows, (expected - skipped) as i64);
        assert_eq!(linked, rows);
        println!("diagnostic_dialog starts={count} retained={rows} paused={skipped} bytes={bytes}");
        bytes
    }
}
