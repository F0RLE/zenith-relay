use super::{customer_reader, refund_race::owner_session, *};

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn linked_owner_sessions_can_approve_sources_and_checks_but_logout_fences_work() {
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
    let queue = |tag: Vec<u8>, op, limit| {
        sqlx::query_scalar::<_, Value>(
            "SELECT relay_hosted.approve_web_model_check($1,$2,$3,$4,0,$5)",
        )
        .bind(origin)
        .bind(tag)
        .bind(f.a.id)
        .bind(op)
        .bind(json!({"model":"new-fixture-model","max_input_bytes":1000,
            "max_output_tokens":limit,"tokens_per_byte":1,"overhead_tokens":0}))
        .fetch_one(runtime)
    };
    let step = |profile: &Value, verb| {
        sqlx::query_scalar::<_, String>("SELECT relay_hosted.step_web_model_check($1,$2,$3)")
            .bind(origin)
            .bind(profile.clone())
            .bind(verb)
            .fetch_one(&f.admin)
    };
    let observe = |profile: &Value| {
        sqlx::query_scalar::<_, bool>(
            "SELECT relay_hosted.record_web_source_catalog($1,$2,ARRAY['new-fixture-model'])",
        )
        .bind(origin)
        .bind(profile.clone())
        .fetch_one(&f.admin)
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
    let check = Uuid::new_v4();
    assert_eq!(
        approve(reader.tag.to_vec(), upload).await.unwrap(),
        "denied"
    );
    assert_eq!(
        queue(reader.tag.to_vec(), check, 64).await.unwrap()["state"],
        "denied"
    );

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
    for limit in [64, 64, 65] {
        assert_eq!(
            queue(telegram_tag.clone(), check, limit).await.unwrap()["state"],
            if limit == 64 { "approved" } else { "conflict" }
        );
    }
    let profile: Value = sqlx::query_scalar("SELECT relay_hosted.take_web_model_check($1)")
        .bind(origin)
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!(step(&profile, "prepare").await.unwrap(), "prepared");
    assert!(!observe(&profile).await.unwrap());
    assert_eq!(step(&profile, "claim").await.unwrap(), "claimed");
    assert!(observe(&profile).await.unwrap());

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
    assert_eq!(step(&profile, "claim").await.unwrap(), "denied");
    assert!(!observe(&profile).await.unwrap());
    assert_eq!(f.sends(), (0, 0));
}
