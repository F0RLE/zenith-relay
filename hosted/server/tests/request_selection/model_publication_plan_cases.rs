use super::{
    customer_access_cases::pause,
    customer_reader::{Reader, add_workspace, setup_reader},
    model_publication_cases::rule,
    refund_race::{OWNER, owner_session},
    supply_confirmation_race::wait_for_block,
    *,
};

fn rates(input: &str) -> Value {
    json!({"input":input,"cached":"0.400000000000","output":"5.000000000000"})
}

async fn live(f: &Fixture) -> Reader {
    owner_session(&f.admin).await;
    setup_reader(f).await;
    let reader = Reader::new(f, f.space, 90).await;
    assert_eq!(
        rule(
            &reader.pool,
            f.a.item,
            Uuid::new_v4(),
            0,
            "save",
            rates("2.000000000000"),
            None
        )
        .await,
        "applied"
    );
    assert_eq!(
        rule(
            &reader.pool,
            f.a.item,
            Uuid::new_v4(),
            1,
            "publish",
            json!({}),
            None
        )
        .await,
        "applied"
    );
    reader
}

struct Plan {
    id: Uuid,
    scope: Uuid,
    basis: i64,
    at: i64,
    target: Option<Value>,
    review: Option<i64>,
}

impl Plan {
    async fn new(f: &Fixture, runtime: &PgPool, target: Option<Value>) -> Self {
        let at: i64 = sqlx::query_scalar("SELECT extract(epoch FROM now())::bigint+172800")
            .fetch_one(&f.admin)
            .await
            .unwrap();
        let review = if let Some(prices) = &target {
            let version = sqlx::query_scalar(
                "SELECT revision FROM relay_hosted.text_model_rules WHERE id=$1",
            )
            .bind(f.a.item)
            .fetch_one(&f.admin)
            .await
            .unwrap();
            assert_eq!(
                rule(
                    runtime,
                    f.a.item,
                    Uuid::new_v4(),
                    version,
                    "save",
                    prices.clone(),
                    None
                )
                .await,
                "applied"
            );
            Some(sqlx::query_scalar("SELECT revision FROM relay_hosted.latest_text_sale_review WHERE scope_id=$1 AND model=$2")
                .bind(f.scope).bind(MODEL).fetch_one(&f.admin).await.unwrap())
        } else {
            None
        };
        Self {
            id: Uuid::new_v4(),
            scope: f.scope,
            basis: 1,
            at,
            target,
            review,
        }
    }

    async fn submit(&self, runtime: &PgPool, receipt_only: bool) -> String {
        sqlx::query_scalar(
            "SELECT relay_hosted.change_model_publication_plan($1,$2,$3,$4,$5,$6,NULL,$7,$8,'Fixture review',$9,$10,$11)",
        ).bind(ORIGIN).bind(OWNER).bind(self.id).bind(MODEL).bind(self.basis)
            .bind(if self.target.is_some() { "price" } else { "withdraw" })
            .bind(self.at).bind(&self.target).bind(self.scope).bind(self.review)
            .bind(receipt_only)
            .fetch_one(runtime).await.unwrap()
    }

    async fn cancel(&self, runtime: &PgPool, op: Uuid, receipt_only: bool) -> String {
        sqlx::query_scalar(
            "SELECT relay_hosted.change_model_publication_plan($1,$2,$3,$4,$5,'cancel',$6,NULL,NULL,NULL,NULL,NULL,$7)",
        ).bind(ORIGIN).bind(OWNER).bind(op).bind(MODEL).bind(self.basis).bind(self.id)
            .bind(receipt_only).fetch_one(runtime).await.unwrap()
    }

    async fn apply(&self, runtime: &PgPool) -> String {
        sqlx::query_scalar("SELECT relay_hosted.apply_model_publication($1,$2)")
            .bind(ORIGIN)
            .bind(self.id)
            .fetch_one(runtime)
            .await
            .unwrap()
    }

