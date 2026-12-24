use super::*;
use serde_json::json;
use std::time::SystemTime;
use uuid::Uuid;

const PATH: &str = "pools/model-price-drafts";
const PREVIEW: &str = "pools/model-price-drafts/preview";
const PUBLISH: &str = "pools/model-price-drafts/publish";
const ALPHA: &str = "pools/model-rules/10000000-0000-4000-8000-000000000001";
const BETA: &str = "pools/model-rules/10000000-0000-4000-8000-000000000002";
const FIRST: &str = "pools/model-rules/10000000-0000-4000-8000-000000000006";
const DRAFTS: &str =
    "SELECT jsonb_agg(to_jsonb(r) ORDER BY model,revision) FROM relay_hosted.text_sale_reviews r";
const PUBLICATIONS: &str = "SELECT jsonb_build_array(
      (SELECT jsonb_agg(to_jsonb(p) ORDER BY model,revision) FROM relay_hosted.text_publication_revisions p),
      (SELECT jsonb_agg(to_jsonb(p) ORDER BY model) FROM relay_hosted.text_publication_plans p),
      (SELECT jsonb_agg(to_jsonb(p) ORDER BY model,revision) FROM relay_hosted.text_offers p))";

fn batch_command(preview: &Value) -> Value {
    json!({"publisher": "openai", "discount_bps": 9500, "expected_revision": preview["data"]["revision"]})
}

fn manual(revision: &str, prices: Value) -> Value {
    json!({"action":"save","operation_id":Uuid::new_v4(),"expected_revision":revision,"rates":prices})
}

fn rates(input: &str, cached: &str, output: &str) -> Value {
    json!({"input": input, "cached": cached, "output": output})
}

fn row<'a>(quote: &'a Value, model: &str) -> &'a Value {
    quote["data"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["model"] == model)
        .unwrap_or_else(|| panic!("Missing quote for {model}"))
}

async fn snapshot(db: &PgPool, query: &'static str) -> Value {
    sqlx::query_scalar(query).fetch_one(db).await.unwrap()
}

async fn pricing_fixture() -> OwnerFixture {
    let expiry = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 600;
    let reference = |input: &str, cache: Option<&str>, output: &str, expires_at_s: u64| {
        json!({
            "input": input, "cached": cache, "output": output, "expires_at_s": expires_at_s, "source": "https://provider.example/prices",
        })
    };
    let f = owner_fixture(
        serde_json::from_value(json!({"enabled": false, "official": {
            "fixture-alpha": reference("2", Some("0.5"), "8", expiry),
            "fixture-beta": reference("12", None, "24", expiry),
            "fixture-expired": reference("2", Some("0.5"), "8", 1),
            "fixture-no-cache": reference("2", None, "8", expiry),
            "fixture-outside": reference("2", Some("0.5"), "8", expiry),
            "fixture-other": reference("100", Some("0.5"), "8", expiry),
        }}))
        .unwrap(),
    )
    .await;
    sqlx::raw_sql(include_str!("price_drafts.sql"))
        .execute(&f.boot)
        .await
        .unwrap();
    f
}

