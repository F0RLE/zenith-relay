use super::*;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn only_one_publisher_can_take_the_last_place_and_rechecks_do_not_count_twice() {
    let f = Fixture::new().await;
    let sources: Vec<_> = (0..127).map(|_| Uuid::new_v4()).collect();
    sqlx::query(include_str!("../../support/synthetic_provider_slots.sql"))
        .bind(&sources)
        .execute(&f.admin)
        .await
        .unwrap();
    const CHECK: &str = include_str!("../../support/checked_provider_routes.sql");
    sqlx::query(CHECK)
        .bind(&sources[..125])
        .execute(&f.admin)
        .await
        .unwrap();
    let places = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.text_route_slots")
            .fetch_one(&f.admin)
    };
    assert_eq!(places().await.unwrap(), 127);
    let mut first = f.admin.begin().await.unwrap();
    let mut second = f.admin.begin().await.unwrap();
    for (tx, source) in [(&mut first, sources[125]), (&mut second, sources[126])] {
        sqlx::query(CHECK)
            .bind(&[source][..])
            .execute(&mut **tx)
            .await
            .unwrap();
    }
    let check = || sqlx::query("SELECT relay_hosted.check_text_route_capacity($1)").bind(f.scope);
    check().execute(&mut *first).await.unwrap();
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *first)
        .await
        .unwrap();
    let (loser, ()) = tokio::join!(check().execute(&mut *second), async {
        supply_confirmation_race::wait_for_block(&f.admin, pid, "check_text_route_capacity(").await;
        first.commit().await.unwrap();
    });
    assert_eq!(
        loser
            .unwrap_err()
            .as_database_error()
            .unwrap()
            .code()
            .as_deref(),
        Some("RH007")
    );
    second.rollback().await.unwrap();
    sqlx::query(CHECK)
        .bind(&sources[..1])
        .execute(&f.admin)
        .await
        .unwrap();
    check().execute(&f.admin).await.unwrap();
    assert_eq!(places().await.unwrap(), 128);
    let states: Vec<String> = sqlx::query_scalar(
        "SELECT state FROM relay_hosted.text_route_lifecycle WHERE source_id=$1 ORDER BY state",
    )
    .bind(sources[0])
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(states, ["checked", "retired"]);
    assert_eq!(f.sends(), (0, 0));
}

async fn interrupt_route_projection(cluster: &Cluster, admin: &PgPool, origin: &str) {
    // Migration 128 creates the heads table before indexing account supply.
    // Simulate a busy installation, not a modified migration or history row.
    let mut writer = admin.begin().await.unwrap();
    sqlx::query("LOCK TABLE relay_hosted.local_account_supply IN ROW EXCLUSIVE MODE")
        .execute(&mut *writer)
        .await
        .unwrap();
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *writer)
        .await
        .unwrap();
    let mut config = fixture_config();
    config.database.lock_timeout_ms = 1_000;
    let migrator = db::connect(&config, &cluster.dsn("fixture_boot"))
        .await
        .unwrap();
    let (result, ()) = tokio::join!(
        db::migrate(&migrator, origin),
        supply_confirmation_race::wait_for_block(
            admin,
            pid,
            "CREATE TABLE relay_hosted.text_route_heads"
        )
    );
    assert_eq!(result, Err("migration failed"));
    writer.rollback().await.unwrap();
    migrator.close().await;
    let plan = db::upgrade_plan(admin, origin).await.unwrap();
    assert_eq!(plan.installed, 127);
    assert_eq!(plan.pending.first(), Some(&128));
    assert!(db::check_installation(admin, origin).await.is_err());
    let rolled_back: bool =
        sqlx::query_scalar("SELECT to_regclass('relay_hosted.text_route_heads') IS NULL")
            .fetch_one(admin)
            .await
            .unwrap();
    assert!(rolled_back);
}

const SITE: &str = "https://relay.example";