    async fn make_due(&self, f: &Fixture) -> i64 {
        // Advance this disposable fixture across the notice window without a
        // production clock override or a synthetic authorization extension.
        sqlx::query_scalar(
            "UPDATE relay_hosted.text_publication_plans SET announced_at=clock_timestamp()-interval '25 hours',
                effective_at=date_trunc('second',clock_timestamp())-interval '1 second' WHERE id=$1
             RETURNING extract(epoch FROM effective_at)::bigint",
        ).bind(self.id).fetch_one(&f.admin).await.unwrap()
    }
}

async fn customer_read(reader: &Reader, models: bool) -> Value {
    sqlx::query_scalar(if models {
        "SELECT relay_hosted.customer_text_models($1,$2,$3,$4)"
    } else {
        "SELECT relay_hosted.customer_service_notices($1,$2,$3,$4)->'items'"
    })
    .bind(ORIGIN)
    .bind(reader.provider)
    .bind(&[0x11_u8; 32][..])
    .bind(reader.tag.as_slice())
    .fetch_one(&reader.pool)
    .await
    .unwrap()
}

async fn owner_notice(reader: &Reader) -> Value {
    sqlx::query_scalar("SELECT relay_hosted.owner_service_notices($1,$2)->'items'->0")
        .bind(ORIGIN)
        .bind(OWNER)
        .fetch_one(&reader.pool)
        .await
        .unwrap()
}

