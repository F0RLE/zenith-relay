use super::*;
use customer_reader::{Reader, add_workspace, setup_reader};

pub(super) async fn close_account<'e>(
    db: impl PgExecutor<'e>,
    space: Uuid,
    op: Uuid,
    proof: Option<i64>,
) -> String {
    sqlx::query_scalar(
        "SELECT relay_hosted.change_customer_access($1,$2,$3,$4,1,'close','verified_customer_request',
            $5,$6,$6,false,false,floor(extract(epoch FROM clock_timestamp())*1000)::bigint+120000)",
    )
    .bind(ORIGIN)
    .bind(refund_race::OWNER)
    .bind(space)
    .bind(op)
    .bind(proof.map(|_| &[0x42_u8][..]))
    .bind(proof)
    .fetch_one(db)
    .await
    .unwrap()
}

pub(super) async fn access_state(admin: &PgPool, space: Uuid) -> (String, i64, Option<String>) {
    sqlx::query_as(
        "SELECT relay_hosted.customer_access_state(u),u.authorization_epoch,u.closed_at::text
         FROM relay_hosted.users u JOIN relay_hosted.workspaces w ON w.owner_user_id=u.id WHERE w.id=$1",
    )
    .bind(space)
    .fetch_one(admin)
    .await
    .unwrap()
}

async fn quote(reader: &Reader, credit: i64, method: Uuid) -> (String, Option<Uuid>) {
    sqlx::query_as(
        "SELECT outcome,(payload->>'id')::uuid FROM relay_hosted.quote_checkout($1,$2,$3,$4,$5,$6)",
    )
    .bind(ORIGIN)
    .bind(reader.provider)
    .bind(&[17_u8; 32][..])
    .bind(reader.tag.as_slice())
    .bind(method)
    .bind(credit)
    .fetch_one(&reader.pool)
    .await
    .unwrap()
}

async fn confirm(reader: &Reader, quote: Uuid, op: Uuid) -> (String, Option<Uuid>) {
    sqlx::query_as(
        "SELECT outcome,(payload->>'id')::uuid FROM relay_hosted.confirm_checkout($1,$2,$3,$4,$5,$6)",
    )
    .bind(ORIGIN)
    .bind(reader.provider)
    .bind(&[17_u8; 32][..])
    .bind(reader.tag.as_slice())
    .bind(quote)
    .bind(op)
    .fetch_one(&reader.pool)
    .await
    .unwrap()
}

