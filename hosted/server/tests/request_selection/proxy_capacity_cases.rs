use super::text_stream_fixture as sse;
use super::*;

pub(super) async fn stock_proxied(f: &Fixture, proxy: &Source) -> Source {
    stock_proxied_with_bound(f, proxy, 1000).await
}

pub(super) async fn stock_proxied_with_bound(
    f: &Fixture,
    proxy: &Source,
    input_bytes: i32,
) -> Source {
    let s = Source::new().await;
    f.vault
        .put(s.id, Purpose::Provider, 0, b"fixture-supplier")
        .await
        .unwrap();
    f.vault
        .put(
            s.id,
            Purpose::Proxy,
            0,
            format!("{}/", proxy.listener.url).as_bytes(),
        )
        .await
        .unwrap();
    sqlx::query(
        "WITH stock AS (
            INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,proxy_revision,uses_proxy,base_url,model,source_label,
                max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,close_after_s,valid_until,wire_api)
            VALUES ($1,$2,$3,1,1,true,$4,$5,'Fixture proxy',$6,1000,1,0,65,now()+interval '30 minutes','responses') RETURNING id,scope_id,model
         ), price AS (
            INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
            SELECT id,1,.3,.1,.5 FROM stock RETURNING item
         ) INSERT INTO relay_hosted.text_model_rules(id,scope_id,model,admitted,purchase_revision)
         SELECT id,scope_id,model,true,1 FROM stock JOIN price ON id=item",
    ).bind(s.item).bind(f.scope).bind(s.id).bind(format!("{}/v1",s.listener.url))
        .bind(MODEL).bind(input_bytes).execute(&f.admin).await.unwrap();
    s
}

async fn claim(db: &PgPool, space: Uuid, r: &Held, s: &Source) -> String {
    r.claim_proxied_on(db, space, s.id, s.item).await
}

