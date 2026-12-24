use super::{
    customer_reader::{Reader, add_workspace, setup_reader},
    refund_race::{OWNER, owner_session},
    supply_confirmation_race::wait_for_block,
    *,
};

async fn suspend<'e>(
    db: impl PgExecutor<'e>,
    item: Uuid,
    operation: Uuid,
    revision: i64,
    reason: Value,
) -> String {
    sqlx::query_scalar(
        "SELECT relay_hosted.change_text_rule($1,$2,$3,$4,$5,'suspend',$6,NULL,NULL,NULL,NULL,NULL,NULL)",
    )
    .bind(ORIGIN)
    .bind(OWNER)
    .bind(item)
    .bind(operation)
    .bind(revision)
    .bind(reason)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn inbox(reader: &Reader) -> Value {
    sqlx::query_scalar("SELECT relay_hosted.customer_service_notices($1,$2,$3,$4)->'items'")
        .bind(ORIGIN)
        .bind(reader.provider)
        .bind(&[0x11_u8; 32][..])
        .bind(reader.tag.as_slice())
        .fetch_one(&reader.pool)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn suspension_and_notice_commit_once_fencing_admission_but_not_a_sent_request() {
    let mut f = Fixture::new().await;
    owner_session(&f.admin).await;
    setup_reader(&f).await;
    let reader = Reader::new(&f, f.space, 55).await;
    let (other, _) = add_workspace(&f).await;
    sqlx::query(
        "UPDATE relay_hosted.users SET disabled_at=now()
         WHERE id=(SELECT owner_user_id FROM relay_hosted.workspaces WHERE id=$1)",
    )
    .bind(other)
    .execute(&f.admin)
    .await
    .unwrap();
    let queued = Held::reserve(&f, f.key, &f.bearer).await;
    let operation = Uuid::new_v4();
    let reason = json!({"suspension_reason":"security"});
    for (value, revision, expected) in [
        (json!({}), 0, "invalid"),
        (json!({"suspension_reason":"other"}), 0, "invalid"),
        (reason.clone(), 1, "conflict"),
    ] {
        assert_eq!(
            suspend(&reader.pool, f.a.item, operation, revision, value).await,
            expected
        );
    }
    assert!(f.listed().await);
    assert_eq!(inbox(&reader).await, json!([]));

    let gate = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let sent = tokio::spawn(f.submit("sent-before-suspension", 1000, 100).send());
    tokio::time::timeout(Duration::from_secs(4), gate.entered.notified())
        .await
        .unwrap();
    let mut action = reader.pool.begin().await.unwrap();
    assert_eq!(
        suspend(&mut *action, f.a.item, operation, 0, reason.clone()).await,
        "applied"
    );
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *action)
        .await
        .unwrap();
    assert_eq!(inbox(&reader).await, json!([]), "uncommitted notice leaked");
    let (reserved, ()) = tokio::join!(
        f.submit("crosses-model-suspension", 1000, 100).send(),
        async {
            wait_for_block(&f.admin, pid, "relay_hosted.reserve_published_text(").await;
            action.commit().await.unwrap();
        }
    );
    assert_eq!(reserved.unwrap().status(), 403);
    assert!(!f.listed().await);
    assert!(!queued.claim(&f, f.b.id, f.b.item, 1).await);
    assert_eq!(queued.finish(&f.worker, "not_sent").await, "released");
    gate.release.notify_one();
    let sent = sent.await.unwrap().unwrap();
    let request = request_id(&sent);
    f.verify_purchase(sent, f.b.item, 3500, 1600, "1600").await;
    let visible = inbox(&reader).await;
    let items = visible.as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["suspended_model"], MODEL);
    assert_eq!(items[0]["read"], false);
    assert!(items[0].get("suspension_reason").is_none());
    let audit: (Value, bool, i64) = sqlx::query_as(
        "SELECT c.payload,c.actor=h.owner_user_id AND c.confirmed_by_passkey_id IS NULL,
            (SELECT count(*) FROM relay_hosted.service_notice_inbox i WHERE i.notice_id=n.id AND i.workspace_id=$2)
         FROM relay_hosted.text_rule_changes c JOIN relay_hosted.service_notices n ON n.suspension_operation=c.operation
         JOIN relay_hosted.installations h ON h.public_origin=$3
         WHERE c.operation=$1",
    )
    .bind(operation)
    .bind(other)
    .bind(ORIGIN)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(audit, (reason.clone(), true, 0));

    f.restart().await;
    assert!(!f.listed().await);
    let duplicate = f
        .submit("sent-before-suspension", 1000, 100)
        .send()
        .await
        .unwrap();
    assert_eq!(duplicate.status(), 409);
    assert_eq!(request_id(&duplicate), request);
    assert_eq!(f.sends(), (0, 1));
    assert_eq!(
        suspend(&reader.pool, f.a.item, operation, 0, reason).await,
        "applied"
    );
    assert_eq!(
        suspend(
            &reader.pool,
            f.a.item,
            operation,
            0,
            json!({"suspension_reason":"capacity"})
        )
        .await,
        "conflict"
    );
    assert_eq!(inbox(&reader).await, visible);
    assert_eq!(
        refund_race::fixture::balances(&f.admin, f.space).await,
        (CREDIT - 3500, 0, 0)
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn a_full_manual_inbox_does_not_block_emergency_notice_or_evict_manual_publications() {
    let f = Fixture::new().await;
    owner_session(&f.admin).await;
    setup_reader(&f).await;
    let reader = Reader::new(&f, f.space, 56).await;
    // Fill both bounded histories with older receipts using the fixture role.
    sqlx::query(
        "WITH previous AS (
            INSERT INTO relay_hosted.text_rule_changes(operation,item,actor,expected,action,payload,at)
            SELECT gen_random_uuid(),$1,owner_user_id,g,'suspend','{}',now()-g*interval '1 minute'
            FROM relay_hosted.installations CROSS JOIN generate_series(1,32) g RETURNING operation,at
         ), notices AS (
            INSERT INTO relay_hosted.service_notices(id,revision,title,message,updated_at,published_at,expires_at,scope_id,
                recipient_count,suspension_operation,suspended_model)
            SELECT gen_random_uuid(),1,'Fixture','Fixture message',at,at,at+interval '30 days',$2,1,operation,model
            FROM (SELECT operation,at,$4::text model FROM previous
                UNION ALL SELECT NULL,now()-g*interval '1 minute',NULL FROM generate_series(1,32) g) entries RETURNING id
         )
         INSERT INTO relay_hosted.service_notice_inbox(notice_id,workspace_id,user_id)
         SELECT notices.id,w.id,w.owner_user_id FROM notices CROSS JOIN relay_hosted.workspaces w WHERE w.id=$3",
    )
    .bind(f.a.item)
    .bind(f.scope)
    .bind(f.space)
    .bind(MODEL)
    .execute(&f.admin)
    .await
    .unwrap();
    let before = inbox(&reader).await;
    let op = Uuid::new_v4();
    assert_eq!(
        suspend(
            &reader.pool,
            f.a.item,
            op,
            0,
            json!({"suspension_reason":"capacity"})
        )
        .await,
        "applied"
    );
    let after = inbox(&reader).await;
    let items = after.as_array().unwrap();
    assert_eq!(items.len(), 64);
    assert_eq!(items[0]["suspended_model"], MODEL);
    let manual = |value: &Value| -> Vec<Value> {
        value
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v.get("suspended_model").is_none())
            .cloned()
            .collect()
    };
    assert_eq!(manual(&before), manual(&after));
    let ids: Vec<Uuid> = items
        .iter()
        .map(|v| v["id"].as_str().unwrap().parse().unwrap())
        .collect();
    let status: String =
        sqlx::query_scalar("SELECT relay_hosted.read_service_notices($1,$2,$3,$4,$5)")
            .bind(ORIGIN)
            .bind(reader.provider)
            .bind(&[0x11_u8; 32][..])
            .bind(reader.tag.as_slice())
            .bind(ids)
            .fetch_one(&reader.pool)
            .await
            .unwrap();
    assert_eq!(status, "applied");
    assert!(
        inbox(&reader)
            .await
            .as_array()
            .unwrap()
            .iter()
            .all(|n| n["read"] == true)
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn suspension_without_an_eligible_audience_still_retires_the_offer() {
    let f = Fixture::new().await;
    owner_session(&f.admin).await;
    sqlx::query("UPDATE relay_hosted.external_identities SET revoked_at=now()")
        .execute(&f.admin)
        .await
        .unwrap();
    let op = Uuid::new_v4();
    assert_eq!(
        suspend(
            &f.admin,
            f.a.item,
            op,
            0,
            json!({"suspension_reason":"authorization"})
        )
        .await,
        "applied"
    );
    let row: (bool, i64, bool) = sqlx::query_as(
        "SELECT r.enabled,r.revision,EXISTS(SELECT FROM relay_hosted.service_notices n
            WHERE n.suspension_operation=$2) FROM relay_hosted.text_model_rules r WHERE r.id=$1",
    )
    .bind(f.a.item)
    .bind(op)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(row, (false, 1, false));
}
