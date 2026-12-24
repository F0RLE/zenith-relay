use super::{
    customer_reader::{Reader, setup_reader},
    model_publication_cases::rule,
    refund_race::{OWNER, owner_session},
    *,
};

async fn owner(f: &Fixture) -> Reader {
    setup_reader(f).await;
    owner_session(&f.admin).await;
    Reader::new(f, f.space, 87).await
}

async fn view(pool: &PgPool, item: Uuid, tag: &[u8], supply: bool) -> Option<Value> {
    sqlx::query_scalar(if supply {
        "SELECT relay_hosted.owner_text_supply($1,$2,$3)"
    } else {
        "SELECT relay_hosted.owner_text_tariff_templates($1,$2,$3)"
    })
    .bind(ORIGIN)
    .bind(tag)
    .bind(item)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn template(
    pool: &PgPool,
    item: Uuid,
    key: (&str, &str),
    revision: i64,
    rates: Value,
) -> String {
    sqlx::query_scalar("SELECT relay_hosted.change_text_tariff_template($1,$2,$3,$4,$5,$6,$7)")
        .bind(ORIGIN)
        .bind(OWNER)
        .bind(item)
        .bind(key.0)
        .bind(key.1)
        .bind(revision)
        .bind(rates)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn template_layers_resolve_per_component_and_never_edit_saved_or_published_terms() {
    let f = Fixture::new().await;
    let reader = owner(&f).await;
    let pool = &reader.pool;
    db::check_runtime(pool, ORIGIN).await.unwrap();
    sqlx::query(
        "INSERT INTO relay_hosted.reference_publishers(installation_id,model,publisher)
         SELECT id,$1,'fixture' FROM relay_hosted.installations",
    )
    .bind(MODEL)
    .execute(&f.admin)
    .await
    .unwrap();
    assert!(view(pool, f.a.item, &reader.tag, false).await.is_none());
    assert_eq!(
        view(pool, f.a.item, OWNER, false).await.unwrap()["resolved"],
        json!({})
    );
    let global = ("global", "");
    let publisher = ("publisher", "fixture");
    let model = ("model", MODEL);
    let variant_key = format!("responses:standard:{MODEL}");
    let variant = ("variant", variant_key.as_str());
    let base =
        json!({"input":"3.000000000000","cached":"1.000000000000","output":"7.000000000000"});
    for (key, data) in [
        (global, base.clone()),
        (
            publisher,
            json!({"input":"2.000000000000","output":"6.000000000000"}),
        ),
        (
            model,
            json!({"input":"1.000000000000","cached":"0.000000000000"}),
        ),
        (variant, json!({"output":"4.000000000000"})),
    ] {
        assert_eq!(template(pool, f.a.item, key, 0, data).await, "applied");
    }
    assert_eq!(
        template(pool, f.a.item, ("publisher", "Other"), 0, json!({})).await,
        "conflict"
    );
    assert_eq!(
        template(
            pool,
            f.a.item,
            variant,
            1,
            json!({"cache_write":"0.000000000000"})
        )
        .await,
        "invalid"
    );
    let resolved = view(pool, f.b.item, OWNER, false).await.unwrap()["resolved"].clone();
    assert_eq!(
        resolved,
        json!({"input":"1.000000000000","cached":"0.000000000000","output":"4.000000000000"})
    );
    assert_eq!(
        rule(
            pool,
            f.a.item,
            Uuid::new_v4(),
            0,
            "save",
            json!({"sale":resolved}),
            None
        )
        .await,
        "applied"
    );
    let (left, right) = tokio::join!(
        template(pool, f.a.item, model, 1, json!({})),
        template(pool, f.b.item, model, 1, json!({}))
    );
    assert!(matches!(
        (left.as_str(), right.as_str()),
        ("applied", "conflict") | ("conflict", "applied")
    ));
    let view = view(pool, f.a.item, OWNER, false).await.unwrap();
    assert_eq!(view["layers"][2]["revision"], "2");
    assert_eq!(
        view["resolved"],
        json!({"input":"2.000000000000","cached":"1.000000000000","output":"4.000000000000"})
    );
    let draft: Value = sqlx::query_scalar(
        "SELECT rates FROM relay_hosted.latest_text_sale_review WHERE scope_id=$1 AND model=$2",
    )
    .bind(f.scope)
    .bind(MODEL)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(draft, resolved);
    let hold = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!((hold.offer, hold.tariff, hold.amount), (f.offer, 1, 3500));
    assert_eq!(hold.finish(&f.worker, "not_sent").await, "released");
}

async fn policy(
    pool: &PgPool,
    f: &Fixture,
    op: Uuid,
    rev: i64,
    primary: &str,
    backup: &[Uuid],
) -> String {
    sqlx::query_scalar("SELECT relay_hosted.change_text_supply_policy($1,$2,$3,$4,$5,$6,$7)")
        .bind(ORIGIN)
        .bind(OWNER)
        .bind(f.a.item)
        .bind(op)
        .bind(rev)
        .bind(primary)
        .bind(backup)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn capacity(db: &PgPool, offer: Uuid, member: Uuid, stream: bool, state: &str) -> Uuid {
    sqlx::query_scalar(
        "WITH t AS (SELECT clock_timestamp() AS at)
         INSERT INTO relay_hosted.text_subscription_capacity(offer_id,member_id,observation_id,enabled,stream_qualified,
            qualified_until,checked_at,valid_until,exhausted_until)
         SELECT $1,$2,gen_random_uuid(),true,$3,at+interval '1 hour',
            CASE $4 WHEN 'exhausted' THEN at WHEN 'stale' THEN at-interval '10 minutes' END,
            CASE $4 WHEN 'exhausted' THEN at+interval '4 minutes' WHEN 'stale' THEN at-interval '9 minutes' END,
            CASE WHEN $4<>'unknown' THEN at+interval '1 hour' END FROM t
         ON CONFLICT(offer_id,member_id) DO UPDATE SET observation_id=excluded.observation_id,
            stream_qualified=excluded.stream_qualified,checked_at=excluded.checked_at,
            valid_until=excluded.valid_until,exhausted_until=excluded.exhausted_until
         RETURNING observation_id",
    ).bind(offer).bind(member).bind(stream).bind(state).fetch_one(db).await.unwrap()
}

async fn no_send(f: &Fixture, operation: &'static str, sends: (usize, usize)) {
    let response = f.submit(operation, 1000, 100).send().await.unwrap();
    assert_eq!(response.status(), 503, "{operation}");
    let id = request_id(&response);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        "relay_not_dispatched"
    );
    let result: (String, i64) = sqlx::query_as(
        "SELECT r.accounting,(SELECT count(*) FROM relay_hosted.text_purchase_attempts a WHERE a.attempt_id=r.attempt_id)
         FROM relay_hosted.text_requests r WHERE r.id=$1",
    ).bind(id).fetch_one(&f.admin).await.unwrap();
    assert_eq!(result, ("released".into(), 0), "{operation}");
    assert_eq!(f.sends(), sends, "{operation}");
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn paid_backup_requires_consent_complete_fresh_quota_safe_rates_and_purchase_headroom() {
    let f = Fixture::new().await;
    let reader = owner(&f).await;
    let pool = &reader.pool;
    let first = Uuid::new_v4();
    assert_eq!(
        policy(pool, &f, first, 0, "subscription", &[]).await,
        "subscription_unqualified"
    );
    let before_consent = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(before_consent.quotes(&f.worker).await.len(), 2);
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    capacity(&f.admin, f.offer, a, true, "exhausted").await;
    capacity(&f.admin, f.offer, b, false, "unknown").await;
    assert_eq!(
        policy(pool, &f, first, 0, "subscription", &[]).await,
        "applied"
    );
    assert_eq!(
        policy(pool, &f, first, 0, "subscription", &[]).await,
        "applied"
    );
    assert_eq!(policy(pool, &f, first, 0, "api", &[]).await, "conflict");
    assert!(before_consent.quotes(&f.worker).await.is_empty());
    assert!(!before_consent.claim(&f, f.a.id, f.a.item, 1).await);
    assert_eq!(
        before_consent.finish(&f.worker, "not_sent").await,
        "released"
    );
    no_send(&f, "backup-off", (0, 0)).await;

    let selected = [f.a.id, f.b.id];
    assert_eq!(
        policy(pool, &f, Uuid::new_v4(), 1, "subscription", &selected).await,
        "applied"
    );
    no_send(&f, "only-one-exhausted", (0, 0)).await;
    capacity(&f.admin, f.offer, b, false, "stale").await;
    no_send(&f, "stale-quota", (0, 0)).await;
    let b_obs = capacity(&f.admin, f.offer, b, false, "exhausted").await;
    no_send(&f, "no-operator-budget", (0, 0)).await;
    limit(&f.admin, f.a.id, Some(10_000)).await;
    limit(&f.admin, f.b.id, Some(10_000)).await;
    // Both suppliers raise a different component after consent. No affordable
    // supply remains, so discovery must stop before a wallet hold.
    sqlx::query(
        "WITH price AS (INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
            VALUES($1,2,2,.41,3),($2,2,1.1,.25,5.01) RETURNING item)
         UPDATE relay_hosted.text_model_rules r SET purchase_revision=2 FROM price WHERE r.id=price.item",
    )
    .bind(f.a.item).bind(f.b.item).execute(&f.admin).await.unwrap();
    assert!(!f.listed().await);
    assert_eq!(
        f.submit("cache-or-output-below-cost", 1000, 100)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(f.sends(), (0, 0));
    // A's cache rate must fit even when the current request reports no cache hit.
    sqlx::query(
        "WITH p AS (INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
            VALUES($1,3,2,.40,3) RETURNING item)
         UPDATE relay_hosted.text_model_rules SET purchase_revision=3 FROM p WHERE id=p.item",
    ).bind(f.a.item).execute(&f.admin).await.unwrap();
    limit(&f.admin, f.a.id, Some(4599)).await;
    let api = view(pool, f.a.item, OWNER, true).await.unwrap();
    assert_eq!(api["primary"], "subscription");
    assert!(
        api["api_sources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == json!(f.b.id) && row["below_cost"] == true)
    );
    assert!(view(pool, f.a.item, &reader.tag, true).await.is_none());

    let held = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(held.quotes(&f.worker).await, [(f.a.item, 3, 2300)]);
    // Recovery after a quote invalidates the pre-send permit.
    capacity(&f.admin, f.offer, a, true, "unknown").await;
    assert!(!held.claim(&f, f.a.id, f.a.item, 3).await);
    assert_eq!(held.finish(&f.worker, "not_sent").await, "released");
    let a_obs = capacity(&f.admin, f.offer, a, true, "exhausted").await;
    let response = f.submit("approved", 1000, 100).send().await.unwrap();
    let rid = request_id(&response);
    f.verify_purchase(response, f.a.item, 3500, 2300, "2300")
        .await;
    assert_eq!(f.sends(), (1, 0));
    let (rev, evidence): (i64, Value) = sqlx::query_as(
        "SELECT a.backup_policy_revision,a.backup_exhaustion FROM relay_hosted.text_purchase_attempts a
         JOIN relay_hosted.text_requests r USING(attempt_id) WHERE r.id=$1",
    ).bind(rid).fetch_one(&f.admin).await.unwrap();
    assert_eq!(rev, 2);
    assert_eq!(evidence.as_array().unwrap().len(), 2);
    for observation in [a_obs, b_obs] {
        assert!(
            evidence
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["observation"] == json!(observation))
        );
    }
    let owner =
        sqlx::query_scalar::<_, Value>("SELECT relay_hosted.owner_request_detail($1,$2,$3)")
            .bind(ORIGIN)
            .bind(OWNER)
            .bind(rid)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(owner["attempt"]["backup"]["policy_revision"], "2");
    let observations = owner["attempt"]["backup"]["observations"]
        .as_array()
        .unwrap();
    assert_eq!(observations.len(), 2);
    assert!(observations.contains(&json!(a_obs)) && observations.contains(&json!(b_obs)));
    assert!(owner["receipt"].get("attempt").is_none());
    let export: Value = sqlx::query_scalar(
        "SELECT relay_hosted.owner_request_export($1,$2,24,NULL,NULL,NULL,false)",
    )
    .bind(ORIGIN)
    .bind(OWNER)
    .fetch_one(pool)
    .await
    .unwrap();
    let claimed = export["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["receipt"]["request_id"] == json!(rid))
        .unwrap();
    assert_eq!(claimed["claimed_account"], false);
    assert_eq!(claimed["attempt"]["backup"], owner["attempt"]["backup"]);
    assert!(claimed["receipt"].get("claimed_account").is_none());
    assert!(owner.get("claimed_account").is_none());
    no_send(&f, "monthly-headroom-exhausted", (1, 0)).await;
    sqlx::query(
        "WITH p AS (INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
            VALUES($1,3,1.10,.25,5) RETURNING item)
         UPDATE relay_hosted.text_model_rules SET purchase_revision=3 FROM p WHERE id=p.item",
    ).bind(f.b.item).execute(&f.admin).await.unwrap();
    let newer = publish(&f.admin, f.a.item, 2, Some("4")).await;
    assert!(
        !f.listed().await,
        "no observation applies to the newly published offer"
    );
    capacity(&f.admin, newer, a, true, "exhausted").await;
    assert!(f.listed().await);
    sqlx::query("DELETE FROM relay_hosted.text_subscription_capacity WHERE offer_id=$1")
        .bind(newer)
        .execute(&f.admin)
        .await
        .unwrap();
    assert!(
        !f.listed().await,
        "losing the last subscription must not expose an API-only offer"
    );
    assert_eq!(
        policy(pool, &f, Uuid::new_v4(), 2, "api", &[]).await,
        "applied"
    );
    assert!(f.listed().await);
    f.verify_purchase(
        f.submit("api-only", 1000, 100).send().await.unwrap(),
        f.b.item,
        4500,
        1600,
        "1600",
    )
    .await;
    assert_eq!(f.sends(), (1, 1));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn a_queued_or_streaming_request_cannot_claim_an_unapproved_backup() {
    let f = Fixture::new().await;
    let reader = owner(&f).await;
    let q = text_stream_fixture::qualifier(&f).await;
    text_stream_fixture::qualify(&f, &q, &f.a).await;
    let member = Uuid::new_v4();
    capacity(&f.admin, f.offer, member, false, "exhausted").await;
    sqlx::query(
        "WITH p AS (INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
            VALUES($1,2,2,.40,3) RETURNING item)
         UPDATE relay_hosted.text_model_rules SET purchase_revision=2 FROM p WHERE id=p.item",
    ).bind(f.a.item).execute(&f.admin).await.unwrap();
    limit(&f.admin, f.a.id, Some(10_000)).await;
    assert_eq!(
        policy(
            &reader.pool,
            &f,
            Uuid::new_v4(),
            0,
            "subscription",
            &[f.a.id]
        )
        .await,
        "applied"
    );
    let count = f.sends();
    let stream = text_stream_fixture::submit(&f, "json-quota-is-not-stream-quota")
        .send()
        .await
        .unwrap();
    assert_eq!(
        stream.json::<Value>().await.unwrap()["error"]["code"],
        "relay_not_dispatched"
    );
    assert_eq!(f.sends(), count);

    let permitted = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(permitted.claim(&f, f.a.id, f.a.item, 2).await);
    let queued = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(queued.quotes(&f.worker).await, [(f.a.item, 2, 2300)]);
    assert_eq!(
        queued
            .claim_on(&f.worker, f.space, f.a.id, f.a.item, 2)
            .await,
        "busy"
    );
    sqlx::query("DELETE FROM relay_hosted.text_subscription_capacity WHERE offer_id=$1")
        .bind(f.offer)
        .execute(&f.admin)
        .await
        .unwrap();
    assert!(!f.listed().await);
    assert_eq!(
        policy(
            &reader.pool,
            &f,
            Uuid::new_v4(),
            1,
            "subscription",
            &[f.a.id, f.b.id]
        )
        .await,
        "subscription_unqualified"
    );
    let revoke = Uuid::new_v4();
    assert_eq!(
        policy(&reader.pool, &f, revoke, 1, "subscription", &[]).await,
        "applied"
    );
    assert_eq!(permitted.finish(&f.worker, "completed").await, "settled");
    verify_receipt(&f.admin, permitted.id, f.a.item, 3500, 2300, "2300").await;
    assert!(queued.quotes(&f.worker).await.is_empty());
    assert!(!queued.claim(&f, f.a.id, f.a.item, 2).await);
    let legacy_grant: bool = sqlx::query_scalar(
        "SELECT has_function_privilege(current_user,
          'relay_hosted.claim_text(text,uuid,uuid,uuid,uuid,uuid,uuid,text,bigint,bigint,bigint,bytea,integer,integer)', 'execute')",
    ).fetch_one(&f.worker).await.unwrap();
    assert!(!legacy_grant);
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT relay_hosted.claim_text($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,1000,100)",
        )
        .bind(ORIGIN)
        .bind(queued.offer)
        .bind(queued.id)
        .bind(queued.attempt)
        .bind(f.space)
        .bind(queued.key)
        .bind(f.a.id)
        .bind(MODEL)
        .bind(queued.epoch)
        .bind(queued.tariff)
        .bind(queued.amount)
        .bind(SEAL)
        .fetch_one(&f.admin)
        .await
        .unwrap()
    );
    assert_eq!(queued.finish(&f.worker, "not_sent").await, "released");
    assert_eq!(f.sends(), count);
}