async fn post_accepted_payment(f: &Fixture, accepted: Uuid) {
    let claimed: Uuid =
        sqlx::query_scalar("SELECT id FROM relay_hosted.claim_checkout_invoice($1)")
            .bind(f.merchant.binding)
            .fetch_one(&f.pay)
            .await
            .unwrap();
    assert_eq!(claimed, accepted);
    let expiry: i64 =
        sqlx::query_scalar("SELECT floor(extract(epoch FROM clock_timestamp()))::bigint+600")
            .fetch_one(&f.admin)
            .await
            .unwrap();
    let observed: bool = sqlx::query_scalar(
        "SELECT relay_hosted.observe_checkout_invoice($1,$2,'accepted-before-cutoff','USD',100,$3,false,false)",
    ).bind(f.merchant.binding).bind(accepted).bind(expiry).fetch_one(&f.pay).await.unwrap();
    assert!(observed);
    let callback = f
        .merchant
        .sign("paid", "late-payment", "accepted-before-cutoff", "USD", 100);
    let receipt = reconcile_paid(&f.pay, &f.merchant, &callback)
        .await
        .unwrap();
    assert_eq!(
        reconcile_paid(&f.pay, &f.merchant, &callback).await,
        Ok(receipt)
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn closure_fences_waiting_admission_and_preserves_accepted_obligations() {
    let f = Fixture::setup(true).await;
    setup_reader(&f).await;
    refund_race::owner_session(&f.admin).await;
    let a = Reader::new(&f, f.space, 44).await;
    let (other, _) = add_workspace(&f).await;
    let (other_key, other_bearer) = issue(&f.admin, f.scope, other).await;
    let method: Uuid = sqlx::query_scalar("SELECT id FROM relay_hosted.checkout_methods")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    let (outcome, accepted_quote) = quote(&a, CREDIT, method).await;
    assert_eq!(outcome, "ready");
    let (outcome, accepted) = confirm(&a, accepted_quote.unwrap(), Uuid::new_v4()).await;
    assert_eq!(outcome, "accepted");
    let accepted = accepted.unwrap();
    let (_, waiting_quote) = quote(&a, CREDIT, method).await;
    let waiting_quote = waiting_quote.unwrap();

    let gate = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let sent = tokio::spawn(f.submit("sent-before-close", 1000, 100).send());
    tokio::time::timeout(Duration::from_secs(3), gate.entered.notified())
        .await
        .unwrap();
    let queued = Held::reserve(&f, f.key, &f.bearer).await;
    let op = Uuid::new_v4();
    assert_eq!(
        close_account(&a.pool, f.space, op, None).await,
        "fresh_required"
    );
    let mut tx = a.pool.begin().await.unwrap();
    assert_eq!(
        close_account(&mut *tx, f.space, op, Some(1)).await,
        "applied"
    );
    let waiting = tokio::spawn(f.submit("admission-waiting-on-close", 1000, 100).send());
    wait_for_worker(
        &f.admin,
        "reserve_published_text",
        Some("transactionid"),
        0.0,
    )
    .await;
    tx.commit().await.unwrap();
    assert_eq!(waiting.await.unwrap().unwrap().status(), 401);
    assert_eq!(close_account(&a.pool, f.space, op, None).await, "applied");
    assert_eq!(close_account(&a.pool, other, op, None).await, "conflict");
    assert_eq!(access_state(&f.admin, f.space).await.0, "closed");
    assert_eq!(
        access_state(&f.admin, other).await,
        ("active".into(), 1, None)
    );
    payment::assert_wallet_with_holds(
        &f.admin,
        f.space,
        CREDIT - 2 * queued.amount,
        2 * queued.amount,
        3,
    )
    .await;
    assert_eq!(
        confirm(&a, waiting_quote, Uuid::new_v4()).await,
        ("denied".into(), None)
    );
    assert_eq!(quote(&a, CREDIT, method).await, ("denied".into(), None));
    assert_eq!(
        queued
            .claim_on(&f.worker, f.space, f.a.id, f.a.item, 1)
            .await,
        "denied"
    );
    assert_eq!(queued.finish(&f.worker, "not_sent").await, "released");

    // No new funding intent, but the accepted intent retained its merchant binding.
    post_accepted_payment(&f, accepted).await;

    gate.release.notify_one();
    f.verify_purchase(sent.await.unwrap().unwrap(), f.b.item, 3500, 1600, "1600")
        .await;
    assert_eq!(f.sends(), (0, 1));
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 0);
    payment::assert_wallet(&f.admin, f.space, 2 * CREDIT - 3500, 6).await;
    let balances: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM relay_hosted.payment_intents WHERE workspace_id=$1),
                (SELECT count(*) FROM relay_hosted.payment_refunds WHERE workspace_id=$1)",
    )
    .bind(f.space)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(balances, (2, 0));
    assert_eq!(
        zenith_relay_hosted::access::qualified_workspace(&f.worker, ORIGIN, &other_bearer)
            .await
            .unwrap(),
        Some(other)
    );
    assert_ne!(other_key, f.key);
    payment::assert_wallet(&f.admin, other, 0, 0).await;
}

