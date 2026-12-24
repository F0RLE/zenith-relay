use super::{
    customer_reader::{Reader, setup_reader},
    refund_race::{OWNER, owner_session},
    *,
};

fn terms(input: &str, output: &str) -> Value {
    json!({"input":input,"cached":"0.000000000000","output":output})
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn included_expenses_are_owner_only_live_bound_and_replay_after_revocation() {
    let f = Fixture::new().await;
    owner_session(&f.admin).await;
    setup_reader(&f).await;
    let owner = Reader::new(&f, f.space, 80).await;
    for (id, included, tag) in [(f.a.id, true, 1_u8), (f.b.id, false, 2)] {
        sqlx::query(
            "INSERT INTO relay_hosted.web_source_intakes(installation_id,operation_id,source_id,
                actor,label,endpoint,models,proxied,expires_at,committed_at)
             SELECT id,gen_random_uuid(),$1,owner_user_id,'Fixture','https://api.anthropic.com/v1/messages',
                ARRAY['alpha','beta'],false,now()+interval '2 minutes',now() FROM relay_hosted.installations",
        ).bind(id).execute(&f.admin).await.unwrap();
        sqlx::query(
            "INSERT INTO relay_hosted.source_grant_capacity(installation_id,connection_id,capacity_tag,included)
             SELECT id,$1,$2,$3 FROM relay_hosted.installations",
        ).bind(id).bind(vec![tag;32]).bind(included).execute(&f.admin).await.unwrap();
    }
    let read = async |tag: &[u8]| {
        sqlx::query_scalar::<_, Option<Value>>(
            "SELECT relay_hosted.owner_economics($1,$2,date '2024-06-01')",
        )
        .bind(ORIGIN)
        .bind(tag)
        .fetch_one(&owner.pool)
        .await
        .unwrap()
    };
    let record = async |tag: &[u8], op: Uuid, id: Uuid, amount: i64| {
        sqlx::query_scalar::<_, String>(
            "SELECT relay_hosted.record_subscription_expense($1,$2,$3,date '2024-06-01',$4,$5,false)",
        ).bind(ORIGIN).bind(tag).bind(op).bind(amount).bind(id).fetch_one(&owner.pool).await.unwrap()
    };
    let op = Uuid::new_v4();
    assert!(read(&owner.tag).await.is_none());
    assert!(
        sqlx::query("SELECT * FROM relay_hosted.included_expense_accounts")
            .fetch_all(&owner.pool)
            .await
            .is_err()
    );
    assert_eq!(record(&owner.tag, op, f.a.id, 110).await, "denied");
    let view = read(OWNER).await.unwrap();
    assert_eq!(
        view["accounts"],
        json!([{"id":f.a.id,"label":"Fixture","cost":null}])
    );
    assert_eq!(view["subscriptions"], "0");
    assert_eq!(record(OWNER, op, f.b.id, 110).await, "invalid");
    let (first, retry) = tokio::join!(
        record(OWNER, op, f.a.id, 110),
        record(OWNER, op, f.a.id, 110)
    );
    assert_eq!((first.as_str(), retry.as_str()), ("recorded", "recorded"));
    f.vault.revoke(f.a.id, Purpose::Provider, 1).await.unwrap();
    assert_eq!(record(OWNER, op, f.a.id, 110).await, "recorded");
    assert_eq!(record(OWNER, op, f.a.id, 111).await, "conflict");
    assert_eq!(record(OWNER, Uuid::new_v4(), f.a.id, 110).await, "invalid");
    let view = read(OWNER).await.unwrap();
    assert_eq!(view["accounts"], json!([]));
    assert_eq!(
        view["expenses"],
        json!([{"account_id":f.a.id,"amount":"110","entries":"1"}])
    );
    assert_eq!(view["accounted_margin"], "-110");
    assert_eq!(view["purchase"], "0");
    assert_eq!(f.sends(), (0, 0));
}

#[cfg(feature = "local-account-workspace")]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn adding_account_write_windows_preserves_the_full_tariff_through_notice() {
    use zenith_relay_hosted::vault::ImportRoute;
    const LOCAL: &str = "https://localhost:1443";
    let f = Fixture::setup_at(LOCAL, false).await;
    owner_session(&f.admin).await;
    setup_reader(&f).await;
    let owner = Reader::new(&f, f.space, 80).await;
    let item = Uuid::new_v4();
    let source = Uuid::new_v4();
    let endpoint = "http://127.0.0.1:15555/v1";
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT relay_hosted.register_local_account_source($1,$2,$3,$4,$5,$6,0)"
        )
        .bind(LOCAL)
        .bind(OWNER)
        .bind(source)
        .bind(OTHER_MODEL)
        .bind(endpoint)
        .bind(item)
        .fetch_one(&owner.pool)
        .await
        .unwrap()
    );
    f.vault
        .provision_api(
            Uuid::new_v4(),
            source,
            b"relay-account-v1.fixture",
            ImportRoute::Direct,
        )
        .await
        .unwrap();
    let mut previous = terms("0.200000000000", "1.000000000000");
    previous["bands"] = json!([{"after":272000,"rates":terms("0.400000000000","1.500000000000")}]);
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT relay_hosted.activate_local_account_supply($1,$2,$3,$4,$5,$6,$7,0)"
        )
        .bind(LOCAL)
        .bind(OWNER)
        .bind(item)
        .bind(source)
        .bind(OTHER_MODEL)
        .bind(endpoint)
        .bind(&previous)
        .fetch_one(&owner.pool)
        .await
        .unwrap(),
        "applied"
    );
    let mut next = previous.clone();
    next["short"] = json!("0.250000000000");
    next["long"] = json!("0.500000000000");
    next["bands"][0]["rates"]["short"] = json!("0.500000000000");
    next["bands"][0]["rates"]["long"] = json!("1.000000000000");
    let revision: i64 =
        sqlx::query_scalar("SELECT revision FROM relay_hosted.text_model_rules WHERE id=$1")
            .bind(item)
            .fetch_one(&f.admin)
            .await
            .unwrap();
    let operation = Uuid::new_v4();
    let choose = async |at: i64| {
        sqlx::query_scalar::<_, String>(
            "SELECT relay_hosted.choose_catalog_price($1,$2,$3,$4,$5,$6,$7,$8,$9,false,'supplier_use')"
        ).bind(LOCAL).bind(OWNER).bind(item).bind(operation).bind(revision).bind(&next)
            .bind(source).bind(OTHER_MODEL).bind(at).fetch_one(&owner.pool).await.unwrap()
    };
    let at: i64 = sqlx::query_scalar("SELECT extract(epoch FROM now())::bigint+600")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!(choose(1).await, "past");
    assert_eq!(choose(at).await, "applied");
    assert_eq!(choose(at).await, "applied");
    assert_eq!(choose(at + 1).await, "conflict");
    let publication = || {
        sqlx::query_scalar::<_, Value>(
        "SELECT p FROM jsonb_array_elements(relay_hosted.owner_model_publications($1,$2)->'items') p
         WHERE p->>'model'=$3"
    ).bind(LOCAL).bind(OWNER).bind(OTHER_MODEL).fetch_one(&owner.pool)
    };
    let announced = publication().await.unwrap();
    assert_eq!(announced["terms"], previous);
    assert_eq!(announced["pending"]["terms"], next);
    assert_eq!(announced["pending"]["effective_at_s"], at);
    assert_eq!(announced["pending"]["recipients"], 0);
    let plan: Uuid = serde_json::from_value(announced["pending"]["id"].clone()).unwrap();
    sqlx::query(
        "UPDATE relay_hosted.text_publication_plans SET announced_at=now()-interval '25 hours',
        effective_at=now()-interval '1 second' WHERE id=$1",
    )
    .bind(plan)
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT relay_hosted.apply_model_publication($1,$2)")
            .bind(LOCAL)
            .bind(plan)
            .fetch_one(&owner.pool)
            .await
            .unwrap(),
        "applied"
    );
    let applied = publication().await.unwrap();
    assert!(applied["pending"].is_null());
    assert_eq!(applied["terms"], next);
}