async fn qualify_price_sources(f: &OwnerFixture) {
    sqlx::raw_sql(
        "WITH frames AS (
             SELECT id,convert_to('ZHV1'||repeat(marker,32),'UTF8') AS ciphertext
             FROM relay_hosted.installations CROSS JOIN (VALUES ('a'),('b')) AS v(marker)
         )
         INSERT INTO relay_hosted.vault_recovery_frames(installation_id,manifest_digest,ciphertext)
         SELECT id,sha256(ciphertext),ciphertext FROM frames;
         INSERT INTO relay_hosted.vault_bindings(installation_id,key_version,marker_digest)
         SELECT installation_id,1,manifest_digest FROM relay_hosted.vault_recovery_frames
         WHERE ciphertext=convert_to('ZHV1'||repeat('a',32),'UTF8');
         INSERT INTO relay_hosted.connection_secret_slots
         SELECT s.installation_id,i.source_id,'provider',i.provider_revision,gen_random_uuid(),f.manifest_digest
         FROM relay_hosted.text_inventory i JOIN relay_hosted.service_control s ON i.scope_id=s.qualification_scope_ref
         JOIN relay_hosted.vault_recovery_frames f ON f.installation_id=s.installation_id
             AND f.ciphertext=convert_to('ZHV1'||repeat('b',32),'UTF8');
         UPDATE relay_hosted.text_model_rules SET admitted=true WHERE model='fixture-outside';",
    )
    .execute(&f.boot)
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn model_pool_access_http_requires_the_owner_session_and_current_revision() {
    let f = pricing_fixture().await;
    let path = "pools/model-access";
    let pause = json!({"model":"fixture-alpha","expected_revision":"0","enabled":false});
    let response = f
        .post(path, &pause)
        .header(header::COOKIE, &f.cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let denied = f
        .post(path, &pause)
        .header("x-relay-csrf", &f.csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    let before = snapshot(&f.boot, PUBLICATIONS).await;
    let paused = f.send(path, &pause, StatusCode::OK).await["data"].clone();
    assert_eq!(paused, json!({"enabled":false,"revision":"1"}));
    let stale = json!({"model":"fixture-alpha","expected_revision":"0","enabled":true});
    let conflict = f.send(path, &stale, StatusCode::CONFLICT).await;
    assert_eq!(conflict["error"]["code"], "model_pool_access_changed");
    assert_eq!(snapshot(&f.boot, PUBLICATIONS).await, before);
}

async fn plan_alpha(f: &OwnerFixture) {
    assert_eq!(
        fixture_save(
            f,
            ALPHA,
            rates("10.000000000000", "0.400000000000", "20.000000000000")
        )
        .await,
        "applied"
    );
    sqlx::query(
        "INSERT INTO relay_hosted.text_publication_plans(id,installation_id,model,basis_revision,scope_id,rates,sale_review_revision,
            reason,actor_id,confirmer,announced_at,effective_at,audience)
         SELECT gen_random_uuid(),p.installation_id,p.model,p.revision,r.scope_id,r.rates,r.revision,
            'Fixture price notice',k.user_id,k.passkey_id,now(),now()+interval '2 days','{}'::uuid[]
         FROM relay_hosted.text_publication_revisions p JOIN relay_hosted.latest_text_sale_review r USING(model)
         CROSS JOIN relay_hosted.admin_credentials k WHERE p.model='fixture-alpha'",
    ).execute(&f.boot).await.unwrap();
}

async fn fixture_save(f: &OwnerFixture, path: &str, rates: Value) -> String {
    let item: Uuid = path.rsplit('/').next().unwrap().parse().unwrap();
    sqlx::query_scalar(
        "SELECT relay_hosted.change_text_rule($1,$2,$3,$4,0,'save',$5,NULL,NULL,NULL,NULL,NULL,NULL)",
    )
    .bind(&f.origin)
    .bind(f.tag.as_ref())
    .bind(item)
    .bind(Uuid::new_v4())
    .bind(rates)
    .fetch_one(&f.boot)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn a_reviewed_catalog_discount_can_supply_a_draft_but_not_enable_a_route() {
    use zenith_relay_core::pricing::{PricingCacheEnvelope, PricingCacheStore};

    let dir = tempfile::tempdir().unwrap();
    let envelope = PricingCacheEnvelope::new(
        json!({"fixture-outside": {
            "litellm_provider": "openai", "input_cost_per_token": "0.000008",
            "cache_read_input_token_cost": "0.0000004", "output_cost_per_token": "0.00004"
        }}),
        "fixture".into(),
        zenith_relay_core::unix_time_ms(),
    )
    .unwrap();
    PricingCacheStore::new(dir.path().join("litellm-prices.json"))
        .write(&envelope)
        .unwrap();
    let catalogs = catalog::reference::Catalogs::open(dir.path());
    let f = owner_fixture_with_catalogs(Default::default(), Some(catalogs)).await;
    sqlx::raw_sql(include_str!("price_drafts.sql"))
        .execute(&f.boot)
        .await
        .unwrap();
    qualify_price_sources(&f).await;
    let access =
        json!({"models":[{"model":"fixture-outside","expected_revision":"0"}],"enabled":true});
    let before = snapshot(&f.boot, PUBLICATIONS).await;
    let denied = f
        .send("pools/model-access", &access, StatusCode::CONFLICT)
        .await;
    assert_eq!(denied["error"]["code"], "model_price_required");
    let mut body = json!({"publisher":"openai","discount_bps":9750});
    let official = f.send(PREVIEW, &body, StatusCode::OK).await;
    assert_eq!(
        row(&official, "fixture-outside")["reason"],
        "missing_reference"
    );
    body["include_catalog"] = json!(true);
    let quote = f.send(PREVIEW, &body, StatusCode::OK).await;
    let draft = row(&quote, "fixture-outside");
    assert_eq!(draft["catalog_base"], true);
    assert_eq!(
        draft["rates"],
        rates("0.200000000000", "0.010000000000", "1.000000000000")
    );
    body["expected_revision"] = official["data"]["revision"].clone();
    f.send(PATH, &body, StatusCode::CONFLICT).await;
    body["expected_revision"] = quote["data"]["revision"].clone();
    f.send(PUBLISH, &body, StatusCode::BAD_REQUEST).await;
    assert_eq!(
        f.send(PATH, &body, StatusCode::OK).await["data"]["saved"],
        1
    );
    assert_eq!(snapshot(&f.boot, PUBLICATIONS).await, before);
    f.send("pools/model-access", &access, StatusCode::OK).await;
    let listed = snapshot(
        &f.boot,
        "SELECT relay_hosted.text_rates(o) FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_offers o USING(id) WHERE l.model='fixture-outside'",
    )
    .await;
    assert_eq!(listed, draft["rates"]);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn catalog_switch_uses_default_off_and_rolls_back_a_conflicting_group() {
    const ACCESS: &str = "pools/model-access";
    let f = pricing_fixture().await;
    qualify_price_sources(&f).await;
    let choices = || {
        snapshot(&f.boot,
        "SELECT coalesce(jsonb_agg(model ORDER BY model),'[]') FROM relay_hosted.installations h
         JOIN relay_hosted.service_control c ON c.installation_id=h.id
         CROSS JOIN LATERAL relay_hosted.key_model_choices(h.public_origin,c.qualification_scope_ref) x(model)")
    };
    let batch = |models: &[&str], revision: &str, enabled| {
        json!({
            "models": models.iter().map(|model| json!({"model":model,"expected_revision":revision})).collect::<Vec<_>>(),
            "enabled": enabled,
        })
    };
    assert_eq!(
        choices().await,
        json!(["fixture-alpha", "fixture-beta", "fixture-other"])
    );
    let no_price = f
        .send(
            ACCESS,
            &batch(&["fixture-no-cache"], "0", true),
            StatusCode::CONFLICT,
        )
        .await;
    assert_eq!(no_price["error"]["code"], "model_price_required");
    let start = snapshot(&f.boot, PUBLICATIONS).await;
    f.send(
        ACCESS,
        &batch(&["fixture-outside", "missing-model"], "0", true),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(snapshot(&f.boot, PUBLICATIONS).await, start);
    assert_eq!(
        snapshot(
            &f.boot,
            "SELECT to_jsonb(count(*)) FROM relay_hosted.text_pool_model_access"
        )
        .await,
        0
    );
    let enabled = f
        .send(
            ACCESS,
            &batch(&["fixture-outside"], "0", true),
            StatusCode::OK,
        )
        .await;
    assert_eq!(
        enabled["data"]["items"],
        json!([{"model":"fixture-outside","revision":"1","enabled":true}])
    );
    assert_eq!(
        choices().await,
        json!([
            "fixture-alpha",
            "fixture-beta",
            "fixture-other",
            "fixture-outside"
        ])
    );
    let before_pause = snapshot(&f.boot, PUBLICATIONS).await;
    f.send(
        ACCESS,
        &batch(&["fixture-outside"], "1", false),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        choices().await,
        json!(["fixture-alpha", "fixture-beta", "fixture-other"])
    );
    f.send(
        ACCESS,
        &batch(&["fixture-outside"], "2", true),
        StatusCode::OK,
    )
    .await;
    assert_eq!(snapshot(&f.boot, PUBLICATIONS).await, before_pause);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn saving_a_higher_price_announces_it_without_repricing_the_live_offer() {
    let f = pricing_fixture().await;
    qualify_price_sources(&f).await;
    let next = rates("4.000000000000", "0.400000000000", "5.000000000000");
    let command = manual("0", next.clone());
    let before = snapshot(&f.boot, PUBLICATIONS).await;
    f.send(ALPHA, &command, StatusCode::OK).await;
    let after = snapshot(&f.boot, PUBLICATIONS).await;
    assert_eq!(after[0], before[0]);
    assert_eq!(after[2], before[2]);
    assert_eq!(after[1].as_array().unwrap().len(), 1);
    assert_eq!(after[1][0]["rates"], next);
    let has_notice: bool = sqlx::query_scalar(
        "SELECT effective_at>=announced_at+interval '24 hours' FROM relay_hosted.text_publication_plans",
    )
    .fetch_one(&f.boot)
    .await
    .unwrap();
    assert!(has_notice);
    f.send(ALPHA, &command, StatusCode::OK).await;
    assert_eq!(snapshot(&f.boot, PUBLICATIONS).await, after);
    f.send(
        ALPHA,
        &manual("1", rates("5", "0.4", "5")),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(snapshot(&f.boot, PUBLICATIONS).await, after);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn official_default_publishes_only_the_reviewed_first_offer() {
    let f = pricing_fixture().await;
    qualify_price_sources(&f).await;
    let request = json!({"model":"fixture-outside","discount_bps":0});
    let preview = f.send(PREVIEW, &request, StatusCode::OK).await;
    assert_eq!(preview["data"]["rows"].as_array().unwrap().len(), 1);
    assert_eq!(
        row(&preview, "fixture-outside")["rates"],
        rates("2.000000000000", "0.500000000000", "8.000000000000")
    );
    assert_eq!(row(&preview, "fixture-outside")["publication"], "ready");
    let mut command = request.clone();
    command["expected_revision"] = preview["data"]["revision"].clone();
    let mut changed = command.clone();
    changed["model"] = json!("fixture-no-cache");
    f.send(PUBLISH, &changed, StatusCode::CONFLICT).await;
    assert_eq!(
        f.send(PUBLISH, &command, StatusCode::OK).await["data"]["published"],
        1
    );
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM relay_hosted.text_offers WHERE model='fixture-outside' AND (input_rate,cached_rate,output_rate)=(2,.5,8)")
        .fetch_one(&f.boot).await.unwrap();
    assert_eq!(rows, 1);
    f.send(PREVIEW, &request, StatusCode::CONFLICT).await;
    f.send(
        PREVIEW,
        &json!({"model":"fixture-alpha","publisher":"openai","discount_bps":0}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let missing = f
        .send(
            PREVIEW,
            &json!({"model":"fixture-no-cache","discount_bps":0}),
            StatusCode::OK,
        )
        .await;
    assert_eq!(
        row(&missing, "fixture-no-cache")["reason"],
        "missing_cache_read"
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn publisher_prices_save_atomically_without_enabling_new_models_or_replacing_notices() {
    let f = pricing_fixture().await;
    qualify_price_sources(&f).await;
    plan_alpha(&f).await;
    let command = json!({"publisher":"openai", "discount_bps":9500});
    let preview = f.post(PREVIEW, &command);
    assert_eq!(
        preview.try_clone().unwrap().send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        preview
            .header(header::COOKIE, &f.cookie)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    for invalid in [
        json!({"publisher":"openai", "discount_bps":10001}),
        json!({"publisher":"other", "discount_bps":9500}),
        json!({"publisher":"openai", "discount_bps":9500, "expected_revision":null}),
    ] {
        f.send(PREVIEW, &invalid, StatusCode::BAD_REQUEST).await;
    }

    let active_before = snapshot(&f.boot, PUBLICATIONS).await;
    let drafts_before = snapshot(&f.boot, DRAFTS).await;
    let preview = f.send(PREVIEW, &command, StatusCode::OK).await;
    for (path, body) in [
        (PATH, command.clone()),
        (PUBLISH, command.clone()),
        (PREVIEW, batch_command(&preview)),
    ] {
        let rejected = f.send(path, &body, StatusCode::BAD_REQUEST).await;
        assert_eq!(rejected["error"]["code"], "invalid_price_drafts", "{path}");
    }
    assert_eq!(preview["data"]["rows"].as_array().unwrap().len(), 6);
    let alpha = rates("0.100000000000", "0.025000000000", "0.400000000000");
    let beta = rates("0.600000000000", "0.400000000000", "1.200000000000");
    assert_eq!(row(&preview, "fixture-alpha")["rates"], alpha);
    assert_eq!(row(&preview, "fixture-alpha")["replaces_draft"], false);
    assert_eq!(row(&preview, "fixture-alpha")["save_draft"], false);
    assert_eq!(row(&preview, "fixture-alpha")["below_cost"], true);
    assert_eq!(row(&preview, "fixture-alpha")["keeps_cache_read"], false);
    assert_eq!(row(&preview, "fixture-beta")["rates"], beta);
    assert_eq!(row(&preview, "fixture-beta")["replaces_draft"], false);
    assert_eq!(row(&preview, "fixture-beta")["keeps_cache_read"], true);
    for (model, reason) in [
        ("fixture-missing", "missing_reference"),
        ("fixture-expired", "missing_reference"),
        ("fixture-no-cache", "missing_cache_read"),
    ] {
        assert_eq!(row(&preview, model)["reason"], reason);
    }
    assert_eq!(snapshot(&f.boot, DRAFTS).await, drafts_before);

    f.send(
        FIRST,
        &manual(
            "0",
            rates("0.900000000000", "0.800000000000", "0.900000000000"),
        ),
        StatusCode::OK,
    )
    .await;
    let manual_drafts = snapshot(&f.boot, DRAFTS).await;
    let result = f
        .send(PATH, &batch_command(&preview), StatusCode::CONFLICT)
        .await;
    assert_eq!(result["error"]["code"], "price_drafts_changed");
    assert_eq!(snapshot(&f.boot, DRAFTS).await, manual_drafts);
    let preview = f.send(PREVIEW, &command, StatusCode::OK).await;
    let saving = batch_command(&preview);
    assert_eq!(
        f.post(PATH, &saving)
            .header(header::COOKIE, &f.cookie)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    sqlx::raw_sql(
        "CREATE FUNCTION relay_hosted.test_price_batch_rollback() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN
                IF NEW.model='fixture-outside' THEN
                    IF NOT EXISTS(SELECT FROM relay_hosted.text_sale_reviews WHERE model='fixture-beta' AND revision=1)
                        THEN RAISE EXCEPTION 'incomplete fixture order'; END IF;
                    RAISE EXCEPTION 'fixture rollback' USING ERRCODE='40001';
                END IF;
                RETURN NEW;
            END $$;
         CREATE TRIGGER test_price_batch_rollback BEFORE INSERT ON relay_hosted.text_sale_reviews
         FOR EACH ROW EXECUTE FUNCTION relay_hosted.test_price_batch_rollback();",
    ).execute(&f.boot).await.unwrap();
    f.send(PATH, &saving, StatusCode::CONFLICT).await;
    assert_eq!(snapshot(&f.boot, DRAFTS).await, manual_drafts);
    sqlx::raw_sql("DROP TRIGGER test_price_batch_rollback ON relay_hosted.text_sale_reviews")
        .execute(&f.boot)
        .await
        .unwrap();

    let done = f.send(PATH, &saving, StatusCode::OK).await;
    assert_eq!(done["data"]["saved"], 2);
    let after = snapshot(&f.boot, PUBLICATIONS).await;
    assert_eq!(after[1], active_before[1]);
    assert_eq!(
        snapshot(
            &f.boot,
            "SELECT jsonb_object_agg(o.model,relay_hosted.text_rates(o))
        FROM relay_hosted.active_text_listings l JOIN relay_hosted.text_offers o USING(id)
        WHERE o.model IN ('fixture-beta','fixture-outside')"
        )
        .await,
        json!({"fixture-beta":beta})
    );
    assert_eq!(
        snapshot(
            &f.boot,
            "SELECT jsonb_object_agg(model,rates) FROM relay_hosted.latest_text_sale_review"
        )
        .await,
        json!({"fixture-alpha":rates("10.000000000000","0.400000000000","20.000000000000"),
            "fixture-beta":beta,"fixture-outside":alpha})
    );
    f.send(PATH, &saving, StatusCode::CONFLICT).await;
    let unchanged = f.send(PREVIEW, &command, StatusCode::OK).await;
    assert_eq!(
        row(&unchanged, "fixture-alpha")["publication"],
        "pending_change"
    );
    assert_eq!(row(&unchanged, "fixture-beta")["reason"], "unchanged");
    assert_eq!(row(&unchanged, "fixture-outside")["save_draft"], false);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn publisher_preview_requires_an_affordable_source_across_all_context_bands() {
    let f = pricing_fixture().await;
    qualify_price_sources(&f).await;
    let command = json!({"publisher":"openai", "discount_bps":9500});
    let preview = f.send(PREVIEW, &command, StatusCode::OK).await;
    assert_eq!(
        row(&preview, "fixture-alpha")["publication"],
        "supply_required"
    );
    assert_eq!(row(&preview, "fixture-outside")["publication"], "ready");
    f.send(
        FIRST,
        &json!({
            "operation_id":Uuid::new_v4(),"expected_revision":"0","action":"purchase_save",
            "purchase_terms":{"input":"0.1","output":"0.25","cached":"0.01",
                "bands":[{"after":500,"rates":{"output":"0.41"}}]}
        }),
        StatusCode::OK,
    )
    .await;
    let changed = f.send(PREVIEW, &command, StatusCode::OK).await;
    let outside = row(&changed, "fixture-outside");
    assert_eq!(outside["publication"], "supply_required");
    assert_eq!(outside["below_cost"], true);
    assert_eq!(row(&changed, "fixture-beta")["publication"], "ready");
    let before = snapshot(&f.boot, PUBLICATIONS).await;
    f.send(PUBLISH, &batch_command(&preview), StatusCode::CONFLICT)
        .await;
    assert_eq!(snapshot(&f.boot, PUBLICATIONS).await, before);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn publisher_price_publication_uses_the_owner_session_and_is_atomic() {
    let f = pricing_fixture().await;
    plan_alpha(&f).await;
    sqlx::query(
        "WITH link AS (
             INSERT INTO relay_hosted.owner_identity_links(owner_id,provider,binding,subject_tag)
             SELECT owner_user_id,'google',decode(repeat('11',32),'hex'),decode(repeat('22',32),'hex')
             FROM relay_hosted.installations RETURNING id
         ) UPDATE relay_hosted.admin_sessions SET credential_id=NULL,identity_link_id=(SELECT id FROM link)
         WHERE verifier=$1",
    )
    .bind(f.tag.as_ref())
    .execute(&f.boot)
    .await
    .unwrap();
    qualify_price_sources(&f).await;
    sqlx::query("UPDATE relay_hosted.reference_publishers SET publisher='openai' WHERE model='fixture-other'")
        .execute(&f.boot)
        .await
        .unwrap();

    let beta = rates("0.600000000000", "0.400000000000", "1.200000000000");
    assert_eq!(fixture_save(&f, BETA, beta.clone()).await, "applied");
    let command = json!({"publisher":"openai", "discount_bps":9500});
    let preview = f.send(PREVIEW, &command, StatusCode::OK).await;
    for (model, state, save) in [
        ("fixture-alpha", "pending_change", false),
        ("fixture-beta", "ready", false),
        ("fixture-outside", "ready", true),
        ("fixture-other", "notice_required", true),
    ] {
        assert_eq!(row(&preview, model)["publication"], state, "{model}");
        assert_eq!(row(&preview, model)["save_draft"], save, "{model}");
    }
    let batch = batch_command(&preview);
    let initial = snapshot(&f.boot, PUBLICATIONS).await;
    assert_eq!(
        f.post(PUBLISH, &batch).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        f.post(PUBLISH, &batch)
            .header(header::COOKIE, &f.cookie)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        f.client
            .post(format!("{}/api/hosted/v1/admin/{PUBLISH}", f.origin))
            .header(header::ORIGIN, "https://foreign.invalid")
            .header(header::COOKIE, &f.cookie)
            .header("x-relay-csrf", &f.csrf)
            .json(&batch)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(snapshot(&f.boot, PUBLICATIONS).await, initial);
    f.send(
        FIRST,
        &manual("0", rates("0.9", "0.8", "0.9")),
        StatusCode::OK,
    )
    .await;
    let stale = f.send(PUBLISH, &batch, StatusCode::CONFLICT).await;
    assert_eq!(stale["error"]["code"], "price_drafts_changed");
    assert_eq!(snapshot(&f.boot, PUBLICATIONS).await, initial);

    let current = f.send(PREVIEW, &command, StatusCode::OK).await;
    let batch = batch_command(&current);
    let drafts = snapshot(&f.boot, DRAFTS).await;
    sqlx::raw_sql(
        "CREATE FUNCTION relay_hosted.test_publication_rollback() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN
                IF NEW.model='fixture-outside' THEN
                    IF NOT EXISTS(SELECT FROM relay_hosted.text_publication_revisions WHERE model='fixture-beta' AND revision=2)
                    THEN RAISE EXCEPTION 'missing earlier publication'; END IF;
                    RAISE EXCEPTION 'test rollback' USING ERRCODE='40001';
                END IF;
                RETURN NEW;
            END $$;
         CREATE TRIGGER test_publication_rollback BEFORE INSERT ON relay_hosted.text_publication_revisions
         FOR EACH ROW EXECUTE FUNCTION relay_hosted.test_publication_rollback();",
    ).execute(&f.boot).await.unwrap();
    let denied = f.send(PUBLISH, &batch, StatusCode::CONFLICT).await;
    assert_eq!(denied["error"]["code"], "price_drafts_changed");
    assert_eq!(snapshot(&f.boot, PUBLICATIONS).await, initial);
    assert_eq!(snapshot(&f.boot, DRAFTS).await, drafts);
    sqlx::raw_sql(
        "DROP TRIGGER test_publication_rollback ON relay_hosted.text_publication_revisions",
    )
    .execute(&f.boot)
    .await
    .unwrap();

    let done = f.send(PUBLISH, &batch, StatusCode::OK).await;
    assert_eq!(done["data"]["published"], 2);
    let replay = f.send(PUBLISH, &batch, StatusCode::CONFLICT).await;
    assert_eq!(replay["error"]["code"], "price_drafts_changed");
    assert_eq!(snapshot(&f.boot, "SELECT jsonb_object_agg(o.model,jsonb_build_object('revision',o.revision,'rates',relay_hosted.text_rates(o)))
        FROM relay_hosted.active_text_listings l JOIN relay_hosted.text_offers o USING (id)").await, json!({
        "fixture-alpha":{"revision":1,"rates":rates("3.000000000000","0.400000000000","5.000000000000")},
        "fixture-beta":{"revision":2,"rates":beta},
        "fixture-other":{"revision":1,"rates":rates("3.000000000000","0.400000000000","5.000000000000")},
        "fixture-outside":{"revision":1,"rates":rates("0.100000000000","0.025000000000","0.400000000000")},
    }));
    assert_eq!(snapshot(&f.boot, PUBLICATIONS).await[1], initial[1]);
    assert_eq!(snapshot(&f.boot, "SELECT jsonb_build_array(
        (SELECT jsonb_agg(o.model ORDER BY o.model) FROM relay_hosted.text_rule_changes c
            JOIN relay_hosted.text_inventory o ON c.item=o.id
            JOIN relay_hosted.installations h ON c.actor=h.owner_user_id
            WHERE c.action='publish' AND c.confirmed_by_passkey_id IS NULL),
        (SELECT revision FROM relay_hosted.admin_credentials),
        (SELECT jsonb_agg(c.short_rate::text ORDER BY o.revision) FROM relay_hosted.text_cache_sale_rates c
            JOIN relay_hosted.text_offers o ON o.id=c.offer_id WHERE o.model='fixture-beta'))").await,
        json!([["fixture-beta", "fixture-outside"], 1, ["0.530000000000","0.530000000000"]]));

    let now = f.send(PREVIEW, &command, StatusCode::OK).await;
    let no_ready = f
        .send(PUBLISH, &batch_command(&now), StatusCode::CONFLICT)
        .await;
    assert_eq!(no_ready["error"]["code"], "price_drafts_changed");
    sqlx::query("DELETE FROM relay_hosted.owner_identity_links WHERE provider='google'")
        .execute(&f.boot)
        .await
        .unwrap();
    f.send(PUBLISH, &batch, StatusCode::UNAUTHORIZED).await;
}
