use super::*;

const PASS: &str = "SELECT relay_hosted.maintain_usage_periods()";

async fn runtime(f: &Fixture) -> PgPool {
    setup_reader(f).await;
    db::connect(&fixture_config(), &f._cluster.dsn("report_reader"))
        .await
        .unwrap()
}

async fn ready(admin: &PgPool) {
    sqlx::query(
        "UPDATE relay_hosted.usage_period_jobs SET due_at=now() WHERE NOT staged AND due_at>now()",
    )
    .execute(admin)
    .await
    .unwrap();
}

pub(crate) async fn drain(admin: &PgPool, reader: &PgPool) {
    drain_with_budget(admin, reader, 64).await;
}

pub(super) async fn drain_with_budget(admin: &PgPool, reader: &PgPool, passes: usize) {
    for _ in 0..passes {
        ready(admin).await;
        let more: bool = sqlx::query_scalar(PASS).fetch_one(reader).await.unwrap();
        if !more {
            let empty: bool = sqlx::query_scalar(
                "SELECT NOT EXISTS(SELECT FROM relay_hosted.usage_period_jobs)
                    AND NOT EXISTS(SELECT FROM relay_hosted.usage_period_backfill)",
            )
            .fetch_one(admin)
            .await
            .unwrap();
            if empty {
                return;
            }
        }
    }
    panic!("usage window maintenance did not converge");
}

async fn verify(f: &Fixture, settled: bool, corrected: bool) {
    type Usage = (i32, bool, i64, i64, i64, Option<i64>, i64);
    let rows: Vec<Usage> = sqlx::query_as(
        "SELECT (now() AT TIME ZONE 'UTC')::date-bucket::date,daily,requests,unsettled,
            samples,(inputs+outputs)::bigint,spend_micro_usd::bigint
         FROM relay_hosted.usage_periods WHERE workspace_id=$1 ORDER BY 1,daily",
    )
    .bind(f.space)
    .fetch_all(&f.admin)
    .await
    .unwrap();
    let spend = if corrected {
        400
    } else if settled {
        500
    } else {
        0
    };
    let row = |age, daily| {
        (
            age,
            daily,
            1,
            i64::from(!settled),
            i64::from(corrected),
            corrected.then_some(120),
            spend,
        )
    };
    assert_eq!(rows, [row(2, false), row(2, true), row(50, true)]);
    for daily in [true, false] {
        let money: (i64, i64, i64, i64, i64, bool) = sqlx::query_as(
            "SELECT sum(entries)::bigint,sum(available_delta)::bigint,sum(reserved_delta)::bigint,
                sum(credited_micro_usd)::bigint,sum(debited_micro_usd)::bigint,
                bool_and(bucket::date>=(now() AT TIME ZONE 'UTC')::date-1)
             FROM relay_hosted.wallet_periods WHERE workspace_id=$1 AND daily=$2",
        )
        .bind(f.space)
        .bind(daily)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        let held = if settled { 0 } else { 7000 };
        let entries = 3 + 2 * i64::from(settled) + 2 * i64::from(corrected);
        let available = CREDIT - held - 2 * spend;
        assert_eq!(
            money,
            (
                entries,
                available,
                held,
                CREDIT + 200 * i64::from(corrected),
                1000 * i64::from(settled),
                true
            )
        );
        payment::assert_wallet_with_holds(&f.admin, f.space, available, held, entries).await;
    }
}

