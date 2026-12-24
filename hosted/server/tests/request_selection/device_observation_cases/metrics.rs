use super::*;
use crate::text_stream_fixture::{
    StreamWriter, delta, measured_terminal, qualifier, qualify, read_prefix, response_event, submit,
};

impl Device {
    async fn metrics(&self, pool: &PgPool, hours: i32) -> Option<Value> {
        sqlx::query_scalar("SELECT relay_hosted.device_overview_metrics($1,$2,$3,$4,$5)")
            .bind(ORIGIN)
            .bind(self.installation)
            .bind(self.id)
            .bind(PROOF)
            .bind(hours)
            .fetch_one(pool)
            .await
            .unwrap()
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn desktop_pool_and_generation_use_actual_route_state_and_paced_terminal_receipts() {
    let f = Fixture::new().await;
    inference::check_worker(&f.worker, ORIGIN).await.unwrap();
    let pool = owner_usage_cases::owner(&f).await;
    let overview = Device::save(&f, &["overview.read"]).await;
    let usage = Device::save(&f, &["usage.read"]).await;
    assert!(usage.metrics(&pool, 24).await.is_none());
    assert_eq!(
        overview.metrics(&pool, 12).await.unwrap()["error"],
        "invalid_filter"
    );
    assert!(
        overview.overview(&pool, ORIGIN).await.unwrap()["result"]
            .get("metrics")
            .is_none()
    );
    assert!(
        sqlx::query("SELECT relay_hosted.desktop_pool_capacity($1)")
            .bind(overview.installation)
            .execute(&pool)
            .await
            .is_err()
    );
    let stats =
        async |hours| overview.metrics(&pool, hours).await.unwrap()["result"]["metrics"].clone();
    assert_eq!(
        stats(24).await,
        json!({"pool":{"members":"2","ready":"2","busy":"0"},"generation":null})
    );
    assert_eq!(f.sends(), (0, 0));

    qualify(&f, &qualifier(&f).await, &f.a).await;
    sqlx::query("INSERT INTO relay_hosted.text_route_waits VALUES ($1,$2,now()+interval '1 hour')")
        .bind(f.b.id)
        .bind(MODEL)
        .execute(&f.admin)
        .await
        .unwrap();
    assert_eq!(
        stats(24).await["pool"],
        json!({"members":"2","ready":"1","busy":"0"})
    );

    let writer = StreamWriter::arm(&f.a, "text/event-stream");
    let created = response_event("in_progress", 0, Value::Null);
    writer.write(created.clone());
    let mut response = submit(&f, "desktop-generation").send().await.unwrap();
    assert_eq!(response.status(), 200);
    let id = request_id(&response);
    read_prefix(&mut response, &created).await;
    assert_eq!(
        stats(24).await,
        json!({"pool":{"members":"2","ready":"0","busy":"1"},"generation":null})
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    for n in [1, 2] {
        let bytes = delta(n);
        writer.write(bytes.clone());
        read_prefix(&mut response, &bytes).await;
        if n == 1 {
            tokio::time::sleep(Duration::from_millis(160)).await;
        }
    }
    let end = measured_terminal();
    writer.write(end.clone());
    assert_eq!(response.bytes().await.unwrap(), end);
    writer.cancelled().await;
    let (ms, tokens, elapsed, first): (i32, i64, i32, i32) = sqlx::query_as(
        "SELECT generation_ms,generation_tokens,elapsed_ms,first_token_ms FROM relay_hosted.text_completion_timings WHERE request_id=$1",
    ).bind(id).fetch_one(&f.admin).await.unwrap();
    assert!(ms >= 150);
    assert_eq!(tokens, 14);
    assert!(first >= 90 && first + ms <= elapsed);
    let owner_metrics = || async {
        sqlx::query_scalar::<_, Value>(
            "SELECT relay_hosted.platform_usage_overview(24,NULL,clock_timestamp())->'totals'->'activity'",
        )
        .fetch_one(&f.admin)
        .await
        .unwrap()
    };
    let activity = owner_metrics().await;
    assert_eq!(activity["speed_samples"], "1");
    assert_eq!(activity["first_token_samples"], "1");
    assert_eq!(activity["generated_tokens"], tokens.to_string());
    assert_eq!(activity["generation_ms"], ms.to_string());
    assert_eq!(activity["elapsed_ms"], elapsed.to_string());
    assert_eq!(activity["first_token_ms"], first.to_string());
    let sample = stats(24).await;
    assert_eq!(
        sample["pool"],
        json!({"members":"2","ready":"1","busy":"0"})
    );
    assert_eq!(sample["generation"]["samples"], "1");
    assert!(
        (sample["generation"]["tokens_per_second"].as_f64().unwrap() - 14_000.0 / f64::from(ms))
            .abs()
            < 0.0051
    );
    let series: Value =
        sqlx::query_scalar("SELECT relay_hosted.device_overview_series($1,$2,$3,$4,24)")
            .bind(ORIGIN)
            .bind(overview.installation)
            .bind(overview.id)
            .bind(PROOF)
            .fetch_one(&pool)
            .await
            .unwrap();
    let buckets = series["result"]["buckets"].as_array().unwrap();
    assert!(buckets[..23].iter().all(|b| b["generation"].is_null()));
    assert_eq!(buckets[23]["generation"], sample["generation"]);
    assert_eq!(buckets[23]["input_tokens"], "1000");
    assert_eq!(buckets[23]["output_tokens"], "20");
    let receipt = text_late_cases::at_status(&f, id).await;
    assert_eq!(receipt["execution"], "completed");
    assert_eq!(receipt["total_tokens"], "1020");
    let row: Value = sqlx::query_scalar(
        "SELECT item FROM jsonb_array_elements(relay_hosted.owner_request_page($1,$2,24,NULL,NULL,
            NULL::relay_hosted.owner_request_filter,NULL,false)->'items') AS page(item)
         WHERE item->>'request_id'=$3",
    )
    .bind(ORIGIN)
    .bind(owner_usage_cases::TAG)
    .bind(id.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row["key_name"], "Fixture");
    assert_eq!(row["source_id"], f.a.id.to_string());
    assert!(row["source_name"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(row["total_tokens"], receipt["total_tokens"]);
    assert_eq!(row["posted_micro_usd"], receipt["charge_micro_usd"]);
    assert_eq!(row["elapsed_ms"], elapsed);
    assert_eq!(row["first_token_ms"], first);
    assert_eq!(
        row["generation_tokens_per_second"],
        sample["generation"]["tokens_per_second"]
    );
    let owner_receipt = owner_usage_cases::request_detail(&pool, id).await;
    assert_eq!(owner_receipt["key_name"], row["key_name"]);
    assert_eq!(owner_receipt["first_token_ms"], row["first_token_ms"]);
    assert_eq!(owner_receipt["receipt"]["elapsed_ms"], row["elapsed_ms"]);
    assert_eq!(f.sends(), (2, 0));
    let report: Uuid = sqlx::query_scalar(
        "SELECT relay_hosted.save_usage_report($1,1::smallint,24,clock_timestamp())",
    )
    .bind(f.space)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    let snapshot = || async {
        sqlx::query_scalar::<_, Value>(
            "SELECT receipt FROM relay_hosted.usage_report_rows($1,NULL) WHERE request_id=$2",
        )
        .bind(report)
        .bind(id)
        .fetch_one(&f.admin)
        .await
        .unwrap()
    };
    let saved = snapshot().await;
    let saved_activity = || async {
        sqlx::query_scalar::<_, Value>(
            "SELECT relay_hosted.usage_report_metrics($1,NULL)->'-1'->'activity'",
        )
        .bind(report)
        .fetch_one(&f.admin)
        .await
        .unwrap()
    };
    assert_eq!(saved_activity().await, activity);
    assert!(saved["elapsed_ms"].as_i64().unwrap() >= i64::from(ms));
    assert_eq!(
        saved["generation_tokens_per_second"],
        sample["generation"]["tokens_per_second"]
    );

    for (age, has_month) in [(200, true), (721, false)] {
        sqlx::query(
            "UPDATE relay_hosted.text_completion_timings
            SET observed_at=statement_timestamp()-$2*interval '1 hour' WHERE request_id=$1",
        )
        .bind(id)
        .bind(age)
        .execute(&f.admin)
        .await
        .unwrap();
        sqlx::query("SELECT relay_hosted.prune_model_status_completions()")
            .execute(&pool)
            .await
            .unwrap();
        assert!(stats(168).await["generation"].is_null());
        assert_eq!(!stats(720).await["generation"].is_null(), has_month);
    }
    let current: Value = sqlx::query_scalar(
        "SELECT relay_hosted.usage_receipt(r) FROM relay_hosted.text_requests r WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(current["elapsed_ms"].is_null());
    assert!(current["generation_tokens_per_second"].is_null());
    let expired_receipt = owner_usage_cases::request_detail(&pool, id).await;
    assert!(expired_receipt["first_token_ms"].is_null());
    assert!(expired_receipt["receipt"]["elapsed_ms"].is_null());
    assert_eq!(owner_metrics().await["speed_samples"], "0");
    assert_eq!(saved_activity().await, activity);
    assert_eq!(snapshot().await, saved);
    assert_eq!(text_late_cases::at_status(&f, id).await, receipt);
    sqlx::query(
        "UPDATE relay_hosted.service_control SET mode='maintenance',qualification_scope_ref=NULL",
    )
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(stats(24).await, json!({"pool":null,"generation":null}));
}