pub(super) async fn pause<'e>(db: impl PgExecutor<'e>, op: Uuid, proof: Option<i64>) -> String {
    sqlx::query_scalar(
        "SELECT relay_hosted.transition_customer_scope($1,$2,$3,2,'maintenance','pause_customer_access',
            ARRAY[]::uuid[],NULL,NULL,$4,$5,$5,false,false,
            floor(extract(epoch FROM clock_timestamp())*1000)::bigint+120000)",
    )
    .bind(ORIGIN)
    .bind(refund_race::OWNER)
    .bind(op)
    .bind(proof.map(|_| &[0x42_u8][..]))
    .bind(proof)
    .fetch_one(db)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn maintenance_fences_unclaimed_work_and_preserves_accepted_effects_and_receipts() {
    let f = Fixture::setup(true).await;
    setup_reader(&f).await;
    refund_race::owner_session(&f.admin).await;
    let a = Reader::new(&f, f.space, 44).await;
    let (space, _) = add_workspace(&f).await;
    let (_, foreign_bearer) = issue(&f.admin, f.scope, space).await;
    let method: Uuid = sqlx::query_scalar("SELECT id FROM relay_hosted.checkout_methods")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    let accepted_quote = quote(&a, CREDIT, method).await.1.unwrap();
    let accepted_op = Uuid::new_v4();
    let accepted = confirm(&a, accepted_quote, accepted_op).await.1.unwrap();
    let waiting_quote = quote(&a, CREDIT, method).await.1.unwrap();

    let gate = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let sent = tokio::spawn(f.submit("sent-before-maintenance", 1000, 100).send());
    tokio::time::timeout(Duration::from_secs(3), gate.entered.notified())
        .await
        .unwrap();
    let queued = Held::reserve(&f, f.key, &f.bearer).await;
    let op = Uuid::new_v4();
    assert_eq!(pause(&a.pool, op, None).await, "fresh_required");
    let mut tx = a.pool.begin().await.unwrap();
    assert_eq!(pause(&mut *tx, op, Some(1)).await, "applied");
    let waiting = tokio::spawn(f.submit("awaiting-cutoff", 1000, 100).send());
    wait_for_worker(
        &f.admin,
        "reserve_published_text",
        Some("transactionid"),
        0.0,
    )
    .await;
    tx.commit().await.unwrap();
    assert_eq!(waiting.await.unwrap().unwrap().status(), 401);
    assert_eq!(pause(&a.pool, op, None).await, "applied");
    assert_eq!(pause(&a.pool, Uuid::new_v4(), None).await, "conflict");
    assert_eq!(quote(&a, CREDIT, method).await, ("paused".into(), None));
    assert_eq!(
        confirm(&a, waiting_quote, Uuid::new_v4()).await,
        ("paused".into(), None)
    );
    assert_eq!(
        confirm(&a, accepted_quote, accepted_op).await,
        ("accepted".into(), Some(accepted))
    );
    assert_eq!(
        queued
            .claim_on(&f.worker, f.space, f.a.id, f.a.item, 1)
            .await,
        "denied"
    );
    assert_eq!(queued.finish(&f.worker, "not_sent").await, "released");
    post_accepted_payment(&f, accepted).await;

    gate.release.notify_one();
    let response = sent.await.unwrap().unwrap();
    let id = Uuid::parse_str(response.headers()["x-request-id"].to_str().unwrap()).unwrap();
    f.verify_purchase(response, f.b.item, 3500, 1600, "1600")
        .await;
    assert_eq!(f.sends(), (0, 1));
    let receipt = text_late_cases::at_status(&f, id).await;
    assert_eq!(receipt["charge_micro_usd"], "3500");
    let denied = f
        .http
        .get(format!(
            "{}/api/hosted/v1/requests/{id}/status",
            f.server.url
        ))
        .bearer_auth(&foreign_bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 404);
    let history = a.current_receipt(id).await;
    assert!(!history.is_null() && !history["error"].is_string());
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 0);
    payment::assert_wallet(&f.admin, f.space, 2 * CREDIT - 3500, 6).await;

    let (candidate, subject): (Uuid, Vec<u8>) = sqlx::query_as(
        "INSERT INTO relay_hosted.identity_candidates(provider_id,subject_digest,expires_at)
         SELECT q.provider_id,s.subject_digest,clock_timestamp()+interval '2 minutes'
         FROM relay_hosted.qualification_subjects s JOIN relay_hosted.configuration_revisions q ON q.id=s.scope_id
         WHERE q.id=$1 AND s.workspace_id=$2 RETURNING id,subject_digest",
    )
    .bind(f.scope)
    .bind(f.space)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    let resumed: String = sqlx::query_scalar(
        "SELECT relay_hosted.transition_customer_scope($1,$2,$3,3,'qualification','verify_customer_access',
            ARRAY[$4]::uuid[],$5,$6,'\\x42'::bytea,2,2,false,false,
            floor(extract(epoch FROM clock_timestamp())*1000)::bigint+120000)",
    )
    .bind(ORIGIN)
    .bind(refund_race::OWNER)
    .bind(Uuid::new_v4())
    .bind(candidate)
    .bind(a.provider)
    .bind(&[17_u8; 32][..])
    .fetch_one(&a.pool)
    .await
    .unwrap();
    assert_eq!(resumed, "applied");
    assert_eq!(quote(&a, CREDIT, method).await, ("denied".into(), None));

    let b = Reader { tag: [45; 32], ..a };
    let login: String = sqlx::query_scalar(
        "SELECT result FROM relay_hosted.identity_providers p
         CROSS JOIN LATERAL relay_hosted.finish_customer_login($1,$2,p.issuer,p.client_id,$3,$4,4,
            floor(extract(epoch FROM clock_timestamp())*1000)::bigint+120000,$5,$6,false)
         WHERE p.id=$2",
    )
    .bind(ORIGIN)
    .bind(b.provider)
    .bind(&[17_u8; 32][..])
    .bind(&subject)
    .bind(&b.tag[..])
    .bind(Uuid::new_v4())
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(login, "signed_in");
    assert_eq!(
        confirm(&b, waiting_quote, Uuid::new_v4()).await,
        ("expired".into(), None)
    );
    assert_eq!(
        confirm(&b, accepted_quote, accepted_op).await,
        ("accepted".into(), Some(accepted))
    );
    let (outcome, next_quote) = quote(&b, CREDIT, method).await;
    assert_eq!(outcome, "ready");
    assert_ne!(next_quote, Some(waiting_quote));
    payment::assert_wallet(&f.admin, f.space, 2 * CREDIT - 3500, 6).await;
}