// The rolling owner view must agree with the exact dirty interval before
// maintenance, after projection, and after a subsequent credit to that hour.
async fn verify_owner_period(f: &Fixture, reader: &PgPool, posted: Option<&str>) {
    let current = || async {
        let page: Value = sqlx::query_scalar(
            "SELECT relay_hosted.owner_request_page($1,$2,168,NULL,NULL,NULL,NULL,false)",
        )
        .bind(ORIGIN)
        .bind(owner_usage_cases::TAG)
        .fetch_one(reader)
        .await
        .unwrap();
        assert_eq!(page["totals"]["requests"], "1");
        assert_eq!(page["totals"]["spend_micro_usd"], posted.unwrap_or("0"));
        assert_eq!(page["items"][0]["posted_micro_usd"].as_str(), posted);
        assert_eq!(page["items"][0]["hold_micro_usd"], "3500");
        page
    };
    let exact = current().await;
    drain(&f.admin, reader).await;
    let built = current().await;
    assert_eq!(built["totals"], exact["totals"]);
    assert_eq!(built["items"], exact["items"]);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn late_usage_changes_the_request_day_but_credits_the_posting_day_once() {
    let f = Fixture::new().await;
    let reader = owner_usage_cases::owner(&f).await;
    let mut attempts = Vec::new();
    for age in [2_i32, 50] {
        let stamp: String = sqlx::query_scalar(
            "SELECT ((now() AT TIME ZONE 'UTC')::date-$1::integer+time '23:59:30')::text||'+00'",
        )
        .bind(age)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        attempts.push(text_late_cases::expired(&f, &stamp).await);
    }
    verify_owner_period(&f, &reader, None).await;
    verify(&f, false, false).await;
    for attempt in &attempts {
        assert_eq!(attempt.reconcile(&f.worker, "deadline").await, "settled");
    }
    verify_owner_period(&f, &reader, Some("500")).await;
    verify(&f, true, false).await;
    for _ in 0..2 {
        for attempt in &attempts {
            assert!(
                attempt
                    .capture(&f.worker, "incomplete", [Some(100), Some(0), Some(20)])
                    .await
            );
            assert_eq!(attempt.reconcile(&f.worker, "deadline").await, "settled");
        }
        verify_owner_period(&f, &reader, Some("400")).await;
        verify(&f, true, true).await;
    }
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn rebuilding_does_not_block_settlement_or_lose_a_concurrent_change() {
    let f = Fixture::new().await;
    let reader = runtime(&f).await;
    let hold = Held::reserve(&f, f.key, &f.bearer).await;
    ready(&f.admin).await;
    assert!(
        sqlx::query_scalar::<_, bool>(PASS)
            .fetch_one(&reader)
            .await
            .unwrap()
    );
    let mut crash = reader.begin().await.unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>(PASS)
            .fetch_one(&mut *crash)
            .await
            .unwrap()
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        assert!(hold.claim(&f, f.b.id, f.b.item, 1).await);
        assert_eq!(hold.finish(&f.worker, "completed").await, "settled");
    })
    .await
    .unwrap();
    crash.rollback().await.unwrap();
    let dirty: (bool, bool, i64) = sqlx::query_as(
        "SELECT bool_or(staged),bool_or(NOT staged),(SELECT count(*) FROM relay_hosted.usage_periods)
         FROM relay_hosted.usage_period_jobs",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(dirty, (true, true, 0));
    drain(&f.admin, &reader).await;
    let counts: Vec<(bool, i64, i64, i64)> = sqlx::query_as(
        "SELECT daily,requests,unsettled,spend_micro_usd::bigint
         FROM relay_hosted.usage_periods ORDER BY daily",
    )
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(counts, [(false, 1, 0, 3500), (true, 1, 0, 3500)]);
    for role in [&reader, &f.worker] {
        for relation in [
            "SELECT * FROM relay_hosted.usage_periods",
            "SELECT * FROM relay_hosted.wallet_periods_1",
            "SELECT * FROM relay_hosted.usage_period_jobs",
        ] {
            let denied = sqlx::query(relation).execute(role).await.unwrap_err();
            assert_eq!(
                denied.as_database_error().unwrap().code().as_deref(),
                Some("42501")
            );
        }
    }
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3500, 3).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn utc_period_expiry_is_bounded_and_does_not_touch_wallet_evidence() {
    let f = Fixture::new().await;
    let reader = runtime(&f).await;
    drain(&f.admin, &reader).await;
    // Seed both inclusive boundaries and more than one cleanup page.
    let anchor: String = sqlx::query_scalar(
        "WITH buckets AS (
            SELECT false daily,date_trunc('hour',now() AT TIME ZONE 'UTC')-n*interval '1 hour' b
            FROM generate_series(719,1232) n
            UNION ALL
            SELECT true,date_trunc('day',now() AT TIME ZONE 'UTC')-n*interval '1 day'
            FROM generate_series(364,365) n
         ), usage AS (
            INSERT INTO relay_hosted.usage_periods(month_utc,workspace_id,daily,bucket,model,
                requests,unsettled,samples,partial_samples,spend_micro_usd)
            SELECT extract(month FROM b),$1,daily,b,'boundary',1,0,0,0,0 FROM buckets
         ), wallet AS (
            INSERT INTO relay_hosted.wallet_periods
            SELECT extract(month FROM b),$1,daily,b,1,0,0,0,0,0 FROM buckets
         ) SELECT date_trunc('hour',now() AT TIME ZONE 'UTC')::text",
    )
    .bind(f.space)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    for remaining in [2_i64, 1, 1] {
        let mut tx = reader.begin().await.unwrap();
        sqlx::query("SET LOCAL TIME ZONE 'America/Los_Angeles'")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(PASS).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        let counts: (i64, i64, i64, i64, bool, bool) = sqlx::query_as(
            "SELECT count(*) FILTER (WHERE NOT u.daily),count(*) FILTER (WHERE u.daily),
                count(*) FILTER (WHERE NOT w.daily),count(*) FILTER (WHERE w.daily),
                max(u.bucket) FILTER (WHERE NOT u.daily)=$1::text::timestamp-interval '719 hours',
                max(w.bucket) FILTER (WHERE w.daily)=date_trunc('day',$1::text::timestamp)-interval '364 days'
             FROM (SELECT * FROM relay_hosted.usage_periods WHERE model='boundary') u
             FULL JOIN (SELECT * FROM relay_hosted.wallet_periods WHERE bucket<$1::text::timestamp-interval '1 day') w
             USING (month_utc,workspace_id,daily,bucket)",
        )
        .bind(&anchor)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert_eq!(counts, (remaining, 1, remaining, 1, true, true));
    }
    payment::assert_wallet(&f.admin, f.space, CREDIT, 1).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn a_locked_projection_defers_without_losing_work_or_blocking_the_wallet() {
    let f = Fixture::new().await;
    let reader = runtime(&f).await;
    let hold = Held::reserve(&f, f.key, &f.bearer).await;
    ready(&f.admin).await;
    sqlx::query(PASS).execute(&reader).await.unwrap();
    let mut stall = f.admin.begin().await.unwrap();
    sqlx::query("LOCK TABLE relay_hosted.usage_periods IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *stall)
        .await
        .unwrap();
    let pass: Option<bool> = sqlx::query_scalar(PASS).fetch_one(&reader).await.unwrap();
    assert_eq!(pass, None);
    tokio::time::timeout(Duration::from_secs(5), async {
        assert!(hold.claim(&f, f.b.id, f.b.item, 1).await);
        assert_eq!(hold.finish(&f.worker, "completed").await, "settled");
    })
    .await
    .unwrap();
    stall.rollback().await.unwrap();
    let deferred = sqlx::query(
        "UPDATE relay_hosted.usage_period_jobs SET due_at=now() WHERE staged AND due_at>now()",
    )
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(deferred.rows_affected(), 1);
    drain(&f.admin, &reader).await;
    let result: (i64, i64) = sqlx::query_as(
        "SELECT requests,spend_micro_usd::bigint FROM relay_hosted.usage_periods WHERE daily",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(result, (1, 3500));
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3500, 3).await;
}
