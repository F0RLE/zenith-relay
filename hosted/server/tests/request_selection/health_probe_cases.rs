use super::*;
use reqwest::StatusCode;
use tokio::time::{Instant, timeout};
use zenith_relay_hosted::transfers;

async fn expect_probe(response: reqwest::Response, status: StatusCode) {
    assert_eq!(response.status(), status, "{}", response.url());
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert!(response.bytes().await.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn worker_probes_are_bounded_read_only_and_independent_of_inference() {
    let f = Fixture::setup_at("https://localhost:1440", false).await;
    let transfers =
        Listener::start(transfers::router(&f.origin, f.vault.clone()).await.unwrap()).await;
    let get_probe = |listener: &Listener, path: &str| {
        f.http.get(format!("{}/health/{path}", listener.url)).send()
    };
    let both = async |status| {
        for listener in [&f.server, &transfers] {
            expect_probe(get_probe(listener, "live").await.unwrap(), StatusCode::OK).await;
            expect_probe(get_probe(listener, "ready").await.unwrap(), status).await;
        }
    };
    let effects = || {
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT (SELECT count(*) FROM relay_hosted.text_requests),
                    (SELECT count(*) FROM relay_hosted.journal_transactions)",
        )
        .fetch_one(&f.admin)
    };
    let before = effects().await.unwrap();
    both(StatusCode::OK).await;

    // A blocked store check cannot queue more work or block liveness.
    let mut lock = f.admin.begin().await.unwrap();
    sqlx::query("LOCK TABLE relay_hosted._sqlx_migrations IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let started = Instant::now();
    let pending = tokio::spawn(get_probe(&f.server, "ready"));
    wait_for_worker(&f.admin, "i.restore_pending", Some("relation"), 0.0).await;
    timeout(Duration::from_millis(750), async {
        expect_probe(
            get_probe(&f.server, "ready").await.unwrap(),
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await;
        expect_probe(
            f.http
                .get(format!("{}/metrics", f.server.url))
                .send()
                .await
                .unwrap(),
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await;
        expect_probe(get_probe(&f.server, "live").await.unwrap(), StatusCode::OK).await;
    })
    .await
    .expect("overlapping probes must not wait on PostgreSQL");
    expect_probe(
        pending.await.unwrap().unwrap(),
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    assert!(started.elapsed() < Duration::from_millis(2500));
    lock.rollback().await.unwrap();
    both(StatusCode::OK).await;

    let read_only = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&f._cluster.dsn("route_worker"))
        .await
        .unwrap();
    sqlx::query("SET default_transaction_read_only = on")
        .execute(&read_only)
        .await
        .unwrap();
    let reader = Listener::start(
        inference::router(
            read_only,
            &f.origin,
            f.vault.clone(),
            OutboundPolicy::default(),
            inference::WorkerOptions::default(),
        )
        .await
        .unwrap(),
    )
    .await;
    expect_probe(
        get_probe(&reader, "ready").await.unwrap(),
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;

    let sql = |statement| sqlx::query(statement).execute(&f.admin);
    sql("REVOKE SELECT ON relay_hosted.vault_bindings FROM route_vault")
        .await
        .unwrap();
    both(StatusCode::SERVICE_UNAVAILABLE).await;
    sql("GRANT SELECT ON relay_hosted.vault_bindings TO route_vault")
        .await
        .unwrap();
    both(StatusCode::OK).await;

    let root = f._cluster.temp.path().join("vault");
    let marker = root.join("installation.zhv");
    let removed = root.join("marker-offline");
    fs::rename(&marker, &removed).unwrap();
    both(StatusCode::SERVICE_UNAVAILABLE).await;
    assert!(
        !marker.exists(),
        "probes must not recreate the vault marker"
    );
    fs::rename(removed, marker).unwrap();
    both(StatusCode::OK).await;

    sql("UPDATE relay_hosted.service_control SET mode='maintenance',qualification_scope_ref=NULL")
        .await
        .unwrap();
    both(StatusCode::OK).await;
    sql("UPDATE relay_hosted.service_control SET restore_operation=gen_random_uuid()")
        .await
        .unwrap();
    both(StatusCode::SERVICE_UNAVAILABLE).await;

    assert_eq!(f.sends(), (0, 0));
    assert_eq!(effects().await.unwrap(), before);
}
