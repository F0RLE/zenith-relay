use super::*;

use crate::request_fixture::OTHER_MODEL as OTHER;

pub(super) struct Edit {
    pub op: Uuid,
    pub source: Uuid,
    pub scope: Uuid,
    pub source_revision: i64,
    pub revision: i64,
    pub flags: Value,
}

impl Edit {
    pub(super) fn new(f: &Fixture, source: Uuid, revision: i64, flags: Value) -> Self {
        Self {
            op: Uuid::new_v4(),
            source,
            scope: f.scope,
            source_revision: 0,
            revision,
            flags,
        }
    }

    pub(super) async fn apply<'e>(&self, db: impl PgExecutor<'e>) -> String {
        self.call(db, OWNER).await.unwrap()
    }

    async fn call<'e>(&self, db: impl PgExecutor<'e>, tag: &[u8]) -> sqlx::Result<String> {
        sqlx::query_scalar("SELECT relay_hosted.change_member_models($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(ORIGIN)
            .bind(tag)
            .bind(self.source)
            .bind(self.op)
            .bind(self.scope)
            .bind(self.source_revision)
            .bind(self.revision)
            .bind(&self.flags)
            .fetch_one(db)
            .await
    }
}

pub(super) async fn view(pool: &PgPool, tag: &[u8], source: Uuid) -> Option<Value> {
    sqlx::query_scalar("SELECT relay_hosted.owner_member_models($1,$2,$3)")
        .bind(ORIGIN)
        .bind(tag)
        .bind(source)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn pool_access<'e>(db: impl PgExecutor<'e>, revision: i64, enabled: bool) -> Value {
    sqlx::query_scalar("SELECT relay_hosted.change_text_pool_model_access($1,$2,$3,$4,$5)")
        .bind(ORIGIN)
        .bind(OWNER)
        .bind(MODEL)
        .bind(revision)
        .bind(enabled)
        .fetch_one(db)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn pool_model_pause_fences_new_sends_and_preserves_source_exclusions() {
    let f = Fixture::new().await;
    owner_session(&f.admin).await;
    customer_reader::setup_reader(&f).await;
    let reader = customer_reader::Reader::new(&f, f.space, 43).await;
    let pool = &reader.pool;
    let excluded = Edit::new(&f, f.b.id, 0, json!({(MODEL):false}));
    assert_eq!(excluded.apply(pool).await, "applied");
    let members = view(pool, OWNER, f.b.id).await.unwrap();
    let waiting = Held::reserve(&f, f.key, &f.bearer).await;
    let later = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(waiting.quotes(&f.worker).await, [(f.a.item, 1, 2300)]);

    let gate = Arc::new(ReplyGate::default());
    *f.a.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let sent = tokio::spawn(f.submit("sent-before-model-pause", 1000, 100).send());
    tokio::time::timeout(Duration::from_secs(3), gate.entered.notified())
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    let paused = pool_access(&mut *tx, 0, false).await;
    assert_eq!(paused, json!({"enabled":false,"revision":"1"}));
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let (permit, ()) = tokio::join!(
        waiting.claim_on(&f.worker, f.space, f.a.id, f.a.item, 1),
        async {
            wait_for_block(&f.admin, pid, "relay_hosted.claim_text_candidate(").await;
            tx.commit().await.unwrap();
        }
    );
    assert_eq!(permit, "denied");
    assert_eq!(pool_access(pool, 0, false).await, paused);
    assert_eq!(
        pool_access(pool, 0, true).await,
        json!({"error":"conflict"})
    );
    assert!(!f.listed().await);
    let blocked = f.submit("blocked-model", 1000, 100).send().await.unwrap();
    assert_eq!(blocked.status(), 403);
    assert!(!blocked.headers().contains_key("x-request-id"));
    assert!(waiting.quotes(&f.worker).await.is_empty());
    assert_eq!(waiting.finish(&f.worker, "not_sent").await, "released");

    gate.release.notify_one();
    f.verify_purchase(sent.await.unwrap().unwrap(), f.a.item, 3500, 2300, "2300")
        .await;
    assert_eq!(f.sends(), (1, 0));
    assert_eq!(
        pool_access(pool, 1, true).await,
        json!({"enabled":true,"revision":"2"})
    );
    assert!(f.listed().await);
    assert_eq!(view(pool, OWNER, f.b.id).await.unwrap(), members);
    // Reopening is a reversible gate. A still-reserved request is eligible
    // under its original deadline and supplier list, not a new reservation.
    assert!(!later.claim(&f, f.b.id, f.b.item, 1).await);
    assert!(later.claim(&f, f.a.id, f.a.item, 1).await);
    assert_eq!(later.finish(&f.worker, "completed").await, "settled");
    verify_receipt(&f.admin, later.id, f.a.item, 3500, 2300, "2300").await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn member_models_deny_a_waiting_permit_without_interrupting_dispatched_work() {
    let f = Fixture::new().await;
    owner_session(&f.admin).await;
    sqlx::query("ALTER ROLE route_worker SET default_transaction_isolation TO 'repeatable read'")
        .execute(&f.admin)
        .await
        .unwrap();
    let worker = db::connect(&fixture_config(), &f._cluster.dsn("route_worker"))
        .await
        .unwrap();
    let isolation: String = sqlx::query_scalar("SHOW transaction_isolation")
        .fetch_one(&worker)
        .await
        .unwrap();
    assert_eq!(isolation, "read committed");
    let other_item = Uuid::new_v4();
    stock(
        &f.admin,
        f.scope,
        &f.b,
        other_item,
        OTHER,
        1_000,
        ["1", ".4", "1"],
    )
    .await;
    publish(&f.admin, other_item, 1, None).await;
    let active = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(active.claim(&f, f.b.id, f.b.item, 1).await);
    let waiting = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(waiting.quotes(&f.worker).await.len(), 2);
    let price_inputs = || {
        sqlx::query_scalar::<_, Value>(
            "SELECT relay_hosted.text_price_inputs(i,false) FROM relay_hosted.text_inventory i WHERE i.id=$1",
        )
        .bind(f.a.item)
        .fetch_one(&f.admin)
    };
    let price_before = price_inputs().await.unwrap();
    let mut tx = f.admin.begin().await.unwrap();
    let disable_b = Edit::new(&f, f.b.id, 0, json!({(MODEL):false}));
    assert_eq!(disable_b.apply(&mut *tx).await, "applied");
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let (permit, ()) = tokio::join!(
        waiting.claim_on(&worker, f.space, f.b.id, f.b.item, 1),
        async {
            wait_for_block(&f.admin, pid, "relay_hosted.claim_text_candidate(").await;
            tx.commit().await.unwrap();
        }
    );
    assert_eq!(permit, "denied");
    assert_eq!(price_inputs().await.unwrap(), price_before);
    assert_eq!(waiting.quotes(&f.worker).await, [(f.a.item, 1, 2300)]);
    assert_eq!(active.finish(&f.worker, "completed").await, "settled");
    verify_receipt(&f.admin, active.id, f.b.item, 3500, 1600, "1600").await;
    assert!(waiting.claim(&f, f.a.id, f.a.item, 1).await);
    assert_eq!(waiting.finish(&f.worker, "completed").await, "settled");
    verify_receipt(&f.admin, waiting.id, f.a.item, 3500, 2300, "2300").await;

    let old_hold = Held::reserve(&f, f.key, &f.bearer).await;
    let disable_a = Edit::new(&f, f.a.id, 0, json!({(MODEL):false}));
    assert_eq!(disable_a.apply(&f.admin).await, "applied");
    let listed = || {
        sqlx::query_as::<_, (Uuid, String, i64)>(
            "SELECT id,model,revision FROM relay_hosted.active_text_listings ORDER BY model",
        )
        .fetch_all(&f.admin)
    };
    let only_other = listed().await.unwrap();
    assert_eq!(only_other.len(), 1);
    assert_eq!(only_other[0].1, OTHER);
    assert!(
        !old_hold.claim(&f, f.a.id, f.a.item, 1).await,
        "the last blocked supplier cannot use an existing hold"
    );
    let allow_b = Edit::new(&f, f.b.id, 1, json!({(MODEL):true}));
    assert_eq!(allow_b.apply(&f.admin).await, "applied");
    assert!(
        !old_hold.claim(&f, f.b.id, f.b.item, 1).await,
        "a route omitted from an earlier reservation cannot be added later"
    );
    assert_eq!(old_hold.finish(&f.worker, "not_sent").await, "released");
    assert!(
        listed()
            .await
            .unwrap()
            .contains(&(f.offer, MODEL.into(), 1))
    );
    assert_eq!(price_inputs().await.unwrap(), price_before);
    f.verify_purchase(
        f.submit_model(&f.bearer, OTHER, "other-model-can-serve", 1000, 100)
            .send()
            .await
            .unwrap(),
        other_item,
        3500,
        1100,
        "1100",
    )
    .await;
    assert_eq!(f.sends(), (0, 1));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn member_models_batch_is_owner_only_exact_revisioned_and_receipt_safe() {
    let f = Fixture::new().await;
    owner_session(&f.admin).await;
    customer_reader::setup_reader(&f).await;
    let customer = customer_reader::Reader::new(&f, f.space, 32).await;
    let pool = &customer.pool;
    for model in [MODEL, OTHER, "Fixture-text"] {
        stock(
            &f.admin,
            f.scope,
            &f.b,
            Uuid::new_v4(),
            model,
            1_000,
            ["1", ".4", "1"],
        )
        .await;
    }
    let initial = view(pool, OWNER, f.b.id).await.unwrap();
    assert_eq!(
        initial,
        json!({"scope_id":f.scope,"source_revision":"0","revision":"0","items":[
            {"model":"Fixture-text","allowed":true},{"model":OTHER,"allowed":true},{"model":MODEL,"allowed":true}
        ]})
    );
    assert!(view(pool, &customer.tag, f.b.id).await.is_none());
    assert_eq!(
        view(pool, OWNER, Uuid::new_v4()).await,
        Some(json!({"error":"missing"}))
    );
    let mut edit = Edit::new(&f, f.b.id, 0, json!({(MODEL):false,(OTHER):false}));
    assert_eq!(edit.call(pool, &customer.tag).await.unwrap(), "denied");
    assert!(edit.call(&f.worker, OWNER).await.is_err());
    assert!(
        sqlx::query("SELECT * FROM relay_hosted.source_model_blocks")
            .fetch_all(pool)
            .await
            .is_err()
    );

    edit.flags["unknown-model"] = json!(false);
    assert_eq!(edit.apply(pool).await, "conflict");
    edit.flags.as_object_mut().unwrap().remove("unknown-model");
    let scope = edit.scope;
    edit.scope = Uuid::new_v4();
    assert_eq!(edit.apply(pool).await, "conflict");
    edit.scope = scope;
    edit.source_revision = 1;
    assert_eq!(edit.apply(pool).await, "conflict");
    edit.source_revision = 0;
    assert_eq!(view(pool, OWNER, f.b.id).await, Some(initial.clone()));
    assert_eq!(edit.apply(pool).await, "applied");
    assert_eq!(edit.apply(pool).await, "applied");
    edit.flags[MODEL] = json!(true);
    assert_eq!(edit.apply(pool).await, "conflict");
    edit.op = Uuid::new_v4();
    edit.flags = json!({(MODEL):true});
    assert_eq!(edit.apply(pool).await, "conflict");
    let saved = view(pool, OWNER, f.b.id).await.unwrap();
    assert_eq!(saved["revision"], "1");
    assert_eq!(saved["source_revision"], "0");
    assert_eq!(
        saved["items"],
        json!([
            {"model":"Fixture-text","allowed":true},{"model":OTHER,"allowed":false},{"model":MODEL,"allowed":false}
        ])
    );
    assert!(f.listed().await);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn member_models_fence_image_dispatch_after_a_plan() {
    const IMAGE: &str = "gpt-image-2.6-sunburst";
    const OTHER_IMAGE: &str = "grok-imagine-image-2.0";
    let f = Fixture::new().await;
    owner_session(&f.admin).await;
    limit(&f.admin, f.a.id, Some(50_000)).await;
    let mut offer = Uuid::nil();
    for model in [OTHER_IMAGE, IMAGE] {
        offer = sqlx::query_scalar(
            "SELECT relay_hosted.publish_image_offer(gen_random_uuid(),$1,$2,$3,$4,$5,1,0,false,
                NULL,500,250,now(),now()+interval '5 minutes','generate','square',NULL,NULL)",
        )
        .bind(ORIGIN)
        .bind(f.scope)
        .bind(f.a.id)
        .bind(format!("{}/v1", f.a.listener.url))
        .bind(model)
        .fetch_one(&f.admin)
        .await
        .unwrap();
    }
    let proof = digest(&SHA256, f.bearer.as_bytes());
    let plan = |model: &'static str| {
        sqlx::query_scalar::<_, Value>(
            "SELECT relay_hosted.plan_image_request($1,$2,$3,$4,$4,$5,'generate','square')",
        )
        .bind(ORIGIN)
        .bind(f.key)
        .bind(proof.as_ref())
        .bind(SEAL)
        .bind(model)
        .fetch_one(&f.worker)
    };
    assert_eq!(plan(IMAGE).await.unwrap()["offer"], offer.to_string());
    assert_eq!(
        view(&f.admin, OWNER, f.a.id).await.unwrap()["items"],
        json!([{"model":MODEL,"allowed":true},{"model":IMAGE,"allowed":true},{"model":OTHER_IMAGE,"allowed":true}])
    );
    let mut tx = f.admin.begin().await.unwrap();
    let disabled = Edit::new(&f, f.a.id, 0, json!({(IMAGE):false}));
    assert_eq!(disabled.apply(&mut *tx).await, "applied");
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let claim = sqlx::query_scalar::<_, Value>(
        "SELECT relay_hosted.claim_image_request($1,$2,$3,$4,$4,$4,$5,1000,'generate')",
    )
    .bind(ORIGIN)
    .bind(f.key)
    .bind(proof.as_ref())
    .bind(SEAL)
    .bind(offer)
    .fetch_one(&f.worker);
    let (result, ()) = tokio::join!(claim, async {
        wait_for_block(&f.admin, pid, "relay_hosted.claim_image_request(").await;
        tx.commit().await.unwrap();
    });
    assert_eq!(result.unwrap()["result"], "unoffered");
    assert_eq!(plan(IMAGE).await.unwrap()["result"], "unoffered");
    assert_eq!(plan(OTHER_IMAGE).await.unwrap()["result"], "ready");
    assert!(f.listed().await);
    let enabled = Edit::new(&f, f.a.id, 1, json!({(IMAGE):true}));
    assert_eq!(enabled.apply(&f.admin).await, "applied");
    assert_eq!(plan(IMAGE).await.unwrap()["offer"], offer.to_string());
    assert_eq!(f.sends(), (0, 0));
}
