use super::*;

async fn snapshot(f: &Fixture, anchor: &str, slot: i16, hours: i32) -> Uuid {
    sqlx::query_scalar("SELECT relay_hosted.save_usage_report($1,$2,$3,$4::text::timestamptz)")
        .bind(f.space)
        .bind(slot)
        .bind(hours)
        .bind(anchor)
        .fetch_one(&f.admin)
        .await
        .unwrap()
}

async fn metrics(f: &Fixture, report: Uuid) -> Value {
    sqlx::query_scalar("SELECT relay_hosted.usage_report_metrics($1,NULL)")
        .bind(report)
        .fetch_one(&f.admin)
        .await
        .unwrap()
}

pub(super) async fn split(f: &Fixture, report: Uuid) -> (i64, i64) {
    sqlx::query_as(
        "SELECT coalesce(sum((p.cell).requests) FILTER (WHERE p.projected),0)::bigint,
                coalesce(sum((p.cell).requests) FILTER (WHERE NOT p.projected),0)::bigint
         FROM relay_hosted.usage_reports h
         CROSS JOIN LATERAL relay_hosted.usage_report_parts(h,NULL) p WHERE h.id=$1",
    )
    .bind(report)
    .fetch_one(&f.admin)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn exact_rolling_charts_mix_committed_cells_with_edges_and_dirty_hours() {
    let f = Fixture::new().await;
    setup_reader(&f).await;
    let a = Reader::new(&f, f.space, 1).await;
    let (other, key) = add_workspace(&f).await;
    let b = Reader::new(&f, other, 2).await;
    // Every rolling boundary falls inside the bin starting at :35;
    // :05 is wholly covered even in the final partial hour.
    let anchor: String = sqlx::query_scalar(
        "SELECT (date_trunc('hour',now(),'UTC')-interval '1 hour'+interval '37 minutes 0.123 seconds')::text",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    let insert = |key: Uuid, hours: i32| {
        sqlx::query(
            "INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,
            input_tag,send_tag,input_bound,output_bound,held,started_at,claim_by,close_by,
            input_tokens,cached_tokens,output_tokens)
         SELECT k.workspace_id,k.id,$1,1,k.verifier,k.verifier,100,100,0,stamp,
            stamp+interval '1 hour',stamp+interval '2 hours',tokens,tokens,tokens
         FROM relay_hosted.customer_keys k CROSS JOIN generate_series(0,$3) g(n)
         CROSS JOIN (VALUES (interval '-32 minutes',0),(interval '-1 microsecond',1),
            (interval '0 seconds',NULL::integer)) v(delta,tokens)
         CROSS JOIN LATERAL (SELECT $4::text::timestamptz-n*interval '1 hour'+delta AS stamp) m
         WHERE k.id=$2",
        )
        .bind(f.offer)
        .bind(key)
        .bind(hours)
        .bind(&anchor)
    };
    for key in [f.key, key] {
        insert(key, 24).execute(&f.admin).await.unwrap();
    }
    let initial = snapshot(&f, &anchor, 1, 24).await;
    let expected = metrics(&f, initial).await;
    assert_eq!(expected["-1"]["requests"], 72);
    assert_eq!(expected["-1"]["total_tokens"], "48");
    assert_eq!(expected["-1"]["token_samples"], 48);
    assert_eq!(expected["choices"]["key_ids"], json!([f.key]));
    for bucket in 0..24 {
        assert_eq!(expected[bucket.to_string()]["requests"], 3);
    }
    assert_eq!(split(&f, initial).await, (0, 72));
    // An exact five-minute boundary splits a dense hour without a raw gap.
    let aligned: String = sqlx::query_scalar(
        "SELECT date_bin(interval '5 minutes',$1::text::timestamptz,'epoch'::timestamptz)::text",
    )
    .bind(&anchor)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    let aligned_day = snapshot(&f, &aligned, 7, 24).await;
    let aligned_week = snapshot(&f, &aligned, 8, 168).await;
    let day_rows = metrics(&f, aligned_day).await;
    let week_rows = metrics(&f, aligned_week).await;
    periods::drain(&f.admin, &a.pool).await;
    for (slot, hours, rows, count) in [(9, 24, day_rows, 72), (10, 168, week_rows, 73)] {
        let report = snapshot(&f, &aligned, slot, hours).await;
        assert_eq!(split(&f, report).await, (count, 0));
        assert_eq!(metrics(&f, report).await, rows);
    }
    // A rebuilt cell is not proof of what an older snapshot saw.
    assert_eq!(split(&f, initial).await, (0, 72));
    let day = snapshot(&f, &anchor, 2, 24).await;
    assert_eq!(split(&f, day).await, (24, 48));
    assert_eq!(metrics(&f, day).await, expected);
    let filtered = a.read(day, Some(MODEL), None, None, true).await.unwrap();
    assert_eq!(filtered["totals"], expected["-1"]);
    assert_eq!(
        b.read(day, None, None, None, true).await.unwrap()["error"],
        "report_not_found"
    );
    for (slot, hours) in [(3, 168), (4, 720)] {
        let longer = snapshot(&f, &anchor, slot, hours).await;
        assert_eq!(split(&f, longer).await, (71, 3));
        assert_eq!(metrics(&f, longer).await["-1"]["requests"], 74);
    }

    insert(f.key, 0).execute(&f.admin).await.unwrap();
    let dirty = snapshot(&f, &anchor, 5, 24).await;
    assert_eq!(split(&f, dirty).await, (23, 51));
    let corrected = metrics(&f, dirty).await;
    assert_eq!(corrected["-1"]["requests"], 74);
    assert_eq!(metrics(&f, day).await, expected);
    periods::drain(&f.admin, &a.pool).await;
    let fresh = snapshot(&f, &anchor, 6, 24).await;
    assert_eq!(split(&f, fresh).await, (25, 49));
    assert_eq!(metrics(&f, fresh).await, corrected);
    assert_eq!(metrics(&f, day).await, expected);
    assert_eq!(f.sends(), (0, 0));
}
