use super::{
    customer_access_cases::pause,
    customer_reader::{Reader, setup_reader},
    refund_race::{OWNER, owner_session},
    *,
};

pub(super) async fn rule(
    runtime: &PgPool,
    item: Uuid,
    operation: Uuid,
    revision: i64,
    action: &str,
    data: Value,
    proof: Option<i64>,
) -> String {
    sqlx::query_scalar(
        "SELECT relay_hosted.change_text_rule($1,$2,$3,$4,$5,$6,$7,$8,$9,$9,false,false,
            floor(extract(epoch FROM clock_timestamp())*1000)::bigint+30000)",
    )
    .bind(ORIGIN)
    .bind(OWNER)
    .bind(item)
    .bind(operation)
    .bind(revision)
    .bind(action)
    .bind(data)
    .bind(proof.map(|_| &[0x42_u8][..]))
    .bind(proof)
    .fetch_one(runtime)
    .await
    .unwrap()
}

async fn publications(db: &PgPool) -> Vec<(i64, bool, Uuid, Value)> {
    sqlx::query_as(
        "SELECT p.revision,p.enabled,p.operation_id,relay_hosted.text_rates(o)
         FROM relay_hosted.text_publication_revisions p
         JOIN relay_hosted.text_offers o ON o.id=p.terms_offer_id
         WHERE p.model=$1 ORDER BY p.revision",
    )
    .bind(MODEL)
    .fetch_all(db)
    .await
    .unwrap()
}

async fn reapprove(f: &Fixture, old: &Reader, scope: Uuid) {
    assert_eq!(pause(&old.pool, Uuid::new_v4(), Some(1)).await, "applied");
    let (candidate, subject): (Uuid, Vec<u8>) = sqlx::query_as(
        "INSERT INTO relay_hosted.identity_candidates(provider_id,subject_digest,expires_at)
         SELECT $1,subject_digest,now()+interval '2 minutes'
         FROM relay_hosted.qualification_subjects WHERE (scope_id,workspace_id)=($2,$3)
         RETURNING id,subject_digest",
    )
    .bind(old.provider)
    .bind(f.scope)
    .bind(f.space)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    let binding = &[17_u8; 32][..];
    let approved: String = sqlx::query_scalar(
        "SELECT relay_hosted.transition_customer_scope($1,$2,$3,3,'qualification','verify_customer_access',
            ARRAY[$4]::uuid[],$5,$6,'\\x42'::bytea,2,2,false,false,
            floor(extract(epoch FROM clock_timestamp())*1000)::bigint+30000)",
    )
    .bind(ORIGIN)
    .bind(OWNER)
    .bind(scope)
    .bind(candidate)
    .bind(old.provider)
    .bind(binding)
    .fetch_one(&old.pool)
    .await
    .unwrap();
    assert_eq!(approved, "applied");
    let login: String = sqlx::query_scalar(
        "SELECT result FROM relay_hosted.finish_customer_login($1,$2,'https://identity.example','fixture',$3,$4,4,
            floor(extract(epoch FROM clock_timestamp())*1000)::bigint+30000,$5,$6,false)",
    )
    .bind(ORIGIN)
    .bind(old.provider)
    .bind(binding)
    .bind(subject)
    .bind(&[88_u8; 32][..])
    .bind(Uuid::new_v4())
    .fetch_one(&old.pool)
    .await
    .unwrap();
    assert_eq!(login, "signed_in");
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn fresh_qualification_cannot_reset_the_retail_price_or_reuse_old_access() {
    let mut f = Fixture::new().await;
    owner_session(&f.admin).await;
    setup_reader(&f).await;
    let old = Reader::new(&f, f.space, 87).await;
    let kept =
        json!({"input":"2.000000000000","cached":"0.400000000000","output":"5.000000000000"});
    let held = Held::reserve(&f, f.key, &f.bearer).await;
    let first = Uuid::new_v4();
    assert_eq!(
        rule(
            &old.pool,
            f.a.item,
            Uuid::new_v4(),
            0,
            "save",
            kept.clone(),
            None
        )
        .await,
        "applied"
    );
    assert!(publications(&f.admin).await.is_empty());
    assert_eq!(
        rule(&old.pool, f.a.item, first, 1, "publish", json!({}), None).await,
        "applied"
    );
    assert!(held.claim(&f, f.b.id, f.b.item, 1).await);
    assert_eq!(held.finish(&f.worker, "completed").await, "settled");
    verify_receipt(&f.admin, held.id, f.b.item, 3500, 1600, "1600").await;
    let initial = vec![(1, true, first, kept.clone())];
    assert_eq!(publications(&f.admin).await, initial);

    let scope = Uuid::new_v4();
    reapprove(&f, &old, scope).await;
    let (_, current_bearer) = issue(&f.admin, scope, f.space).await;
    assert_eq!(
        f.submit("old-qualification", 1000, 100)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let request = |f: &Fixture, id| f.submit_model(&current_bearer, MODEL, id, 1000, 100);
    assert_eq!(
        request(&f, "no-binding").send().await.unwrap().status(),
        403
    );
    assert_eq!(f.sends(), (0, 0));

    let item = Uuid::new_v4();
    stock(
        &f.admin,
        scope,
        &f.b,
        item,
        MODEL,
        1_000,
        ["1.10", ".25", "5"],
    )
    .await;
    for (revision, (component, increased)) in (0_i64..).zip([
        ("input", "3.000000000000"),
        ("cached", "0.500000000000"),
        ("output", "5.000000000001"),
    ]) {
        let mut higher = kept.clone();
        higher[component] = json!(increased);
        assert_eq!(
            rule(
                &old.pool,
                item,
                Uuid::new_v4(),
                revision,
                "save",
                higher,
                None
            )
            .await,
            "applied"
        );
        assert_eq!(
            rule(
                &old.pool,
                item,
                Uuid::new_v4(),
                revision + 1,
                "publish",
                json!({}),
                None
            )
            .await,
            "notice_required"
        );
    }
    assert_eq!(publications(&f.admin).await, initial);
    assert_eq!(
        request(&f, "unpublished").send().await.unwrap().status(),
        403
    );
    assert_eq!(f.sends(), (0, 0));

    // Rebinding the very same terms to a fresh supplier check does not advance
    // the installation's commercial revision.
    assert_eq!(
        rule(
            &old.pool,
            item,
            Uuid::new_v4(),
            3,
            "save",
            kept.clone(),
            None
        )
        .await,
        "applied"
    );
    assert_eq!(
        rule(
            &old.pool,
            item,
            Uuid::new_v4(),
            4,
            "publish",
            json!({}),
            None
        )
        .await,
        "applied"
    );
    assert_eq!(publications(&f.admin).await, initial);
    f.restart().await;
    assert_eq!(
        rule(&old.pool, f.a.item, first, 1, "publish", json!({}), None).await,
        "applied"
    );
    f.verify_purchase(
        request(&f, "same-terms").send().await.unwrap(),
        item,
        2500,
        1600,
        "1600",
    )
    .await;

    let suspend = Uuid::new_v4();
    assert_eq!(
        rule(
            &old.pool,
            item,
            suspend,
            5,
            "suspend",
            json!({"suspension_reason":"capacity"}),
            None
        )
        .await,
        "applied"
    );
    let mut expected = initial;
    expected.push((2, false, suspend, kept));
    assert_eq!(publications(&f.admin).await, expected);
    assert_eq!(request(&f, "suspended").send().await.unwrap().status(), 403);
    assert_eq!(f.sends(), (0, 1));
}