async fn account_projection_at(cluster: &Cluster, version: i64) -> (PgPool, Uuid) {
    let (admin, scope) = server_dispatch_cases::scale_at(cluster, version, SITE).await;
    let removed = sqlx::query(
        "UPDATE relay_hosted.local_account_supply a SET configured=false
         FROM relay_hosted.local_account_sources s WHERE s.source_id=a.source_id
         AND s.capacity_key=(SELECT capacity_key FROM relay_hosted.local_account_rotation
             ORDER BY capacity_key LIMIT 1)",
    )
    .execute(&admin)
    .await
    .unwrap();
    assert_eq!(removed.rows_affected(), 10);
    (admin, scope)
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn shared_route_evidence_preserves_the_full_and_targeted_supply_on_upgrade() {
    let cluster = Cluster::new();
    let (admin, scope) = account_projection_at(&cluster, 161).await;
    let expired: Uuid = sqlx::query_scalar(
        "UPDATE relay_hosted.local_account_supply SET ready_until=now()-interval '1 second'
         WHERE item=(SELECT item FROM relay_hosted.text_route_heads
            WHERE account AND admitted AND model='scale-1' ORDER BY item LIMIT 1)
         RETURNING source_id",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    let read = async || {
        let mut sets = Vec::new();
        for (wire, fresh, target, count) in [
            ("responses", false, None, 999),
            ("responses", true, None, 998),
            ("responses", false, Some(expired), 1),
            ("responses", true, Some(expired), 0),
            ("messages", false, None, 0),
        ] {
            let rows: Vec<Value> = sqlx::query_scalar(
                "SELECT to_jsonb(b) FROM relay_hosted.text_compatible_supply(
                    $1,'scale-1',1048576,16384,1,4096,65,$2,$3,$4) b ORDER BY b.id",
            )
            .bind(scope)
            .bind(fresh)
            .bind(wire)
            .bind(target)
            .fetch_all(&admin)
            .await
            .unwrap();
            assert_eq!(rows.len(), count);
            sets.push(rows);
        }
        sets
    };
    // Compare the entire projection, including absent keys versus JSON null.
    // Only the synthetic endpoint changes for the native Messages shape.
    let quotes = || {
        sqlx::query_scalar::<_, Value>(
            "SELECT jsonb_build_array(
                relay_hosted.text_quote_item(b,1024,42,false,0,true,NULL,NULL,NULL,NULL,NULL),
                relay_hosted.text_quote_item(b,1024,0,true,2,false,false,NULL,b.source_id,
                    jsonb_build_object('slots',2),1),
                relay_hosted.text_quote_item(b,1024,NULL,false,0,false,false,NULL,b.source_id,NULL,0),
                relay_hosted.text_quote_item(jsonb_populate_record(b,jsonb_build_object(
                    'base_url','https://api.anthropic.com/v1/messages')),
                    1024,42,false,0,true,true,'fixture',NULL,NULL,NULL))
            FROM relay_hosted.text_compatible_supply(
                $1,'scale-1',1048576,16384,1,4096,65,false,'responses',$2) b",
        )
        .bind(scope)
        .bind(expired)
        .fetch_one(&admin)
    };
    let before = read().await;
    let mut original = quotes().await.unwrap();
    assert_eq!(original[0].get("plan_connector"), Some(&Value::Null));
    assert!(original[0].get("account").is_none());
    assert!(original[0].get("message_features").is_none());
    assert_eq!(
        original[1]["account"],
        json!({"slots": 2, "physical": expired, "occupied": 1})
    );
    assert_eq!(original[2].get("account"), Some(&Value::Null));
    assert_eq!(original[3]["message_features"], json!([]));
    // 0187 splits streaming evidence from plain Messages evidence. An
    // unqualified legacy item must gain exactly the empty stream feature list.
    assert!(original[3].get("message_stream_features").is_none());
    original[3]["message_stream_features"] = json!([]);
    db::migrate(&admin, SITE).await.unwrap();
    assert!(read().await == before, "supply evidence changed on upgrade");
    assert_eq!(quotes().await.unwrap(), original);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn interrupted_projection_preserves_account_bindings_without_readmitting_a_withdrawn_card() {
    let cluster = Cluster::new();
    let (admin, scope) = account_projection_at(&cluster, 127).await;
    let bindings = || {
        sqlx::query_as::<_, (Uuid, Uuid, Uuid, String, bool)>(
            "SELECT a.item,s.source_id,s.capacity_key,s.model,a.configured
             FROM relay_hosted.local_account_supply a JOIN relay_hosted.local_account_sources s
             USING (installation_id,source_id) ORDER BY a.item",
        )
        .fetch_all(&admin)
    };
    let before = bindings().await.unwrap();
    assert_eq!(before.len(), 10_000);
    interrupt_route_projection(&cluster, &admin, SITE).await;
    assert!(bindings().await.unwrap() == before);
    db::migrate(&admin, SITE).await.unwrap();
    db::check_installation(&admin, SITE).await.unwrap();
    assert!(bindings().await.unwrap() == before);
    let counts: (i64, i64, bool) = sqlx::query_as(
        "SELECT count(*),count(DISTINCT r.resource_id),bool_and(a.configured AND s.capacity_key=r.resource_id)
         FROM relay_hosted.current_text_routes r
         JOIN relay_hosted.local_account_supply a ON a.item=r.item
         JOIN relay_hosted.local_account_sources s ON s.source_id=a.source_id
         WHERE r.account AND r.admitted AND r.scope_id=$1",
    )
    .bind(scope)
    .fetch_one(&admin)
    .await
    .unwrap();
    assert_eq!(counts, (9_990, 999, true));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn upgrading_an_occupied_pool_preserves_receipts_and_does_not_revive_retired_sources() {
    let cluster = Cluster::new();
    let db = Fixture::database_at(&cluster, 127).await;
    crate::held_request::install_pre_upgrade_worker(&cluster, &db).await;
    let (scope, space, key, bearer) = Fixture::seed_workspace(&db).await;
    let merchant = payment::Adapter::new(&db, "sandbox", payment::Adapter::signing_key()).await;
    payment::invoice(&db, space, merchant.binding, "prior", CREDIT).await;
    reconcile_paid(&db, &merchant, &merchant.paid("prior-paid", "prior"))
        .await
        .unwrap();
    let worker = db::connect(&fixture_config(), &cluster.dsn("route_worker"))
        .await
        .unwrap();
    let a = Source::new().await;
    let b = Source::new().await;
    sqlx::query(include_str!("../../support/synthetic_provider_slots.sql"))
        .bind(&[a.id, b.id][..])
        .execute(&db)
        .await
        .unwrap();
    for source in [&a, &b] {
        stock(
            &db,
            scope,
            source,
            source.item,
            MODEL,
            1000,
            ["1", ".1", "2"],
        )
        .await;
    }
    publish(&db, a.item, 1, None).await;
    refund_race::owner_session(&db).await;
    let reserve = || Held::reserve_using(&worker, &db, ORIGIN, key, &bearer, MODEL, space);
    let prior = reserve().await;
    assert_eq!(
        prior.claim_on(&worker, space, b.id, b.item, 1).await,
        "claimed"
    );
    assert_eq!(prior.finish(&worker, "completed").await, "settled");
    let receipt = || {
        sqlx::query_scalar::<_, Value>(
            "SELECT jsonb_build_array(jsonb_strip_nulls(to_jsonb(r)),to_jsonb(p),to_jsonb(o),to_jsonb(rate))
             FROM relay_hosted.text_requests r
             JOIN relay_hosted.text_purchase_attempts p USING(attempt_id)
             JOIN relay_hosted.text_offers o ON o.id=r.offer_id
             JOIN relay_hosted.text_purchase_rates rate ON (rate.item,rate.revision)=(p.item,p.rate_revision)
             WHERE r.id=$1",
        )
        .bind(prior.id)
        .fetch_one(&db)
    };
    let original = receipt().await.unwrap();
    for (action, expected) in [("trash", 0_i64), ("remove", 1)] {
        let state: String = sqlx::query_scalar(
            "SELECT relay_hosted.change_source_serving($1,$2,$3,gen_random_uuid(),$4,$5,false)",
        )
        .bind(ORIGIN)
        .bind(refund_race::OWNER)
        .bind(b.id)
        .bind(expected)
        .bind(action)
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(state, "applied");
    }
    // A newer check is not permission to replace an admitted supplier.
    let observed: Uuid = sqlx::query_scalar(
        "WITH observed AS (
            INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,proxy_revision,
                uses_proxy,base_url,model,source_label,max_input_bytes,max_output_tokens,tokens_per_byte,
                overhead_tokens,close_after_s,valid_until)
            SELECT gen_random_uuid(),scope_id,source_id,provider_revision,proxy_revision,uses_proxy,
                base_url,model,source_label,max_input_bytes,max_output_tokens,tokens_per_byte,
                overhead_tokens,close_after_s,valid_until FROM relay_hosted.text_inventory WHERE id=$1
            RETURNING id,scope_id,model)
         INSERT INTO relay_hosted.text_model_rules(id,scope_id,model) SELECT * FROM observed RETURNING id",
    )
    .bind(a.item)
    .fetch_one(&db)
    .await
    .unwrap();
    let hold = reserve().await;
    let selection = hold.quotes(&worker).await;
    assert_eq!(selection.len(), 1);
    assert_eq!(selection[0].0, a.item);
    let before = hold.projection(&worker).await;
    interrupt_route_projection(&cluster, &db, ORIGIN).await;
    assert_eq!(receipt().await.unwrap(), original);
    assert_eq!(hold.projection(&worker).await, before);
    let cfg = cluster.temp.path().join("upgrade.toml");
    fs::write(&cfg, include_str!("../../../config.example.toml")).unwrap();
    let exact = || {
        cluster
            .cli("fixture_boot", &cfg)
            .args(["upgrade-check", "--exact"])
            .output()
            .unwrap()
    };
    let blocked = exact();
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stdout).contains("Pending migrations: 128,"));
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("requires an exact schema match"));
    let resumed = cluster
        .cli("fixture_boot", &cfg)
        .arg("migrate")
        .status()
        .unwrap();
    assert!(resumed.success());
    let ready = exact();
    assert!(ready.status.success());
    assert!(String::from_utf8_lossy(&ready.stdout).contains("No pending migrations."));
    db::check_installation(&db, ORIGIN).await.unwrap();
    text_fixture_store::apply_inference_grants(&db).await;
    zenith_relay_hosted::inference::check_worker(&worker, ORIGIN)
        .await
        .unwrap();
    assert_eq!(hold.quotes(&worker).await, selection);
    assert_eq!(hold.projection(&worker).await, before);
    let privileges: Vec<bool> = sqlx::query_scalar(
        "SELECT has_function_privilege(oid,'EXECUTE') FROM pg_proc
         WHERE pronamespace='relay_hosted'::regnamespace AND proname='text_quote_item'",
    )
    .fetch_all(&worker)
    .await
    .unwrap();
    assert_eq!(privileges, [false]);
    // Same inventory and budget, different storage. Compare quotes, never
    // dispatch a second request. Keep the original array in the old hold.
    let shadow = reserve().await;
    assert_eq!(shadow.quotes(&worker).await, selection);
    let same: bool = sqlx::query_scalar(
        "SELECT a.supply_set_id IS NULL AND b.supply_items IS NULL AND b.supply_set_id IS NOT NULL
                AND a.supply_items=relay_hosted.text_supply_items(b)
         FROM relay_hosted.text_requests a CROSS JOIN relay_hosted.text_requests b
         WHERE a.id=$1 AND b.id=$2",
    )
    .bind(hold.id)
    .bind(shadow.id)
    .fetch_one(&db)
    .await
    .unwrap();
    assert!(same);
    assert_eq!(shadow.finish(&worker, "not_sent").await, "released");
    assert_eq!(receipt().await.unwrap(), original);
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT item,state FROM relay_hosted.text_route_lifecycle WHERE scope_id=$1 ORDER BY state",
    )
    .bind(scope)
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(
        rows,
        [
            (a.item, "active".into()),
            (observed, "checked".into()),
            (b.item, "retired".into())
        ]
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.text_route_slots")
            .fetch_one(&db)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        hold.claim_on(&worker, space, b.id, b.item, 1).await,
        "denied"
    );
    assert_eq!(
        hold.claim_on(&worker, space, a.id, a.item, 1).await,
        "claimed"
    );
    assert_eq!(hold.finish(&worker, "completed").await, "settled");
    payment::assert_wallet(&db, space, CREDIT - 7000, 7).await;
    assert_eq!(
        a.provider.sends.load(SeqCst) + b.provider.sends.load(SeqCst),
        0
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn withdrawal_fences_new_claims_but_the_old_attempt_keeps_the_shared_slot() {
    let f = Fixture::new().await;
    let (alias, physical) = shared_account(&f).await;
    let first = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(first.claim(&f, f.a.id, f.a.item, 1).await);
    let next = Held::reserve_model(&f, f.key, &f.bearer, OTHER_MODEL).await;
    let state = || {
        sqlx::query_as::<_, (String, Uuid, bool)>(
            "SELECT state,resource_id,relay_hosted.text_capacity_busy($2)
             FROM relay_hosted.text_route_lifecycle WHERE item=$1",
        )
        .bind(f.a.item)
        .bind(f.b.id)
        .fetch_one(&f.admin)
    };
    assert_eq!(state().await.unwrap(), ("active".into(), physical, true));
    sqlx::query("UPDATE relay_hosted.local_account_supply SET configured=false WHERE item=$1")
        .bind(f.a.item)
        .execute(&f.admin)
        .await
        .unwrap();
    assert_eq!(state().await.unwrap(), ("draining".into(), physical, true));
    assert_eq!(
        next.claim_on(&f.worker, f.space, f.b.id, alias, 1).await,
        "busy"
    );
    assert_eq!(first.finish(&f.worker, "completed").await, "settled");
    assert_eq!(state().await.unwrap(), ("retired".into(), physical, false));
    assert!(next.claim(&f, f.b.id, alias, 1).await);
    assert_eq!(next.finish(&f.worker, "completed").await, "settled");
    assert_eq!(f.sends(), (0, 0));
}