#[cfg(feature = "local-account-workspace")]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn account_activation_publishes_once_and_fences_paused_capacity() {
    use super::text_stream_fixture::{delta, response_event, usage};
    use zenith_relay_hosted::vault::ImportRoute;
    const LOCAL: &str = "https://localhost:1443";
    let f = Fixture::setup_at(LOCAL, false).await;
    owner_session(&f.admin).await;
    setup_reader(&f).await;
    let owner = Reader::new(&f, f.space, 80).await;
    let item = Uuid::new_v4();
    let source = Uuid::new_v4();
    let second_source = Uuid::new_v4();
    let sends = Arc::new(AtomicUsize::new(0));
    let supplier = Listener::start(Router::new()
        .route("/v1/responses", post(|State((count, db, sources)):State<(Arc<AtomicUsize>, PgPool, [Uuid; 2])>,
            h:HeaderMap, raw:axum::body::Bytes| async move {
            verify_account_send(&db, LOCAL, &sources, &h, &raw).await;
            let body: Value = serde_json::from_slice(&raw).unwrap();
            assert_eq!(body["model"], OTHER_MODEL);
            count.fetch_add(1, SeqCst);
            if body["input"] == "automatic write" {
                let mut measured = usage(100, 20, 2);
                measured["input_tokens_details"]["cache_write_tokens"] = json!(50);
                measured["input_tokens_details"]["cache_write_tokens_details"] =
                    json!({"ttl_30m_tokens":10,"ttl_12h_tokens":40});
                if body["stream"] == true {
                    let data = [response_event("in_progress",0,Value::Null),delta(1),
                        response_event("completed",2,measured)].concat();
                    return ([("content-type","text/event-stream")],
                        String::from_utf8(data).unwrap().replace(MODEL,OTHER_MODEL)).into_response();
                }
                return Json(json!({"object":"response","id":"resp_write","model":OTHER_MODEL,
                    "status":"completed","output":[{"type":"message","role":"assistant",
                        "content":[{"type":"output_text","text":"OK"}]}],"usage":measured})).into_response();
            }
            if body["input"].is_array() {
                assert_eq!(body["input"][0]["content"][1]["type"], "input_image");
                assert_eq!(body["tools"][0]["name"], "lookup");
                assert_eq!(body["reasoning"]["effort"], "high");
                assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
                if body["stream"] == false {
                    return Json(json!({"object":"response","id":"resp_lookup","model":OTHER_MODEL,
                        "status":"completed","usage":usage(100,0,5),"output":[
                        {"type":"reasoning","id":"rs_fixture","summary":[],"encrypted_content":"fixture-state"},
                        {"type":"function_call",
                        "status":"completed","name":"lookup","arguments":"{}","id":"fc_fixture",
                        "call_id":"call_fixture"}]})).into_response();
                }
                assert_eq!(body["input"][1]["encrypted_content"], "fixture-state");
                assert_eq!(body["input"][2]["id"], "fc_fixture");
                assert_eq!(body["input"][3]["call_id"], "call_fixture");
                assert_eq!(body["input"][3]["output"], "OK");
            }
            if body["stream"] == true {
                let data = [response_event("in_progress",0,Value::Null),delta(1),response_event("completed",2,usage(9,2,2))].concat();
                return ([("content-type","text/event-stream")], String::from_utf8(data).unwrap().replace(MODEL,OTHER_MODEL)).into_response();
            }
            let input = body["input"].as_str().unwrap().len() as i64;
            Json(json!({"object":"response","id":"resp_fixture","model":OTHER_MODEL,"status":"completed",
                "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"OK"}]}],
                "usage":usage(input,0,body["max_output_tokens"].as_i64().unwrap())})).into_response()
        })).with_state((sends.clone(), owner.pool.clone(), [source, second_source]))).await;
    let endpoint = format!("{}/v1", supplier.url);
    let provision = Uuid::new_v4();
    let register = |src: Uuid, id: Uuid, revision: i64| {
        sqlx::query_scalar::<_, bool>(
            "SELECT relay_hosted.register_local_account_source($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(LOCAL)
        .bind(OWNER)
        .bind(src)
        .bind(OTHER_MODEL)
        .bind(&endpoint)
        .bind(id)
        .bind(revision)
        .fetch_one(&owner.pool)
    };
    for _ in 0..2 {
        assert!(register(source, item, 0).await.unwrap());
        f.vault
            .provision_api(
                provision,
                source,
                b"relay-account-v1.fixture",
                ImportRoute::Direct,
            )
            .await
            .unwrap();
    }
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT relay_hosted.consume_local_account_send($1,$2,$3)")
            .bind(LOCAL)
            .bind(source)
            .bind(item)
            .fetch_one(&owner.pool)
            .await
            .unwrap()
    );
    let connections: Value =
        sqlx::query_scalar("SELECT relay_hosted.owner_connections($1,$2,NULL,'api')")
            .bind(LOCAL)
            .bind(OWNER)
            .fetch_one(&owner.pool)
            .await
            .unwrap();
    assert!(!connections.to_string().contains(&source.to_string()));
    let account_terms = |input: &str, long: &str| {
        let mut price = terms(input, "3.000000000000");
        price["short"] = json!("0.000000000000");
        price["long"] = json!(long);
        price["bands"] = json!([{"after":272000,"rates":{
            "input":input,"cached":"0.000000000000","output":"3.000000000000",
            "short":"0.000000000000","long":"19.000000000000"
        }}]);
        price
    };
    let activate = |revision: i64| {
        sqlx::query_scalar::<_, String>(
            "SELECT relay_hosted.activate_local_account_supply($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(LOCAL)
        .bind(OWNER)
        .bind(item)
        .bind(source)
        .bind(OTHER_MODEL)
        .bind(&endpoint)
        .bind(account_terms("6.000000000000", "12.000000000000"))
        .bind(revision)
        .fetch_one(&owner.pool)
    };
    let listed = || async {
        let catalog = f.key_catalog(&f.server.url).await;
        catalog["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|model| model["id"] == OTHER_MODEL)
    };
    let reject = |src: Uuid, model: &'static str, terms: Value| {
        sqlx::query_scalar::<_, String>(
            "SELECT relay_hosted.activate_local_account_supply($1,$2,$3,$4,$5,$6,$7,0)",
        )
        .bind(LOCAL)
        .bind(OWNER)
        .bind(item)
        .bind(src)
        .bind(model)
        .bind(&endpoint)
        .bind(terms)
        .fetch_one(&owner.pool)
    };
    assert_eq!(
        reject(second_source, OTHER_MODEL, terms("6", "3"))
            .await
            .unwrap(),
        "inactive"
    );
    assert_eq!(
        reject(source, MODEL, terms("6", "3")).await.unwrap(),
        "inactive"
    );
    assert_eq!(
        reject(source, OTHER_MODEL, json!({"input":"1"}))
            .await
            .unwrap(),
        "invalid_price"
    );
    let mut invalid = account_terms("6.000000000000", "12.000000000000");
    invalid.as_object_mut().unwrap().remove("long");
    assert_eq!(
        reject(source, OTHER_MODEL, invalid).await.unwrap(),
        "invalid_price"
    );
    let partial: Value = sqlx::query_scalar("SELECT relay_hosted.owner_catalog_rules($1,$2)")
        .bind(LOCAL)
        .bind(OWNER)
        .fetch_one(&owner.pool)
        .await
        .unwrap();
    assert!(!partial.to_string().contains(&source.to_string()));
    assert_eq!(sends.load(SeqCst), 0);
    assert_eq!(activate(1).await.unwrap(), "conflict");
    assert!(!listed().await);
    // As in pool publication, register the physical route before enabling sales.
    let physical = [Uuid::new_v4(), Uuid::new_v4()];
    let member = |n: usize, mode: &str, priority: i32, ready: bool, quota: u64| {
        let id = [source, second_source][n];
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        json!({
            "physical": physical[n], "routes":{(OTHER_MODEL):id},
            "ready": if ready { vec![id] } else { vec![] },
            "busy": if !ready && quota > 0 { vec![id] } else { vec![] },
            "policy":{"mode":mode,"priority":priority,"weight":1,"slots":1,"windows":{},"limits":{},
                "quota":{"remaining":quota,"observed_ms":now}}
        })
    };
    let roster = async |rows: Value| {
        sqlx::query("SELECT relay_hosted.refresh_local_account_supply($1,$2::jsonb)")
            .bind(LOCAL)
            .bind(rows)
            .execute(&owner.pool)
            .await
            .unwrap();
    };
    roster(json!([member(0, "automatic", 0, true, 5000)])).await;
    assert!(!listed().await);
    assert_eq!(activate(0).await.unwrap(), "applied");
    assert_eq!(activate(0).await.unwrap(), "applied");
    let manual_replay: String = sqlx::query_scalar(
        "SELECT relay_hosted.activate_local_account_pool($1,$2,$3,$4,$5)",
    ).bind(LOCAL).bind(OWNER).bind(OTHER_MODEL).bind(&endpoint)
        .bind(json!([{"item":item,"source":source,"terms":account_terms("6.000000000000","12.000000000000")}]))
        .fetch_one(&owner.pool).await.unwrap();
    assert_eq!(
        manual_replay, "conflict",
        "a replay must not enroll a manual source"
    );
    // A local model can be newer than the imported publisher index. Its
    // publication must not move it ahead of newer or behind older releases.
    let local = json!({"revision":Uuid::new_v4(),"items":[
        {"model":"private-newer","publisher":"fixture","members":1,"enabled":false},
        {"model":OTHER_MODEL,"publisher":"fixture","members":1,"enabled":true},
        {"model":"private-older","publisher":"fixture","members":1,"enabled":false}
    ]});
    let layout = db::owner_model_display_order(&owner.pool, LOCAL, OWNER, &local)
        .await
        .unwrap()
        .unwrap();
    let group: Vec<_> = layout["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["publisher"] == "fixture")
        .collect();
    assert_eq!(
        group
            .iter()
            .map(|r| r["model"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["private-newer", OTHER_MODEL, "private-older"]
    );
    assert_eq!(group[1]["local"]["only"], false);
    // A restart also repairs bindings created before the metadata projection.
    sqlx::query("SELECT relay_hosted.refresh_local_account_catalog($1,$2)")
        .bind(LOCAL)
        .bind(&local["items"])
        .execute(&owner.pool)
        .await
        .unwrap();
    assert!(register(source, item, 0).await.unwrap());
    assert!(!register(source, Uuid::new_v4(), 1).await.unwrap());
    assert!(listed().await);
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT NOT EXISTS(SELECT FROM relay_hosted.text_check_attempts WHERE source_id=$1)
            AND NOT EXISTS(SELECT FROM relay_hosted.text_stream_checks WHERE inventory_id=$2)
            AND NOT EXISTS(SELECT FROM relay_hosted.local_account_sends)
            AND EXISTS(SELECT FROM relay_hosted.text_inventory i JOIN relay_hosted.configuration_revisions q
                ON q.id=i.scope_id WHERE i.id=$2 AND i.local_source=$1 AND i.valid_until=q.expires_at)
            AND NOT relay_hosted.text_stream_available($3)",
    ).bind(source).bind(item).bind(f.a.item).fetch_one(&f.admin).await.unwrap());
    let rules: Value = sqlx::query_scalar("SELECT relay_hosted.owner_catalog_rules($1,$2)")
        .bind(LOCAL)
        .bind(OWNER)
        .fetch_one(&owner.pool)
        .await
        .unwrap();
    let rule = rules
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == json!(item))
        .unwrap();
    assert_eq!(rule["account_supply"], true);
    assert_eq!(rule["effective"]["input"], "6.000000000000");
    assert_eq!(
        rule["effective_terms"],
        account_terms("6.000000000000", "12.000000000000")
    );
    assert_eq!(rule["cache_evidence"], 0);
    assert!(rule["purchase_terms"].get("long").is_none());
    let public_status = || {
        sqlx::query_scalar::<_, Value>("SELECT relay_hosted.public_model_status($1,NULL)")
            .bind(LOCAL)
            .fetch_one(&owner.pool)
    };
    let unknown =
        json!({"items":[{"model":OTHER_MODEL,"state":"unknown","observed_until_ms":null}]});
    assert_eq!(public_status().await.unwrap(), unknown);
    let catalogs =
        assert_account_catalog(&f, &f.server.url, &owner, &rule["effective_terms"]).await;
    for models in &catalogs {
        assert!(!models.to_string().contains("private-"));
        let row = published_account(models, "model");
        assert_eq!(row["publisher"], "fixture");
        assert!(!row.to_string().contains(&source.to_string()));
    }
    let status = owner.read_status(24).await.unwrap();
    let entry = published_account(&status["items"], "model");
    assert_eq!(entry["publisher"], "fixture");
    assert_eq!(entry["metrics"]["state"], "unknown");
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM relay_hosted.text_offers WHERE model=$1"
        )
        .bind(OTHER_MODEL)
        .fetch_one(&f.admin)
        .await
        .unwrap(),
        1
    );
    let response = f
        .submit_model(&f.bearer, OTHER_MODEL, "account-included", 1000, 100)
        .send()
        .await
        .unwrap();
    f.verify_purchase(response, item, 6300, 0, "0").await;
    let stream = f
        .http
        .post(format!("{}/v1/responses", f.server.url))
        .bearer_auth(&f.bearer)
        .json(
            &json!({"model":OTHER_MODEL,"input":"stream me","max_output_tokens":100,"stream":true}),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let id = request_id(&stream);
    assert!(stream.text().await.unwrap().contains("response.completed"));
    verify_receipt(&f.admin, id, item, 48, 0, "0").await;
    let automatic_write = async |streaming: bool, charge: i64, max_rate: i64| {
        let response = f.http.post(format!("{}/v1/responses", f.server.url)).bearer_auth(&f.bearer)
            .json(&json!({"model":OTHER_MODEL,"input":"automatic write","max_output_tokens":100,"stream":streaming}))
            .send().await.unwrap().error_for_status().unwrap();
        let id = request_id(&response);
        assert!(response.text().await.unwrap().contains("completed"));
        verify_receipt(&f.admin, id, item, charge, 0, "0").await;
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT r.cache_policy=0 AND r.cache_priced AND r.held=r.input_bound*$2+300
                AND r.input_tokens=100 AND r.cached_tokens=20 AND r.basis='provider_final'
                AND NOT EXISTS(SELECT FROM relay_hosted.text_cache_checks WHERE item=$3)
             FROM relay_hosted.text_requests r WHERE r.id=$1"
            )
            .bind(id)
            .bind(max_rate)
            .bind(item)
            .fetch_one(&f.admin)
            .await
            .unwrap()
        );
        let status = super::text_late_cases::at_status(&f, id).await;
        assert_eq!(status["cache_write_usage"]["state"], "priced");
        assert_eq!(status["cache_write_usage"]["ordinary_tokens"], "30");
        id
    };
    let written = automatic_write(false, 30 * 6 + 40 * 12 + 2 * 3, 12).await;
    let before = assert_account_sales(&f, &owner, 7014, 7).await;
    assert_eq!(before["totals"]["total_tokens"], "1213");
    assert_eq!(before["totals"]["activity"]["cache_read_tokens"], "22");
    assert_eq!(before["totals"]["activity"]["cache_write_tokens"], "50");
    let original = owner.current_receipt(written).await;
    let receipt = &original["items"][0];
    assert_eq!(receipt["key_id"], json!(f.key));
    assert_eq!(receipt["charge_micro_usd"], "666");
    assert_eq!(
        receipt["cache_write_usage"]["by_ttl"],
        json!({"30m":"10","12h":"40"})
    );
    let impact: Value = sqlx::query_scalar("SELECT relay_hosted.owner_tariff_impact($1,$2,$3)")
        .bind(LOCAL)
        .bind(OWNER)
        .bind(item)
        .fetch_one(&owner.pool)
        .await
        .unwrap();
    assert_eq!(impact["previous"], "7014");
    assert_eq!(impact["proposed"], impact["previous"]);
    // The account's presence in a pool is not proof of a send. Neither an
    // aggregate alone nor another protocol's buckets can authorize a debit.
    let held = Held::reserve_model(&f, f.key, &f.bearer, OTHER_MODEL).await;
    super::responses_cache_affinity::check_priced_account_reads(&f, written, &held).await;
    for (sent, buckets) in [
        (false, json!({"30m":"10","12h":"40"})),
        (true, Value::Null),
        (true, json!({"5m":"10","1h":"40"})),
    ] {
        let mut tx = f.admin.begin().await.unwrap();
        assert_eq!(
            held.claim_on(&mut *tx, f.space, source, item, 1).await,
            "claimed"
        );
        if sent {
            assert!(
                sqlx::query_scalar::<_, bool>(
                    "SELECT relay_hosted.consume_local_account_send($1,$2,$3)"
                )
                .bind(LOCAL)
                .bind(source)
                .bind(held.attempt)
                .fetch_one(&mut *tx)
                .await
                .unwrap()
            );
        }
        let snapshot = json!({"state":"unpriced","input_tokens":"100","cached_tokens":"20",
            "ordinary_tokens":"30","write_tokens":"50","by_ttl":buckets});
        assert!(sqlx::query_scalar::<_,bool>(
            "SELECT relay_hosted.capture_text_terminal($1,$2,$3,'completed',NULL,NULL,2,100,NULL,NULL,$4,NULL)"
        ).bind(held.offer).bind(held.id).bind(held.attempt).bind(snapshot).fetch_one(&mut *tx).await.unwrap());
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                "SELECT relay_hosted.reconcile_text_attempt($1,$2,$3,'deadline')"
            )
            .bind(held.offer)
            .bind(held.id)
            .bind(held.attempt)
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
            "pending"
        );
        assert!(sqlx::query_scalar::<_,bool>(
            "SELECT NOT cache_priced AND charged IS NULL AND input_tokens IS NULL
                AND NOT EXISTS(SELECT FROM relay_hosted.text_terminal_cache_evidence WHERE request_id=$1)
                FROM relay_hosted.text_requests WHERE id=$1"
        ).bind(held.id).fetch_one(&mut *tx).await.unwrap());
        tx.rollback().await.unwrap();
    }
    assert_eq!(held.finish(&f.worker, "not_sent").await, "released");
    let refresh = |ready: Vec<Uuid>| {
        sqlx::query("SELECT relay_hosted.refresh_local_account_supply($1,$2,$3)")
            .bind(LOCAL)
            .bind(vec![source])
            .bind(ready)
            .execute(&owner.pool)
    };
    refresh(vec![]).await.unwrap();
    let configured = || {
        sqlx::query_scalar::<_, bool>(
            "SELECT configured FROM relay_hosted.local_account_supply WHERE item=$1",
        )
        .bind(item)
        .fetch_one(&f.admin)
    };
    assert!(configured().await.unwrap());
    assert!(!listed().await);
    assert_eq!(
        public_status().await.unwrap(),
        json!({"items":[{"model":OTHER_MODEL,"state":"unavailable","observed_until_ms":null}]})
    );
    let denied = f
        .submit_model(&f.bearer, OTHER_MODEL, "account-paused", 1000, 100)
        .send()
        .await
        .unwrap();
    assert!(!denied.status().is_success());
    assert_eq!(sends.load(SeqCst), 3);
    sqlx::query("SELECT relay_hosted.refresh_local_account_supply($1,'{}'::uuid[],$2)")
        .bind(LOCAL)
        .bind(vec![source])
        .execute(&owner.pool)
        .await
        .unwrap();
    assert!(!configured().await.unwrap());
    // An older service can renew its lease but cannot re-enable a removed member.
    sqlx::query("SELECT relay_hosted.refresh_local_account_supply($1,$2)")
        .bind(LOCAL)
        .bind(vec![source])
        .execute(&owner.pool)
        .await
        .unwrap();
    assert!(!listed().await);
    refresh(vec![source]).await.unwrap();
    assert!(configured().await.unwrap());
    assert!(listed().await);
    assert_eq!(public_status().await.unwrap(), unknown);
    let op = Uuid::new_v4();
    for _ in 0..2 {
        let result: String = sqlx::query_scalar(
            "SELECT relay_hosted.use_local_account_price($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(LOCAL)
        .bind(OWNER)
        .bind(item)
        .bind(source)
        .bind(OTHER_MODEL)
        .bind(rule["revision"].as_str().unwrap().parse::<i64>().unwrap())
        .bind(op)
        .bind(account_terms("4.000000000000", "8.000000000000"))
        .fetch_one(&owner.pool)
        .await
        .unwrap();
        assert_eq!(result, "applied");
    }
    let response = f
        .submit_model(&f.bearer, OTHER_MODEL, "account-discount", 1000, 100)
        .send()
        .await
        .unwrap();
    f.verify_purchase(response, item, 4300, 0, "0").await;
    let streamed = automatic_write(true, 30 * 4 + 40 * 8 + 2 * 3, 8).await;
    assert_eq!(sends.load(SeqCst), 5);
    let after = assert_account_sales(&f, &owner, 11760, 13).await;
    assert_eq!(after["totals"]["activity"]["cache_write_tokens"], "100");
    assert_eq!(owner.current_receipt(written).await, original);
    let updated = owner.current_receipt(streamed).await;
    assert_eq!(updated["items"][0]["charge_micro_usd"], "446");
    assert_ne!(
        updated["items"][0]["tariff_revision"],
        receipt["tariff_revision"]
    );
    let sale = account_terms("4.000000000000", "8.000000000000");
    let [discounted, _] = assert_account_catalog(&f, &f.server.url, &owner, &sale).await;

    // Renew capacity while paused without changing either the access switch
    // or the reviewed sale price, then serve with the original account gone.
    let access = |rev: i64, enabled: bool| {
        sqlx::query_scalar::<_, Value>(
            "SELECT relay_hosted.change_catalog_model_access($1,$2,$3,$4,$5,NULL,NULL)",
        )
        .bind(LOCAL)
        .bind(OWNER)
        .bind(OTHER_MODEL)
        .bind(rev)
        .bind(enabled)
        .fetch_one(&owner.pool)
    };
    assert_eq!(access(1, false).await.unwrap()["enabled"], false);
    assert_eq!(activate(0).await.unwrap(), "applied");
    assert!(!listed().await);
    let publications: Value =
        sqlx::query_scalar("SELECT relay_hosted.owner_model_publications($1,$2)->'items'")
            .bind(LOCAL)
            .bind(OWNER)
            .fetch_one(&owner.pool)
            .await
            .unwrap();
    let paused = published_account(&publications, "model");
    assert_eq!(paused["protocol"], "responses");
    assert_eq!(paused["terms"], sale);
    assert!(
        !f.submit_model(&f.bearer, OTHER_MODEL, "model-disabled", 1000, 100)
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    refresh(vec![]).await.unwrap();
    let other = Uuid::new_v4();
    assert!(!register(second_source, other, 1).await.unwrap());
    assert!(register(second_source, other, 2).await.unwrap());
    f.vault
        .provision_api(
            Uuid::new_v4(),
            second_source,
            b"relay-account-v1.fixture",
            ImportRoute::Direct,
        )
        .await
        .unwrap();
    roster(json!([member(1, "automatic", 0, true, 5000)])).await;
    let added: String = sqlx::query_scalar(
        "SELECT relay_hosted.activate_local_account_supply($1,$2,$3,$4,$5,$6,$7,2)",
    )
    .bind(LOCAL)
    .bind(OWNER)
    .bind(other)
    .bind(second_source)
    .bind(OTHER_MODEL)
    .bind(&endpoint)
    .bind(terms("8.000000000000", "7.000000000000"))
    .fetch_one(&owner.pool)
    .await
    .unwrap();
    assert_eq!(added, "applied");
    assert!(!listed().await);
    assert_eq!(access(2, true).await.unwrap()["enabled"], true);
    assert!(listed().await);
    assert_eq!(sends.load(SeqCst), 5);
    let response = f
        .submit_model(&f.bearer, OTHER_MODEL, "account-replacement", 1000, 100)
        .send()
        .await
        .unwrap();
    f.verify_purchase(response, other, 4300, 0, "0").await;
    let [retained, _] = assert_account_catalog(&f, &f.server.url, &owner, &paused["terms"]).await;
    assert_eq!(
        retained, discounted,
        "a different supplier quote must not reprice the model"
    );
    assert_eq!(sends.load(SeqCst), 6);

    // Exercise the real worker, not just the private pool's preview. Both
    // accounts are now eligible alongside an ordinary API for the SAME offer.
    let api_item = paid_peer(&f, item).await;
    let project = async |mode: &str, priorities: [i32; 2], ready: [bool; 2], quota: [u64; 2]| {
        roster(json!([0, 1].map(|n| member(
            n,
            mode,
            priorities[n],
            ready[n],
            quota[n]
        ))))
        .await;
    };
    let send = async |op: &str, expected| {
        let response = f
            .submit_model(&f.bearer, OTHER_MODEL, op, 1000, 100)
            .send()
            .await
            .unwrap();
        f.verify_purchase(response, expected, 4300, 0, "0").await;
    };
    project("failover", [0, -1], [true, true], [5000, 5000]).await;
    let mut extended = json!({"model":OTHER_MODEL,"input":[{"role":"user","content":[
        {"type":"input_text","text":"Lookup."},{"type":"input_image",
        "image_url":"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="}]}],
        "max_output_tokens":100,"tools":[{"type":"function","name":"lookup"}],
        "reasoning":{"effort":"high"},"include":["reasoning.encrypted_content"]});
    let post_turn = async |body: &Value| {
        f.http
            .post(format!("{}/v1/responses", f.server.url))
            .bearer_auth(&f.bearer)
            .json(body)
            .send()
            .await
            .unwrap()
    };
    assert_eq!(post_turn(&extended).await.status(), 400);
    assert_eq!(sends.load(SeqCst), 6);
    let features = json!(["images", "function_tools", "reasoning"]);
    sqlx::query("SELECT relay_hosted.refresh_local_account_catalog($1,$2)")
        .bind(LOCAL)
        .bind(json!([{"model":OTHER_MODEL,"publisher":"fixture","http_features":features}]))
        .execute(&owner.pool)
        .await
        .unwrap();
    let offers = owner.catalog().await;
    let offer = published_account(&offers, "model");
    assert_eq!(offer["relay_http_features"], features);
    assert_eq!(offer["formats"]["input"], json!(["text", "image"]));
    let discovery = f.discover_with_key().await;
    let entry = discovery
        .capabilities
        .iter()
        .find(|r| r.model_id == OTHER_MODEL && r.status.available())
        .unwrap();
    for feature in [
        zenith_relay_core::ProtocolFeature::Images,
        zenith_relay_core::ProtocolFeature::FunctionTools,
    ] {
        assert!(entry.features[&feature].available());
    }
    let first = post_turn(&extended).await.error_for_status().unwrap();
    let first_id = request_id(&first);
    let reply: Value = first.json().await.unwrap();
    verify_receipt(&f.admin, first_id, item, 415, 0, "0").await;
    let history = extended["input"].as_array_mut().unwrap();
    history.extend(reply["output"].as_array().unwrap().iter().cloned());
    history.push(json!({"type":"function_call_output","call_id":reply["output"][1]["call_id"],"output":"OK"}));
    extended["stream"] = json!(true);
    let last = post_turn(&extended).await.error_for_status().unwrap();
    let last_id = request_id(&last);
    assert!(last.text().await.unwrap().contains("response.completed"));
    verify_receipt(&f.admin, last_id, item, 34, 0, "0").await;
    assert_eq!(f.sends(), (0, 0));
    send("account-first", item).await;
    project("failover", [-1, 0], [true, true], [5000, 5000]).await;
    send("account-reordered", other).await;
    project("automatic", [-1, 0], [true, true], [9000, 900]).await;
    send("quota-first", item).await;
    project("automatic", [-1, 0], [true, true], [900, 9000]).await;
    send("quota-second", other).await;

    // A heartbeat during a long generation must preserve the busy quote,
    // but not project a privately occupied account into Hosted.
    let reserve = || Held::reserve_model(&f, f.key, &f.bearer, OTHER_MODEL);
    let long = reserve().await;
    assert!(long.claim(&f, source, item, 1).await);
    project("automatic", [0, -1], [false, false], [5000, 5000]).await;
    let next = reserve().await;
    assert_eq!(next.quotes(&f.worker).await, [(item, 1, 0)]);
    assert_eq!(
        next.claim_on(&f.worker, f.space, source, item, 1).await,
        "busy"
    );
    long.finish(&f.worker, "completed").await;
    assert!(next.claim(&f, source, item, 1).await);
    next.finish(&f.worker, "completed").await;
    project("automatic", [-1, 0], [false, false], [0, 0]).await;
    assert!(
        !f.submit_model(&f.bearer, OTHER_MODEL, "both-waiting", 1000, 100)
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert_eq!(sends.load(SeqCst), 12);
    assert_eq!(f.sends(), (0, 0), "no silent API purchase");
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM relay_hosted.text_purchase_attempts WHERE item=$1"
        )
        .bind(api_item)
        .fetch_one(&f.admin)
        .await
        .unwrap(),
        0
    );
    // Positive control: the API really is eligible without any accounts.
    roster(json!([])).await;
    let paid = reserve().await;
    let quotes = paid.quotes(&f.worker).await;
    assert_eq!(quotes.len(), 1);
    assert_eq!(quotes[0].0, api_item);
    assert!(quotes[0].2 > 0);
    // An account joined between quote and claim but has no binding yet.
    roster(
        json!([{"physical":physical[0],"routes":{(OTHER_MODEL):Uuid::new_v4()},"ready":[],
        "policy":{"mode":"automatic","priority":0,"weight":1,"slots":1,"windows":{},"limits":{}}}]),
    )
    .await;
    assert!(paid.quotes(&f.worker).await.is_empty());
    assert_eq!(
        paid.claim_on(&f.worker, f.space, f.b.id, api_item, 1).await,
        "denied"
    );
    assert_eq!(paid.finish(&f.worker, "not_sent").await, "released");
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn connection_prices_survive_admission_without_granting_access_or_publishing() {
    let f = Fixture::new().await;
    owner_session(&f.admin).await;
    setup_reader(&f).await;
    let owner = Reader::new(&f, f.space, 80).await;
    let item = Uuid::new_v4();
    let checked = |id: Uuid| {
        sqlx::query(
        "WITH checked AS (
            INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,proxy_revision,uses_proxy,base_url,
                model,source_label,max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,close_after_s,valid_until)
            SELECT $1,scope_id,source_id,provider_revision,proxy_revision,uses_proxy,base_url,
                $2,source_label,max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,close_after_s,valid_until
            FROM relay_hosted.text_inventory WHERE id=$3 RETURNING id,scope_id,model
        ) INSERT INTO relay_hosted.text_model_rules(id,scope_id,model) SELECT * FROM checked",
    ).bind(id).bind(OTHER_MODEL).bind(f.b.item).execute(&f.admin)
    };
    // No other admitted models on this connection.
    sqlx::query("UPDATE relay_hosted.text_model_rules SET admitted=false WHERE id=$1")
        .bind(f.b.item)
        .execute(&f.admin)
        .await
        .unwrap();
    checked(item).await.unwrap();
    let read = || {
        sqlx::query_scalar::<_,Value>(
        "SELECT r FROM jsonb_array_elements(relay_hosted.owner_catalog_rules($1,$2)) r WHERE r->>'id'=$3",
    ).bind(ORIGIN).bind(OWNER).bind(item.to_string()).fetch_one(&owner.pool)
    };
    let before = read().await.unwrap();
    assert_eq!(before["ready"], true);
    assert_eq!(before["serving"]["in_pool"], false);
    assert_eq!(before["supplier_price"]["available"], false);
    let rule = json!({"percent":null,"overrides":{"output":"4.000000000000"}});
    let buy = terms("1.000000000000", "2.000000000000");
    let sale = terms("1.500000000000", "4.000000000000");
    assert_eq!(
        change(&f, &owner.pool, item, "supplier_save", rule.clone()).await,
        "purchase_required"
    );
    let op = Uuid::new_v4();
    let save_buy = |id| {
        sqlx::query_scalar::<_, String>(
            "SELECT relay_hosted.change_catalog_price($1,$2,$3,$4,0,'purchase_save',$5)",
        )
        .bind(ORIGIN)
        .bind(OWNER)
        .bind(item)
        .bind(id)
        .bind(buy.clone())
        .fetch_one(&owner.pool)
    };
    assert_eq!(save_buy(op).await.unwrap(), "applied");
    assert_eq!(save_buy(op).await.unwrap(), "applied");
    assert_eq!(save_buy(Uuid::new_v4()).await.unwrap(), "conflict");
    let markup = json!({"source_markup":{"expected_revision":"0","percent":"50.000000000000"}});
    assert_eq!(
        change(&f, &owner.pool, item, "save", markup.clone()).await,
        "applied"
    );
    assert_eq!(
        change(&f, &owner.pool, item, "save", markup).await,
        "conflict"
    );
    assert_eq!(
        change(
            &f,
            &owner.pool,
            item,
            "supplier_save",
            json!({
                "percent":null,"overrides":{"input":"0.500000000000"}
            })
        )
        .await,
        "below_cost"
    );
    assert_eq!(
        change(&f, &owner.pool, item, "supplier_save", rule).await,
        "applied"
    );
    assert_eq!(
        change(&f, &owner.pool, item, "supplier_use", sale.clone()).await,
        "conflict"
    );
    assert_eq!(
        change(&f, &owner.pool, item, "save", sale.clone()).await,
        "invalid"
    );
    let parked = read().await.unwrap();
    assert_eq!(parked["purchase_terms"], buy);
    assert_eq!(parked["supplier_price"]["terms"], sale);
    assert_eq!(parked["supplier_price"]["available"], false);
    assert_eq!(parked["admitted"], false);
    assert_eq!(parked["supply_ready"], false);
    assert_eq!(parked["revision"], "3");
    assert!(
        f.listed().await,
        "only the original model should be visible"
    );
    let publish = |revision: i64| {
        sqlx::query_scalar::<_, String>(
            "SELECT relay_hosted.publish_initial_supplier($1,$2,$3,$4,$5,$6)",
        )
        .bind(ORIGIN)
        .bind(OWNER)
        .bind(item)
        .bind(Uuid::new_v4())
        .bind(revision)
        .bind(sale.clone())
        .fetch_one(&owner.pool)
    };
    assert_eq!(publish(3).await.unwrap(), "conflict");
    let admit: String = sqlx::query_scalar(
        "SELECT relay_hosted.change_text_rule($1,$2,$3,$4,3,'admit','{}',NULL,NULL,NULL,NULL,NULL,NULL)",
    ).bind(ORIGIN).bind(OWNER).bind(item).bind(Uuid::new_v4()).fetch_one(&owner.pool).await.unwrap();
    assert_eq!(admit, "applied");
    let in_pool = read().await.unwrap();
    assert_eq!(in_pool["admitted"], true);
    assert_eq!(in_pool["purchase_terms"], buy);
    assert_eq!(in_pool["supplier_price"]["terms"], sale);
    assert_eq!(in_pool["supplier_price"]["available"], true);
    assert_eq!(in_pool["enabled"], false);
    assert!(in_pool["effective"].is_null() && in_pool["draft"].is_null());
    assert_eq!(
        f.submit_model(&f.bearer, OTHER_MODEL, "parked", 1000, 100)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(f.sends(), (0, 0));
    let duplicate = Uuid::new_v4();
    checked(duplicate).await.unwrap();
    assert_eq!(
        change(&f, &owner.pool, duplicate, "purchase_save", buy.clone()).await,
        "conflict"
    );
    assert_eq!(publish(4).await.unwrap(), "applied");
    assert_eq!(read().await.unwrap()["effective"], sale);
    let response = f
        .submit_model(&f.bearer, OTHER_MODEL, "priced", 1000, 100)
        .send()
        .await
        .unwrap();
    f.verify_purchase(response, item, 1900, 1200, "1200").await;
    assert_eq!(f.sends(), (0, 1));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn initial_api_supplier_publishes_exact_price_once_without_reopening_a_pause() {
    let f = Fixture::new().await;
    owner_session(&f.admin).await;
    setup_reader(&f).await;
    let owner = Reader::new(&f, f.space, 80).await;
    let item = Uuid::new_v4();
    stock(
        &f.admin,
        f.scope,
        &f.a,
        item,
        OTHER_MODEL,
        1000,
        ["1", "0", "2"],
    )
    .await;
    let op = Uuid::new_v4();
    let publish = |price| {
        sqlx::query_scalar::<_, String>(
            "SELECT relay_hosted.publish_initial_supplier($1,$2,$3,$4,0,$5)",
        )
        .bind(ORIGIN)
        .bind(OWNER)
        .bind(item)
        .bind(op)
        .bind(price)
        .fetch_one(&owner.pool)
    };
    assert_eq!(
        publish(terms("0.100000000000", "2.000000000000"))
            .await
            .unwrap(),
        "review_stale"
    );
    let price = terms("1.000000000000", "2.000000000000");
    assert_eq!(publish(price.clone()).await.unwrap(), "applied");
    let response = f
        .submit_model(&f.bearer, OTHER_MODEL, "api-new", 1000, 100)
        .send()
        .await
        .unwrap();
    f.verify_purchase(response, item, 1200, 1200, "1200").await;
    let access: Value = sqlx::query_scalar(
        "SELECT relay_hosted.change_catalog_model_access($1,$2,$3,1,false,NULL,NULL)",
    )
    .bind(ORIGIN)
    .bind(OWNER)
    .bind(OTHER_MODEL)
    .fetch_one(&owner.pool)
    .await
    .unwrap();
    assert_eq!(access["enabled"], false);
    assert_eq!(publish(price).await.unwrap(), "applied");
    assert_eq!(
        f.submit_model(&f.bearer, OTHER_MODEL, "api-disabled", 1000, 100)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(f.sends(), (1, 0));
}

pub(super) async fn assert_account_catalog(
    f: &Fixture,
    base: &str,
    reader: &Reader,
    terms: &Value,
) -> [Value; 2] {
    let landing = sqlx::query_scalar("SELECT relay_hosted.public_text_models($1)")
        .bind(&reader.origin)
        .fetch_one(&reader.pool)
        .await
        .unwrap();
    let catalogs = [landing, reader.catalog().await];
    for catalog in &catalogs {
        let row = published_account(catalog, "model");
        assert_eq!(row["protocol"], "responses");
        assert_eq!(&row["terms"], terms);
        for field in ["input", "output"] {
            assert_eq!(row["rates"][field], terms[field]);
        }
    }
    let api = f.key_catalog(base).await;
    let model = published_account(&api["data"], "id");
    assert_eq!(&model["context_tariff"]["usd_per_million"], terms);
    catalogs
}

fn published_account<'a>(rows: &'a Value, field: &str) -> &'a Value {
    let mut matches = rows
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row[field] == OTHER_MODEL);
    let model = matches.next().expect("account model not published");
    assert!(matches.next().is_none(), "duplicate account model");
    model
}

