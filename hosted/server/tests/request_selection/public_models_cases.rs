use super::{customer_reader::add_workspace, *};
use zenith_relay_hosted::{config::PublicPricing, http};

async fn control_server(pool: PgPool, public_pricing: PublicPricing) -> Listener {
    Listener::start(
        http::router(
            http::StateData {
                pool,
                origin: ORIGIN.into(),
                display_name: "Fixture".into(),
                logo: None,
                landing_activity: false,
                policies: Default::default(),
                public_pricing,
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

async fn read(f: &Fixture, server: &Listener) -> (Vec<Value>, bool) {
    let response = f
        .http
        .get(format!("{}/api/hosted/v1/public/models", server.url))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert!(!response.headers().contains_key("set-cookie"));
    let body = response.json::<Value>().await.unwrap();
    let catalog = &body["data"];
    (
        catalog["items"].as_array().unwrap().clone(),
        catalog["has_more"].as_bool().unwrap(),
    )
}

async fn usage(f: &Fixture, offer: Uuid, keys: &[Uuid], outcome: &str, age_hours: i32, count: i32) {
    sqlx::query(
        "WITH stamp AS (SELECT now()-$4*interval '1 hour' AS at)
         INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,input_tag,send_tag,
            input_bound,output_bound,held,started_at,claim_by,close_by,execution)
         SELECT k.workspace_id,k.id,$1,1,k.verifier,k.verifier,1,1,0,s.at,s.at+interval '30 seconds',
            s.at+interval '65 seconds',$3 FROM relay_hosted.customer_keys k,stamp s,generate_series(1,$5)
         WHERE k.id=ANY($2)",
    )
    .bind(offer)
    .bind(keys)
    .bind(outcome)
    .bind(age_hours)
    .bind(count)
    .execute(&f.admin)
    .await
    .unwrap();
}

fn model_order(rows: &[Value]) -> Vec<&str> {
    rows.iter()
        .map(|row| row["model"].as_str().unwrap())
        .collect()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn public_models_show_only_published_retail_terms_and_bound_the_ranking() {
    let f = Fixture::new().await;
    let runtime = owner_usage_cases::owner(&f).await;
    db::check_runtime(&runtime, ORIGIN).await.unwrap();
    let config = Config::parse(&format!(
        "{}\n[public_pricing]\nenabled=true\n
         [public_pricing.official.fixture-economy]\ninput='2'\noutput='20'\n
         source='https://prices.example.org/text'\nexpires_at_s=253402300799\n
         [public_pricing.official.fixture-premium]\ninput='20'\noutput='20'\n
         source='https://prices.example.org/text'\nexpires_at_s=1",
        include_str!("../../config.example.toml")
    ))
    .unwrap();
    let off = control_server(runtime.clone(), PublicPricing::default()).await;
    let on = control_server(runtime.clone(), config.public_pricing).await;
    // A qualification-only offer without an owner publication never reaches the landing.
    assert_eq!(read(&f, &on).await, (Vec::new(), false));
    assert!(
        sqlx::query("SELECT relay_hosted.public_text_models($1, true)")
            .bind(ORIGIN)
            .execute(&f.worker)
            .await
            .is_err()
    );
    let mut offers = Vec::new();
    for (model, rate) in [
        ("fixture-premium", "11"),
        ("fixture-precise", "3.000000000001"),
        ("fixture-standard", "3"),
        ("fixture-light", "1"),
        ("fixture-economy", "0.03"),
    ] {
        let item = Uuid::new_v4();
        stock(
            &f.admin,
            f.scope,
            &f.a,
            item,
            model,
            30,
            ["0.01", "0.02", "1"],
        )
        .await;
        offers.push(publish(&f.admin, item, 1, Some(rate)).await);
    }
    sqlx::query(
        "INSERT INTO relay_hosted.text_publication_revisions(installation_id,model,revision,terms_offer_id,enabled,recorded_at)
         SELECT h.id,o.model,1,o.id,true,o.created_at FROM relay_hosted.text_offers o,relay_hosted.installations h
         WHERE o.id=ANY($1)",
    )
    .bind(&offers)
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(read(&f, &off).await, (Vec::new(), false));
    let (initial, has_more) = read(&f, &on).await;
    assert!(has_more);
    assert_eq!(
        model_order(&initial),
        [
            "fixture-premium",
            "fixture-precise",
            "fixture-standard",
            "fixture-light"
        ]
    );
    assert!(
        initial[0]["official"].is_null(),
        "expired comparisons are omitted"
    );

    let (_, second) = add_workspace(&f).await;
    let (_, third) = add_workspace(&f).await;
    let keys = [f.key, second, third];
    usage(&f, offers[0], &keys[..1], "completed", 1, 6).await;
    usage(&f, offers[0], &keys, "incomplete", 1, 4).await;
    usage(&f, offers[0], &keys, "completed", 721, 4).await;
    assert_eq!(read(&f, &on).await, (initial.clone(), true));
    usage(&f, offers[4], &keys, "completed", 1, 1).await;
    let (ranked, has_more) = read(&f, &on).await;
    assert!(has_more);
    assert_eq!(
        model_order(&ranked),
        [
            "fixture-economy",
            "fixture-premium",
            "fixture-precise",
            "fixture-standard"
        ]
    );
    assert_eq!(
        ranked[0],
        json!({
            "model": "fixture-economy", "revision":"1", "effective_at_s": ranked[0]["effective_at_s"].as_i64().unwrap(),
            "rates":{"input":"0.030000000000","output":"5.000000000000"},
            "official":{"input":"2.000000000000","output":"20.000000000000","source":"https://prices.example.org/text",
                "discount_tenths":{"input":985,"output":750}}
        })
    );
    sqlx::query("UPDATE relay_hosted.text_model_rules SET enabled=false WHERE last_offer=$1")
        .bind(offers[4])
        .execute(&f.admin)
        .await
        .unwrap();
    assert_eq!(read(&f, &on).await, (initial, false));
    assert_eq!(f.sends(), (0, 0));
}
