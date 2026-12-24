use super::*;

struct Rotation {
    op: Uuid,
    scope: Uuid,
    revision: String,
    mode: &'static str,
    order: Vec<Uuid>,
}

impl Rotation {
    fn new(view: &Value, mode: &'static str, order: Vec<Uuid>) -> Self {
        Self {
            op: Uuid::new_v4(),
            scope: serde_json::from_value(view["scope_id"].clone()).unwrap(),
            revision: view["revision"].as_str().unwrap().into(),
            mode,
            order,
        }
    }

    async fn save<'e>(&self, db: impl PgExecutor<'e>, tag: &[u8]) -> sqlx::Result<String> {
        sqlx::query_scalar("SELECT relay_hosted.change_pool_rotation($1,$2,$3,$4,$5,$6,$7)")
            .bind(ORIGIN)
            .bind(tag)
            .bind(self.op)
            .bind(self.scope)
            .bind(&self.revision)
            .bind(self.mode)
            .bind(&self.order)
            .fetch_one(db)
            .await
    }

    async fn limits(&self, db: &PgPool, edits: &Value) -> sqlx::Result<String> {
        sqlx::query_scalar("SELECT relay_hosted.change_pool_rotation($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(ORIGIN)
            .bind(OWNER)
            .bind(self.op)
            .bind(self.scope)
            .bind(&self.revision)
            .bind(self.mode)
            .bind(&self.order)
            .bind(edits)
            .fetch_one(db)
            .await
    }

    fn automatic(view: &Value) -> Self {
        let ids = view["members"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| serde_json::from_value(row["source_id"].clone()).unwrap())
            .collect();
        Self::new(view, "automatic", ids)
    }
}

async fn read(db: &PgPool, tag: &[u8]) -> Option<Value> {
    sqlx::query_scalar("SELECT relay_hosted.owner_pool_rotation($1,$2)")
        .bind(ORIGIN)
        .bind(tag)
        .fetch_one(db)
        .await
        .unwrap()
}

