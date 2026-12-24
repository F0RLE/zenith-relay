use super::*;
use axum::routing::get;
use zenith_relay_hosted::qualification;

mod partners;

const SITE: &str = "https://localhost:1440";

struct QuotaRefresh<'a> {
    f: &'a Fixture,
    source: Uuid,
    qualifier: PgPool,
}

impl<'a> QuotaRefresh<'a> {
    async fn new(f: &'a Fixture, source: Uuid, endpoint: &str, plan: Option<&str>) -> Self {
        sqlx::query(
            "INSERT INTO relay_hosted.web_source_intakes(installation_id,operation_id,source_id,
                actor,label,endpoint,models,proxied,expires_at,committed_at,plan_connector)
             SELECT id,gen_random_uuid(),$1,owner_user_id,'Fixture',$2,
                ARRAY[]::text[],false,now()+interval '2 minutes',now(),$3 FROM relay_hosted.installations",
        ).bind(source).bind(endpoint).bind(plan).execute(&f.admin).await.unwrap();
        let qualifier = db::connect(&fixture_config(), &f._cluster.dsn("route_qualifier"))
            .await
            .unwrap();
        Self {
            f,
            source,
            qualifier,
        }
    }

    async fn include(&self) {
        sqlx::query(
            "INSERT INTO relay_hosted.source_grant_capacity
                (installation_id,connection_id,capacity_tag,included,plan_connector)
             SELECT installation_id,source_id,sha256(uuid_send(source_id)),true,plan_connector
             FROM relay_hosted.web_source_intakes WHERE source_id=$1",
        )
        .bind(self.source)
        .execute(&self.f.admin)
        .await
        .unwrap();
    }

    async fn claim(&self) -> Value {
        sqlx::query(
            "UPDATE relay_hosted.web_catalog_schedule SET next_at=now() WHERE source_id=$1",
        )
        .bind(self.source)
        .execute(&self.f.admin)
        .await
        .unwrap();
        sqlx::query_scalar::<_, Value>(
            "SELECT relay_hosted.take_web_catalog_refresh($1,ARRAY[$2]::uuid[])",
        )
        .bind(SITE)
        .bind(self.source)
        .fetch_one(&self.f.admin)
        .await
        .unwrap()
    }

    async fn finish(&self, job: Value, observation: Value) {
        self.finish_observation(job, json!({"subscription_quota":observation}))
            .await;
    }

    async fn finish_observation(&self, job: Value, observation: Value) {
        let lease = Uuid::parse_str(job["lease"].as_str().unwrap()).unwrap();
        let success: bool = sqlx::query_scalar(
            "SELECT relay_hosted.finish_web_catalog_refresh($1,$2,ARRAY['MiniMax-M4',$4],'{}'::jsonb,$3)",
        ).bind(SITE).bind(lease).bind(observation)
            .bind(MODEL).fetch_one(&self.qualifier).await.unwrap();
        assert!(success);
    }

    async fn record(&self, observation: Value) {
        self.finish(self.claim().await, observation).await;
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn subscription_observation_belongs_to_the_grant_and_never_becomes_a_wallet() {
    let f = Fixture::setup_at(SITE, false).await;
    owner_session(&f.admin).await;
    setup_reader(&f).await;
    let reader = Reader::new(&f, f.space, 78).await;
    let source = f.a.id;
    let refresh =
        QuotaRefresh::new(&f, source, "https://api.kimi.ai/coding/v1/messages", None).await;
    let inventory = |tag: Vec<u8>| {
        sqlx::query_scalar::<_, Option<Value>>(
            "SELECT relay_hosted.owner_source_model_observation($1,$2,$3,'')",
        )
        .bind(SITE)
        .bind(tag)
        .bind(source)
        .fetch_one(&reader.pool)
    };
    let stamp = zenith_relay_core::unix_time_ms();
    let until = stamp + 120_000;
    let counter = json!({"observedAtMs":stamp,"windows":[{
        "unit":"credits","model":null,"periodSeconds":18000,"resetAtMs":until,
        "limit":100,"remaining":0,"attribution":{
            "period":"rolling","origin":"subscription_usage","funding":"included"
        }
    }]});
    refresh.record(counter.clone()).await;
    assert!(
        inventory(OWNER.to_vec())
            .await
            .unwrap()
            .unwrap()
            .get("subscription_quota")
            .is_none()
    );
    refresh.include().await;
    let mut invalid = counter.clone();
    invalid["windows"][0]["private"] = "never retained".into();
    refresh.record(invalid).await;
    assert!(
        inventory(OWNER.to_vec())
            .await
            .unwrap()
            .unwrap()
            .get("subscription_quota")
            .is_none()
    );
    refresh.record(counter.clone()).await;
    let saved = inventory(OWNER.to_vec()).await.unwrap().unwrap();
    let mut visible = counter.clone();
    visible["windows"][0]
        .as_object_mut()
        .unwrap()
        .remove("model");
    assert_eq!(saved["subscription_quota"], visible);
    assert!(saved.get("provider_balance").is_none());
    assert!(inventory(reader.tag.to_vec()).await.unwrap().is_none());
    let (blocked, near): (i64, bool) = sqlx::query_as(
        "SELECT q.blocked_until_ms,s.next_at<now()+interval '3 minutes'
         FROM relay_hosted.source_grant_quota q JOIN relay_hosted.web_catalog_schedule s
          ON (q.installation_id,q.connection_id)=(s.installation_id,s.source_id)
         WHERE q.connection_id=$1",
    )
    .bind(source)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(blocked, until as i64);
    assert!(near);
    let job = refresh.claim().await;
    assert_eq!(job["previous_quota"], counter);
    refresh.finish(job, Value::Null).await;
    let (scheduled, positive): (bool, Option<i64>) = sqlx::query_as(
        "SELECT s.next_at BETWEEN now()+interval '45 seconds' AND now()+interval '3 minutes',
                q.positive_until_ms FROM relay_hosted.source_grant_quota q
         JOIN relay_hosted.web_catalog_schedule s ON (s.installation_id,s.source_id)=(q.installation_id,q.connection_id)
         WHERE q.connection_id=$1",
    ).bind(source).fetch_one(&f.admin).await.unwrap();
    assert!(scheduled);
    assert_eq!(positive, None);
    assert_eq!(refresh.claim().await["previous_quota"], counter);
    sqlx::query("UPDATE relay_hosted.source_grant_quota SET provider_revision=provider_revision+1 WHERE connection_id=$1")
        .bind(source).execute(&f.admin).await.unwrap();
    assert!(
        inventory(OWNER.to_vec())
            .await
            .unwrap()
            .unwrap()
            .get("subscription_quota")
            .is_none()
    );
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn kimi_managed_windows_have_closed_scopes_and_reset_deadlines() {
    let f = Fixture::setup_at(SITE, false).await;
    owner_session(&f.admin).await;
    for (endpoint, plan) in [
        ("https://api.kimi.ai/coding/v1/messages", None),
        ("https://api.kimi.com/coding/v1", Some("kimi_code")),
    ] {
        let source = Uuid::new_v4();
        f.vault
            .put(source, Purpose::Provider, 0, b"fixture-supplier")
            .await
            .unwrap();
        let refresh = QuotaRefresh::new(&f, source, endpoint, plan).await;
        refresh.include().await;
        let stamp = zenith_relay_core::unix_time_ms() - 1000;
        let usage = json!({"observedAtMs":stamp,"windows":[
            {"unit":"basis_points","periodSeconds":18000,"resetAtMs":stamp+120_000,
             "limit":10000,"remaining":7000,"attribution":{
                 "period":"rolling","origin":"subscription_usage","funding":"included"}},
            {"unit":"basis_points","periodSeconds":604800,"resetAtMs":stamp+300_000,
             "limit":10000,"remaining":500,"attribution":{
                 "period":"fixed","origin":"subscription_usage","funding":"included"}},
            {"unit":"basis_points","periodSeconds":null,"resetAtMs":stamp+600_000,
             "limit":10000,"remaining":0,"attribution":{
                 "bucket":"month-total","period":"fixed","origin":"subscription_usage","funding":"included"}}
        ]});
        refresh.record(usage.clone()).await;
        for (field, value) in [
            ("/windows/0/limit", json!(12000)),
            ("/windows/1/periodSeconds", json!(60)),
            ("/windows/2/attribution/bucket", json!("month-code")),
            ("/windows/2/resetAtMs", Value::Null),
            ("/windows/2/attribution/funding", json!("paid_credits")),
        ] {
            let mut invalid = usage.clone();
            invalid["observedAtMs"] = (stamp + 1).into();
            *invalid.pointer_mut(field).unwrap() = value;
            refresh.record(invalid).await;
        }
        let mut invalid = usage.clone();
        invalid["observedAtMs"] = (stamp + 2).into();
        invalid["windows"][2]["attribution"]["confirmedExhaustion"] = true.into();
        refresh.record(invalid).await;
        let job = refresh.claim().await;
        assert_eq!(job["previous_quota"], usage);
        let blocked: i64 = sqlx::query_scalar(
            "SELECT blocked_until_ms FROM relay_hosted.source_grant_quota WHERE connection_id=$1",
        )
        .bind(source)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert_eq!(blocked, (stamp + 600_000) as i64);
        refresh.finish(job, Value::Null).await;
    }
    assert_eq!(f.sends(), (0, 0));
}

fn minimax_counter(stamp: u64, weekly: u64, interval: u64) -> Value {
    json!({"observedAtMs":stamp,"windows":[
        {"unit":"basis_points","limit":10000,"remaining":weekly,"periodSeconds":604800,
         "resetAtMs":stamp+300_000,"attribution":{"origin":"plan_remains","funding":"included",
         "bucket":"weekly","period":"fixed"}},
        {"unit":"basis_points","limit":10000,"remaining":interval,"periodSeconds":18000,
         "model":MODEL,"resetAtMs":stamp+120_000,"attribution":{"origin":"plan_remains",
         "funding":"included","bucket":"interval","period":"fixed","group":"minimax-interval"}}
    ]})
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn plan_quotes_and_locked_claims_apply_the_same_scoped_quota() {
    const ENDPOINT: &str = "https://api.minimax.io/v1";
    const WEEKLY: &str = "MiniMax-M4";
    let f = Fixture::setup_at(SITE, false).await;
    owner_session(&f.admin).await;
    // Exercise the SQL boundaries only; HTTPS and credential binding are
    // covered by the vault tests. Leave both metered fixture sources present.
    let source = Uuid::new_v4();
    f.vault
        .put(source, Purpose::Provider, 0, b"fixture-supplier")
        .await
        .unwrap();
    let refresh = QuotaRefresh::new(&f, source, ENDPOINT, Some("minimax_plan")).await;
    refresh.include().await;
    let scoped = Uuid::new_v4();
    let weekly = Uuid::new_v4();
    for (item, model) in [(scoped, MODEL), (weekly, WEEKLY)] {
        text_fixture_store::stock_native(
            &f.admin,
            f.scope,
            (source, ENDPOINT, "responses"),
            item,
            model,
            (1000, 1000),
            ["0"; 3],
        )
        .await;
    }
    publish(&f.admin, weekly, 1, None).await;
    let stamp = zenith_relay_core::unix_time_ms() - 1000;
    let initial = minimax_counter(stamp, 5000, 0);
    refresh.record(initial.clone()).await;
    for (path, invalid) in [
        ("/windows/1/model", json!("unlisted")),
        ("/windows/1/model", json!("MiniMax-M4-Highspeed")),
        ("/windows/1/resetAtMs", json!(stamp)),
        ("/windows/1/attribution/group", json!("unrecognized")),
        ("/windows/0/attribution/funding", json!("paid_credits")),
        ("/windows/0/remaining", json!(10001)),
        ("/observedAtMs", json!(stamp - 1)),
    ] {
        let mut counter = minimax_counter(stamp + 1, 9000, 9000);
        *counter.pointer_mut(path).unwrap() = invalid;
        refresh.record(counter).await;
    }
    let job = refresh.claim().await;
    assert_eq!(job["previous_quota"], initial);
    refresh.finish(job, Value::Null).await;
    let a = Held::reserve(&f, f.key, &f.bearer).await;
    let b = Held::reserve_model(&f, f.key, &f.bearer, WEEKLY).await;
    assert!(a.quotes(&f.worker).await.is_empty());
    assert!(!a.claim(&f, source, scoped, 1).await);
    assert_eq!(b.quotes(&f.worker).await, [(weekly, 1, 0)]);
    // A weekly exhaustion arriving between quote and claim fences both.
    let exhausted = minimax_counter(stamp + 2, 0, 4000);
    refresh.record(exhausted.clone()).await;
    assert!(a.quotes(&f.worker).await.is_empty());
    assert!(!b.claim(&f, source, weekly, 1).await);
    // A partial refresh from Core retains the earlier block and its deadline.
    let mut partial = exhausted;
    partial["observedAtMs"] = json!(stamp + 3);
    partial["windows"][0]["retainedAtMs"] = json!(stamp + 2);
    refresh.record(partial.clone()).await;
    assert!(b.quotes(&f.worker).await.is_empty());
    // After an explicit refill, only the scoped counter is observed again.
    // No other model can inherit its evidence.
    refresh.record(minimax_counter(stamp + 4, 3000, 4000)).await;
    assert_eq!(b.quotes(&f.worker).await, [(weekly, 1, 0)]);
    partial["observedAtMs"] = json!(stamp + 5);
    partial["windows"].as_array_mut().unwrap().remove(0);
    refresh.record(partial).await;
    assert_eq!(a.quotes(&f.worker).await, [(scoped, 1, 0)]);
    assert!(a.claim(&f, source, scoped, 1).await);
    assert_eq!(a.finish(&f.worker, "completed").await, "settled");
    assert!(b.claim(&f, source, weekly, 1).await);
    assert_eq!(b.finish(&f.worker, "completed").await, "settled");
    f.vault.revoke(source, Purpose::Provider, 1).await.unwrap();
    for (held, expected) in [(&a, "key_plan_remains"), (&b, "subscription_key")] {
        let evidence: String = sqlx::query_scalar(
            "SELECT included_evidence::text FROM relay_hosted.text_purchase_attempts WHERE attempt_id=$1",
        ).bind(held.attempt).fetch_one(&f.admin).await.unwrap();
        assert_eq!(evidence, expected);
    }
    assert_eq!(f.sends(), (0, 0));
}

// Stop after one completed lease. Each call starts a new watcher, just as
// restarting the qualifier between reads should do.
async fn refresh(f: &Fixture, source: Uuid, success: bool) {
    let pool = db::connect(&fixture_config(), &f._cluster.dsn("route_qualifier"))
        .await
        .unwrap();
    sqlx::query(
        "UPDATE relay_hosted.web_catalog_schedule SET next_at=now()-interval '1 minute',
         claimed_at=now()-interval '1 minute' WHERE source_id=$1",
    )
    .bind(source)
    .execute(&f.admin)
    .await
    .unwrap();
    let policy = OutboundPolicy::default();
    let ids = [source];
    let completed = async {
        loop {
            let result: Option<bool> = sqlx::query_scalar(
                "SELECT failed_at IS NULL FROM relay_hosted.web_catalog_schedule
                 WHERE source_id=$1 AND lease_id IS NULL AND next_at>now()",
            )
            .bind(source)
            .fetch_optional(&f.admin)
            .await
            .unwrap();
            if let Some(result) = result {
                assert_eq!(result, success);
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    };
    tokio::select! {
        result = qualification::watch_with_balances(&pool, SITE, &f.vault, &policy, &ids, true) => {
            result.unwrap();
            unreachable!("watch unexpectedly stopped")
        },
        result = tokio::time::timeout(Duration::from_secs(15), completed) => result.unwrap(),
    }
    pool.close().await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn qualified_catalog_read_is_private_revision_bound_and_never_publishes() {
    let f = Fixture::setup_at(SITE, false).await;
    owner_session(&f.admin).await;
    setup_reader(&f).await;
    let reader = Reader::new(&f, f.space, 75).await;
    let id = Uuid::new_v4();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let app = Router::new().route(
        "/v1/models",
        get(move |headers: HeaderMap| {
            let request = count.fetch_add(1, SeqCst);
            async move {
                assert!(headers["authorization"] == "Bearer fixture-catalog-private");
                let mut row = json!({
                    "id":"Vendor/Model","supported_endpoint_types":["chat_completions"],
                    "context_length":128000,"max_output_tokens":4096,
                    "inputMicroUsdPerMillion":5, "outputMicroUsdPerMillion":7,
                    "cachedInputMicroUsdPerMillion":0, "cacheWrite30mMicroUsdPerMillion":12,
                    "above128k":{"inclusive":true,"standard":{"input":10}},
                    "raw":"fixture-catalog-private"
                });
                match request {
                    0 => {}
                    1 => return Json(json!({"data":[row,{"id":false}]})),
                    2 => row["inputMicroUsdPerMillion"] = 13.into(),
                    3 => row = json!({"id":"Vendor/Model"}),
                    _ => return Json(json!({"data":[]})),
                }
                Json(json!({"data":[row,{"id":"vendor/model","max_input_tokens":2025}]}))
            }
        }),
    );
    let listener = Listener::start(app).await;
    let endpoint = format!("{}/v1", listener.url);
    f.vault
        .put(id, Purpose::Provider, 0, b"fixture-catalog-private")
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO relay_hosted.web_source_intakes(installation_id,operation_id,source_id,
            actor,label,endpoint,models,proxied,expires_at,committed_at)
         SELECT id,gen_random_uuid(),$1,owner_user_id,'Catalog test',$2,
            ARRAY[]::text[],false,now()+interval '2 minutes',now() FROM relay_hosted.installations",
    )
    .bind(id)
    .bind(&endpoint)
    .execute(&f.admin)
    .await
    .unwrap();
    let read = |tag: &[u8], model: &'static str| {
        sqlx::query_scalar::<_, Option<Value>>(
            "SELECT relay_hosted.owner_source_model_observation($1,$2,$3,$4)",
        )
        .bind(SITE)
        .bind(tag.to_vec())
        .bind(id)
        .bind(model)
        .fetch_one(&reader.pool)
    };
    let current = || read(OWNER, "Vendor/Model");
    let revision = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT revision FROM relay_hosted.web_source_catalogs WHERE source_id=$1",
        )
        .bind(id)
        .fetch_one(&f.admin)
    };
    refresh(&f, id, true).await;
    assert!(read(&reader.tag, "Vendor/Model").await.unwrap().is_none());
    assert_eq!(
        read(OWNER, "Vendor/model").await.unwrap().unwrap(),
        json!({})
    );
    let initial = current().await.unwrap().unwrap();
    assert!(initial["observedAtMs"].as_u64().unwrap() < initial["expiresAtMs"].as_u64().unwrap());
    let details = &initial["details"];
    assert_eq!(details["price"]["input"], 5);
    assert_eq!(details["price"]["cacheRead"], 0);
    assert_eq!(details["price"]["cacheWrite30m"], 12);
    assert_eq!(details["price"]["above128k"]["inclusive"], true);
    let chat = &details["endpoints"]["chat_completions"];
    assert_eq!(chat["status"], "declared");
    assert_eq!(chat["tokenLimits"]["output"], 4096);
    assert!(!initial.to_string().contains("fixture-catalog-private"));
    let lower = read(OWNER, "vendor/model").await.unwrap().unwrap();
    assert_eq!(
        lower["details"]["endpoints"]["responses"]["tokenLimits"]["input"],
        2025
    );
    assert!(lower["details"].get("price").is_none());

    for change in [
        "UPDATE relay_hosted.web_source_catalogs SET expires_at=now()-interval '1 second' WHERE source_id=$1",
        "UPDATE relay_hosted.connection_secret_slots SET revision=revision+1 WHERE connection_id=$1 AND purpose='provider'",
        "UPDATE relay_hosted.web_source_catalogs SET proxy_revision=proxy_revision+1 WHERE source_id=$1",
        "UPDATE relay_hosted.web_source_catalogs SET authorization_epoch=authorization_epoch+1 WHERE source_id=$1",
        "UPDATE relay_hosted.web_source_catalogs SET observed_endpoint='https://elsewhere.invalid/v1' WHERE source_id=$1",
    ] {
        let mut tx = f.admin.begin().await.unwrap();
        let updated = sqlx::query(change)
            .bind(id)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(updated.rows_affected(), 1);
        let hidden: Value = sqlx::query_scalar(
            "SELECT relay_hosted.owner_source_model_observation($1,$2,$3,'Vendor/Model')",
        )
        .bind(SITE)
        .bind(OWNER)
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(hidden, json!({}));
        tx.rollback().await.unwrap();
    }

    refresh(&f, id, false).await;
    assert_eq!(current().await.unwrap().unwrap(), initial);
    refresh(&f, id, true).await;
    assert_eq!(
        current().await.unwrap().unwrap()["details"]["price"]["input"],
        13
    );
    assert_eq!(revision().await.unwrap(), 1, "price is not model access");
    refresh(&f, id, true).await;
    assert_eq!(current().await.unwrap().unwrap()["details"], json!({}));
    assert_eq!(revision().await.unwrap(), 1);
    refresh(&f, id, true).await;
    assert_eq!(revision().await.unwrap(), 2);
    assert_eq!(current().await.unwrap().unwrap(), json!({}));
    assert_eq!(calls.load(SeqCst), 5);
    let public: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM relay_hosted.text_inventory WHERE source_id=$1)
          OR EXISTS (SELECT FROM relay_hosted.text_offers WHERE source_id=$1)",
    )
    .bind(id)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(!public);
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn owner_inventory_separates_large_catalogs_and_fences_optional_balances() {
    let f = Fixture::setup_at(SITE, false).await;
    owner_session(&f.admin).await;
    setup_reader(&f).await;
    let reader = Reader::new(&f, f.space, 79).await;
    let source = f.a.id;
    sqlx::query(
        "INSERT INTO relay_hosted.web_source_intakes(installation_id,operation_id,source_id,
            actor,label,endpoint,models,proxied,expires_at,committed_at)
         SELECT id,gen_random_uuid(),$1,owner_user_id,'Large source','https://openrouter.ai/api/v1',
            ARRAY[]::text[],false,now()+interval '2 minutes',now() FROM relay_hosted.installations",
    )
    .bind(source)
    .execute(&f.admin)
    .await
    .unwrap();
    let published = || {
        sqlx::query_scalar::<_, Value>(
            "SELECT item FROM jsonb_array_elements(relay_hosted.owner_connections($1,$2,NULL,'api')->'items') item
             WHERE item->>'id'=$3",
        )
        .bind(SITE)
        .bind(OWNER)
        .bind(source.to_string())
        .fetch_one(&reader.pool)
    };
    let inventory = |tag: Vec<u8>| {
        sqlx::query_scalar::<_, Option<Value>>(
            "SELECT relay_hosted.owner_source_model_observation($1,$2,$3,'')",
        )
        .bind(SITE)
        .bind(tag)
        .bind(source)
        .fetch_one(&reader.pool)
    };
    let key = json!({"kind":"key_quota","currency":"USD","remaining_micros":"0",
        "spent_micros":"9223372036854775807","unlimited":false});
    for (count, incoming, accepted) in [
        (4096, key.clone(), true),
        (1, key.clone(), true),
        (2, key.clone(), true),
        (
            2,
            json!({"currency":"USD","kind":"wallet","unlimited":false,"remaining_micros":"42"}),
            false,
        ),
        (
            2,
            json!({"kind":"key_quota","currency":"USD","unlimited":true,"extra":"private"}),
            false,
        ),
        (
            2,
            json!({"kind":"key_quota","currency":"USD","unlimited":true,"remaining_micros":"0"}),
            false,
        ),
        (
            2,
            json!({"kind":"key_quota","currency":"USD","unlimited":false,"spent_micros":"invalid"}),
            false,
        ),
    ] {
        sqlx::query(
            "UPDATE relay_hosted.web_catalog_schedule SET next_at=now() WHERE source_id=$1",
        )
        .bind(source)
        .execute(&f.admin)
        .await
        .unwrap();
        let lease: Uuid = sqlx::query_scalar(
            "SELECT (relay_hosted.take_web_catalog_refresh($1,ARRAY[$2]::uuid[])->>'lease')::uuid",
        )
        .bind(SITE)
        .bind(source)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        let ids: Vec<_> = (0..count).map(|n| format!("vendor/m-{n:04}")).collect();
        let finish = || {
            sqlx::query_scalar::<_, bool>(
                "SELECT relay_hosted.finish_web_catalog_refresh($1,$2,$3,'{}'::jsonb,$4)",
            )
            .bind(SITE)
            .bind(lease)
            .bind(&ids)
            .bind(&incoming)
            .fetch_one(&f.admin)
        };
        assert!(finish().await.unwrap());
        assert!(!finish().await.unwrap());
        assert!(inventory(reader.tag.to_vec()).await.unwrap().is_none());
        let full = inventory(OWNER.to_vec()).await.unwrap().unwrap();
        assert_eq!(full["models"], json!(ids));
        assert_eq!(full.get("provider_balance"), accepted.then_some(&key));
        let row = published().await.unwrap();
        assert!(!row.to_string().contains("private"));
        if count != 2 {
            assert!(row.get("observed_catalog").is_none());
            assert_eq!(row["catalog_summary"]["model_count"], count);
            assert_eq!(row["catalog_summary"]["provider_balance"], key);
            if count == 1 {
                assert_eq!(full["changes"]["removed"].as_array().unwrap().len(), 4095);
            }
        } else {
            assert!(row.get("catalog_summary").is_none());
            assert_eq!(row["observed_catalog"]["models"], full["models"]);
            assert_eq!(
                row["observed_catalog"].get("provider_balance"),
                accepted.then_some(&key)
            );
        }
    }
    assert_eq!(f.sends(), (0, 0));
}
