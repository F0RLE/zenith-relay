use super::*;

async fn visible(db: &PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT sum(jsonb_array_length(relay_hosted.owner_diagnostic_captures(d.origin,$1,d.id)->'events'))
         FROM relay_hosted.diagnostic_sessions d",
    )
    .bind(refund_race::OWNER)
    .fetch_one(db)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn capture_upgrade_does_not_expire_receipts_or_authorize_replays() {
    let cluster = Cluster::new();
    let db = Fixture::database_at(&cluster, 141).await;
    let (scope, _, key, bearer) = Fixture::seed_workspace(&db).await;
    refund_race::owner_session(&db).await;
    let source = Source::new().await;
    sqlx::query(include_str!("../../support/synthetic_provider_slots.sql"))
        .bind(&[source.id][..])
        .execute(&db)
        .await
        .unwrap();
    stock(
        &db,
        scope,
        &source,
        source.item,
        MODEL,
        100,
        ["1", ".1", "2"],
    )
    .await;
    publish(&db, source.item, 1, None).await;
    sql(&db, include_str!("../../support/retention_history.sql")).await;
    assert_eq!(visible(&db).await, 2);

    db::migrate(&db, ORIGIN).await.unwrap();
    customer_reader::install_reader(&cluster, &db).await;
    text_fixture_store::install_inference_role(&cluster, &db).await;
    let management = db::connect(&fixture_config(), &cluster.dsn("report_reader"))
        .await
        .unwrap();
    let worker = db::connect(&fixture_config(), &cluster.dsn("route_worker"))
        .await
        .unwrap();
    assert_eq!(visible(&db).await, 1, "read must not wait for cleanup");
    let mut tx = db.begin().await.unwrap();
    sqlx::query(
        "SELECT id FROM relay_hosted.diagnostic_capture_events
         ORDER BY recorded_at LIMIT 1 FOR UPDATE",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let sweep = || {
        sql(
            &management,
            "SELECT relay_hosted.prune_capture_events();
             SELECT relay_hosted.prune_request_diagnostics();
             SELECT relay_hosted.prune_diagnostic_captures();
             SELECT relay_hosted.prune_usage_reports()",
        )
    };
    sweep().await;
    let count = || {
        sqlx::query_as::<_, (i64, i64, i64, i64)>(
            "SELECT (SELECT count(*) FROM relay_hosted.text_requests),
                    (SELECT count(*) FROM relay_hosted.request_diagnostics),
                    (SELECT count(*) FROM relay_hosted.diagnostic_capture_events),
                    (SELECT count(*) FROM relay_hosted.diagnostic_capture_events e
                     JOIN relay_hosted.text_requests r ON e.request_id=r.id
                     WHERE e.expires_at=r.started_at+interval '168 hours')",
        )
        .fetch_one(&db)
    };
    assert_eq!(count().await.unwrap(), (6, 3, 2, 1));
    tx.rollback().await.unwrap();
    for _ in 0..2 {
        sweep().await;
        assert_eq!(count().await.unwrap(), (6, 3, 1, 1));
        assert_eq!(visible(&db).await, 1);
    }

    // Both the fast lookup and the wallet-locked reservation must return
    // the original ID even after 400 days. A changed input gets no ID.
    for age in [167_i32, 168, 719, 720, 9600, 9601] {
        let id: Uuid = sqlx::query_scalar(
            "SELECT id FROM relay_hosted.text_requests WHERE operation_tag=sha256(int4send($1))",
        )
        .bind(age)
        .fetch_one(&db)
        .await
        .unwrap();
        for body in [1_i32, 2] {
            let expected = match (age, body) {
                (_, 2) => ("conflict", None),
                (9601, _) => ("in_progress", Some(id)),
                _ => ("finished", Some(id)),
            };
            for query in [
                "SELECT * FROM relay_hosted.key_text_repeat($1,$2,$3,sha256(int4send($4)),sha256(int4send($5)),false)",
                "SELECT result,rid FROM relay_hosted.reserve_published_text($1,$2,$3,sha256(int4send($4)),
                 sha256(int4send($5)),sha256(int4send(2)),'fixture-text',1000,100,false,'responses',NULL,0::smallint)",
            ] {
                let (state, original): (String, Option<Uuid>) = sqlx::query_as(query)
                    .bind(ORIGIN)
                    .bind(key)
                    .bind(digest(&SHA256, bearer.as_bytes()).as_ref())
                    .bind(age)
                    .bind(body)
                    .fetch_one(&worker)
                    .await
                    .unwrap();
                assert_eq!((state.as_str(), original), expected);
            }
        }
    }
    assert_eq!(count().await.unwrap(), (6, 3, 1, 1));
    usage_report_cases::periods::drain(&db, &management).await;
    let rebuilt: Vec<(bool, i64)> = sqlx::query_as(
        "SELECT daily,sum(requests)::bigint FROM relay_hosted.usage_periods GROUP BY daily ORDER BY daily",
    )
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(rebuilt, [(false, 3), (true, 4)]);
}
