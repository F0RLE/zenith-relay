use super::{
    customer_reader::{Reader, add_workspace, setup_reader},
    *,
};

pub(super) const TAG: &[u8] = &[0x7e; 32];
const FROM: i64 = 1_709_164_800_123;
const TO: i64 = FROM + 3600000;

pub(super) async fn owner(f: &Fixture) -> PgPool {
    setup_reader(f).await;
    sqlx::raw_sql(
        "UPDATE relay_hosted.installations SET owner_user_id=(SELECT user_id FROM relay_hosted.admin_assignments),setup_state='claimed';
         INSERT INTO relay_hosted.admin_credentials(credential_id,user_id,passkey)
             SELECT '\\x01'::bytea,user_id,'{\"cred\":{\"counter\":0}}' FROM relay_hosted.admin_assignments;",
    )
    .execute(&f.admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO relay_hosted.admin_sessions SELECT $1,user_id,credential_id,
            installation_epoch,user_epoch,now(),now(),now()+interval '8 hours' FROM relay_hosted.active_owner_credentials",
    )
    .bind(TAG)
    .execute(&f.admin)
    .await
    .unwrap();
    db::connect(&fixture_config(), &f._cluster.dsn("report_reader"))
        .await
        .unwrap()
}

async fn list(pool: &PgPool, model: Option<&str>, before: Option<Uuid>, errors: bool) -> Value {
    sqlx::query_scalar(
        "SELECT relay_hosted.owner_request_page($1,$2,NULL,$3,$4,
        ROW($5,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL)::relay_hosted.owner_request_filter,$6,$7)",
    )
    .bind(ORIGIN)
    .bind(TAG)
    .bind(FROM)
    .bind(TO)
    .bind(model)
    .bind(before)
    .bind(errors)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn detail(pool: &PgPool, tag: &[u8], target: Uuid) -> Option<Value> {
    sqlx::query_scalar("SELECT relay_hosted.owner_request_detail($1,$2,$3)")
        .bind(ORIGIN)
        .bind(tag)
        .bind(target)
        .fetch_one(pool)
        .await
        .unwrap()
}

pub(super) async fn request_detail(pool: &PgPool, target: Uuid) -> Value {
    detail(pool, TAG, target).await.unwrap()
}

