//! Size retained projections, not requests, by replaying measured row shapes.
use super::*;
use customer_reader::{Reader, setup_reader};

const SPACES: usize = 32;
const USAGE: &str = "relay_hosted.usage_periods";
const WALLET: &str = "relay_hosted.wallet_periods";

async fn samples(f: &Fixture) {
    setup_reader(f).await;
    let response = f.submit("period-size", 1000, 100).send().await.unwrap();
    f.verify_purchase(response, f.b.item, 3500, 1600, "1600")
        .await;

    // One real fixture response above, plus a separate historical hour
    // with a corrected observation in every five-minute bin.
    let stamps: Vec<String> = sqlx::query_scalar(
        "SELECT ((now() AT TIME ZONE 'UTC')::date-2+time '12:00:30'
                 +n*interval '5 minutes')::text||'+00' FROM generate_series(0,11) n",
    )
    .fetch_all(&f.admin)
    .await
    .unwrap();
    for stamp in stamps {
        let attempt = text_late_cases::expired(f, &stamp).await;
        assert_eq!(attempt.reconcile(&f.worker, "deadline").await, "settled");
        assert!(
            attempt
                .capture(&f.worker, "incomplete", [Some(100), Some(0), Some(20)])
                .await
        );
        assert_eq!(attempt.reconcile(&f.worker, "deadline").await, "settled");
    }
    let reader = Reader::new(f, f.space, 1).await;
    usage_report_cases::periods::drain(&f.admin, &reader.pool).await;
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL 16; run alone"]
async fn retained_year_and_rolling_month_by_projection_shape() {
    let f = Fixture::new().await;
    samples(&f).await;
    let mut tx = f.admin.begin().await.unwrap();
    let spaces: Vec<Uuid> = sqlx::query_scalar(
        "WITH customers AS (
             INSERT INTO relay_hosted.users(id) SELECT gen_random_uuid() FROM generate_series(1,$1)
             RETURNING id)
         INSERT INTO relay_hosted.workspaces(owner_user_id) SELECT id FROM customers RETURNING id",
    )
    .bind((2 * SPACES) as i32)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(spaces.len(), 2 * SPACES);
    // Vary only the storage keys. Nested cell timestamps and key sets are
    // samples of their on-disk shape, not a fabricated customer history.
    sqlx::query(
        "CREATE TEMP TABLE slots ON COMMIT DROP AS
         SELECT workspace_id,ord>$2 AS dense,daily,bucket,extract(month FROM bucket)::smallint AS m
         FROM unnest($1::uuid[]) WITH ORDINALITY s(workspace_id,ord)
         CROSS JOIN (VALUES (true,365),(false,720)) g(daily,n)
         CROSS JOIN LATERAL generate_series(0,n-1) i
         CROSS JOIN LATERAL (SELECT CASE WHEN daily
             THEN date_trunc('day',now() AT TIME ZONE 'UTC')-i*interval '1 day'
             ELSE date_trunc('hour',now() AT TIME ZONE 'UTC')-i*interval '1 hour' END AS bucket) b",
    )
    .bind(&spaces)
    .bind(SPACES as i64)
    .execute(&mut *tx)
    .await
    .unwrap();
    for (daily, dense, label) in [
        (true, None, "days"),
        (false, Some(false), "hours_one_bin"),
        (false, Some(true), "hours_twelve_bins"),
    ] {
        let before = Footprint::measure(&mut *tx, Some(USAGE)).await;
        let usage = sqlx::query(
            "INSERT INTO relay_hosted.usage_periods
             SELECT s.m,s.workspace_id,s.daily,s.bucket,p.model,p.requests,p.unsettled,
                 p.samples,p.partial_samples,p.inputs,p.outputs,p.cached,p.cached_base,
                 p.writes,p.spend_micro_usd,p.built_xid,p.summary,p.cells
             FROM slots s JOIN relay_hosted.usage_periods p ON p.daily=s.daily
             WHERE p.workspace_id=$1 AND s.daily=$2 AND ($3::boolean IS NULL OR s.dense=$3)
               AND p.requests=CASE WHEN s.daily OR s.dense THEN 12 ELSE 1 END
               AND CASE WHEN s.daily THEN p.summary IS NULL AND p.cells IS NULL
                        WHEN s.dense THEN cardinality(p.cells)=12
                        ELSE (p.summary).requests=1 AND p.cells IS NULL END
             ORDER BY s.bucket,s.workspace_id",
        )
        .bind(f.space)
        .bind(daily)
        .bind(dense)
        .execute(&mut *tx)
        .await
        .unwrap();
        let rows = usage.rows_affected();
        assert_eq!(rows, SPACES as u64 * if daily { 2 * 365 } else { 720 });
        report(
            label,
            rows,
            Footprint::measure(&mut *tx, Some(USAGE)).await - before,
        );
    }
    let before = Footprint::measure(&mut *tx, Some(WALLET)).await;
    let wallet = sqlx::query(
        "INSERT INTO relay_hosted.wallet_periods
         SELECT s.m,s.workspace_id,s.daily,s.bucket,p.entries,p.available_delta,p.reserved_delta,
                p.refund_reserved_delta,p.credited_micro_usd,p.debited_micro_usd
         FROM slots s JOIN (
             SELECT DISTINCT ON (daily) * FROM relay_hosted.wallet_periods WHERE workspace_id=$1
             ORDER BY daily,entries DESC,bucket DESC
         ) p USING(daily) ORDER BY s.bucket,s.workspace_id",
    )
    .bind(f.space)
    .execute(&mut *tx)
    .await
    .unwrap();
    let rows = wallet.rows_affected();
    assert_eq!(rows, spaces.len() as u64 * (365 + 720));
    report(
        "wallet",
        rows,
        Footprint::measure(&mut *tx, Some(WALLET)).await - before,
    );
    tx.rollback().await.unwrap();
    let remaining: i64 =
        sqlx::query_scalar("SELECT count(*) FROM relay_hosted.workspaces WHERE id=ANY($1)")
            .bind(&spaces)
            .fetch_one(&f.admin)
            .await
            .unwrap();
    assert_eq!(remaining, 0);
    assert_eq!(f.sends(), (0, 1));
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3500 - 12 * 400, 3 + 12 * 3).await;
}

fn report(shape: &str, rows: u64, growth: Footprint) {
    assert!(growth.total > growth.indexes && growth.indexes > 0);
    println!(
        "retained mode=seeded_projection shape={shape} rows={rows} heap_and_maps={} indexes={} toast={} total={}",
        growth.total - growth.indexes - growth.toast,
        growth.indexes,
        growth.toast,
        growth.total
    );
}
