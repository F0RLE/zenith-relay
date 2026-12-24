use super::*;

pub(super) async fn refresh(reader: &PgPool, rows: &Value) {
    sqlx::query("SELECT relay_hosted.refresh_local_account_supply($1,$2::jsonb)")
        .bind(SITE)
        .bind(rows)
        .execute(reader)
        .await
        .unwrap();
}

pub(super) async fn publish_ready(
    reader: &PgPool,
    physical: Uuid,
    endpoint: &str,
    access: i64,
) -> (Uuid, Uuid, Value) {
    let source = Uuid::new_v4();
    let item = Uuid::new_v4();
    let registered: bool = sqlx::query_scalar(
        "SELECT relay_hosted.register_local_account_source($1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(SITE)
    .bind(OWNER)
    .bind(source)
    .bind(OTHER_MODEL)
    .bind(endpoint)
    .bind(item)
    .bind(access)
    .fetch_one(reader)
    .await
    .unwrap();
    assert!(registered);
    let roster = json!([{
        "physical":physical, "routes":{(OTHER_MODEL):source}, "ready":[source], "busy":[],
        "policy":automatic()
    }]);
    refresh(reader, &roster).await;
    let result: String = sqlx::query_scalar(
        "SELECT relay_hosted.activate_local_account_supply($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(SITE)
    .bind(OWNER)
    .bind(item)
    .bind(source)
    .bind(OTHER_MODEL)
    .bind(endpoint)
    .bind(json!({"input":"4.000000000000","cached":"1.000000000000","output":"3.000000000000"}))
    .bind(access)
    .fetch_one(reader)
    .await
    .unwrap();
    assert_eq!(result, "applied");
    (source, item, roster)
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn grant_replacements_and_rejoins_do_not_spend_active_places_or_rebind_old_requests() {
    let endpoint = "https://127.0.0.1:14749/v1";
    let config = settings(SITE).replace("[server]", "[server]\naccount_supply_port = 14749");
    let (f, customer) = install(SITE, config).await;
    let reader = customer.pool;
    let physical = Uuid::new_v4();
    let mut pending: Option<(Held, Uuid, Uuid)> = None;
    for n in 0..130 {
        let access = i64::from(n > 0);
        let (source, item, roster) = publish_ready(&reader, physical, endpoint, access).await;
        if n % 10 == 9 {
            refresh(&reader, &json!([])).await;
            assert!(
                !sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS (SELECT FROM relay_hosted.current_text_routes WHERE account)"
                )
                .fetch_one(&f.admin)
                .await
                .unwrap()
            );
            refresh(&reader, &roster).await;
        }
        let active: Vec<(Uuid, Uuid, Uuid)> = sqlx::query_as(
            "SELECT resource_id,source_id,item FROM relay_hosted.current_text_routes
             WHERE account AND admitted AND purchase_revision=1",
        )
        .fetch_all(&f.admin)
        .await
        .unwrap();
        assert_eq!(active, [(physical, source, item)]);
        if let Some((held, old_source, old_item)) = pending.take() {
            assert!(!held.claim(&f, old_source, old_item, 1).await);
            assert!(!held.claim(&f, source, item, 1).await);
            assert_eq!(held.finish(&f.worker, "not_sent").await, "released");
        }
        if n == 0 {
            let held = Held::reserve_model(&f, f.key, &f.bearer, OTHER_MODEL).await;
            check_account_origin(&f, &held, source, item).await;
            pending = Some((held, source, item));
        }
    }
    let counts: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM relay_hosted.text_route_heads WHERE account),
                (SELECT count(*) FROM relay_hosted.local_account_supply),
                (SELECT count(*) FROM relay_hosted.text_offers WHERE model=$1),
                (SELECT count(*) FROM relay_hosted.text_purchase_rates p
                    JOIN relay_hosted.local_account_supply a USING(item))",
    )
    .bind(OTHER_MODEL)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(counts, (1, 130, 1, 130));
    payment::assert_wallet(&f.admin, f.space, CREDIT, 3).await;
    assert_eq!(f.sends(), (0, 0));
}

// A matching local item is not sufficient if the operator disabled the
// endpoint or a vault identity collides. An old quote must not survive either.
async fn check_account_origin(f: &Fixture, held: &Held, source: Uuid, item: Uuid) {
    assert_eq!(held.quotes(&f.worker).await, [(item, 1, 0)]);
    for change in [
        "INSERT INTO relay_hosted.connection_secret_slots(installation_id,connection_id,purpose,revision)
         SELECT installation_id,$1,'proxy',1 FROM relay_hosted.vault_bindings",
        "INSERT INTO relay_hosted.static_source_provisions(installation_id,operation_id,source_id,proxied,payload_tag)
         SELECT installation_id,gen_random_uuid(),$1,false,decode(repeat('00',32),'hex') FROM relay_hosted.vault_bindings",
        "UPDATE relay_hosted.installations SET account_supply_port=NULL
         WHERE id=(SELECT installation_id FROM relay_hosted.local_account_sources WHERE source_id=$1)",
    ] {
        let mut tx = f.admin.begin().await.unwrap();
        let changed = sqlx::query(change)
            .bind(source)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(changed.rows_affected(), 1);
        let visible: (bool, bool) = sqlx::query_as(
            "SELECT EXISTS(SELECT FROM relay_hosted.text_live_generations WHERE source_id=$1),
                    EXISTS(SELECT FROM relay_hosted.text_supply_binding WHERE id=$2)",
        )
        .bind(source)
        .bind(item)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(visible, (false, false));
        sqlx::query("SET LOCAL ROLE route_worker")
            .execute(&mut *tx)
            .await
            .unwrap();
        assert!(held.quotes(&mut *tx).await.is_empty());
        assert_eq!(
            held.claim_on(&mut *tx, f.space, source, item, 1).await,
            "denied"
        );
        tx.rollback().await.unwrap();
        assert_eq!(held.quotes(&f.worker).await, [(item, 1, 0)]);
    }
}
