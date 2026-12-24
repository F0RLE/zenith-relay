use super::{customer_reader, refund_race::owner_session, *};

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn https_owner_can_save_amount_preferences_without_publishing_checkout() {
    let origin = "https://localhost:1440";
    let f = Fixture::setup_at(origin, false).await;
    owner_session(&f.admin).await;
    customer_reader::setup_reader(&f).await;
    let reader = customer_reader::Reader::new(&f, f.space, 62).await;
    let owner = super::refund_race::OWNER;
    let view = || {
        sqlx::query_scalar::<_, Value>("SELECT relay_hosted.owner_checkout_builder($1,$2)")
            .bind(origin)
            .bind(owner)
            .fetch_one(&reader.pool)
    };
    let initial = view().await.unwrap();
    assert_eq!(initial["editable"], false);
    assert_eq!(initial["draft_editable"], true);
    assert_eq!(initial["adapters"], json!([]));
    let rev: i64 = initial["revision"].as_str().unwrap().parse().unwrap();
    let draft = json!({"minimum_credit_minor":500,"quick_amounts":[500,2000],
        "open_limit":2,"custom_amount":true,"connections":[],"methods":[]});
    let op = Uuid::new_v4();
    let change = |origin, tag: Vec<u8>, id, rev, verb, body: Option<Value>| {
        sqlx::query_scalar::<_, String>(
            "SELECT relay_hosted.change_checkout_builder($1,$2,$3,$4,$5,$6,NULL,NULL,NULL,NULL,NULL,NULL,NULL)",
        )
        .bind(origin).bind(tag).bind(id).bind(rev).bind(verb).bind(body).fetch_one(&reader.pool)
    };
    for _ in 0..2 {
        let result = change(origin, owner.to_vec(), op, rev, "save", Some(draft.clone()));
        assert_eq!(result.await.unwrap(), "applied");
    }
    let saved = view().await.unwrap();
    assert_eq!(saved["draft"], draft);
    assert_eq!(saved["revision"], (rev + 1).to_string());
    assert_eq!(saved["published"], json!([]));
    let next = rev + 1;
    let id = Uuid::new_v4;
    for (site, tag, expected, result) in [
        (origin, owner.to_vec(), rev, "conflict"),
        ("https://other.example", owner.to_vec(), next, "denied"),
        (origin, vec![0; 32], next, "denied"),
    ] {
        let saved = change(site, tag, id(), expected, "save", Some(draft.clone()));
        assert_eq!(saved.await.unwrap(), result);
    }
    for verb in ["check", "publish"] {
        let submit = change(origin, owner.to_vec(), id(), next, verb, None);
        assert_eq!(submit.await.unwrap(), "unavailable");
    }
    let mut invalid = draft.clone();
    invalid["open_limit"] = json!(0);
    let mut bound = draft;
    bound["connections"] = json!([Uuid::new_v4()]);
    for (body, result) in [(invalid, "invalid"), (bound, "unavailable")] {
        let submit = change(origin, owner.to_vec(), id(), next, "save", Some(body));
        assert_eq!(submit.await.unwrap(), result);
    }
    assert_eq!(view().await.unwrap(), saved);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn linked_owner_sessions_can_save_sources_and_refresh_only_stored_keys() {
    let origin = "https://localhost:1440";
    let f = Fixture::setup_at(origin, false).await;
    owner_session(&f.admin).await;
    customer_reader::setup_reader(&f).await;
    let reader = customer_reader::Reader::new(&f, f.space, 61).await;
    let runtime = &reader.pool;
    let endpoint = f.a.listener.url.clone() + "/v1";

    let approve = |tag: Vec<u8>, op| {
        sqlx::query_scalar::<_, String>(
            "SELECT relay_hosted.approve_web_source($1,$2,$3,'Synthetic source',$4,
                ARRAY[]::text[],false,sha256('fixture permit'),sha256('fixture upload'))",
        )
        .bind(origin)
        .bind(tag)
        .bind(op)
        .bind(&endpoint)
        .fetch_one(runtime)
    };
    let queue = |tag: Vec<u8>| {
        sqlx::query_scalar::<_, String>("SELECT relay_hosted.queue_web_catalog_refresh($1,$2,$3)")
            .bind(origin)
            .bind(tag)
            .bind(f.a.id)
            .fetch_one(runtime)
    };
    let access = |op| {
        sqlx::query_scalar::<_, Uuid>(
            "SELECT w.source_id FROM relay_hosted.installations i
                CROSS JOIN LATERAL relay_hosted.web_source_access($1,i.id,$2,sha256('fixture permit')) w",
        )
        .bind(origin)
        .bind(op)
        .fetch_optional(&f.admin)
    };

    let upload = Uuid::new_v4();
    assert_eq!(
        approve(reader.tag.to_vec(), upload).await.unwrap(),
        "denied"
    );
    assert_eq!(queue(reader.tag.to_vec()).await.unwrap(), "denied");

    let google_tag = [64_u8; 32].to_vec();
    let telegram_tag = [65_u8; 32].to_vec();
    for (method, tag) in [("google", &google_tag), ("telegram", &telegram_tag)] {
        sqlx::query(
            "WITH link AS (
                INSERT INTO relay_hosted.owner_identity_links(owner_id,provider,binding,subject_tag)
                    SELECT owner_user_id,$1,sha256('fixture provider'),sha256('fixture subject')
                    FROM relay_hosted.installations RETURNING id,owner_id
             ) INSERT INTO relay_hosted.admin_sessions(verifier,user_id,identity_link_id,
                installation_epoch,user_epoch,created_at,last_seen_at,expires_at)
                SELECT $2,a.user_id,l.id,a.installation_epoch,a.user_epoch,now(),now(),now()+interval '1 hour'
                FROM relay_hosted.active_owner_authority a JOIN link l ON l.owner_id=a.user_id",
        )
        .bind(method)
        .bind(tag)
        .execute(&f.admin)
        .await
        .unwrap();
    }
    assert_eq!(
        approve(google_tag.clone(), upload).await.unwrap(),
        "approved"
    );
    assert!(access(upload).await.unwrap().is_some());
    assert_eq!(
        approve(telegram_tag.clone(), upload).await.unwrap(),
        "conflict"
    );

    sqlx::query(
        "INSERT INTO relay_hosted.web_source_intakes(installation_id,operation_id,source_id,actor,
            label,endpoint,models,proxied,expires_at,committed_at)
            SELECT id,gen_random_uuid(),$1,owner_user_id,'Synthetic fixture',$2,
            ARRAY[]::text[],false,now()+interval '2 minutes',now() FROM relay_hosted.installations",
    )
    .bind(f.a.id)
    .bind(&endpoint)
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(queue(telegram_tag.clone()).await.unwrap(), "queued");
    let take = || {
        sqlx::query_scalar::<_, Option<Value>>(
            "SELECT relay_hosted.take_web_catalog_refresh($1,$2)",
        )
        .bind(origin)
        .bind(vec![f.a.id])
        .fetch_one(&f.admin)
    };
    let lease = take().await.unwrap().unwrap();
    sqlx::query(
        "UPDATE relay_hosted.connection_secret_slots SET generation=NULL, manifest_digest=NULL, revision=revision+1
         WHERE connection_id=$1 AND purpose='provider'",
    ).bind(f.a.id).execute(&f.admin).await.unwrap();
    assert_eq!(queue(telegram_tag.clone()).await.unwrap(), "unavailable");
    let completed =
        sqlx::query_scalar::<_, bool>("SELECT relay_hosted.finish_web_catalog_refresh($1,$2,$3)")
            .bind(origin)
            .bind(Uuid::parse_str(lease["lease"].as_str().unwrap()).unwrap())
            .bind(vec!["new-fixture-model"])
            .fetch_one(&f.admin)
            .await
            .unwrap();
    assert!(!completed);
    assert!(take().await.unwrap().is_none());

    for tag in [&google_tag, &telegram_tag] {
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT relay_hosted.end_admin_session($1)")
                .bind(tag)
                .fetch_one(runtime)
                .await
                .unwrap()
        );
    }
    assert!(access(upload).await.unwrap().is_none());
    assert_eq!(queue(telegram_tag).await.unwrap(), "denied");
    assert_eq!(f.sends(), (0, 0));
}