pub(super) async fn diagnostic_filter(
    pool: &PgPool,
    stage: Option<&str>,
    category: Option<&str>,
    code: Option<&str>,
) -> Value {
    sqlx::query_scalar(
        "SELECT relay_hosted.owner_request_page($1,$2,168,NULL,NULL,
         ROW(NULL,NULL,NULL,NULL,NULL,NULL,$3::text,NULL,$4::text,NULL,$5::text)::relay_hosted.owner_request_filter,NULL,true)",
    )
    .bind(ORIGIN)
    .bind(TAG)
    .bind(stage)
    .bind(category)
    .bind(code)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn pool_activity(pool: &PgPool, origin: &str, tag: &[u8]) -> Option<Value> {
    sqlx::query_scalar("SELECT relay_hosted.owner_pool_activity($1,$2)")
        .bind(origin)
        .bind(tag)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn pool_activity_uses_the_serving_binding_and_ignores_unconfirmed_work() {
    let f = Fixture::new().await;
    let pool = owner(&f).await;
    let customer = Reader::new(&f, f.space, 1).await;
    let seen = || {
        sqlx::query_scalar::<_, String>(
            "SELECT last_seen_at::text FROM relay_hosted.admin_sessions WHERE verifier=$1",
        )
        .bind(TAG)
    };
    let before = seen().fetch_one(&f.admin).await.unwrap();
    let idle = json!({"strategy":"automatic","member_order":[],"items":[]});
    assert_eq!(pool_activity(&pool, ORIGIN, TAG).await, Some(idle.clone()));
    assert!(pool_activity(&pool, ORIGIN, &customer.tag).await.is_none());
    assert!(
        pool_activity(&pool, "https://unbound.test", TAG)
            .await
            .is_none()
    );
    assert!(
        sqlx::query("SELECT relay_hosted.owner_pool_activity($1,$2)")
            .bind(ORIGIN)
            .bind(TAG)
            .execute(&f.worker)
            .await
            .is_err()
    );

    // Input-heavy work chooses B; the published tariff is anchored on A.
    let gate = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let reply = tokio::spawn(f.submit("pool-activity", 200, 1).send());
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("selected supplier received the request");

    // The observed scope also has a queue entry, an uncertain send and a
    // claimed dispatch past its deadline. None of these is live activity.
    sqlx::query(
        "WITH stamp AS (SELECT statement_timestamp()-interval '3 minutes' AS at),
         requested AS (
            INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,input_tag,send_tag,
                input_bound,output_bound,held,started_at,claim_by,close_by,claimed_at,execution,accounting)
            SELECT k.workspace_id,k.id,$2,1,k.verifier,k.verifier,1,1,0,stamp.at,stamp.at+interval '30 seconds',
                stamp.at+w.deadline,stamp.at+w.claimed,execution,accounting
            FROM relay_hosted.customer_keys k CROSS JOIN stamp CROSS JOIN (VALUES
                ('reserved','held',interval '5 minutes',NULL::interval),
                ('uncertain','pending',interval '5 minutes',interval '1 second'),
                ('dispatched','held',interval '65 seconds',interval '1 second')
            ) w(execution,accounting,deadline,claimed) WHERE k.id=$1
            RETURNING attempt_id,execution
         )
         INSERT INTO relay_hosted.text_purchase_attempts(attempt_id,item,rate_revision,month_utc,bound_micro_usd)
         SELECT attempt_id,$3,1,date_trunc('month',now() AT TIME ZONE 'UTC')::date,0
         FROM requested WHERE execution<>'reserved'",
    )
    .bind(f.key)
    .bind(f.offer)
    .bind(f.a.item)
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(
        pool_activity(&pool, ORIGIN, TAG).await,
        Some(json!({"strategy":"automatic","member_order":[],"items":[
            {"source_id":f.b.id,"source":"Fixture source","model":MODEL,"requests":1}
        ]}))
    );
    assert_eq!(f.sends(), (0, 1));
    gate.release.notify_one();
    assert_eq!(reply.await.unwrap().unwrap().status(), 200);
    assert_eq!(pool_activity(&pool, ORIGIN, TAG).await, Some(idle));
    assert_eq!(seen().fetch_one(&f.admin).await.unwrap(), before);
    sqlx::query("UPDATE relay_hosted.admin_sessions SET last_seen_at=now()-interval '21 minutes'")
        .execute(&f.admin)
        .await
        .unwrap();
    assert!(pool_activity(&pool, ORIGIN, TAG).await.is_none());
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn owner_session_probe_does_not_renew_or_accept_expired_sessions() {
    let f = Fixture::new().await;
    let runtime = owner(&f).await;
    let check = |origin: &str, tag: &[u8]| {
        sqlx::query_scalar::<_, bool>("SELECT relay_hosted.owner_session_active($1,$2)")
            .bind(origin.to_owned())
            .bind(tag.to_vec())
            .fetch_one(&runtime)
    };
    let stamp = || {
        sqlx::query_scalar::<_, String>(
            "SELECT last_seen_at::text FROM relay_hosted.admin_sessions WHERE verifier=$1",
        )
        .bind(TAG)
        .fetch_one(&f.admin)
    };
    let before = stamp().await.unwrap();
    assert!(check(ORIGIN, TAG).await.unwrap());
    assert!(!check(ORIGIN, &[0x42; 32]).await.unwrap());
    assert!(!check("https://other.example.test", TAG).await.unwrap());
    assert_eq!(stamp().await.unwrap(), before);

    sqlx::query("UPDATE relay_hosted.admin_sessions SET last_seen_at=now()-interval '21 minutes' WHERE verifier=$1")
        .bind(TAG).execute(&f.admin).await.unwrap();
    assert!(!check(ORIGIN, TAG).await.unwrap());
    sqlx::query(
        "UPDATE relay_hosted.admin_sessions SET created_at=now()-interval '9 hours',
            expires_at=now()-interval '1 second',last_seen_at=now()-interval '2 seconds' WHERE verifier=$1",
    )
    .bind(TAG)
    .execute(&f.admin)
    .await
    .unwrap();
    assert!(!check(ORIGIN, TAG).await.unwrap());
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn exact_interval_keyset_and_error_population_are_owner_only() {
    let f = Fixture::new().await;
    let pool = owner(&f).await;
    db::check_runtime(&pool, ORIGIN).await.unwrap();
    let customer = Reader::new(&f, f.space, 1).await;
    let (_, other_key) = add_workspace(&f).await;
    let other_item = Uuid::new_v4();
    stock(
        &f.admin,
        f.scope,
        &f.a,
        other_item,
        OTHER_MODEL,
        100,
        ["1"; 3],
    )
    .await;
    let other_offer = publish(&f.admin, other_item, 1, None).await;
    let stamp = || {
        sqlx::query_scalar::<_, String>(
            "SELECT last_seen_at::text FROM relay_hosted.admin_sessions WHERE verifier=$1",
        )
        .bind(TAG)
    };
    let last_seen = stamp().fetch_one(&f.admin).await.unwrap();
    let export = |tag: &[u8], model: Option<&str>, errors| {
        sqlx::query_scalar::<_, Option<Value>>(
            "SELECT relay_hosted.owner_request_export($1,$2,NULL,$3,$4,
                ROW($5,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL)::relay_hosted.owner_request_filter,$6)",
        )
        .bind(ORIGIN)
        .bind(tag.to_vec())
        .bind(FROM)
        .bind(TO)
        .bind(model.map(str::to_owned))
        .bind(errors)
    };

    // Include two workspaces, tied microsecond start times and both edges of the UTC range.
    sqlx::query(
        "WITH rows AS (
            SELECT $1::uuid AS key,$2::uuid AS offer,0::double precision AS us,'reserved' AS execution,'held' AS accounting
                FROM generate_series(1,35)
            UNION ALL VALUES ($1,$2,-1,'failed','pending'),($1,$2,3600000000,'incomplete','pending'),
                ($3,$4,3599999999,'completed','pending'),($1,$2,2000,'uncertain','pending')
         )
         INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,input_tag,send_tag,
            input_bound,output_bound,held,started_at,claim_by,close_by,execution,accounting)
         SELECT k.workspace_id,k.id,r.offer,1,k.verifier,k.verifier,1,1,0,s.at,s.at+interval '1 hour',s.at+interval '2 hours',
            r.execution,r.accounting
         FROM rows r JOIN relay_hosted.customer_keys k ON k.id=r.key
         CROSS JOIN LATERAL (SELECT to_timestamp($5::bigint/1000.0)+r.us*interval '1 microsecond' AS at) s",
    )
    .bind(f.key)
    .bind(f.offer)
    .bind(other_key)
    .bind(other_offer)
    .bind(FROM)
    .execute(&f.admin)
    .await
    .unwrap();

    let first = list(&pool, None, None, false).await;
    assert_eq!(first["from_ms"], FROM);
    assert_eq!(first["to_ms"], TO);
    assert_eq!(first["totals"]["requests"], "37");
    assert_eq!(first["totals"]["completed"], "1");
    assert_eq!(first["totals"]["finished"], "2");
    assert_eq!(first["totals"]["unsettled"], "37");
    assert!(
        first["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["hold_micro_usd"] == "0" && row["posted_micro_usd"].is_null())
    );
    assert!(first["totals"]["total_tokens"].is_null());
    assert!(
        first["choices"]["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|id| id == OTHER_MODEL)
    );
    let all_time: Value = sqlx::query_scalar(
        "SELECT relay_hosted.owner_request_page($1,$2,0,NULL,NULL,NULL,NULL,false)",
    )
    .bind(ORIGIN)
    .bind(TAG)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(all_time["from_ms"], FROM - 1);
    assert_eq!(all_time["to_ms"], all_time["as_of_ms"]);
    assert_eq!(all_time["totals"]["requests"], "39");
    let first_rows = first["items"].as_array().unwrap();
    assert_eq!(first_rows.len(), 32);
    assert_eq!(first_rows[0]["model"], OTHER_MODEL);
    assert_eq!(first_rows[0]["started_at_ms"], TO - 1);
    assert_eq!(first_rows[0]["issues"], json!(["settlement"]));
    assert_eq!(first_rows[0]["key_name"], "Fixture");
    assert!(first_rows[0]["total_tokens"].is_null());
    assert!(first_rows[0]["elapsed_ms"].is_null());
    assert!(first_rows[0]["first_token_ms"].is_null());
    assert!(first_rows[0]["posted_micro_usd"].is_null());
    let cursor = Uuid::parse_str(first["next_before"].as_str().unwrap()).unwrap();
    let next = list(&pool, None, Some(cursor), false).await;
    let tail = next["items"].as_array().unwrap();
    assert!(next["next_before"].is_null());
    assert!(next["totals"].is_null());
    assert!(next["choices"].is_null());
    assert_eq!(tail.len(), 5);
    let mut ids = std::collections::HashSet::new();
    assert!(
        first_rows
            .iter()
            .chain(tail)
            .all(|r| ids.insert(r["request_id"].as_str().unwrap()))
    );
    let tied = first_rows[2..]
        .iter()
        .chain(tail)
        .map(|r| r["request_id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(tied.windows(2).all(|v| v[0] > v[1]));
    assert_eq!(
        list(&pool, None, Some(Uuid::new_v4()), false).await["error"],
        "cursor_unavailable"
    );
    assert_eq!(
        list(&pool, Some("Fixture-text"), None, false).await["items"],
        json!([])
    );
    assert_eq!(
        list(&pool, Some(OTHER_MODEL), None, false).await["items"],
        json!([first_rows[0]])
    );

    let errors = list(&pool, None, None, true).await;
    assert_eq!(errors["items"], json!([first_rows[0], first_rows[1]]));
    assert_eq!(errors["totals"]["requests"], "2");
    assert_eq!(errors["totals"]["finished"], "2");
    assert_eq!(first_rows[1]["issues"], json!(["execution"]));
    let archive = export(TAG, None, false)
        .fetch_one(&pool)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(archive["from_ms"], FROM);
    assert_eq!(archive["to_ms"], TO);
    assert!(archive["totals"].is_null());
    assert!(archive["next_before"].is_null());
    let exported = archive["items"].as_array().unwrap();
    assert_eq!(
        exported
            .iter()
            .map(|r| &r["receipt"]["request_id"])
            .collect::<Vec<_>>(),
        first_rows
            .iter()
            .chain(tail)
            .map(|r| &r["request_id"])
            .collect::<Vec<_>>(),
    );
    let archive = export(TAG, Some(OTHER_MODEL), true)
        .fetch_one(&pool)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(archive["filters"]["issues"], true);
    assert_eq!(archive["filters"]["model"], OTHER_MODEL);
    assert_eq!(archive["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        archive["items"][0]["receipt"]["request_id"],
        errors["items"][0]["request_id"]
    );
    let case = detail(&pool, TAG, cursor).await.unwrap();
    assert_eq!(case["receipt"]["request_id"], cursor.to_string());
    assert_eq!(case["key_name"], "Fixture");
    assert!(case["first_token_ms"].is_null());
    assert_eq!(case["timeline"], json!([{"event":"reserved","at_ms":FROM}]));
    assert!(case["attempt"].is_null()); // A logical reservation is not a provider attempt.
    let recovered = Uuid::parse_str(first_rows[0]["request_id"].as_str().unwrap()).unwrap();
    sqlx::query(
        "INSERT INTO relay_hosted.text_late_usage(request_id,input_tokens,cached_tokens,output_tokens,valued_micro_usd)
         VALUES($1,12,8,4,0)",
    )
    .bind(recovered)
    .execute(&f.admin)
    .await
    .unwrap();
    let refreshed = list(&pool, Some(OTHER_MODEL), None, false).await;
    let recovered_receipt = request_detail(&pool, recovered).await;
    assert_eq!(refreshed["items"][0]["total_tokens"], "16");
    assert_eq!(refreshed["totals"]["requests"], "1");
    assert_eq!(refreshed["totals"]["total_tokens"], "16");
    assert_eq!(refreshed["totals"]["activity"]["input_tokens"], "12");
    assert_eq!(refreshed["totals"]["activity"]["output_tokens"], "4");
    assert_eq!(refreshed["totals"]["activity"]["cache_read_tokens"], "8");
    assert_eq!(recovered_receipt["receipt"]["total_tokens"], "16");
    assert!(refreshed["items"][0]["posted_micro_usd"].is_null());
    assert_eq!(
        detail(&pool, TAG, Uuid::new_v4()).await.unwrap()["error"],
        "not_found"
    );
    assert!(detail(&pool, &customer.tag, cursor).await.is_none());
    let denied: Option<Value> = sqlx::query_scalar(
        "SELECT relay_hosted.owner_request_page($1,$2,168,NULL,NULL,NULL,NULL,false)",
    )
    .bind(ORIGIN)
    .bind(customer.tag.as_slice())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(denied.is_none());
    assert!(
        export(&customer.tag, None, false)
            .fetch_one(&pool)
            .await
            .unwrap()
            .is_none()
    );
    let forbidden = sqlx::query("SELECT relay_hosted.owner_usage_session($1,$2)")
        .bind(ORIGIN)
        .bind(TAG)
        .execute(&pool)
        .await
        .unwrap_err();
    assert_eq!(
        forbidden.as_database_error().unwrap().code().as_deref(),
        Some("42501")
    );
    assert!(
        sqlx::query("SELECT input_tag FROM relay_hosted.text_requests LIMIT 1")
            .execute(&pool)
            .await
            .is_err()
    );
    assert_eq!(stamp().fetch_one(&f.admin).await.unwrap(), last_seen);
    sqlx::query("UPDATE relay_hosted.admin_sessions SET last_seen_at=now()-interval '21 minutes'")
        .execute(&f.admin)
        .await
        .unwrap();
    assert!(detail(&pool, TAG, cursor).await.is_none());
    assert!(
        export(TAG, None, false)
            .fetch_one(&pool)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(f.sends(), (0, 0));
}