fn member(view: &Value, id: Uuid) -> &Value {
    view["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["source_id"] == json!(id))
        .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn owner_limits_are_atomic_and_a_dispatch_survives_worker_restart() {
    let mut f = Fixture::new().await;
    owner_session(&f.admin).await;
    customer_reader::setup_reader(&f).await;
    let reader = customer_reader::Reader::new(&f, f.space, 32).await;
    let pool = &reader.pool;
    let initial = read(pool, OWNER).await.unwrap();
    let change = Rotation::automatic(&initial);
    let edits = json!([{"source_id":f.b.id,"max_concurrency":0,"requests_per_minute":1}]);
    let bad = json!([edits[0],{"source_id":f.a.id,"max_concurrency":33,"requests_per_minute":1}]);
    assert_eq!(change.limits(pool, &bad).await.unwrap(), "invalid");
    assert_eq!(read(pool, OWNER).await.unwrap(), initial);
    assert!(change.limits(&f.worker, &edits).await.is_err());
    for _ in 0..2 {
        assert_eq!(change.limits(pool, &edits).await.unwrap(), "applied");
    }
    assert_eq!(change.save(pool, OWNER).await.unwrap(), "conflict");
    let saved = read(pool, OWNER).await.unwrap();
    assert_ne!(saved["revision"], initial["revision"]);
    assert_eq!(member(&saved, f.b.id)["max_concurrency"], 0);
    assert_eq!(member(&saved, f.b.id)["requests_per_minute"], 1);
    assert_eq!(member(&saved, f.b.id)["slots"], 1);
    sqlx::query("SELECT relay_hosted.executor_pulse($1,$2,2,3,1,912,'{}'::jsonb)")
        .bind(ORIGIN)
        .bind(Uuid::new_v4())
        .execute(&f.worker)
        .await
        .unwrap();
    sqlx::query("UPDATE relay_hosted.text_api_windows SET slots=2 WHERE source_id=$1")
        .bind(f.b.id)
        .execute(&f.admin)
        .await
        .unwrap();
    let view = read(pool, OWNER).await.unwrap();
    assert_eq!(
        view["executor"],
        json!({"active":2,"capacity":3,"waiting":1})
    );
    assert_eq!(member(&view, f.b.id)["slots"], 2);
    assert_eq!(view["revision"], saved["revision"]);
    sqlx::query(
        "UPDATE relay_hosted.executor_pressure SET observed_at=now()-interval '11 seconds'",
    )
    .execute(&f.admin)
    .await
    .unwrap();
    let stale = read(pool, OWNER).await.unwrap();
    assert!(stale.get("executor").is_none());
    assert_eq!(member(&stale, f.b.id)["slots"], 1);
    assert_eq!(stale["revision"], saved["revision"]);
    let first = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(first.claim(&f, f.b.id, f.b.item, 1).await);
    let busy = read(pool, OWNER).await.unwrap();
    assert_eq!(busy["revision"], saved["revision"]);
    assert_eq!(member(&busy, f.b.id)["active"], 1);
    assert_eq!(member(&busy, f.b.id)["pressure"], "minute");
    assert_eq!(first.finish(&f.worker, "completed").await, "settled");
    f.restart().await;
    let second = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(
        second
            .claim_on(&f.worker, f.space, f.b.id, f.b.item, 1)
            .await,
        "busy"
    );
    assert!(second.claim(&f, f.a.id, f.a.item, 1).await);
    assert_eq!(second.finish(&f.worker, "completed").await, "settled");
    sqlx::query("UPDATE relay_hosted.member_minute_claims SET sent_at=now()-interval '1 minute'")
        .execute(&f.admin)
        .await
        .unwrap();
    let third = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(third.claim(&f, f.b.id, f.b.item, 1).await);
    assert_eq!(third.finish(&f.worker, "completed").await, "settled");
    sqlx::query("SELECT relay_hosted.purge_text_route_hints()")
        .execute(&f.worker)
        .await
        .unwrap();
    let retained: i64 =
        sqlx::query_scalar("SELECT count(*) FROM relay_hosted.member_minute_claims")
            .fetch_one(&f.admin)
            .await
            .unwrap();
    assert_eq!(retained, 1);
    assert_eq!(
        member(&read(pool, OWNER).await.unwrap(), f.b.id)["pressure"],
        "minute"
    );
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn two_workers_share_one_minute_even_when_the_trained_window_has_room() {
    let f = Fixture::new().await;
    owner_session(&f.admin).await;
    let view = read(&f.admin, OWNER).await.unwrap();
    let mut edits = json!([{"source_id":f.b.id,"max_concurrency":2,"requests_per_minute":0}]);
    for rpm in [0, 1] {
        edits[0]["requests_per_minute"] = json!(rpm);
        let current = read(&f.admin, OWNER).await.unwrap();
        assert_eq!(
            Rotation::automatic(&current)
                .limits(&f.admin, &edits)
                .await
                .unwrap(),
            "applied"
        );
        if rpm == 0 {
            sqlx::query(
                "UPDATE relay_hosted.text_api_windows SET slots=ceiling WHERE source_id=$1",
            )
            .bind(f.b.id)
            .execute(&f.admin)
            .await
            .unwrap();
        }
    }
    let current = read(&f.admin, OWNER).await.unwrap();
    assert_ne!(view["revision"], current["revision"]);
    assert_eq!(member(&current, f.b.id)["slots"], 2);
    let peer = db::connect(&fixture_config(), &f._cluster.dsn("route_worker"))
        .await
        .unwrap();
    let (key, bearer) = issue(&f.admin, f.scope, f.space).await;
    let a = Held::reserve(&f, f.key, &f.bearer).await;
    let b = Held::reserve(&f, key, &bearer).await;
    let (one, two) = tokio::join!(
        a.claim_on(&f.worker, f.space, f.b.id, f.b.item, 1),
        b.claim_on(&peer, f.space, f.b.id, f.b.item, 1),
    );
    let (sent, pending) = match (one.as_str(), two.as_str()) {
        ("claimed", "busy") => (&a, &b),
        ("busy", "claimed") => (&b, &a),
        _ => panic!("expected a single claim, got {one} and {two}"),
    };
    assert_eq!(sent.finish(&f.worker, "completed").await, "settled");
    assert_eq!(pending.finish(&peer, "not_sent").await, "released");
}

async fn ranks(db: &PgPool, hold: &Held, mode: &str) -> Vec<(Uuid, i32)> {
    let view: Value =
        sqlx::query_scalar("SELECT relay_hosted.request_text_candidates($1,$2,$3,$4,$5)")
            .bind(ORIGIN)
            .bind(hold.id)
            .bind(hold.attempt)
            .bind(hold.key)
            .bind(SEAL)
            .fetch_one(db)
            .await
            .unwrap();
    assert_eq!(view["mode"], mode);
    let mut list: Vec<(Uuid, i32)> = view["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                serde_json::from_value(r["source"].clone()).unwrap(),
                serde_json::from_value(r["priority"].clone()).unwrap(),
            )
        })
        .collect();
    list.sort_unstable_by_key(|(_, rank)| -rank);
    list
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn confirmed_rotation_pins_each_hold_and_ranks_only_permitted_supply() {
    let mut f = Fixture::new().await;
    owner_session(&f.admin).await;
    let before = Held::reserve(&f, f.key, &f.bearer).await;
    let initial = read(&f.admin, OWNER).await.unwrap();
    let failover = Rotation::new(&initial, "failover", vec![f.a.id, f.b.id]);
    let mut tx = f.admin.begin().await.unwrap();
    assert_eq!(failover.save(&mut *tx, OWNER).await.unwrap(), "applied");
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let (racing, ()) = tokio::join!(Held::reserve(&f, f.key, &f.bearer), async {
        wait_for_block(&f.admin, pid, "relay_hosted.reserve_published_text(").await;
        tx.commit().await.unwrap();
    });
    assert_eq!(ranks(&f.worker, &before, "automatic").await.len(), 2);
    assert_eq!(
        ranks(&f.worker, &racing, "failover").await,
        [(f.a.id, -1), (f.b.id, -2)]
    );
    assert_eq!(before.finish(&f.worker, "not_sent").await, "released");
    assert_eq!(racing.finish(&f.worker, "not_sent").await, "released");
    assert!(f.listed().await);
    assert_eq!(f.sends(), (0, 0));

    f.restart().await;
    f.verify_purchase(
        f.submit("ranked-even-though-more-expensive", 1000, 100)
            .send()
            .await
            .unwrap(),
        f.a.item,
        3500,
        2300,
        "2300",
    )
    .await;
    let active = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(active.claim(&f, f.a.id, f.a.item, 1).await);
    f.verify_purchase(
        f.submit("primary-is-busy", 1000, 100).send().await.unwrap(),
        f.b.item,
        3500,
        1600,
        "1600",
    )
    .await;
    let wait = Held::reserve(&f, f.key, &f.bearer).await;
    let saved = read(&f.admin, OWNER).await.unwrap();
    let auto = Rotation::new(&saved, "automatic", vec![f.a.id, f.b.id]);
    assert_eq!(auto.save(&f.admin, OWNER).await.unwrap(), "applied");
    assert_eq!(ranks(&f.worker, &wait, "failover").await[0], (f.a.id, -1));
    assert_eq!(wait.finish(&f.worker, "not_sent").await, "released");
    assert_eq!(active.finish(&f.worker, "completed").await, "settled");
    verify_receipt(&f.admin, active.id, f.a.item, 3500, 2300, "2300").await;
    f.verify_purchase(
        f.submit("back-to-cheapest", 1000, 100)
            .send()
            .await
            .unwrap(),
        f.b.item,
        3500,
        1600,
        "1600",
    )
    .await;
    assert_eq!(f.sends(), (1, 2));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn round_robin_cycles_eligible_supply_without_changing_the_tariff() {
    let mut f = Fixture::new().await;
    owner_session(&f.admin).await;
    let initial = read(&f.admin, OWNER).await.unwrap();
    let first = Rotation::new(&initial, "round_robin", vec![f.a.id, f.b.id]);
    assert_eq!(first.save(&f.admin, OWNER).await.unwrap(), "applied");
    for (operation, item, cost, amount) in [
        ("round-robin-first", f.a.item, 2300, "2300"),
        ("round-robin-second", f.b.item, 1600, "1600"),
        ("round-robin-wrap", f.a.item, 2300, "2300"),
    ] {
        f.verify_purchase(
            f.submit(operation, 1000, 100).send().await.unwrap(),
            item,
            3500,
            cost,
            amount,
        )
        .await;
    }

    let active = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(active.claim(&f, f.b.id, f.b.item, 1).await);
    f.verify_purchase(
        f.submit("round-robin-skip-busy", 1000, 100)
            .send()
            .await
            .unwrap(),
        f.a.item,
        3500,
        2300,
        "2300",
    )
    .await;
    assert_eq!(active.finish(&f.worker, "completed").await, "settled");
    limit(&f.admin, f.b.id, Some(0)).await;
    f.verify_purchase(
        f.submit("round-robin-skip-budget", 1000, 100)
            .send()
            .await
            .unwrap(),
        f.a.item,
        3500,
        2300,
        "2300",
    )
    .await;
    limit(&f.admin, f.b.id, None).await;

    let old = Held::reserve(&f, f.key, &f.bearer).await;
    let view = read(&f.admin, OWNER).await.unwrap();
    let reordered = Rotation::new(&view, "round_robin", vec![f.b.id, f.a.id]);
    assert_eq!(reordered.save(&f.admin, OWNER).await.unwrap(), "applied");
    let new = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(
        ranks(&f.worker, &old, "round_robin").await,
        [(f.a.id, -1), (f.b.id, -2)]
    );
    assert_eq!(
        ranks(&f.worker, &new, "round_robin").await,
        [(f.b.id, -1), (f.a.id, -2)]
    );
    assert_eq!(old.finish(&f.worker, "not_sent").await, "released");
    assert_eq!(new.finish(&f.worker, "not_sent").await, "released");

    f.restart().await;
    assert!(f.listed().await);
    f.verify_purchase(
        f.submit("round-robin-restart", 1000, 100)
            .send()
            .await
            .unwrap(),
        f.b.item,
        3500,
        1600,
        "1600",
    )
    .await;
    assert_eq!(f.sends(), (4, 2));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn policy_requires_exact_member_revision_and_owner_session_and_replays_once() {
    let f = Fixture::new().await;
    owner_session(&f.admin).await;
    customer_reader::setup_reader(&f).await;
    let reader = customer_reader::Reader::new(&f, f.space, 32).await;
    let pool = &reader.pool;
    let current = read(pool, OWNER).await.unwrap();
    assert_eq!(current["scope_id"], json!(f.scope));
    assert_eq!(current["mode"], "automatic");
    assert_eq!(current["members"].as_array().unwrap().len(), 2);
    assert!(read(pool, &reader.tag).await.is_none());
    let mut change = Rotation::new(&current, "failover", vec![f.b.id, f.a.id]);
    assert_eq!(change.save(pool, &reader.tag).await.unwrap(), "denied");
    assert!(change.save(&f.worker, OWNER).await.is_err());
    assert!(
        sqlx::query("SELECT * FROM relay_hosted.text_pool_rotation_changes")
            .execute(pool)
            .await
            .is_err()
    );
    change.order[1] = f.b.id;
    assert_eq!(change.save(pool, OWNER).await.unwrap(), "invalid");
    change.order[1] = Uuid::new_v4();
    assert_eq!(change.save(pool, OWNER).await.unwrap(), "invalid");
    change.order[1] = f.a.id;
    assert_eq!(read(pool, OWNER).await, Some(current.clone()));
    assert_eq!(
        serving_change(pool, f.b.id, Uuid::new_v4(), 0, "park").await,
        "applied"
    );
    assert_eq!(change.save(pool, OWNER).await.unwrap(), "conflict");
    let smaller = read(pool, OWNER).await.unwrap();
    assert_eq!(smaller["members"][0]["source_id"], json!(f.a.id));
    assert_eq!(smaller["members"].as_array().unwrap().len(), 1);
    let mut saved = Rotation::new(&smaller, "failover", vec![f.a.id]);
    // These operations also work in a federated owner session.
    sqlx::raw_sql(
        "WITH link AS (
            INSERT INTO relay_hosted.owner_identity_links(owner_id,provider,binding,subject_tag)
            SELECT owner_user_id,'telegram',sha256('provider'),sha256('subject')
                FROM relay_hosted.installations RETURNING id
        ) UPDATE relay_hosted.admin_sessions SET credential_id=NULL,identity_link_id=(SELECT id FROM link)
            WHERE credential_id IS NOT NULL",
    )
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(saved.save(pool, OWNER).await.unwrap(), "applied");
    assert_eq!(saved.save(pool, OWNER).await.unwrap(), "applied");
    saved.mode = "automatic";
    assert_eq!(saved.save(pool, OWNER).await.unwrap(), "conflict");
    let recorded: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT actor,confirmed_by_passkey_id FROM relay_hosted.text_pool_rotation_changes",
    )
    .fetch_all(&f.admin)
    .await
    .unwrap();
    let actor = sqlx::query_scalar("SELECT owner_user_id FROM relay_hosted.installations")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!(recorded, [(actor, None)]);
    sqlx::query("DELETE FROM relay_hosted.owner_identity_links")
        .execute(&f.admin)
        .await
        .unwrap();
    assert_eq!(saved.save(pool, OWNER).await.unwrap(), "denied");
    assert_eq!(f.sends(), (0, 0));
}