pub(super) async fn occupied(f: &Fixture) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM relay_hosted.active_proxy_turns")
        .fetch_one(&f.admin)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn two_executors_race_for_the_last_shared_proxy_slot_and_release_once() {
    let f = Fixture::new().await;
    let second = db::connect(&fixture_config(), &f._cluster.dsn("route_worker"))
        .await
        .unwrap();
    let proxy = Source::new().await;
    let mut paths = Vec::new();
    for _ in 0..4 {
        paths.push(stock_proxied(&f, &proxy).await);
    }
    let (other, _) = workspace_dispatch_cases::fund_workspace(&f, "proxy-other").await;
    let (key, bearer) = issue(&f.admin, f.scope, other).await;
    let a = Held::reserve(&f, f.key, &f.bearer).await;
    let b = Held::reserve_in(&f, key, &bearer, MODEL, other).await;
    let c = Held::reserve(&f, f.key, &f.bearer).await;
    let d = Held::reserve_in(&f, key, &bearer, MODEL, other).await;
    assert_eq!(
        a.claim_on(&f.worker, f.space, paths[0].id, paths[0].item, 1)
            .await,
        "denied"
    );
    assert_eq!(claim(&f.worker, f.space, &a, &paths[0]).await, "claimed:1");
    assert_eq!(claim(&second, other, &b, &paths[1]).await, "claimed:2");
    let (left, right) = tokio::join!(
        claim(&f.worker, f.space, &c, &paths[2]),
        claim(&second, other, &d, &paths[3]),
    );
    let (space, pending, path) = match (left.as_str(), right.as_str()) {
        ("claimed:3", "busy") => (other, &d, &paths[3]),
        ("busy", "claimed:3") => (f.space, &c, &paths[2]),
        pair => panic!("unexpected claims: {pair:?}"),
    };
    assert_eq!(occupied(&f).await, 3);
    a.finish(&f.worker, "completed").await;
    assert_eq!(occupied(&f).await, 2);
    assert_eq!(claim(&second, space, pending, path).await, "claimed:3");
    assert_eq!(occupied(&f).await, 3);
    for r in [&b, &c, &d] {
        r.finish(&second, "completed").await;
    }
    assert_eq!(occupied(&f).await, 0);
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn shared_pressure_expires_and_only_the_owner_sees_sanitized_load() {
    use super::owner_usage_cases::{TAG, owner};
    let f = Fixture::new().await;
    let reader = owner(&f).await;
    let proxy = Source::new().await;
    let path = stock_proxied(&f, &proxy).await;
    let tag = [7u8; 32];
    sqlx::query("INSERT INTO relay_hosted.owner_saved_proxies(installation_id,id,endpoint,route_tag)
        SELECT installation_id,gen_random_uuid(),'https://fixture.example:8080',$1 FROM relay_hosted.vault_bindings")
        .bind(tag.as_slice()).execute(&f.admin).await.unwrap();
    let instance = Uuid::new_v4();
    let pulse = async |instance: Uuid, limit: i32| {
        sqlx::query("SELECT relay_hosted.executor_pulse($1,$2,1,32,3,912,$3)")
            .bind(ORIGIN).bind(instance)
            .bind(serde_json::json!({hex::encode(tag):{"capacity":limit,"connect_ms":24,"up_bps":500000}}))
            .execute(&f.worker).await.unwrap();
    };
    let load = async |key: &[u8]| {
        sqlx::query_as::<_, (Option<Value>, Option<Value>)>(
            "SELECT relay_hosted.owner_executor_load($1,$2),relay_hosted.owner_proxies($1,$2)",
        )
        .bind(ORIGIN)
        .bind(key)
        .fetch_one(&reader)
        .await
        .unwrap()
    };
    let borrow = async |pin: Option<&str>| {
        sqlx::query_scalar::<_, Option<Uuid>>(
            "SELECT relay_hosted.begin_proxy_io($1,$2,$3,NULL,$4,$5::text::inet,4,4)",
        )
        .bind(ORIGIN)
        .bind(path.id)
        .bind(path.item)
        .bind(tag.as_slice())
        .bind(pin)
        .fetch_one(&f.worker)
        .await
        .unwrap()
    };
    pulse(instance, 2).await;
    pulse(instance, 1).await;
    pulse(Uuid::new_v4(), 3).await;
    assert_eq!(load(&[0; 32]).await, (None, None));
    assert_eq!(borrow(Some("1.1.1.1")).await, None);
    let permit = borrow(None).await.unwrap();
    let turn = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(claim(&f.worker, f.space, &turn, &path).await, "busy");
    let (primary, proxies) = load(TAG).await;
    assert_eq!(
        primary,
        Some(serde_json::json!({"active":2,"capacity":64,"waiting":6,"storage_mib":912}))
    );
    let proxies = proxies.unwrap();
    assert_eq!(
        proxies["items"][0]["load"],
        serde_json::json!({
            "active":1,"capacity":1,"connect_ms":24,"up_bps":500000
        })
    );
    assert!(!proxies.to_string().contains(&hex::encode(tag)));
    sqlx::query("SELECT relay_hosted.finish_proxy_io($1)")
        .bind(permit)
        .execute(&f.worker)
        .await
        .unwrap();
    assert_eq!(claim(&f.worker, f.space, &turn, &path).await, "claimed:1");
    assert_eq!(borrow(None).await, None);
    sqlx::query(
        "UPDATE relay_hosted.executor_pressure SET observed_at=now()-interval '12 seconds'",
    )
    .execute(&f.admin)
    .await
    .unwrap();
    let (primary, proxies) = load(TAG).await;
    assert!(primary.is_none());
    assert!(proxies.unwrap()["items"][0].get("load").is_none());
    assert!(borrow(None).await.is_some());
    turn.finish(&f.worker, "completed").await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn ordinary_dispatch_goes_to_the_assigned_proxy_and_never_to_the_direct_supplier() {
    let f = Fixture::new().await;
    let proxy = Source::new().await;
    let supplier = stock_proxied(&f, &proxy).await;
    let gate = Arc::new(ReplyGate::default());
    *proxy.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let submit = || f.submit("via-proxy", 1000, 100).send();
    let pending = tokio::spawn(submit());
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("request reached the proxy");

    // The proxy accepted the request but hasn't returned any usage yet.
    let replay = submit().await.unwrap();
    assert_eq!(replay.status(), 409);
    let id = request_id(&replay);
    assert_eq!(occupied(&f).await, 1);
    assert!(source_busy(&f, supplier.id).await);
    payment::assert_wallet_with_holds(&f.admin, f.space, CREDIT - 3500, 3500, 2).await;
    assert_eq!(proxy.provider.sends.load(SeqCst), 1);

    gate.release.notify_one();
    let response = pending.await.unwrap().unwrap();
    assert_eq!(request_id(&response), id);
    f.verify_purchase(response, supplier.item, 3500, 350, "350")
        .await;
    let replay = submit().await.unwrap();
    assert_eq!(replay.status(), 409);
    assert_eq!(request_id(&replay), id);
    assert_eq!(occupied(&f).await, 0);
    assert!(!source_busy(&f, supplier.id).await);
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3500, 3).await;
    assert_eq!(proxy.provider.sends.load(SeqCst), 1);
    assert_eq!(supplier.provider.sends.load(SeqCst), 0);
    assert_eq!(f.sends(), (0, 0));
    proxy.provider.unavailable_once.store(true, SeqCst);
    let failed = f
        .submit("via-broken-proxy", 1000, 100)
        .send()
        .await
        .unwrap();
    assert!(!failed.status().is_success());
    assert_eq!(proxy.provider.sends.load(SeqCst), 2);
    assert_eq!(supplier.provider.sends.load(SeqCst), 0);
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn two_processes_share_a_counting_proxy_while_other_supply_keeps_serving() {
    let f = Fixture::new().await;
    let proxy = Source::new().await;
    let qualifier = sse::qualifier(&f).await;
    let mut supplies = Vec::new();
    for _ in 0..4 {
        let source = stock_proxied(&f, &proxy).await;
        sse::qualify_via(&f, &qualifier, &source, &proxy).await;
        supplies.push(source);
    }
    let _reader = owner_usage_cases::owner(&f).await;
    let (_, other) = workspace_dispatch_cases::fund_workspace(&f, "other-streams").await;
    let (_, quiet) = workspace_dispatch_cases::fund_workspace(&f, "independent").await;
    let (_worker, remote) =
        workspace_dispatch_cases::start_text_worker(&f, include_str!("../../config.example.toml"))
            .await;
    let local = format!("{}/v1/responses", f.server.url);
    let submit = |url: &str, key: &str, op: &str| {
        f.http.post(url).bearer_auth(key).header("idempotency-key", op)
            .json(&json!({"model":MODEL,"input":"x".repeat(1000),"max_output_tokens":100,"stream":true}))
            .send()
    };
    let start = sse::response_event("in_progress", 0, Value::Null);
    let open = || {
        let writer = sse::StreamWriter::arm(&proxy, "text/event-stream");
        writer.write(start.clone());
        writer
    };
    let mut streams = Vec::new();
    for (url, key, op) in [
        (&local, &f.bearer, "slot-one"),
        (&remote, &other, "slot-two"),
        (&local, &f.bearer, "slot-three"),
    ] {
        let writer = open();
        let mut reply = submit(url, key, op)
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        sse::read_prefix(&mut reply, &start).await;
        streams.push((writer, reply));
    }
    assert_eq!(occupied(&f).await, 3);
    // Model an independent executor advertising a lower shared window.
    let tag: String = sqlx::query_scalar(
        "SELECT encode(route_tag,'hex') FROM relay_hosted.active_proxy_turns LIMIT 1",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    sqlx::query("SELECT relay_hosted.executor_pulse($1,gen_random_uuid(),0,32,0,NULL,$2)")
        .bind(ORIGIN)
        .bind(json!({(tag): {"capacity":3}}))
        .execute(&f.worker)
        .await
        .unwrap();
    let writer = open();
    let mut fourth = tokio::spawn(submit(&remote, &other, "slot-four"));
    assert!(
        tokio::time::timeout(Duration::from_millis(400), &mut fourth)
            .await
            .is_err()
    );
    let direct = f
        .submit_model(&quiet, MODEL, "independent", 1000, 100)
        .send()
        .await
        .unwrap();
    assert_eq!(direct.status(), 200);
    assert_eq!(f.sends().0 + f.sends().1, 1);
    assert_eq!(proxy.provider.sends.load(SeqCst), 7);
    let (first, reply) = streams.remove(0);
    let interrupted = request_id(&reply);
    drop(reply);
    first.cancelled().await;
    let mut fourth = tokio::time::timeout(Duration::from_secs(4), fourth)
        .await
        .unwrap()
        .unwrap()
        .unwrap()
        .error_for_status()
        .unwrap();
    sse::read_prefix(&mut fourth, &start).await;
    streams.push((writer, fourth));
    assert_eq!(occupied(&f).await, 3);
    let replay = submit(&remote, &f.bearer, "slot-one").await.unwrap();
    assert_eq!(replay.status(), 409);
    assert_eq!(request_id(&replay), interrupted);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT execution='uncertain' AND closed_at IS NULL AND charged IS NULL
             FROM relay_hosted.text_requests WHERE id=$1",
        )
        .bind(interrupted)
        .fetch_one(&f.admin)
        .await
        .unwrap()
    );
    for (wire, response) in streams {
        wire.write(sse::response_event("completed", 1, sse::usage(6, 0, 2)));
        response.bytes().await.unwrap();
    }
    assert_eq!(occupied(&f).await, 0);
    assert_eq!(proxy.provider.sends.load(SeqCst), 8);
    assert!(supplies.iter().all(|s| s.provider.sends.load(SeqCst) == 0));
}
