use super::*;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn background_worker_drains_immediately_but_sleeps_on_idle_and_database_failure() {
    let f = Fixture::new().await;
    let spaces = backlog(&f, 33).await;
    let delayed = small_customer(&f).await;
    // Observe the real worker's pass boundaries, not HTTP startup time. Fail
    // cleanup independently and make one customer's first attempt fail.
    sqlx::raw_sql(
        "CREATE TABLE public.passes (n serial, stamp timestamptz, ok boolean);
         CREATE FUNCTION public.observe_pass() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
            INSERT INTO public.passes(stamp,ok) VALUES (NEW.observed_at,NEW.succeeded);
            RETURN NULL;
         END $$;
         CREATE TRIGGER observe_pass AFTER UPDATE ON relay_hosted.operation_jobs
            FOR EACH ROW WHEN (NEW.job='request_reconciliation') EXECUTE FUNCTION public.observe_pass();
         CREATE FUNCTION public.delay_once() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
            IF NOT EXISTS (SELECT FROM public.passes) THEN RAISE EXCEPTION 'failed receipt'; END IF;
            RETURN NEW;
         END $$;
         CREATE TRIGGER delay_once BEFORE UPDATE OF closed_at ON relay_hosted.text_requests
            FOR EACH ROW WHEN (OLD.claimed_at >= '2024-02-01 00:00:00+00') EXECUTE FUNCTION public.delay_once();
         CREATE OR REPLACE FUNCTION relay_hosted.purge_text_route_hints() RETURNS void
            LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
            BEGIN RAISE EXCEPTION 'fixture cleanup unavailable'; END $$;",
    )
    .execute(&f.admin)
    .await
    .unwrap();
    let (_worker, url) = workspace_dispatch_cases::start_text_worker(
        &f,
        include_str!("../../../config.example.toml"),
    )
    .await;
    let metrics_url = format!("{}/metrics", url.strip_suffix("/v1/responses").unwrap());
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let metrics = f.http.get(&metrics_url).send().await.unwrap();
            assert_eq!(metrics.status(), 200);
            let metrics = metrics.text().await.unwrap();
            if metrics.contains("relay_hosted_recovery_processed_total 34\n") {
                assert!(metrics.contains("relay_hosted_recovery_retries_total 1\n"));
                assert!(metrics.contains("relay_hosted_recovery_outstanding 0\n"));
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the worker should retry the one delayed receipt");
    assert_eq!(pending(&f).await, 0);
    assert_eq!(
        text_late_cases::at_status(&f, delayed).await["charge_micro_usd"],
        "500"
    );
    for (space, count) in spaces {
        payment::assert_wallet(&f.admin, space, CREDIT - 500 * count, 1 + 2 * count).await;
    }
    payment::assert_wallet(&f.admin, f.space, CREDIT - 500, 3).await;

    // Two passes with no permission to claim must be spaced out as well.
    sqlx::query("REVOKE EXECUTE ON FUNCTION relay_hosted.claim_text_recovery() FROM route_worker")
        .execute(&f.admin)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let failures: i64 =
                sqlx::query_scalar("SELECT count(*) FROM public.passes WHERE n>1 AND NOT ok")
                    .fetch_one(&f.admin)
                    .await
                    .unwrap();
            if failures >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("two failed claim observations");
    let passes: Vec<(bool, bool)> = sqlx::query_as(
        "SELECT ok,coalesce(stamp-lag(stamp) OVER (ORDER BY n)>=interval '2 seconds',false)
            FROM public.passes ORDER BY n",
    )
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(passes[0], (false, false)); // first 32, one deferred
    assert_eq!(passes[1], (true, false)); // remaining two without a sleep
    assert_eq!(passes[2], (true, false)); // check for more work
    assert_eq!(passes[3], (true, true)); // idle sleep, retry after backoff
    assert_eq!(passes.last(), Some(&(false, true))); // storage failure sleep
    assert_eq!(f.sends(), (0, 0));
}