pub(super) async fn assert_account_sales(
    f: &Fixture,
    reader: &Reader,
    debit: i64,
    entries: i64,
) -> Value {
    payment::assert_wallet(&f.admin, f.space, CREDIT - debit, entries).await;
    let report = reader.model_usage(OTHER_MODEL, f.key).await;
    let keys = reader.keys(None, None).await;
    let owner = economics(f, &reader.pool).await;
    let amount = debit.to_string();
    assert_eq!(report["totals"]["spend_micro_usd"], amount);
    assert_eq!(keys[0]["id"], json!(f.key));
    assert_eq!(keys[0]["month_charged_micro_usd"], amount);
    assert_eq!(keys[0]["month_reserved_micro_usd"], "0");
    assert_eq!(owner["debits"], amount);
    assert_eq!(owner["accounted_margin"], amount);
    assert_eq!(owner["purchase"], "0");
    assert_eq!(owner["outstanding"], "0");
    assert_eq!(owner["unpriced"], false);
    report
}

async fn change(f: &Fixture, owner: &PgPool, item: Uuid, action: &str, data: Value) -> String {
    let revision: i64 =
        sqlx::query_scalar("SELECT revision FROM relay_hosted.text_model_rules WHERE id=$1")
            .bind(item)
            .fetch_one(&f.admin)
            .await
            .unwrap();
    sqlx::query_scalar("SELECT relay_hosted.change_catalog_price($1,$2,$3,$4,$5,$6,$7)")
        .bind(ORIGIN)
        .bind(OWNER)
        .bind(item)
        .bind(Uuid::new_v4())
        .bind(revision)
        .bind(action)
        .bind(data)
        .fetch_one(owner)
        .await
        .unwrap()
}

