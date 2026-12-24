use super::*;

// Include deferred posting checks: until commit the source still looks busy
// to the next worker, even if closed_at has already been assigned.
#[tokio::test]
#[ignore = "requires disposable PostgreSQL; run alone"]
async fn slot_release_includes_posting_checks_with_a_thousand_workspaces() {
    let f = measured_fixture(1000).await;
    let customers = Audience::Uneven.fund(&f, PEAK).await;
    assert_eq!(customers.len(), 1000);
    let hold = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(hold.claim(&f, f.b.id, f.b.item, 1).await);
    assert!(
        hold.attempt()
            .capture(&f.worker, "completed", [Some(500), Some(0), Some(100)])
            .await
    );

    let mut tx = f.admin.begin().await.unwrap();
    sqlx::raw_sql("SET LOCAL track_functions='all'; SET LOCAL ROLE route_worker")
        .execute(&mut *tx)
        .await
        .unwrap();
    let result: String =
        sqlx::query_scalar("SELECT relay_hosted.reconcile_text_attempt($1,$2,$3,'deadline')")
            .bind(hold.offer)
            .bind(hold.id)
            .bind(hold.attempt)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(result, "settled");
    sqlx::raw_sql("SET CONSTRAINTS ALL IMMEDIATE; RESET ROLE")
        .execute(&mut *tx)
        .await
        .unwrap();
    let functions = function_timings(&mut tx).await;
    assert!(functions.iter().any(|r| r.0 == "check_request_postings"));
    for (name, calls, total, own) in functions.into_iter().take(10) {
        println!("settlement {name} calls={calls} total_ms={total:.3} self_ms={own:.3}");
    }
    tx.commit().await.unwrap();
    let lines: Vec<(String, Option<Uuid>, i64)> = sqlx::query_as(
        "SELECT a.account_kind,a.workspace_id,p.amount_micro_usd
         FROM relay_hosted.journal_transactions j
         JOIN relay_hosted.journal_postings p ON p.transaction_id=j.id
         JOIN relay_hosted.ledger_accounts a ON a.id=p.account_id
         WHERE j.request_id=$1 ORDER BY j.operation_kind DESC,p.sequence",
    )
    .bind(hold.id)
    .fetch_all(&f.admin)
    .await
    .unwrap();
    let space = Some(f.space);
    assert_eq!(
        lines,
        [
            ("customer_available".into(), space, -hold.amount),
            ("customer_reserved".into(), space, hold.amount),
            ("customer_available".into(), space, hold.amount - 2000),
            ("customer_reserved".into(), space, -hold.amount),
            ("inference_revenue".into(), None, 2000),
        ]
    );
    payment::assert_wallet(&f.admin, f.space, CREDIT - 2000, 3).await;
}
