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

async fn plan_alpha(f: &OwnerFixture) {
    f.send(
        ALPHA,
        &manual(
            "0",
            rates("10.000000000000", "0.400000000000", "20.000000000000"),
        ),
        StatusCode::OK,
    )
    .await;
    sqlx::query(
        "INSERT INTO relay_hosted.text_publication_plans(id,installation_id,model,basis_revision,scope_id,rates,sale_review_revision,
            reason,actor_id,confirmer,announced_at,effective_at,audience)
         SELECT gen_random_uuid(),p.installation_id,p.model,p.revision,r.scope_id,r.rates,r.revision,
            'Fixture price notice',k.user_id,k.passkey_id,now(),now()+interval '2 days','{}'::uuid[]
         FROM relay_hosted.text_publication_revisions p JOIN relay_hosted.latest_text_sale_review r USING(model)
         CROSS JOIN relay_hosted.admin_credentials k WHERE p.model='fixture-alpha'",
    ).execute(&f.boot).await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn publisher_price_drafts_are_exact_atomic_and_leave_publication_unchanged() {
    let f = pricing_fixture().await;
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
    assert_eq!(row(&preview, "fixture-alpha")["replaces_draft"], true);
    assert_eq!(row(&preview, "fixture-alpha")["below_cost"], true);
    assert_eq!(row(&preview, "fixture-alpha")["keeps_cache_read"], false);
    assert_eq!(row(&preview, "fixture-beta")["rates"], beta);
    assert_eq!(row(&preview, "fixture-beta")["replaces_draft"], false);
    assert_eq!(row(&preview, "fixture-beta")["keeps_cache_read"], true);
    for (model, reason) in [
        ("fixture-missing", "missing_reference"),
        ("fixture-expired", "missing_reference"),
        ("fixture-no-cache", "missing_cache_read"),
        ("fixture-outside", "outside_pool"),
    ] {
        assert_eq!(row(&preview, model)["reason"], reason);
    }
    assert_eq!(snapshot(&f.boot, DRAFTS).await, drafts_before);

    f.send(
        ALPHA,
        &manual(
            "1",
            rates("7.000000000000", "0.500000000000", "5.000000000000"),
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
                IF NEW.model='fixture-beta' THEN
                    IF NOT EXISTS(SELECT FROM relay_hosted.text_sale_reviews WHERE model='fixture-alpha' AND revision=3)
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
    assert_eq!(snapshot(&f.boot, PUBLICATIONS).await, active_before);
    assert_eq!(
        snapshot(
            &f.boot,
            "SELECT jsonb_object_agg(model,rates) FROM relay_hosted.latest_text_sale_review"
        )
        .await,
        json!({"fixture-alpha":alpha,"fixture-beta":beta})
    );
    f.send(PATH, &saving, StatusCode::CONFLICT).await;
    let unchanged = f.send(PREVIEW, &command, StatusCode::OK).await;
    for (model, status) in [
        ("fixture-alpha", "pending_change"),
        ("fixture-beta", "supply_required"),
    ] {
        assert_eq!(row(&unchanged, model)["save_draft"], false);
        assert_eq!(row(&unchanged, model)["publication"], status);
    }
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
         UPDATE relay_hosted.text_model_rules SET admitted=true WHERE model='fixture-outside';
         UPDATE relay_hosted.reference_publishers SET publisher='openai' WHERE model='fixture-other';",
    ).execute(&f.boot).await.unwrap();

    let beta = rates("0.600000000000", "0.400000000000", "1.200000000000");
    f.send(BETA, &manual("0", beta.clone()), StatusCode::OK)
        .await;
    let command = json!({"publisher":"openai", "discount_bps":9500});
    let preview = f.send(PREVIEW, &command, StatusCode::OK).await;
    for (model, state, save) in [
        ("fixture-alpha", "pending_change", true),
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