pub(super) async fn economics(f: &Fixture, owner: &PgPool) -> Value {
    sqlx::query_scalar(
        "SELECT relay_hosted.owner_economics($1,$2,date_trunc('month',now() AT TIME ZONE 'UTC')::date)",
    )
    .bind(&f.origin)
    .bind(OWNER)
    .fetch_one(owner)
    .await
    .unwrap()
}

async fn assert_economics(
    f: &Fixture,
    owner: &PgPool,
    amount: &str,
    purchase: &str,
    expense: &str,
    margin: &str,
) {
    let view = economics(f, owner).await;
    assert_eq!(view["debits"], amount);
    assert_eq!(view["purchase"], purchase);
    assert_eq!(view["subscriptions"], expense);
    assert_eq!(view["accounted_margin"], margin);
    assert_eq!(view["outstanding"], "0");
    assert_eq!(view["unpriced"], false);
    let breakdown = view["breakdown"].as_array().unwrap();
    assert_eq!(breakdown.len(), 3);
    for row in breakdown {
        assert_eq!(row["revenue"], amount);
        assert_eq!(row["purchase"], purchase);
        assert_eq!(row["missing"], "0");
        match row["kind"].as_str().unwrap() {
            "source" => assert_eq!(row["key"], json!(f.a.id)),
            "model" => assert_eq!(row["key"], MODEL),
            "day" => assert_eq!(row["key"].as_str().unwrap().len(), 10),
            _ => panic!("unknown economic dimension"),
        }
    }
    assert_eq!(view["expenses"][0]["amount"], expense);
    assert_eq!(view["expenses"][0]["entries"], "1");
    assert!(sqlx::query_scalar::<_, Option<Value>>(
        "SELECT relay_hosted.owner_economics($1,decode(repeat('fe',32),'hex'),date_trunc('month',now())::date)"
    ).bind(&f.origin).fetch_one(owner).await.unwrap().is_none());
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn api_price_can_start_now_without_an_intermediate_customer_notice() {
    let f = Fixture::new().await;
    owner_session(&f.admin).await;
    setup_reader(&f).await;
    let owner = Reader::new(&f, f.space, 80).await;
    let first = terms("6.000000000000", "3.000000000000");
    let next = terms("8.000000000000", "3.000000000000");
    for (item, price) in [(f.a.item, &first), (f.b.item, &next)] {
        assert_eq!(
            change(&f, &owner.pool, item, "purchase_save", price.clone()).await,
            "applied"
        );
    }
    assert_eq!(
        change(&f, &owner.pool, f.a.item, "supplier_use", first).await,
        "applied"
    );
    let revision: i64 =
        sqlx::query_scalar("SELECT revision FROM relay_hosted.text_model_rules WHERE id=$1")
            .bind(f.b.item)
            .fetch_one(&f.admin)
            .await
            .unwrap();
    let op = Uuid::new_v4();
    let choose = async |notify: bool| {
        sqlx::query_scalar::<_, String>(
            "SELECT relay_hosted.choose_catalog_price($1,$2,$3,$4,$5,$6,NULL,NULL,NULL,$7,'supplier_use')"
        ).bind(ORIGIN).bind(OWNER).bind(f.b.item).bind(op).bind(revision).bind(&next)
            .bind(notify).fetch_one(&owner.pool).await.unwrap()
    };
    assert_eq!(choose(false).await, "applied");
    assert_eq!(choose(false).await, "applied");
    assert_eq!(choose(true).await, "conflict");
    let notices: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM relay_hosted.service_notices WHERE publication_plan_id IS NOT NULL",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(notices, 0);
    let held = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(held.amount, 8300);
    assert_eq!(held.finish(&f.worker, "not_sent").await, "released");
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn selected_tariff_admits_only_affordable_routes_and_pins_both_revisions() {
    let f = Fixture::new().await;
    owner_session(&f.admin).await;
    setup_reader(&f).await;
    let owner = Reader::new(&f, f.space, 80).await;
    let a = terms("6.000000000000", "3.000000000000");
    let b = terms("8.000000000000", "3.000000000000");
    for (item, quote) in [(f.a.item, &a), (f.b.item, &b)] {
        assert_eq!(
            change(&f, &owner.pool, item, "purchase_save", quote.clone()).await,
            "applied"
        );
    }
    assert_eq!(
        change(
            &f,
            &owner.pool,
            f.a.item,
            "supplier_save",
            json!({
                "percent":null,"overrides":{"input":"5.999999999999"}
            })
        )
        .await,
        "below_cost"
    );
    assert_eq!(
        change(&f, &owner.pool, f.a.item, "supplier_use", a.clone()).await,
        "applied"
    );
    let held = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(held.amount, 6300);
    assert_eq!(held.quotes(&f.worker).await, [(f.a.item, 2, 6300)]);
    assert!(held.claim(&f, f.a.id, f.a.item, 2).await);

    assert_eq!(
        change(&f, &owner.pool, f.b.item, "supplier_use", b.clone()).await,
        "applied"
    );
    let scheduled: (Uuid, Value) = sqlx::query_as(
        "SELECT id,terms FROM relay_hosted.text_publication_plans WHERE resolution IS NULL",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(scheduled.1, b);
    sqlx::query(
        "UPDATE relay_hosted.text_publication_plans SET announced_at=now()-interval '25 hours',
        effective_at=now()-interval '1 second' WHERE id=$1",
    )
    .bind(scheduled.0)
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT relay_hosted.apply_model_publication($1,$2)")
            .bind(ORIGIN)
            .bind(scheduled.0)
            .fetch_one(&owner.pool)
            .await
            .unwrap(),
        "applied"
    );
    let next = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(next.amount, 8300);
    assert!(
        next.quotes(&f.worker)
            .await
            .iter()
            .any(|q| q.0 == f.b.item && q.2 == 8300)
    );
    assert_eq!(next.finish(&f.worker, "not_sent").await, "released");

    // The active supplier can be repriced while a reply is pending.
    assert_eq!(
        change(
            &f,
            &owner.pool,
            f.a.item,
            "purchase_save",
            terms("10.000000000000", "3.000000000000")
        )
        .await,
        "applied"
    );
    assert_eq!(held.finish(&f.worker, "completed").await, "settled");
    assert_eq!(
        held.attempt().reconcile(&f.worker, "deadline").await,
        "settled"
    );
    verify_receipt(&f.admin, held.id, f.a.item, 6300, 6300, "6300").await;
    let after = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(after.quotes(&f.worker).await, [(f.b.item, 2, 8300)]);
    assert_eq!(after.finish(&f.worker, "not_sent").await, "released");

    let impact: Value = sqlx::query_scalar("SELECT relay_hosted.owner_tariff_impact($1,$2,$3)")
        .bind(ORIGIN)
        .bind(OWNER)
        .bind(f.b.item)
        .fetch_one(&owner.pool)
        .await
        .unwrap();
    assert_eq!(impact["previous"], "6300");
    assert_eq!(impact["proposed"], "8300");
    assert_eq!(impact["purchase"], "6300");
    assert_eq!(impact["available"], 1);
    assert_eq!(impact["count"], 1);
    let op = Uuid::new_v4();
    let account = Uuid::new_v4();
    let record = async |id, known| {
        sqlx::query_scalar::<_, String>(
            "SELECT relay_hosted.record_subscription_expense($1,$2,$3,
             date_trunc('month',now() AT TIME ZONE 'UTC')::date,110,$4,$5)",
        )
        .bind(ORIGIN)
        .bind(OWNER)
        .bind(op)
        .bind(id)
        .bind(known)
        .fetch_one(&owner.pool)
        .await
        .unwrap()
    };
    assert_eq!(record(account, false).await, "invalid");
    assert_eq!(record(account, true).await, "recorded");
    // A lost response may be retried after a move; never charge it twice.
    assert_eq!(record(account, false).await, "recorded");
    assert_eq!(record(Uuid::new_v4(), true).await, "conflict");
    assert_economics(&f, &owner.pool, "6300", "6300", "110", "-110").await;
    assert_eq!(
        change(
            &f,
            &owner.pool,
            f.b.item,
            "purchase_save",
            terms("11.000000000000", "3.000000000000")
        )
        .await,
        "applied"
    );
    assert!(!f.listed().await);
    let rules: Value = sqlx::query_scalar("SELECT relay_hosted.owner_text_rules($1,$2)")
        .bind(ORIGIN)
        .bind(OWNER)
        .fetch_one(&owner.pool)
        .await
        .unwrap();
    for item in [f.a.item, f.b.item] {
        let rule = rules
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == json!(item))
            .unwrap();
        assert!(rule["effective_terms"].is_null());
        assert_eq!(rule["supplier_price"]["blocked_by_cost"], true);
    }
    let inbox = async || {
        sqlx::query_scalar::<_, Value>("SELECT relay_hosted.owner_inbox_notices($1,$2)")
            .bind(ORIGIN)
            .bind(OWNER)
            .fetch_one(&owner.pool)
            .await
            .unwrap()
    };
    let mark = async |ids: Vec<Uuid>| {
        sqlx::query_scalar::<_, String>("SELECT relay_hosted.read_owner_inbox_notices($1,$2,$3)")
            .bind(ORIGIN)
            .bind(OWNER)
            .bind(ids)
            .fetch_one(&owner.pool)
            .await
            .unwrap()
    };
    let feed = inbox().await;
    let notices = feed["items"].as_array().unwrap();
    assert_eq!(notices.len(), 2);
    let ids: Vec<_> = notices
        .iter()
        .map(|n| {
            assert_eq!(n["supplier_cost"]["model"], MODEL);
            assert_eq!(n["read"], false);
            serde_json::from_value::<Uuid>(n["id"].clone()).unwrap()
        })
        .collect();
    assert_eq!(mark(vec![ids[0], Uuid::new_v4()]).await, "missing");
    assert_eq!(inbox().await, feed);
    assert_eq!(mark(ids).await, "applied");
    assert!(
        inbox().await["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|n| n["read"] == true)
    );
    assert!(
        sqlx::query_scalar::<_, Option<Value>>(
            "SELECT relay_hosted.owner_inbox_notices($1,decode(repeat('fe',32),'hex'))",
        )
        .bind(ORIGIN)
        .fetch_one(&owner.pool)
        .await
        .unwrap()
        .is_none()
    );
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn optional_probes_skip_fresh_traffic_back_off_recover_and_charge_only_the_supplier() {
    let f = Fixture::new().await;
    owner_session(&f.admin).await;
    setup_reader(&f).await;
    let owner = Reader::new(&f, f.space, 80).await;
    let qualifier = text_stream_fixture::qualifier(&f).await;
    let take = async || {
        sqlx::query_scalar::<_, Option<Value>>("SELECT relay_hosted.take_source_probe($1)")
            .bind(ORIGIN)
            .fetch_one(&qualifier)
            .await
            .unwrap()
    };
    let configure = async |rev: i64, seconds: Option<i32>| {
        sqlx::query_scalar::<_, String>("SELECT relay_hosted.save_source_probe($1,$2,$3,$4,$5)")
            .bind(ORIGIN)
            .bind(OWNER)
            .bind(f.a.id)
            .bind(rev)
            .bind(seconds)
            .fetch_one(&owner.pool)
            .await
            .unwrap()
    };
    let expire = async || {
        sqlx::query("UPDATE relay_hosted.source_probe_jobs SET due_at=now()-interval '1 second' WHERE item=$1")
            .bind(f.a.item).execute(&f.admin).await.unwrap();
    };
    let success = async || {
        let request = Held::reserve(&f, f.key, &f.bearer).await;
        assert!(request.claim(&f, f.a.id, f.a.item, 1).await);
        assert_eq!(request.finish(&f.worker, "completed").await, "settled");
    };
    assert!(take().await.is_none());
    success().await;
    assert_eq!(configure(0, Some(59)).await, "invalid");
    assert_eq!(configure(0, Some(300)).await, "saved");
    assert!(take().await.is_none());
    expire().await;
    success().await;
    assert!(take().await.is_none());
    let delays: Vec<i64> = sqlx::query_scalar(
        "SELECT relay_hosted.source_probe_retry_seconds(n,0) FROM generate_series(1,9) n ORDER BY n",
    ).fetch_all(&f.admin).await.unwrap();
    for (delay, min) in delays
        .into_iter()
        .zip([60, 300, 600, 1200, 1800, 3600, 21600, 86400, 86400])
    {
        assert!((min..min + 60).contains(&delay));
    }
    for healthy in [false, true] {
        expire().await;
        let job = take().await.unwrap();
        assert_eq!(job["source"], json!(f.a.id));
        assert_eq!(job["model"], MODEL);
        assert!(take().await.is_none());
        let lease: Uuid = serde_json::from_value(job["lease"].clone()).unwrap();
        let claim = async || {
            sqlx::query_scalar::<_, bool>("SELECT relay_hosted.claim_source_probe($1,$2,100,8)")
                .bind(ORIGIN)
                .bind(lease)
                .fetch_one(&qualifier)
                .await
                .unwrap()
        };
        assert!(claim().await);
        assert!(!claim().await);
        let finish = async || {
            sqlx::query_scalar::<_, bool>(
                "SELECT relay_hosted.finish_source_probe($1,$2,$3,900,10,0,2,NULL)",
            )
            .bind(ORIGIN)
            .bind(lease)
            .bind(healthy)
            .fetch_one(&qualifier)
            .await
            .unwrap()
        };
        assert!(finish().await);
        assert!(!finish().await);
        let (failures, delay): (i32, i64) = sqlx::query_as(
            "SELECT failures,extract(epoch FROM due_at-now())::bigint FROM relay_hosted.source_probe_jobs WHERE item=$1",
        ).bind(f.a.item).fetch_one(&f.admin).await.unwrap();
        assert_eq!(failures, i32::from(!healthy));
        assert!((delay - if healthy { 300 } else { 900 }).abs() <= 5);
        let request = Held::reserve(&f, f.key, &f.bearer).await;
        let quotes = request.quotes(&f.worker).await;
        assert_eq!(quotes.iter().any(|q| q.0 == f.a.item), healthy);
        assert!(quotes.iter().any(|q| q.0 == f.b.item));
        assert_eq!(request.finish(&f.worker, "not_sent").await, "released");
        assert!(take().await.is_none());
    }
    let view = economics(&f, &owner.pool).await;
    assert_eq!(view["debits"], "7000");
    assert_eq!(view["purchase"], "4652");
    assert_eq!(view["outstanding"], "0");
    assert_eq!(view["unpriced"], false);
    for row in view["breakdown"].as_array().unwrap() {
        assert_eq!(row["probes"], "52");
        assert_eq!(row["purchase"], "4652");
    }
    assert_eq!(configure(1, None).await, "saved");
    expire().await;
    assert!(take().await.is_none());
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn key_discovery_refreshes_customer_price_bands_and_cache_windows_without_a_send() {
    let f = Fixture::setup_with_input_bound(ORIGIN, false, 300_000).await;
    let before = f.discover_with_key().await.detected_model_prices[MODEL];
    assert_eq!(before.input_micro_usd_per_million, 3_000_000);
    assert_eq!(before.above_272k.standard.input, None);
    assert_eq!(before.cache_write_30m_micro_usd_per_million, None);
    let bands = json!([{"after":272000,"rates":{
        "input":"6.000000000000","short":"0.000000000000","long":"19.000000000000"
    }}]);
    let mut tx = f.admin.begin().await.unwrap();
    let offer: Uuid = sqlx::query_scalar(
        "INSERT INTO relay_hosted.text_offers(id,inventory_id,scope_id,source_id,provider_revision,base_url,model,revision,
            max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,input_rate,cached_rate,output_rate,close_after_s,context_bands)
         SELECT gen_random_uuid(),inventory_id,scope_id,source_id,provider_revision,base_url,model,revision+1,
            max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,4,.40,5,close_after_s,$2
         FROM relay_hosted.text_offers WHERE id=$1 RETURNING id",
    ).bind(f.offer).bind(bands).fetch_one(&mut *tx).await.unwrap();
    sqlx::query(
        "INSERT INTO relay_hosted.text_cache_sale_rates(offer_id,short_rate,long_rate,default_responses_write)
         VALUES($1,4,8,false)",
    ).bind(offer).execute(&mut *tx).await.unwrap();
    sqlx::query("UPDATE relay_hosted.text_model_rules SET last_offer=$1 WHERE id=$2")
        .bind(offer)
        .bind(f.a.item)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let price = f.discover_with_key().await.detected_model_prices[MODEL];
    assert_eq!(price.input_micro_usd_per_million, 4_000_000);
    assert_eq!(price.cache_write_30m_micro_usd_per_million, Some(4_000_000));
    assert_eq!(price.cache_write_12h_micro_usd_per_million, Some(8_000_000));
    assert_eq!(price.above_272k.standard.input, Some(6_000_000));
    assert_eq!(price.above_272k.standard.cache_write_30m, Some(0));
    assert_eq!(price.above_272k.standard.cache_write_12h, Some(19_000_000));
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn flat_and_banded_quotes_match_live_bounds_and_the_locked_purchase() {
    let f = Fixture::new().await;
    // The most expensive possible input for B is 800, not 1,000. Its flat
    // projection would quote 2,400; its actual charge at 1,000 is 1,300.
    let updated = sqlx::query(
        "WITH rate AS (
            INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate,context_bands)
            VALUES($1,2,2,.25,4,$2) RETURNING item,revision
         ) UPDATE relay_hosted.text_model_rules SET purchase_revision=rate.revision FROM rate WHERE id=rate.item",
    )
    .bind(f.b.item)
    .bind(json!([{"after":800,"rates":{"input":"1","output":"3"}}]))
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(updated.rows_affected(), 1);
    for (source, bound, actual) in [(&f.a, 2300, "2300"), (&f.b, 2000, "1300")] {
        let hold = Held::reserve(&f, f.key, &f.bearer).await;
        let quotes = hold.quotes(&f.worker).await;
        let live: Vec<(Uuid, i64, i64)> = sqlx::query_as(
            "SELECT b.id,b.rate_revision,relay_hosted.text_request_purchase_bound(b,r,statement_timestamp())
             FROM relay_hosted.text_requests r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
             CROSS JOIN LATERAL relay_hosted.text_offer_supply(o) b WHERE r.id=$1 ORDER BY b.id",
        )
        .bind(hold.id)
        .fetch_all(&f.admin)
        .await
        .unwrap();
        assert_eq!(quotes, live);
        assert_eq!(quotes.len(), 2);
        assert!(quotes.contains(&(f.a.item, 1, 2300)));
        assert!(quotes.contains(&(f.b.item, 2, 2000)));
        let revision = quotes.iter().find(|q| q.0 == source.item).unwrap().1;
        assert!(hold.claim(&f, source.id, source.item, revision).await);
        assert_eq!(hold.finish(&f.worker, "completed").await, "settled");
        verify_receipt(&f.admin, hold.id, source.item, 3500, bound, actual).await;
    }
    payment::assert_wallet(&f.admin, f.space, CREDIT - 7000, 5).await;
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn flat_http_bound_requires_the_pinned_tariff_and_transport() {
    let f = Fixture::new().await;
    // Vary the projection only. Neither an optimistic rate nor a nonexistent
    // revision can replace the purchase evidence recorded by the owner.
    let bound = async |patch: Value, output: i32, policy: i16, features: Option<i16>| {
        sqlx::query_scalar::<_, Option<i64>>(
            "SELECT relay_hosted.text_transport_purchase_bound(
                jsonb_populate_record(b,$2),$3,false,1000,$4,$5,$6,statement_timestamp())
             FROM relay_hosted.text_supply_binding b WHERE b.id=$1",
        )
        .bind(f.a.item)
        .bind(patch)
        .bind(f.space)
        .bind(output)
        .bind(policy)
        .bind(features)
        .fetch_one(&f.admin)
        .await
        .unwrap()
    };
    let cheaper = json!({"input_rate":0,"cached_rate":0,"output_rate":0});
    assert_eq!(bound(json!({}), 100, 0, None).await, Some(2300));
    assert_eq!(bound(cheaper, 100, 0, None).await, Some(2300));
    assert_eq!(bound(json!({"rate_revision":99}), 100, 0, None).await, None);
    assert_eq!(bound(json!({}), 0, 0, None).await, None);
    assert_eq!(bound(json!({}), 100, 1, None).await, None);
    assert_eq!(bound(json!({}), 100, 0, Some(1)).await, None);
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn context_bound_and_valuation_use_exact_counts_and_independent_ttls() {
    let f = Fixture::new().await;
    let rates = json!({
        "input":"2.000000000000","cached":"0.000000000000","output":"5.000000000000",
        "short":"4.000000000000","long":"8.000000000000",
        "bands":[{"after":100,"rates":{"input":"1.000000000000","output":"7.000000000000",
            "short":"0.000000000000","long":"6.000000000000"}}]
    });
    for (count, bound, final_value) in [(100, 815_i64, "355"), (101, 815, "192")] {
        let cache = json!({"state":"unpriced","input_tokens":count,"ordinary_tokens":count-50,"cached_tokens":10,
            "by_ttl":{"5m":20,"1h":20}});
        let got: (i64, String) = sqlx::query_as(
            "SELECT relay_hosted.text_terms_bound($1,$2,3,3::smallint),
                relay_hosted.text_metered_value($1,NULL,NULL,3,$3,3::smallint,'messages',false)::text",
        ).bind(&rates).bind(count).bind(cache).fetch_one(&f.admin).await.unwrap();
        assert_eq!(got, (bound, final_value.into()));
    }
    assert!(sqlx::query_scalar::<_, Option<String>>(
        "SELECT relay_hosted.text_metered_value($1,NULL,NULL,3,NULL,0::smallint,'messages',true)::text",
    ).bind(&rates).fetch_one(&f.admin).await.unwrap().is_none());
}
