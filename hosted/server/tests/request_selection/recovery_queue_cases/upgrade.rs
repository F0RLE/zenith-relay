use super::*;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn upgrade_tracks_only_unpaid_credits_and_keeps_preexisting_holds() {
    let cluster = Cluster::new();
    let admin = Fixture::database_at(&cluster, 126).await;
    let (scope, space, key, _) = Fixture::seed_workspace(&admin).await;
    let merchant = payment::Adapter::new(&admin, "sandbox", payment::Adapter::signing_key()).await;
    payment::invoice(&admin, space, merchant.binding, "prior", CREDIT).await;
    reconcile_paid(&admin, &merchant, &merchant.paid("prior-paid", "prior"))
        .await
        .unwrap();
    let item = Uuid::new_v4();
    text_fixture_store::stock(
        &admin,
        scope,
        (Uuid::new_v4(), "http://127.0.0.1:18443"),
        item,
        MODEL,
        (1000, 1000),
        ["1.10", ".25", "5"],
    )
    .await;
    let offer = publish(&admin, item, 1, None).await;
    let partial = || PartialText {
        key,
        offer,
        item,
        rate_revision: 1,
        claimed_at: "2024-02-29 23:59:30+00".into(),
        input_bound: 1000,
        output_bound: 100,
        observed_output: 100,
    };
    let paid = partial().seed(&admin).await;
    let unpaid = partial().seed(&admin).await;
    for attempt in [&paid, &unpaid] {
        assert_eq!(attempt.reconcile(&admin, "deadline").await, "settled");
        assert!(
            attempt
                .capture(&admin, "incomplete", [Some(0), None, Some(80)])
                .await
        );
    }
    assert_eq!(paid.reconcile(&admin, "deadline").await, "settled");
    // Capture alone leaves terminal evidence, not a valued credit. Fill the
    // wallet before valuation so only the second credit cannot be posted.
    payment::invoice(
        &admin,
        space,
        merchant.binding,
        "fill",
        i64::MAX - (CREDIT - 900),
    )
    .await;
    reconcile_paid(&admin, &merchant, &merchant.paid("fill-paid", "fill"))
        .await
        .unwrap();
    assert_eq!(unpaid.reconcile(&admin, "deadline").await, "settled");
    payment::assert_wallet(&admin, space, i64::MAX, 7).await;
    let credits: Vec<(Uuid, bool)> = sqlx::query_as(
        "SELECT c.request_id,j.request_id IS NOT NULL FROM relay_hosted.text_customer_credits c
         LEFT JOIN relay_hosted.journal_transactions j ON j.request_id=c.request_id
             AND j.operation_kind='request_credit' ORDER BY 2",
    )
    .fetch_all(&admin)
    .await
    .unwrap();
    assert_eq!(credits, [(unpaid.request, false), (paid.request, true)]);
    let held = partial().seed(&admin).await;
    db::migrate(&admin, ORIGIN).await.unwrap();
    text_fixture_store::install_roles(&cluster, &admin).await;
    let worker = db::connect(&fixture_config(), &cluster.dsn("route_worker"))
        .await
        .unwrap();
    let pending: Vec<Uuid> =
        sqlx::query_scalar("SELECT request_id FROM relay_hosted.text_credit_backlog")
            .fetch_all(&admin)
            .await
            .unwrap();
    assert_eq!(pending, [unpaid.request]);
    let due: Vec<(Uuid, bool)> = sqlx::query_as(
        "SELECT request_id,ready FROM relay_hosted.text_recovery_due ORDER BY ready",
    )
    .fetch_all(&admin)
    .await
    .unwrap();
    assert_eq!(due, [(unpaid.request, false), (held.request, true)]);
    assert_eq!(inference::reconcile_due(&worker).await.unwrap(), 1);
    payment::assert_wallet(&admin, space, i64::MAX - 500, 9).await;
    assert_eq!(inference::reconcile_due(&worker).await.unwrap(), 1);
    assert_eq!(inference::reconcile_due(&worker).await.unwrap(), 0);
    payment::assert_wallet(&admin, space, i64::MAX - 400, 10).await;
    let denied = sqlx::query("SELECT * FROM relay_hosted.text_recovery_leases")
        .fetch_all(&worker)
        .await
        .unwrap_err();
    assert_eq!(
        denied.as_database_error().unwrap().code().as_deref(),
        Some("42501")
    );
}
