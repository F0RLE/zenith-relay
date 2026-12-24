use super::*;

async fn lower_purchase_price<'e>(db: impl PgExecutor<'e>, item: Uuid) {
    let result = sqlx::query(
        "WITH price AS (
            INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
            VALUES($1,2,1,.25,4) RETURNING item
         ) UPDATE relay_hosted.text_model_rules SET purchase_revision=2 FROM price WHERE id=item",
    )
    .bind(item)
    .execute(db)
    .await
    .unwrap();
    assert_eq!(result.rows_affected(), 1);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn cold_listing_falls_back_without_turning_catalog_visibility_into_dispatch() {
    let f = Fixture::new().await;
    let listing = async || {
        sqlx::query_as::<_, (bool, bool, Vec<Uuid>)>(
            "SELECT relay_hosted.listed_text_supply(o,false),relay_hosted.listed_text_supply(o,true),
                ARRAY(SELECT s.id FROM relay_hosted.text_offer_supply(o) s ORDER BY s.id)
             FROM relay_hosted.text_offers o WHERE o.id=$1 AND o.source_id=$2
                AND (relay_hosted.current_text_supply_ref(o.id,false)).snapshot IS NULL
                AND (relay_hosted.current_text_supply_ref(o.id,true)).snapshot IS NULL",
        )
        .bind(f.offer)
        .bind(f.a.id)
        .fetch_one(&f.admin)
        .await
        .unwrap()
    };
    let mut both = vec![f.a.item, f.b.item];
    both.sort();
    sqlx::query("TRUNCATE relay_hosted.text_supply_cache")
        .execute(&f.admin)
        .await
        .unwrap();
    assert_eq!(listing().await, (true, true, both));
    for source in [&f.a, &f.b] {
        sqlx::query(
            "WITH settings AS (
                INSERT INTO relay_hosted.source_probe_settings(installation_id,source_id,revision,interval_s)
                SELECT installation_id,$1,1,60 FROM relay_hosted.service_control RETURNING installation_id
             ) INSERT INTO relay_hosted.source_probe_jobs(item,installation_id,settings_revision,rate_revision,failures,due_at)
                SELECT $2,installation_id,1,1,1,now() FROM settings",
        )
        .bind(source.id)
        .bind(source.item)
        .execute(&f.admin)
        .await
        .unwrap();
        if source.id == f.a.id {
            assert_eq!(listing().await, (true, true, vec![f.b.item]));
            let hold = Held::reserve(&f, f.key, &f.bearer).await;
            assert_eq!(hold.quotes(&f.worker).await, [(f.b.item, 1, 1600)]);
            assert_eq!(hold.finish(&f.worker, "not_sent").await, "released");
        }
    }
    assert_eq!(listing().await, (true, false, vec![]));
    sqlx::query(
        "INSERT INTO relay_hosted.source_model_blocks(installation_id,source_id,model)
         SELECT installation_id,source_id,$1 FROM relay_hosted.source_probe_settings",
    )
    .bind(MODEL)
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(listing().await, (false, false, vec![]));
    payment::assert_wallet(&f.admin, f.space, CREDIT, 3).await;
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn streaming_quote_keeps_its_own_members_after_new_evidence_and_eviction() {
    let f = Fixture::new().await;
    let q = text_stream_fixture::qualifier(&f).await;
    text_stream_fixture::qualify(&f, &q, &f.a).await;
    let json = Held::reserve(&f, f.key, &f.bearer).await;
    let streaming = || {
        Held::reserve_http(
            &f.worker,
            &f.admin,
            &f.origin,
            (f.key, &f.bearer),
            MODEL,
            f.space,
            true,
        )
    };
    let old = streaming().await;
    assert_eq!(json.quotes(&f.worker).await.len(), 2);
    assert_eq!(old.quotes(&f.worker).await, [(f.a.item, 1, 2300)]);
    let warm = old.projection(&f.worker).await;
    let evicted = sqlx::query("DELETE FROM relay_hosted.text_supply_cache WHERE streaming")
        .execute(&f.admin)
        .await
        .unwrap();
    assert_eq!(evicted.rows_affected(), 1);
    assert_eq!(old.projection(&f.worker).await, warm);
    text_stream_fixture::qualify(&f, &q, &f.b).await;
    let new = streaming().await;
    assert_eq!(new.quotes(&f.worker).await.len(), 2);
    assert_eq!(old.quotes(&f.worker).await, [(f.a.item, 1, 2300)]);
    assert!(!old.claim(&f, f.b.id, f.b.item, 1).await);
    for hold in [json, old, new] {
        assert_eq!(hold.finish(&f.worker, "not_sent").await, "released");
    }
    payment::assert_wallet(&f.admin, f.space, CREDIT, 7).await;
    assert_eq!(f.sends(), (1, 1)); // Only the two explicit stream checks.
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn pinned_quotes_match_live_reads_and_never_override_withdrawal() {
    let f = Fixture::new().await;
    let hold = Held::reserve(&f, f.key, &f.bearer).await;
    let current = || {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM relay_hosted.text_requests r
             CROSS JOIN LATERAL relay_hosted.current_text_supply_ref(r.offer_id,r.streaming) c
             WHERE r.id=$1 AND c.snapshot=r.supply_set_id)",
        )
        .bind(hold.id)
        .fetch_one(&f.admin)
    };
    let warm = hold.projection(&f.worker).await;
    assert_eq!(warm["items"].as_array().unwrap().len(), 2);
    assert!(current().await.unwrap());
    for eviction in [
        "UPDATE relay_hosted.text_supply_cache SET valid_until=now()-interval '1 second'",
        "DELETE FROM relay_hosted.text_supply_cache",
    ] {
        let mut tx = f.admin.begin().await.unwrap();
        let changed = sqlx::query(eviction).execute(&mut *tx).await.unwrap();
        assert!(changed.rows_affected() > 0);
        sqlx::query("SET LOCAL ROLE route_worker")
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(hold.projection(&mut *tx).await, warm);
        tx.rollback().await.unwrap();
    }
    assert!(current().await.unwrap());
    sqlx::query(
        "INSERT INTO relay_hosted.source_model_blocks(installation_id,source_id,model)
         SELECT installation_id,$1,$2 FROM relay_hosted.service_control",
    )
    .bind(f.b.id)
    .bind(MODEL)
    .execute(&f.admin)
    .await
    .unwrap();
    assert!(!current().await.unwrap());
    assert_eq!(hold.quotes(&f.worker).await, [(f.a.item, 1, 2300)]);
    assert!(!hold.claim(&f, f.b.id, f.b.item, 1).await);
    assert!(hold.claim(&f, f.a.id, f.a.item, 1).await);
    assert_eq!(hold.finish(&f.worker, "completed").await, "settled");
    verify_receipt(&f.admin, hold.id, f.a.item, 3500, 2300, "2300").await;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3500, 3).await;
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn a_cache_miss_during_renewal_serves_the_reader_but_does_not_publish_a_gap() {
    let f = Fixture::new().await;
    seed_account_binding(&f).await;
    let mut heartbeat = f.admin.begin().await.unwrap();
    // Hold the same lock as refresh_local_account_supply across the miss.
    // No sleeps: the only source visible to the reader is the second one.
    sqlx::query(
        "UPDATE relay_hosted.local_account_supply SET ready_until='-infinity' WHERE item=$1",
    )
    .bind(f.a.item)
    .execute(&f.admin)
    .await
    .unwrap();
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('local-rotation:'||$1::uuid::text,0))",
    )
    .bind(f.scope)
    .execute(&mut *heartbeat)
    .await
    .unwrap();
    sqlx::query("UPDATE relay_hosted.local_account_supply SET ready_until=now()+interval '15 seconds' WHERE item=$1")
        .bind(f.a.item)
        .execute(&mut *heartbeat)
        .await
        .unwrap();
    let prepare = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT (relay_hosted.prepare_text_supply(o,false)).snapshot
             FROM relay_hosted.text_offers o WHERE o.id=$1",
        )
        .bind(f.offer)
        .fetch_one(&f.admin)
    };
    let cached = || {
        sqlx::query_scalar::<_, Option<i64>>(
            "SELECT (relay_hosted.current_text_supply_ref($1,false)).snapshot",
        )
        .bind(f.offer)
        .fetch_one(&f.admin)
    };
    let prior = tokio::time::timeout(Duration::from_secs(3), prepare())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cached().await.unwrap(), None);
    heartbeat.commit().await.unwrap();
    let next = prepare().await.unwrap();
    assert_eq!(cached().await.unwrap(), Some(next));
    let sets: Vec<Vec<Uuid>> = sqlx::query_scalar(
        "SELECT items FROM relay_hosted.text_supply_sets WHERE id=ANY($1) ORDER BY cardinality(items)",
    )
    .bind(&[prior, next][..])
    .fetch_all(&f.admin)
    .await
    .unwrap();
    let mut both = vec![f.a.item, f.b.item];
    both.sort();
    assert_eq!(sets, [vec![f.b.item], both]);
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn maintenance_skips_in_use_recent_locked_and_receipted_sets() {
    let f = Fixture::new().await;
    // Age the synthetic evidence at insertion, never rewrite sealed receipts.
    sqlx::query(
        "ALTER TABLE relay_hosted.text_supply_sets ALTER COLUMN created_at
         SET DEFAULT clock_timestamp()-interval '31 days'",
    )
    .execute(&f.admin)
    .await
    .unwrap();
    let paid = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(paid.claim(&f, f.a.id, f.a.item, 1).await);
    assert_eq!(paid.finish(&f.worker, "completed").await, "settled");
    lower_purchase_price(&f.admin, f.b.item).await;
    let open = Held::reserve(&f, f.key, &f.bearer).await;
    let save = |item: Uuid| {
        sqlx::query_scalar::<_, i64>("SELECT relay_hosted.intern_text_supply($1,ARRAY[$2::uuid])")
            .bind(f.scope)
            .bind(item)
            .fetch_one(&f.admin)
    };
    let locked = save(f.a.item).await.unwrap();
    let orphan = save(f.b.item).await.unwrap();
    sqlx::query("ALTER TABLE relay_hosted.text_supply_sets ALTER COLUMN created_at SET DEFAULT clock_timestamp()")
        .execute(&f.admin).await.unwrap();
    let current = sqlx::query_scalar::<_, i64>(
        "INSERT INTO relay_hosted.text_supply_sets(scope_id,fingerprint,collision,items,rates,rules)
         SELECT scope_id,relay_hosted.text_supply_fingerprint(items,rates,ARRAY[99::bigint]),
             0,items,rates,ARRAY[99::bigint] FROM relay_hosted.text_supply_sets WHERE id=$1 RETURNING id",
    )
    .bind(orphan)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    let mut reader = f.admin.begin().await.unwrap();
    sqlx::query("SELECT id FROM relay_hosted.text_supply_sets WHERE id=$1 FOR KEY SHARE")
        .bind(locked)
        .fetch_one(&mut *reader)
        .await
        .unwrap();
    sqlx::query("UPDATE relay_hosted.text_supply_cache SET valid_until=now()-interval '1 minute'")
        .execute(&f.admin)
        .await
        .unwrap();
    let maintenance =
        || sqlx::query("SELECT relay_hosted.purge_text_route_hints()").execute(&f.worker);
    let unused = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT s.id FROM relay_hosted.text_supply_sets s
             WHERE NOT EXISTS(SELECT FROM relay_hosted.text_requests r WHERE r.supply_set_id=s.id)
             ORDER BY s.id",
        )
        .fetch_all(&f.admin)
    };
    tokio::time::timeout(Duration::from_secs(3), maintenance())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(unused().await.unwrap(), [locked, current]);
    reader.commit().await.unwrap();
    maintenance().await.unwrap(); // Reach the end and restart the next sweep.
    maintenance().await.unwrap();
    assert_eq!(unused().await.unwrap(), [current]);
    assert_eq!(open.quotes(&f.worker).await.len(), 2);
    assert!(open.claim(&f, f.b.id, f.b.item, 2).await);
    assert_eq!(open.finish(&f.worker, "completed").await, "settled");
    verify_receipt(&f.admin, paid.id, f.a.item, 3500, 2300, "2300").await;
    verify_receipt(&f.admin, open.id, f.b.item, 3500, 1400, "1400").await;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 7000, 5).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn a_price_published_during_selection_never_enters_the_earlier_snapshot() {
    let f = Fixture::new().await;
    // Stop after eligibility was read. The second connection can publish a
    // still-affordable price before the first connection saves the set.
    sqlx::query(
        "CREATE OR REPLACE FUNCTION relay_hosted.text_stream_available(item_id uuid)
         RETURNS boolean LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
         BEGIN PERFORM pg_advisory_xact_lock_shared(137,1); RETURN true; END $$",
    )
    .execute(&f.admin)
    .await
    .unwrap();
    let mut editor = f.admin.begin().await.unwrap();
    let pid = sqlx::query_scalar("SELECT pg_backend_pid() FROM pg_advisory_xact_lock(137,1)")
        .fetch_one(&mut *editor)
        .await
        .unwrap();
    let prepare = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT (relay_hosted.prepare_text_supply(o,true)).snapshot
             FROM relay_hosted.text_offers o WHERE o.id=$1",
        )
        .bind(f.offer)
        .fetch_one(&f.admin)
    };
    let (before, ()) = tokio::join!(prepare(), async {
        supply_confirmation_race::wait_for_block(&f.admin, pid, "prepare_text_supply(").await;
        lower_purchase_price(&mut *editor, f.b.item).await;
        editor.commit().await.unwrap();
    });
    let first = before.unwrap();
    let second = prepare().await.unwrap();
    let revisions: Vec<i64> = sqlx::query_scalar(
        "SELECT rates[array_position(items,$1)] FROM relay_hosted.text_supply_sets
         WHERE id=ANY($2) ORDER BY id",
    )
    .bind(f.b.item)
    .bind(&[first, second][..])
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(revisions, [1, 2]);
    assert_eq!(prepare().await.unwrap(), second);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn cheaper_new_revision_is_only_eligible_for_new_requests() {
    let f = Fixture::new().await;
    let old = Held::reserve(&f, f.key, &f.bearer).await;
    let mut price = f.admin.begin().await.unwrap();
    let set = |statement: &Held| {
        sqlx::query_scalar::<_, i64>(
            "SELECT supply_set_id FROM relay_hosted.text_requests WHERE id=$1",
        )
        .bind(statement.id)
        .fetch_one(&f.admin)
    };
    lower_purchase_price(&mut *price, f.b.item).await;
    price.rollback().await.unwrap();
    let same = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(set(&same).await.unwrap(), set(&old).await.unwrap());
    assert_eq!(same.finish(&f.worker, "not_sent").await, "released");
    lower_purchase_price(&f.admin, f.b.item).await;
    let new = Held::reserve(&f, f.key, &f.bearer).await;
    assert_ne!(set(&new).await.unwrap(), set(&old).await.unwrap());
    assert_eq!(old.quotes(&f.worker).await, [(f.a.item, 1, 2300)]);
    assert!(!old.claim(&f, f.b.id, f.b.item, 1).await);
    assert!(!old.claim(&f, f.b.id, f.b.item, 2).await);
    assert!(new.quotes(&f.worker).await.contains(&(f.b.item, 2, 1400)));
    assert!(new.claim(&f, f.b.id, f.b.item, 2).await);
    assert_eq!(new.finish(&f.worker, "completed").await, "settled");
    assert_eq!(old.finish(&f.worker, "not_sent").await, "released");
    verify_receipt(&f.admin, new.id, f.b.item, 3500, 1400, "1400").await;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3500, 7).await;
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn competing_writers_share_an_exact_set_and_a_collision_is_not_a_match() {
    let f = Fixture::new().await;
    // Force all candidates into one bucket on this disposable database.
    sqlx::query(
        "CREATE OR REPLACE FUNCTION relay_hosted.text_supply_fingerprint(items uuid[], rates bigint[], rules bigint[])
         RETURNS bytea LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
         AS $$ SELECT decode(repeat('55',32),'hex') $$",
    )
    .execute(&f.admin)
    .await
    .unwrap();
    let save = |items: Vec<Uuid>| {
        sqlx::query_scalar::<_, i64>("SELECT relay_hosted.intern_text_supply($1,$2)")
            .bind(f.scope)
            .bind(items)
    };
    let mut first = f.admin.begin().await.unwrap();
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *first)
        .await
        .unwrap();
    let id = save(vec![f.a.item, f.b.item])
        .fetch_one(&mut *first)
        .await
        .unwrap();
    let (second, ()) = tokio::join!(save(vec![f.b.item, f.a.item]).fetch_one(&f.admin), async {
        supply_confirmation_race::wait_for_block(&f.admin, pid, "intern_text_supply(").await;
        first.commit().await.unwrap();
    });
    assert_eq!(second.unwrap(), id);
    let single = save(vec![f.a.item]).fetch_one(&f.admin).await.unwrap();
    assert_ne!(single, id);
    assert_eq!(
        save(vec![f.a.item]).fetch_one(&f.admin).await.unwrap(),
        single
    );
    let sets: Vec<Vec<Uuid>> =
        sqlx::query_scalar("SELECT items FROM relay_hosted.text_supply_sets ORDER BY collision")
            .fetch_all(&f.admin)
            .await
            .unwrap();
    let mut expected = vec![f.a.item, f.b.item];
    expected.sort();
    assert_eq!(sets, [expected, vec![f.a.item]]);
    for (scope, items) in [
        (Uuid::new_v4(), vec![f.a.item]),
        (f.scope, vec![f.a.item, f.a.item]),
        (f.scope, vec![f.a.item, Uuid::new_v4()]),
        (f.scope, vec![]),
    ] {
        let err = sqlx::query("SELECT relay_hosted.intern_text_supply($1,$2)")
            .bind(scope)
            .bind(items)
            .execute(&f.admin)
            .await
            .unwrap_err();
        assert_eq!(
            err.as_database_error().unwrap().code().as_deref(),
            Some("22023")
        );
    }
    let denied = save(vec![f.a.item]).fetch_one(&f.worker).await.unwrap_err();
    assert_eq!(
        denied.as_database_error().unwrap().code().as_deref(),
        Some("42501")
    );
}