async fn change_notice(reader: &Reader, id: Uuid, op: Uuid, revision: i32, verb: &str) -> String {
    let text = matches!(verb, "save" | "amend").then_some(verb);
    sqlx::query_scalar("SELECT relay_hosted.change_service_notice($1,$2,$3,$4,$5,$6,$7,$7)")
        .bind(ORIGIN)
        .bind(OWNER)
        .bind(id)
        .bind(op)
        .bind(revision)
        .bind(verb)
        .bind(text)
        .fetch_one(&reader.pool)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn manual_corrections_keep_delivery_and_retraction_removes_the_inbox_item() {
    let f = Fixture::new().await;
    let reader = live(&f).await;
    let id = Uuid::new_v4();
    let change = |rev, verb| change_notice(&reader, id, Uuid::new_v4(), rev, verb);
    assert_eq!(change(0, "amend").await, "invalid");
    assert_eq!(change(0, "save").await, "applied");
    assert!(owner_notice(&reader).await["draft_at_ms"].is_number());
    assert_eq!(change(1, "retract").await, "conflict");
    assert_eq!(change(1, "publish").await, "applied");
    let original = customer_read(&reader, false).await;
    sqlx::query("UPDATE relay_hosted.service_notice_inbox SET read_at=now() WHERE notice_id=$1")
        .bind(id)
        .execute(&f.admin)
        .await
        .unwrap();
    let (other, _) = add_workspace(&f).await;
    let later = Reader::new(&f, other, 91).await;
    assert_eq!(change(2, "save").await, "conflict");
    assert_eq!(change(2, "discard").await, "conflict");
    let amend = Uuid::new_v4();
    for _ in 0..2 {
        assert_eq!(
            change_notice(&reader, id, amend, 2, "amend").await,
            "applied"
        );
    }
    assert_eq!(change(2, "retract").await, "conflict");
    let owner = owner_notice(&reader).await;
    assert_eq!(owner["revision"], 3);
    assert_eq!(owner["recipient_count"], 1);
    assert_eq!(owner["title"], "amend");
    assert!(owner["edited_at_ms"].is_number());
    let inbox = customer_read(&reader, false).await;
    assert_eq!(inbox[0]["message"], "amend");
    assert_eq!(inbox[0]["edited_at_ms"], owner["edited_at_ms"]);
    assert_eq!(inbox[0]["read"], true);
    assert_eq!(inbox[0]["published_at_ms"], original[0]["published_at_ms"]);
    assert_eq!(customer_read(&later, false).await, json!([]));
    let retract = Uuid::new_v4();
    for _ in 0..2 {
        assert_eq!(
            change_notice(&reader, id, retract, 3, "retract").await,
            "applied"
        );
    }
    assert_eq!(customer_read(&reader, false).await, json!([]));
    assert_eq!(change(0, "save").await, "conflict");
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn batch_price_can_start_soon_and_cancelled_prices_stay_cancelled_after_reactivation() {
    let f = Fixture::new().await;
    let reader = live(&f).await;
    let revision: i64 =
        sqlx::query_scalar("SELECT revision FROM relay_hosted.text_model_rules WHERE id=$1")
            .bind(f.a.item)
            .fetch_one(&f.admin)
            .await
            .unwrap();
    let mut plan = Plan::new(&f, &reader.pool, None).await;
    plan.at -= 172_200;
    let target = rates("4.000000000000");
    let result: String = sqlx::query_scalar(
        "SELECT relay_hosted.choose_catalog_price($1,$2,$3,$4,$5,$6,NULL,NULL,$7,true,'save')",
    )
    .bind(ORIGIN)
    .bind(OWNER)
    .bind(f.a.item)
    .bind(Uuid::new_v4())
    .bind(revision)
    .bind(target)
    .bind(plan.at)
    .fetch_one(&reader.pool)
    .await
    .unwrap();
    assert_eq!(result, "applied");
    assert_eq!(
        customer_read(&reader, true).await[0]["scheduled_change"]["effective_at_s"],
        plan.at
    );
    plan.id =
        serde_json::from_value(owner_notice(&reader).await["pending_plan"]["id"].clone()).unwrap();
    assert_eq!(
        plan.cancel(&reader.pool, Uuid::new_v4(), false).await,
        "applied"
    );
    let mut access: i64 = sqlx::query_scalar(
        "SELECT coalesce(max(revision),0) FROM relay_hosted.text_pool_model_access WHERE model=$1",
    )
    .bind(MODEL)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    for enabled in [false, true] {
        let changed: Value = sqlx::query_scalar(
            "SELECT relay_hosted.change_catalog_model_access($1,$2,$3,$4,$5,NULL,NULL)",
        )
        .bind(ORIGIN)
        .bind(OWNER)
        .bind(MODEL)
        .bind(access)
        .bind(enabled)
        .fetch_one(&reader.pool)
        .await
        .unwrap();
        assert_eq!(changed["enabled"], enabled, "{changed}");
        access += 1;
    }
    let listed = customer_read(&reader, true).await;
    assert!(listed[0].get("scheduled_change").is_none());
    assert_eq!(listed[0]["rates"], rates("2.000000000000"));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn retiming_replaces_the_notice_and_now_keeps_existing_holds_at_the_old_price() {
    let f = Fixture::new().await;
    let reader = live(&f).await;
    let held = Held::reserve(&f, f.key, &f.bearer).await;
    let plan = Plan::new(&f, &reader.pool, Some(rates("4.000000000000"))).await;
    assert_eq!(plan.submit(&reader.pool, false).await, "applied");
    let change = async |id: Uuid, op: Uuid, at: Option<i64>, notify: bool, receipt: bool| {
        sqlx::query_scalar::<_, String>(
            "SELECT relay_hosted.retime_model_price($1,$2,$3,$4,1,$5,$6,$7,$8)",
        )
        .bind(ORIGIN)
        .bind(OWNER)
        .bind(op)
        .bind(MODEL)
        .bind(id)
        .bind(at)
        .bind(notify)
        .bind(receipt)
        .fetch_one(&reader.pool)
        .await
        .unwrap()
    };
    let later = Uuid::new_v4();
    let at = Some(plan.at - 172_200);
    assert_eq!(change(plan.id, later, Some(1), false, false).await, "past");
    assert_eq!(change(plan.id, later, at, false, true).await, "not_applied");
    assert_eq!(
        customer_read(&reader, false)
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(change(plan.id, later, at, false, false).await, "applied");
    assert_eq!(change(plan.id, later, at, false, true).await, "applied");
    assert_eq!(change(plan.id, later, at, true, false).await, "conflict");
    assert_eq!(plan.apply(&reader.pool).await, "superseded");
    assert_eq!(customer_read(&reader, false).await, json!([]));
    assert_eq!(
        customer_read(&reader, true).await[0]["scheduled_change"]["effective_at_s"],
        json!(at)
    );
    let now = Uuid::new_v4();
    assert_eq!(change(plan.id, now, None, true, false).await, "conflict");
    for receipt in [false, true, false] {
        assert_eq!(change(later, now, None, true, receipt).await, "applied");
    }
    let notice = customer_read(&reader, false).await;
    assert_eq!(notice.as_array().unwrap().len(), 1);
    assert_eq!(notice[0]["model_change"]["applied"], true);
    assert_eq!(
        customer_read(&reader, true).await[0]["rates"],
        rates("4.000000000000")
    );
    assert!(held.claim(&f, f.b.id, f.b.item, 1).await);
    assert_eq!(held.finish(&f.worker, "completed").await, "settled");
    verify_receipt(&f.admin, held.id, f.b.item, 2500, 1600, "1600").await;
    f.verify_purchase(
        f.submit("now-tariff", 1000, 100).send().await.unwrap(),
        f.b.item,
        4500,
        1600,
        "1600",
    )
    .await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn price_plan_announces_then_fences_new_work_until_the_new_tariff_is_applied() {
    let f = Fixture::new().await;
    let reader = live(&f).await;
    let held = Held::reserve(&f, f.key, &f.bearer).await;
    let view: Value =
        sqlx::query_scalar("SELECT relay_hosted.owner_model_publications($1,$2)->'items'->0")
            .bind(ORIGIN)
            .bind(OWNER)
            .fetch_one(&reader.pool)
            .await
            .unwrap();
    assert_eq!(view["revision"], "1");
    assert_eq!(
        view["impact"],
        json!({"keys":1,"workspaces":1,"reserved":1,"holds":1})
    );
    let mut plan = Plan::new(&f, &reader.pool, Some(rates("4.000000000000"))).await;
    plan.scope = Uuid::new_v4();
    assert_eq!(plan.submit(&reader.pool, false).await, "inactive");
    plan.scope = f.scope;
    plan.basis = 2;
    assert_eq!(plan.submit(&reader.pool, false).await, "conflict");
    plan.basis = 1;
    plan.review = Some(1);
    assert_eq!(plan.submit(&reader.pool, false).await, "review_stale");
    plan.review = Some(2);
    plan.at -= 90_000;
    assert_eq!(plan.submit(&reader.pool, false).await, "notice_period");
    plan.at += 90_000;
    assert_eq!(plan.submit(&reader.pool, true).await, "not_applied");
    assert_eq!(customer_read(&reader, false).await, json!([]));
    assert_eq!(plan.submit(&reader.pool, false).await, "applied");
    assert_eq!(plan.submit(&reader.pool, true).await, "applied");
    let notice = customer_read(&reader, false).await;
    assert_eq!(notice.as_array().unwrap().len(), 1);
    assert_eq!(notice[0]["model_change"]["action"], "price");
    assert_eq!(notice[0]["model_change"]["effective_at_s"], plan.at);
    assert_eq!(notice[0]["model_change"]["rates"], rates("4.000000000000"));
    let owner = owner_notice(&reader).await;
    assert_eq!(owner["pending_plan"], json!({"id":plan.id,"revision":"1"}));
    assert!(notice[0].get("pending_plan").is_none());
    let id = owner["id"].as_str().unwrap().parse().unwrap();
    for verb in ["amend", "retract"] {
        assert_eq!(
            change_notice(&reader, id, Uuid::new_v4(), 1, verb).await,
            "conflict"
        );
    }
    let change = &notice[0]["model_change"];
    let original = customer_read(&reader, true).await;
    assert_eq!(change["previous_terms"], original[0]["terms"]);
    assert_eq!(change["previous_terms"]["input"], "2.000000000000");
    assert_eq!(change["terms"], original[0]["scheduled_change"]["terms"]);
    assert_eq!(change["protocol"], original[0]["protocol"]);
    assert_eq!(change["applied"], false);
    // A later enrollee can see the schedule on the granted model, but does
    // not receive the already-sent notice or its read marker.
    let (other, _) = add_workspace(&f).await;
    let later = Reader::new(&f, other, 91).await;
    assert_eq!(customer_read(&later, false).await, json!([]));
    assert_eq!(
        customer_read(&later, true).await[0]["scheduled_change"]["effective_at_s"],
        plan.at
    );
    assert_eq!(
        customer_read(&reader, true).await[0]["rates"],
        rates("2.000000000000")
    );
    assert_eq!(plan.apply(&reader.pool).await, "early");
    assert_eq!(f.sends(), (0, 0));

    // Hold the vault fence after admission reads the listed tariff. Even
    // this transaction must recheck the deadline before writing a new hold.
    let mut gate = f.admin.begin().await.unwrap();
    let pid: i32 =
        sqlx::query_scalar("SELECT pg_backend_pid() FROM pg_advisory_xact_lock(98653249,1)")
            .fetch_one(&mut *gate)
            .await
            .unwrap();
    let request = tokio::spawn(f.submit("price-crosses-cutoff", 1000, 100).send());
    wait_for_block(&f.admin, pid, "reserve_published_text(").await;
    let effective = plan.make_due(&f).await;
    gate.commit().await.unwrap();
    assert_eq!(request.await.unwrap().unwrap().status(), 403);
    assert!(!f.listed().await);
    assert_eq!(
        plan.cancel(&reader.pool, Uuid::new_v4(), false).await,
        "due"
    );
    assert_eq!(f.sends(), (0, 0));
    assert!(held.claim(&f, f.b.id, f.b.item, 1).await);
    assert_eq!(held.finish(&f.worker, "completed").await, "settled");
    verify_receipt(&f.admin, held.id, f.b.item, 2500, 1600, "1600").await;

    let worker_pool = reader.pool.clone();
    let worker = tokio::spawn(async move {
        zenith_relay_hosted::operations::activate_publications(&worker_pool, ORIGIN).await;
    });
    tokio::time::timeout(Duration::from_secs(4), async {
        while !f.listed().await {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    worker.abort();
    assert_eq!(plan.apply(&reader.pool).await, "applied");
    let listed = customer_read(&reader, true).await;
    assert_eq!(listed[0]["effective_at_s"], effective);
    assert_eq!(listed[0]["rates"], rates("4.000000000000"));
    assert_eq!(
        listed[0]["price_publication"],
        json!({"revision":"2","effective_at_s": effective})
    );
    assert!(listed[0].get("scheduled_change").is_none());
    let history = customer_read(&reader, false).await;
    assert_eq!(history.as_array().unwrap().len(), 1);
    assert_eq!(history[0]["model_change"]["applied"], true);
    assert_eq!(
        history[0]["model_change"]["previous_terms"],
        change["previous_terms"]
    );
    assert_eq!(history[0]["model_change"]["terms"], listed[0]["terms"]);
    f.verify_purchase(
        f.submit("new-tariff", 1000, 100).send().await.unwrap(),
        f.b.item,
        4500,
        1600,
        "1600",
    )
    .await;
    assert_eq!(f.sends(), (0, 1));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn withdrawal_cancellation_and_replay_do_not_extend_the_deadline_or_revive_old_permits() {
    let mut f = Fixture::new().await;
    let reader = live(&f).await;
    let replaced = Plan::new(&f, &reader.pool, None).await;
    assert_eq!(replaced.submit(&reader.pool, false).await, "applied");
    let cancellation = Uuid::new_v4();
    assert_eq!(
        replaced.cancel(&reader.pool, cancellation, true).await,
        "not_applied"
    );
    assert_eq!(
        replaced.cancel(&reader.pool, cancellation, false).await,
        "applied"
    );
    assert_eq!(
        replaced.cancel(&reader.pool, cancellation, true).await,
        "applied"
    );
    assert!(f.listed().await);
    let expanded = customer_read(&reader, false).await;
    assert_eq!(expanded.as_array().unwrap().len(), 1);
    assert_eq!(expanded[0]["model_change"]["action"], "cancel");

    let plan = Plan::new(&f, &reader.pool, None).await;
    assert_eq!(plan.submit(&reader.pool, false).await, "applied");
    replaced.make_due(&f).await;
    assert_eq!(replaced.apply(&reader.pool).await, "cancelled");
    let queued = Held::reserve(&f, f.key, &f.bearer).await;
    let older = Held::reserve(&f, f.key, &f.bearer).await;
    let sent = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(sent.claim(&f, f.b.id, f.b.item, 1).await);

    // A final permit that was already waiting on the physical source cannot
    // authorize a new send after the deadline.
    let mut gate = f.admin.begin().await.unwrap();
    lock_source(&mut *gate, f.a.id).await;
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *gate)
        .await
        .unwrap();
    let (claimed, ()) = tokio::join!(queued.claim(&f, f.a.id, f.a.item, 1), async {
        wait_for_block(&f.admin, pid, "claim_text_candidate(").await;
        plan.make_due(&f).await;
        gate.commit().await.unwrap();
    });
    assert!(!claimed);
    assert!(!f.listed().await);
    assert_eq!(queued.finish(&f.worker, "not_sent").await, "released");
    assert_eq!(sent.finish(&f.worker, "completed").await, "settled");
    verify_receipt(&f.admin, sent.id, f.b.item, 2500, 1600, "1600").await;
    f.restart().await;
    assert!(!f.listed().await);
    assert_eq!(plan.apply(&reader.pool).await, "applied");
    assert_eq!(plan.apply(&reader.pool).await, "applied");
    assert_eq!(
        plan.cancel(&reader.pool, Uuid::new_v4(), false).await,
        "conflict"
    );
    assert_eq!(
        rule(
            &reader.pool,
            f.a.item,
            Uuid::new_v4(),
            3,
            "publish",
            json!({}),
            None
        )
        .await,
        "applied"
    );
    assert!(f.listed().await);
    assert!(!older.claim(&f, f.a.id, f.a.item, 1).await);
    assert_eq!(older.finish(&f.worker, "not_sent").await, "released");
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn a_due_price_in_maintenance_changes_terms_without_a_runtime_publication() {
    let f = Fixture::new().await;
    let reader = live(&f).await;
    let plan = Plan::new(&f, &reader.pool, Some(rates("4.000000000000"))).await;
    assert_eq!(plan.submit(&reader.pool, false).await, "applied");
    assert_eq!(
        pause(&reader.pool, Uuid::new_v4(), Some(1)).await,
        "applied"
    );
    plan.make_due(&f).await;
    assert_eq!(plan.apply(&reader.pool).await, "applied");
    let state: (String, bool, bool) = sqlx::query_as(
        "SELECT o.input_rate::text, r.last_offer=o.id, EXISTS(SELECT FROM relay_hosted.active_text_listings)
         FROM relay_hosted.text_publication_revisions p JOIN relay_hosted.text_offers o ON o.id=p.terms_offer_id
         JOIN relay_hosted.text_model_rules r ON r.id=o.inventory_id WHERE p.plan_id=$1",
    ).bind(plan.id).fetch_one(&f.admin).await.unwrap();
    assert_eq!(state, ("4.000000000000".into(), false, false));
    assert_eq!(
        f.submit("maintenance-plan", 1000, 100)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn changing_prices_for_a_disabled_model_does_not_publish_it() {
    let f = Fixture::new().await;
    let reader = live(&f).await;
    assert_eq!(
        rule(
            &reader.pool,
            f.a.item,
            Uuid::new_v4(),
            2,
            "suspend",
            json!({"suspension_reason":"capacity"}),
            None,
        )
        .await,
        "applied"
    );
    let mut plan = Plan::new(&f, &reader.pool, Some(rates("4.000000000000"))).await;
    plan.basis = 2;
    assert_eq!(plan.submit(&reader.pool, false).await, "applied");
    plan.make_due(&f).await;
    assert_eq!(plan.apply(&reader.pool).await, "applied");
    let state: (i64, bool, String, bool) = sqlx::query_as(
        "SELECT p.revision,p.enabled,o.input_rate::text,r.enabled
         FROM relay_hosted.text_publication_revisions p JOIN relay_hosted.text_offers o ON o.id=p.terms_offer_id
         JOIN relay_hosted.text_model_rules r ON r.id=o.inventory_id WHERE p.plan_id=$1",
    ).bind(plan.id).fetch_one(&f.admin).await.unwrap();
    assert_eq!(state, (3, false, "4.000000000000".into(), false));
    assert_eq!(customer_read(&reader, true).await, json!([]));
    assert_eq!(
        f.submit("disabled-price-change", 1000, 100)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(f.sends(), (0, 0));

    assert_eq!(
        rule(
            &reader.pool,
            f.a.item,
            Uuid::new_v4(),
            4,
            "publish",
            json!({}),
            None,
        )
        .await,
        "applied"
    );
    let listed = customer_read(&reader, true).await;
    assert_eq!(listed[0]["rates"], rates("4.000000000000"));
    assert!(listed[0].get("scheduled_change").is_none());
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn pending_notice_survives_trimming_until_an_emergency_supersedes_the_plan() {
    let f = Fixture::new().await;
    let reader = live(&f).await;
    let plan = Plan::new(&f, &reader.pool, Some(rates("4.000000000000"))).await;
    assert_eq!(plan.submit(&reader.pool, false).await, "applied");
    let announcement = customer_read(&reader, false).await[0]["id"].clone();
    assert!(announcement.is_string());
    // Fill the automatic history with newer resolved notices; a pending plan
    // must not compete for one of the 32 history slots.
    sqlx::query(
        "UPDATE relay_hosted.service_notices
         SET updated_at=published_at-interval '1 hour',published_at=published_at-interval '1 hour'
         WHERE publication_plan_id=$1",
    )
    .bind(plan.id)
    .execute(&f.admin)
    .await
    .unwrap();
    sqlx::query(
        "WITH prior AS (
            INSERT INTO relay_hosted.text_rule_changes(operation,item,actor,expected,action,payload,at)
            SELECT gen_random_uuid(),$1,owner_user_id,1000+g,'suspend','{}',now()-g*interval '1 minute'
            FROM relay_hosted.installations CROSS JOIN generate_series(1,33) g RETURNING operation,at
         ), notices AS (
            INSERT INTO relay_hosted.service_notices(id,revision,title,message,updated_at,published_at,expires_at,
                scope_id,recipient_count,suspension_operation,suspended_model)
            SELECT gen_random_uuid(),1,'Fixture','Fixture message',at,at,at+interval '30 days',$2,1,operation,$4
            FROM prior RETURNING id
         )
         INSERT INTO relay_hosted.service_notice_inbox(notice_id,workspace_id,user_id)
         SELECT notices.id,w.id,w.owner_user_id FROM notices CROSS JOIN relay_hosted.workspaces w WHERE w.id=$3",
    ).bind(f.a.item).bind(f.scope).bind(f.space).bind(MODEL).execute(&f.admin).await.unwrap();
    sqlx::query("SELECT relay_hosted.trim_model_notices()")
        .execute(&f.admin)
        .await
        .unwrap();
    let inbox = customer_read(&reader, false).await;
    let items = inbox.as_array().unwrap();
    assert_eq!(items.len(), 33);
    assert_eq!(items.last().unwrap()["id"], announcement);

    assert_eq!(
        rule(
            &reader.pool,
            f.a.item,
            Uuid::new_v4(),
            3,
            "suspend",
            json!({"suspension_reason":"security"}),
            None,
        )
        .await,
        "applied"
    );
    let inbox = customer_read(&reader, false).await;
    let items = inbox.as_array().unwrap();
    assert_eq!(items.len(), 32);
    assert!(!items.iter().any(|n| n["id"] == announcement));
    assert_eq!(
        items
            .iter()
            .filter_map(|n| n.get("model_change"))
            .cloned()
            .collect::<Vec<_>>(),
        [json!({"model":MODEL,"action":"cancel","rates":null,"effective_at_s":plan.at})],
    );
    plan.make_due(&f).await;
    assert_eq!(plan.apply(&reader.pool).await, "superseded");
    assert!(!f.listed().await);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM relay_hosted.text_publication_revisions WHERE plan_id=$1",
    )
    .bind(plan.id)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(count, 0);
    assert_eq!(f.sends(), (0, 0));
}
