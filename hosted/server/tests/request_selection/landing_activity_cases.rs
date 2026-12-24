use super::*;
use zenith_relay_hosted::http;

const PUBLIC: &str = "/api/hosted/v1/public";

async fn serve(pool: &PgPool, landing_activity: bool) -> Listener {
    Listener::start(
        http::router(
            http::StateData {
                pool: pool.clone(),
                origin: ORIGIN.into(),
                display_name: "Fixture".into(),
                logo: None,
                landing_activity,
                policies: Default::default(),
                public_pricing: Default::default(),
                capture: None,
                auth: None,
                customer: None,
            },
            None,
        )
        .unwrap(),
    )
    .await
}

async fn recorded(f: &Fixture, age: i32, n: i32) {
    sqlx::query(
        "WITH stamp AS (SELECT now()-$3*interval '1 second' AS at)
         INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,input_tag,send_tag,
             input_bound,output_bound,held,started_at,claim_by,close_by)
         SELECT k.workspace_id,k.id,$1,1,k.verifier,k.verifier,1,1,0,s.at,s.at+interval '30 seconds',
             s.at+interval '65 seconds' FROM relay_hosted.customer_keys k,stamp s,generate_series(1,$4)
         WHERE k.id=$2",
    )
    .bind(f.offer)
    .bind(f.key)
    .bind(age)
    .bind(n)
    .execute(&f.admin)
    .await
    .unwrap();
}

async fn level(pool: &PgPool, origin: &str) -> Result<Option<i16>, sqlx::Error> {
    sqlx::query_scalar("SELECT relay_hosted.public_landing_activity($1)")
        .bind(origin)
        .fetch_one(pool)
        .await
}

async fn read(f: &Fixture, server: &Listener, endpoint: &str) -> reqwest::Response {
    f.http
        .get(format!("{}{PUBLIC}/{endpoint}", server.url))
        .send()
        .await
        .unwrap()
}

async fn activity(f: &Fixture, server: &Listener) -> Value {
    let response = read(f, server, "activity")
        .await
        .error_for_status()
        .unwrap();
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert!(!response.headers().contains_key("set-cookie"));
    response.json::<Value>().await.unwrap()["data"].clone()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn publishes_only_an_opt_in_cached_level_of_recent_logical_requests() {
    let f = Fixture::new().await;
    let runtime = owner_usage_cases::owner(&f).await;
    db::check_runtime(&runtime, ORIGIN).await.unwrap();
    assert!(level(&f.worker, ORIGIN).await.is_err());
    assert_eq!(
        level(&runtime, "https://other.example").await.unwrap(),
        None
    );

    recorded(&f, 120, 60).await;
    recorded(&f, 1, 4).await;
    assert_eq!(level(&runtime, ORIGIN).await.unwrap(), Some(0));
    recorded(&f, 1, 1).await;

    let on = serve(&runtime, true).await;
    let off = serve(&runtime, false).await;
    let config = |v: Value| v["data"].get("landing_activity").cloned();
    assert_eq!(
        config(read(&f, &on, "config").await.json().await.unwrap()),
        Some(json!(true))
    );
    assert_eq!(
        config(read(&f, &off, "config").await.json().await.unwrap()),
        None
    );
    assert_eq!(activity(&f, &on).await, json!({"level":"low"}));

    // The snapshot before expiry does not change with each visit.
    for (add, expected) in [(14, 1), (1, 2), (39, 2), (1, 3), (30, 3)] {
        recorded(&f, 1, add).await;
        assert_eq!(level(&runtime, ORIGIN).await.unwrap(), Some(expected));
    }
    assert_eq!(read(&f, &off, "activity").await.status(), 404);
    assert_eq!(activity(&f, &on).await, json!({"level":"low"}));
    assert_eq!(
        activity(&f, &serve(&runtime, true).await).await,
        json!({"level":"high"})
    );
    assert_eq!(f.sends(), (0, 0));
}
