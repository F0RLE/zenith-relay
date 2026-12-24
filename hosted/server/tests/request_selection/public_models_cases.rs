use super::{
    customer_reader::{Reader, add_workspace, setup_reader},
    refund_race::{OWNER, owner_session},
    *,
};
use zenith_relay_hosted::{config::PublicPricing, http};

#[cfg(feature = "statement-metrics-tests")]
mod cache;

fn pricing(settings: &str) -> PublicPricing {
    Config::parse(&format!(
        "{}\n[public_pricing]\n{settings}",
        include_str!("../../config.example.toml")
    ))
    .unwrap()
    .public_pricing
}

async fn control_server(pool: PgPool, public_pricing: PublicPricing) -> Listener {
    control_server_at(pool, public_pricing, ORIGIN).await
}

async fn control_server_at(pool: PgPool, public_pricing: PublicPricing, origin: &str) -> Listener {
    Listener::start(
        http::router(
            http::StateData {
                pool,
                origin: origin.into(),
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

async fn public(f: &Fixture, server: &Listener, resource: &str) -> Value {
    let response = f
        .http
        .get(format!("{}/api/hosted/v1/public/{resource}", server.url))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert!(!response.headers().contains_key("set-cookie"));
    response.json::<Value>().await.unwrap()["data"].take()
}

async fn status(f: &Fixture, server: &Listener) -> Value {
    public(f, server, "status").await["items"].take()
}

async fn check_status_windows(f: &Fixture, site: &Listener, model: &str, publication: Uuid) {
    for (hours, count) in [(24, 48), (168, 28)] {
        let data = public(f, site, &format!("status?hours={hours}")).await;
        assert_eq!(data.as_object().unwrap().len(), 4);
        assert_eq!(data["hours"], hours);
        assert_eq!(data["items"].as_array().unwrap().len(), 1);
        let row = &data["items"][0];
        assert_eq!(row.as_object().unwrap().len(), 6);
        assert_eq!(row["model"], model);
        assert_eq!(row["state"], "operational");
        assert!(row["publisher"].is_null());
        assert!(row["observed_until_ms"].is_number());
        assert_eq!(row["metrics"]["monitored_ms"], 3_600_000);
        assert_eq!(row["metrics"]["operational_ms"], 3_600_000);
        assert_eq!(row["history"].as_array().unwrap().len(), count);
        assert!(!data.to_string().contains(&publication.to_string()));
        // Compare the two projections at the exact same anchor, including partial slots.
        let private: Value = sqlx::query_scalar(
            "SELECT relay_hosted.model_status_snapshot($1,$2,$3,
                timestamptz 'epoch'+$4::bigint*interval '1 millisecond')",
        )
        .bind(ORIGIN)
        .bind(f.space)
        .bind(hours)
        .bind(data["as_of_ms"].as_i64().unwrap())
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert_eq!(data["intervals"], private["intervals"]);
        let own = private["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["model"] == model)
            .unwrap();
        assert_eq!(row["state"], own["current"]["state"]);
        let availability = |m: &Value| {
            json!({"state":m["state"],"span_ms":m["span_ms"],
                "monitored_ms":m["monitored_ms"],"operational_ms":m["operational_ms"]})
        };
        assert_eq!(row["metrics"], availability(&own["metrics"]));
        for i in 0..count {
            assert_eq!(row["history"][i], availability(&own["history"][i]));
        }
    }
}

async fn read(f: &Fixture, server: &Listener) -> (Vec<Value>, bool) {
    let catalog = public(f, server, "models").await;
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

async fn save_price(pool: &PgPool, item: Uuid, revision: i64, rate: &str) {
    let result: String =
        sqlx::query_scalar("SELECT relay_hosted.change_catalog_price($1,$2,$3,$4,$5,'save',$6)")
            .bind(ORIGIN)
            .bind(OWNER)
            .bind(item)
            .bind(Uuid::new_v4())
            .bind(revision)
            .bind(json!({"input":rate,"cached":"0.400000000000","output":"5.000000000000"}))
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(result, "applied");
}

async fn set_access(pool: &PgPool, model: &str, revision: i64, enabled: bool) -> Value {
    sqlx::query_scalar("SELECT relay_hosted.change_catalog_model_access($1,$2,$3,$4,$5,NULL,NULL)")
        .bind(ORIGIN)
        .bind(OWNER)
        .bind(model)
        .bind(revision)
        .bind(enabled)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn pool_switch_opens_both_catalogs_and_admissions_with_the_saved_price() {
    let f = Fixture::new().await;
    owner_session(&f.admin).await;
    setup_reader(&f).await;
    let reader = Reader::new(&f, f.space, 44).await;
    let pool = &reader.pool;
    let site = control_server(pool.clone(), pricing("enabled=true")).await;
    let item = Uuid::new_v4();
    stock(
        &f.admin,
        f.scope,
        &f.a,
        item,
        OTHER_MODEL,
        1000,
        ["1", "0.25", "1"],
    )
    .await;
    let customer = || {
        sqlx::query_scalar::<_, Value>("SELECT relay_hosted.customer_text_models($1,$2,$3,$4)")
            .bind(ORIGIN)
            .bind(reader.provider)
            .bind(&[0x11_u8; 32][..])
            .bind(&reader.tag[..])
            .fetch_one(pool)
    };
    let access = |rev, enabled| set_access(pool, OTHER_MODEL, rev, enabled);
    let send = |op: &str| f.submit_model(&f.bearer, OTHER_MODEL, op, 1000, 100).send();
    let listed_for_key = async || {
        let catalog = f
            .http
            .get(format!("{}/v1/models", f.server.url))
            .bearer_auth(&f.bearer)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        catalog["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == OTHER_MODEL)
    };
    let offered_for_keys = async || {
        reader.key_models().await["items"]
            .as_array()
            .unwrap()
            .contains(&json!(OTHER_MODEL))
    };
    let expect_price = async |rate: &str| {
        let (landing, _) = read(&f, &site).await;
        assert_eq!(model_order(&landing), [OTHER_MODEL]);
        assert_eq!(landing[0]["rates"]["input"], rate);
        assert_eq!(
            status(&f, &site).await,
            json!([{"model":OTHER_MODEL,"state":"unknown","observed_until_ms":null}])
        );
        let models = customer().await.unwrap();
        let row = models
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["model"] == OTHER_MODEL)
            .unwrap();
        assert_eq!(row["rates"]["input"], rate);
        assert!(listed_for_key().await);
        let status = reader.read_status(24).await.unwrap();
        let rows = status["items"].as_array().unwrap();
        let entry = rows.iter().find(|row| row["model"] == OTHER_MODEL).unwrap();
        assert_eq!(entry["metrics"]["state"], "unknown");
    };

    assert!(read(&f, &site).await.0.is_empty());
    save_price(pool, item, 0, "3.000000000000").await;
    assert!(read(&f, &site).await.0.is_empty());
    assert_eq!(status(&f, &site).await, json!([]));
    assert!(!model_order(customer().await.unwrap().as_array().unwrap()).contains(&OTHER_MODEL));
    assert!(!offered_for_keys().await);
    assert!(!listed_for_key().await);
    let cabinet_status = reader.read_status(24).await.unwrap();
    assert!(!model_order(cabinet_status["items"].as_array().unwrap()).contains(&OTHER_MODEL));
    assert_eq!(send("default-off").await.unwrap().status(), 403);
    assert_eq!(
        access(0, true).await,
        json!({"enabled":true,"revision":"1"})
    );
    expect_price("3.000000000000").await;
    assert!(offered_for_keys().await);

    let gate = Arc::new(ReplyGate::default());
    *f.a.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let old = tokio::spawn(send("before-retail-change"));
    tokio::time::timeout(Duration::from_secs(3), gate.entered.notified())
        .await
        .unwrap();
    save_price(pool, item, 2, "2.000000000000").await;
    expect_price("2.000000000000").await;
    gate.release.notify_one();
    let response = old.await.unwrap().unwrap();
    let id = request_id(&response);
    f.verify_purchase(response, item, 3500, 1100, "1100").await;
    *f.a.provider.reply_gate.lock().unwrap() = None;
    let response = send("after-retail-change").await.unwrap();
    f.verify_purchase(response, item, 2500, 1100, "1100").await;

    assert_eq!(access(1, false).await["enabled"], false);
    assert!(read(&f, &site).await.0.is_empty());
    assert_eq!(
        status(&f, &site).await,
        json!([{"model":OTHER_MODEL,"state":"paused","observed_until_ms":null}])
    );
    assert!(!model_order(customer().await.unwrap().as_array().unwrap()).contains(&OTHER_MODEL));
    assert_eq!(send("paused-retail").await.unwrap().status(), 403);
    assert!(!listed_for_key().await);
    assert!(!offered_for_keys().await);
    assert_eq!(access(2, true).await["enabled"], true);
    expect_price("2.000000000000").await;
    verify_receipt(&f.admin, id, item, 3500, 1100, "1100").await;
    assert_eq!(f.sends(), (2, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn public_status_tracks_publications_and_current_supply_without_sending_probes() {
    let f = Fixture::new().await;
    let runtime = owner_usage_cases::owner(&f).await;
    let model = "fixture-visible-status";
    let item = Uuid::new_v4();
    stock(
        &f.admin,
        f.scope,
        &f.a,
        item,
        model,
        100,
        ["2", "0.25", "4"],
    )
    .await;
    let previous_slot: i64 =
        sqlx::query_scalar("SELECT floor(extract(epoch FROM now())/1800)::bigint*1800-1800")
            .fetch_one(&f.admin)
            .await
            .unwrap();
    let publication = publish_at(&f.admin, item, 1, None, 1, Some(previous_slot - 3600)).await;
    let off = control_server(runtime.clone(), PublicPricing::default()).await;
    let on = control_server(runtime.clone(), pricing("enabled=true")).await;
    assert!(
        public(&f, &off, "config")
            .await
            .get("model_status")
            .is_none()
    );
    assert_eq!(public(&f, &on, "config").await["model_status"], true);
    for query in ["hours=720", "hours=24&hours=168", "workspace_id=other"] {
        let response = f
            .http
            .get(format!("{}/api/hosted/v1/public/status?{query}", on.url))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 400);
    }
    // A qualification offer alone is not a public publication.
    assert_eq!(status(&f, &on).await, json!([]));
    sqlx::query(
        "INSERT INTO relay_hosted.text_publication_revisions(installation_id,model,revision,terms_offer_id,enabled,recorded_at)
         SELECT h.id,o.model,1,o.id,true,o.created_at FROM relay_hosted.installations h,relay_hosted.text_offers o WHERE o.id=$1",
    )
    .bind(publication)
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(status(&f, &off).await, json!([]));
    assert_eq!(
        public(&f, &off, "status?hours=24").await["items"],
        json!([])
    );
    assert!(
        sqlx::query("SELECT * FROM relay_hosted.public_text_catalog($1)")
            .bind(ORIGIN)
            .execute(&runtime)
            .await
            .is_err()
    );
    sqlx::query("INSERT INTO relay_hosted.model_status_observations VALUES ($1,to_timestamp($2::bigint),'operational')")
        .bind(publication)
        .bind(previous_slot-1800)
        .execute(&f.admin)
        .await
        .unwrap();
    assert_eq!(
        status(&f, &on).await,
        json!([{"model":model,"state":"unknown","observed_until_ms":null}])
    );
    sqlx::query("INSERT INTO relay_hosted.model_status_observations VALUES ($1,to_timestamp($2::bigint),'operational')")
        .bind(publication)
        .bind(previous_slot)
        .execute(&f.admin)
        .await
        .unwrap();
    let healthy = json!([{"model":model,"state":"operational","observed_until_ms":(previous_slot+1800)*1000}]);
    assert_eq!(status(&f, &on).await, healthy);
    check_status_windows(&f, &on, model, publication).await;
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT relay_hosted.change_source_serving($1,$2,$3,gen_random_uuid(),0,'pause',false)",
        )
        .bind(ORIGIN)
        .bind(owner_usage_cases::TAG)
        .bind(f.a.id)
        .fetch_one(&runtime)
        .await
        .unwrap(),
        "applied"
    );
    let outage = json!([{"model":model,"state":"unavailable","observed_until_ms":null}]);
    assert_eq!(status(&f, &on).await, outage);
    assert!(read(&f, &on).await.0.is_empty());

    // Losing one supplier is not a service incident if a compatible one remains.
    stock(
        &f.admin,
        f.scope,
        &f.b,
        Uuid::new_v4(),
        model,
        100,
        ["1", "0.1", "3"],
    )
    .await;
    assert_eq!(status(&f, &on).await, healthy);
    sqlx::query(
        "INSERT INTO relay_hosted.text_route_waits VALUES ($1,$2,now()+interval '5 minutes')",
    )
    .bind(f.b.id)
    .bind(model)
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(status(&f, &on).await, outage);
    sqlx::query("UPDATE relay_hosted.text_route_waits SET not_before=now() WHERE source_id=$1")
        .bind(f.b.id)
        .execute(&f.admin)
        .await
        .unwrap();
    for state in ["degraded", "unavailable", "operational"] {
        sqlx::query(
            "UPDATE relay_hosted.model_status_observations SET state=$2 WHERE publication_id=$1",
        )
        .bind(publication)
        .bind(state)
        .execute(&f.admin)
        .await
        .unwrap();
        assert_eq!(
            status(&f, &on).await,
            json!([{"model":model,"state":state,"observed_until_ms":(previous_slot+1800)*1000}])
        );
    }
    let changed: Value =
        sqlx::query_scalar("SELECT relay_hosted.change_text_pool_model_access($1,$2,$3,0,false)")
            .bind(ORIGIN)
            .bind(owner_usage_cases::TAG)
            .bind(model)
            .fetch_one(&runtime)
            .await
            .unwrap();
    assert_eq!(changed["enabled"], false);
    assert_eq!(
        status(&f, &on).await,
        json!([{"model":model,"state":"paused","observed_until_ms":null}])
    );
    let paused = public(&f, &on, "status?hours=24").await;
    assert_eq!(paused["items"][0]["state"], "paused");
    assert_eq!(paused["items"][0]["metrics"]["operational_ms"], 3_600_000);
    sqlx::query("INSERT INTO relay_hosted.text_publication_revisions(installation_id,model,revision,terms_offer_id,enabled,recorded_at)
        SELECT installation_id,model,2,terms_offer_id,false,now() FROM relay_hosted.text_publication_revisions WHERE model=$1")
        .bind(model).execute(&f.admin).await.unwrap();
    assert_eq!(status(&f, &on).await, json!([]));
    assert_eq!(
        public(&f, &on, "status?hours=168").await["items"],
        json!([])
    );
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn public_price_bands_use_current_retail_pairs_and_matching_references_only() {
    let f = Fixture::new().await;
    let runtime = owner_usage_cases::owner(&f).await;
    let config = pricing(
        "enabled=true\n[public_pricing.official.fixture-bands]\ninput='8'\noutput='20'\n\
         source='https://prices.example.org/text'\nexpires_at_s=253402300799\n\
         bands=[{after=500,input='10',output='30'}]",
    );
    let site = control_server(runtime, config).await;
    let item = Uuid::new_v4();
    stock(
        &f.admin,
        f.scope,
        &f.a,
        item,
        "fixture-bands",
        30,
        ["1", "0.1", "1"],
    )
    .await;
    let mut tx = f.admin.begin().await.unwrap();
    let offer: Uuid = sqlx::query_scalar(
        "INSERT INTO relay_hosted.text_offers(id,inventory_id,scope_id,source_id,provider_revision,base_url,model,
            revision,max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,input_rate,cached_rate,
            output_rate,close_after_s,context_bands)
         SELECT gen_random_uuid(),id,scope_id,source_id,provider_revision,base_url,model,
            1,max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,2,.40,5,close_after_s,$2
         FROM relay_hosted.text_inventory WHERE id=$1 RETURNING id",
    )
    .bind(item)
    .bind(json!([
        {"after":250,"rates":{"input":"4.000000000000","cached":"0.200000000000","short":"0.000000000000"}},
        {"after":500,"rates":{"output":"6.000000000000"}}
    ]))
    .fetch_one(&mut *tx).await.unwrap();
    sqlx::query(
        "INSERT INTO relay_hosted.text_cache_sale_rates(offer_id,short_rate,long_rate,default_responses_write)
         VALUES($1,4,8,false)",
    )
    .bind(offer).execute(&mut *tx).await.unwrap();
    sqlx::query(
        "UPDATE relay_hosted.text_model_rules SET enabled=true,last_offer=$1,first_live_revision=1 WHERE id=$2",
    )
    .bind(offer).bind(item).execute(&mut *tx).await.unwrap();
    sqlx::query(
        "INSERT INTO relay_hosted.text_publication_revisions(installation_id,model,revision,terms_offer_id,enabled,recorded_at)
         SELECT id,'fixture-bands',1,$1,true,now() FROM relay_hosted.installations",
    )
    .bind(offer).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    let (items, more) = read(&f, &site).await;
    assert!(!more);
    assert_eq!(items.len(), 1);
    let row = &items[0];
    assert_eq!(row["base_only"], true);
    assert_eq!(row["protocol"], "responses");
    assert_eq!(
        row["terms"],
        json!({
            "input":"2.000000000000","cached":"0.400000000000","output":"5.000000000000",
            "short":"4.000000000000","long":"8.000000000000",
            "bands":[
                {"after":250,"rates":{"input":"4.000000000000","cached":"0.200000000000","short":"0.000000000000"}},
                {"after":500,"rates":{"output":"6.000000000000"}}
            ]
        })
    );
    assert_eq!(
        row["rates"],
        json!({"input":"2.000000000000","output":"5.000000000000"})
    );
    assert_eq!(
        row["bands"],
        json!([
            {"after":250,"rates":{"input":"4.000000000000","output":"5.000000000000"}},
            {"after":500,"rates":{"input":"2.000000000000","output":"6.000000000000"}}
        ])
    );
    assert_eq!(
        row["band_references"],
        json!([{"after":500,"reference":{
            "input":"10.000000000000","output":"30.000000000000","source":"https://prices.example.org/text",
            "discount_tenths":{"input":800,"output":800}
        }}])
    );
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn public_models_show_all_published_retail_terms_and_bound_the_ranking() {
    let f = Fixture::new().await;
    let runtime = owner_usage_cases::owner(&f).await;
    db::check_runtime(&runtime, ORIGIN).await.unwrap();
    let config = pricing(
        "enabled=true\n
         [public_pricing.official.fixture-economy]\ninput='2'\noutput='20'\n
         source='https://prices.example.org/text'\nexpires_at_s=253402300799\n
         [public_pricing.official.fixture-premium]\ninput='20'\noutput='20'\n
        source='https://prices.example.org/text'\nexpires_at_s=1",
    );
    let off = control_server(runtime.clone(), PublicPricing::default()).await;
    let on = control_server(runtime.clone(), config).await;
    // A qualification-only offer without an owner publication never reaches the landing.
    assert_eq!(read(&f, &on).await, (Vec::new(), false));
    assert!(
        sqlx::query("SELECT relay_hosted.public_text_models($1)")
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
        ("fixture-basic", "0.1"),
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
    sqlx::query(
        "INSERT INTO relay_hosted.reference_publishers(installation_id,model,publisher)
         SELECT id,'fixture-economy','openai' FROM relay_hosted.installations WHERE public_origin=$1",
    )
    .bind(ORIGIN)
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(read(&f, &off).await, (Vec::new(), false));
    let (mut initial, has_more) = read(&f, &on).await;
    assert!(!has_more);
    let check_order = async |prices: &[Value]| {
        let rows = status(&f, &on).await;
        assert_eq!(model_order(rows.as_array().unwrap()), model_order(prices));
    };
    check_order(&initial).await;
    for (settings, expected) in [
        ("enabled=true\nstatus_models=[]", vec![]),
        (
            "enabled=true\nstatus_models=['fixture-basic']",
            vec!["fixture-basic"],
        ),
        (
            "status_models=['fixture-light','unpublished','fixture-standard']",
            vec!["fixture-light", "fixture-standard"],
        ),
    ] {
        let site = control_server(runtime.clone(), pricing(settings)).await;
        let config = public(&f, &site, "config").await;
        assert_eq!(config.get("model_status").is_some(), !expected.is_empty());
        let rows = status(&f, &site).await;
        assert_eq!(model_order(rows.as_array().unwrap()), expected);
        let window = public(&f, &site, "status?hours=24").await;
        assert_eq!(model_order(window["items"].as_array().unwrap()), expected);
    }
    assert_eq!(
        model_order(&initial),
        [
            "fixture-premium",
            "fixture-precise",
            "fixture-standard",
            "fixture-light",
            "fixture-basic",
            "fixture-economy"
        ]
    );
    assert_eq!(initial[0].get("publisher"), Some(&Value::Null));
    assert_eq!(initial[5]["publisher"], "openai");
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
    assert_eq!(read(&f, &on).await, (initial.clone(), false));
    usage(&f, offers[4], &keys, "completed", 1, 1).await;
    let (ranked, has_more) = read(&f, &on).await;
    assert!(!has_more);
    check_order(&ranked).await;
    assert_eq!(
        model_order(&ranked),
        [
            "fixture-economy",
            "fixture-premium",
            "fixture-precise",
            "fixture-standard",
            "fixture-light",
            "fixture-basic"
        ]
    );
    assert_eq!(
        ranked[0],
        json!({
            "model": "fixture-economy", "publisher": "openai", "revision":"1",
            "effective_at_s": ranked[0]["effective_at_s"].as_i64().unwrap(),
            "protocol":"responses",
            "terms":{"input":"0.030000000000","cached":"0.400000000000","output":"5.000000000000"},
            "rates":{"input":"0.030000000000","output":"5.000000000000"},
            "official":{"input":"2.000000000000","output":"20.000000000000","source":"https://prices.example.org/text",
                "discount_tenths":{"input":985,"output":750}}
        })
    );
    // A paused model stays in place on the status page, even without an active listing.
    sqlx::query("INSERT INTO relay_hosted.text_pool_model_access SELECT id,'fixture-economy',false,1 FROM relay_hosted.installations")
        .execute(&f.admin).await.unwrap();
    check_order(&ranked).await;
    assert_eq!(status(&f, &on).await[0]["state"], "paused");
    sqlx::query("UPDATE relay_hosted.text_pool_model_access SET enabled=true,revision=2 WHERE model='fixture-economy'")
        .execute(&f.admin).await.unwrap();
    // A saved owner order takes precedence even over a popular model.
    sqlx::query("UPDATE relay_hosted.model_display_layout SET model_order=$1")
        .bind(model_order(&initial))
        .execute(&f.admin)
        .await
        .unwrap();
    assert_eq!(read(&f, &on).await, (initial.clone(), false));
    check_order(&initial).await;
    sqlx::query("UPDATE relay_hosted.text_model_rules SET enabled=false WHERE last_offer=$1")
        .bind(offers[4])
        .execute(&f.admin)
        .await
        .unwrap();
    assert_eq!(initial.pop().unwrap()["model"], "fixture-economy");
    check_order(&initial).await;
    assert_eq!(read(&f, &on).await, (initial, false));
    assert_eq!(f.sends(), (0, 0));
}
