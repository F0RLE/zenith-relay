//! Exercise the installed workspace and standalone serve-text process. Do not
//! count a database quote, or the localhost adapter, as a public account send.
use super::{refund_race::OWNER, workspace_dispatch_cases::start_text_worker, *};
use zenith_relay_hosted::vault::ImportRoute;

#[cfg(feature = "caddy-tests")]
mod edge;
mod server_account;
#[cfg(feature = "statement-metrics-tests")]
pub(super) use server_account::scale_install;

pub(super) async fn scale_at(cluster: &Cluster, version: i64, origin: &str) -> (PgPool, Uuid) {
    let admin = Fixture::database_at_origin(cluster, version, origin).await;
    db::enable_runtime_workspace(&admin, origin).await.unwrap();
    // An unclaimed --workspace installation doesn't yet have an active scope.
    let (scope, _, _, _) = Fixture::seed_workspace(&admin).await;
    let mut server = fixture_config().server;
    server.public_origin = origin.to_owned();
    server.account_supply_port = Some(14749);
    db::configure_account_supply(&admin, &server).await.unwrap();
    seed_routes(&admin).await;
    (admin, scope)
}

async fn seed_routes(admin: &PgPool) {
    sqlx::raw_sql(include_str!("server_dispatch_cases/route_scale.sql"))
        .execute(admin)
        .await
        .unwrap();
}

async fn operating(origin: &str) -> (Fixture, PgPool) {
    let (f, customer) = install(origin, settings(origin)).await;
    (f, customer.pool)
}

async fn install(origin: &str, config: String) -> (Fixture, customer_reader::Reader) {
    install_in(Cluster::new(), origin, config).await
}

async fn install_in(
    cluster: Cluster,
    origin: &str,
    config: String,
) -> (Fixture, customer_reader::Reader) {
    let admin = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    cluster
        .create_logins(&admin, &["fixture_migrator", "fixture_setup"])
        .await;
    sqlx::query("GRANT CREATE ON DATABASE postgres TO fixture_migrator")
        .execute(&admin)
        .await
        .unwrap();
    let path = cluster.temp.path().join("install.toml");
    fs::write(&path, &config).unwrap();
    let installed = cluster
        .cli("fixture_migrator", &path)
        .args(["migrate", "--workspace"])
        .status()
        .unwrap();
    assert!(installed.success(), "migrate --workspace: {installed}");
    text_fixture_store::install_roles(&cluster, &admin).await;
    customer_reader::install_reader(&cluster, &admin).await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(
        include_str!("../../setup-grants.sql").replace(":\"setup_role\"", "fixture_setup"),
    ))
    .execute(&admin)
    .await
    .unwrap();
    let config = Config::parse(&config).unwrap();
    let setup = db::connect(&config, &cluster.dsn("fixture_setup"))
        .await
        .unwrap();
    let reader = db::connect(&config, &cluster.dsn("report_reader"))
        .await
        .unwrap();
    // Substitute the identity proofs, not workspace activation or key admission.
    let proof = &[0x44_u8; 32][..];
    let bound: bool = sqlx::query_scalar(
        "SELECT relay_hosted.bind_first_owner_for_install(id,authorization_epoch,public_origin,
            gen_random_uuid(),decode('42','hex'),'{\"cred\":{\"counter\":0}}',
            (extract(epoch FROM clock_timestamp())*1000)::bigint+90000,$1)
         FROM relay_hosted.pending_owner",
    )
    .bind(proof)
    .fetch_one(&setup)
    .await
    .unwrap();
    assert!(bound);
    let claimed: bool =
        sqlx::query_scalar("SELECT relay_hosted.complete_first_owner_login($1,$2,$3)")
            .bind(origin)
            .bind(proof)
            .bind(OWNER)
            .fetch_one(&reader)
            .await
            .unwrap();
    assert!(claimed);
    let realm = Uuid::new_v4();
    let binding = &[0x11_u8; 32][..];
    let session = [0x33_u8; 32];
    let login: String = sqlx::query_scalar(
        "SELECT p.result FROM relay_hosted.customer_login_context($1,$2,$3,NULL,NULL,false) c
         CROSS JOIN LATERAL relay_hosted.complete_customer_proof($1,$2,'https://identity.example',
            'fixture',$3,$4,'oidc',c.revision,c.deadline_ms,$5,gen_random_uuid(),false,NULL,0,NULL,NULL,NULL) p",
    )
    .bind(origin).bind(realm).bind(binding).bind(&[0x22_u8; 32][..]).bind(session.as_slice())
    .fetch_one(&reader).await.unwrap();
    assert_eq!(login, "signed_in");
    let key = Uuid::new_v4();
    let bearer = format!("rlk_{}.{}", key.simple(), "ac".repeat(32));
    let outcome: String = sqlx::query_scalar(
        "SELECT outcome FROM relay_hosted.issue_customer_key($1,$2,$3,$4,gen_random_uuid(),
            'Fixture',NULL,NULL,$5,$6,NULL,NULL)",
    )
    .bind(origin)
    .bind(realm)
    .bind(binding)
    .bind(session.as_slice())
    .bind(key)
    .bind(digest(&SHA256, bearer.as_bytes()).as_ref())
    .fetch_one(&reader)
    .await
    .unwrap();
    assert_eq!(outcome, "issued");
    let (scope, space) = sqlx::query_as(
        "SELECT k.scope_id,k.workspace_id FROM relay_hosted.customer_keys k
         JOIN relay_hosted.configuration_revisions r ON r.id=k.scope_id
         JOIN relay_hosted.service_control s ON s.qualification_scope_ref=r.id
         WHERE k.id=$1 AND s.runtime_enabled AND r.reason_code='initialize_runtime'
            AND r.expires_at='infinity'",
    )
    .bind(key)
    .fetch_one(&admin)
    .await
    .unwrap();
    let customer = (scope, space, key, bearer);
    let f = Fixture::funded(cluster, admin, origin, customer, false, 1000).await;
    f.server.task.abort(); // Only the external processes may answer these requests.
    let customer = customer_reader::Reader {
        pool: reader,
        origin: origin.to_owned(),
        provider: realm,
        tag: session,
    };
    (f, customer)
}

fn settings(origin: &str) -> String {
    let site = reqwest::Url::parse(origin).unwrap();
    let config = include_str!("../../config.example.toml")
        .replace(ORIGIN, origin)
        .replace(
            "admin_rp_id = \"localhost\"",
            &format!("admin_rp_id = \"{}\"", site.domain().unwrap()),
        );
    assert_eq!(Config::parse(&config).unwrap().server.public_origin, origin);
    config
}

async fn worker(f: &Fixture) -> (support::Process, String) {
    let (process, url) = start_text_worker(f, &settings(&f.origin)).await;
    (process, url.strip_suffix("/v1/responses").unwrap().into())
}

fn post_model(
    client: &reqwest::Client,
    base: &str,
    f: &Fixture,
    model: &str,
    operation: &str,
    input: usize,
) -> reqwest::RequestBuilder {
    client
        .post(format!("{base}/v1/responses"))
        .bearer_auth(&f.bearer)
        .header("idempotency-key", operation)
        .json(&json!({"model":model,"input":"x".repeat(input),"max_output_tokens":100}))
}

async fn register(f: &Fixture, reader: &PgPool, source: Uuid, item: Uuid, endpoint: &str) -> bool {
    sqlx::query_scalar("SELECT relay_hosted.register_local_account_source($1,$2,$3,$4,$5,$6,0)")
        .bind(&f.origin)
        .bind(OWNER)
        .bind(source)
        .bind(OTHER_MODEL)
        .bind(endpoint)
        .bind(item)
        .fetch_one(reader)
        .await
        .unwrap()
}

async fn replay(response: reqwest::Response, id: Uuid) {
    assert_eq!(response.status(), 409);
    assert_eq!(request_id(&response), id);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        "relay_request_result_unavailable"
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn server_domain_cannot_admit_a_local_account_or_dispatch_to_loopback() {
    let (f, reader) = operating("https://relay.example").await;
    let rejected = inference::router(
        f.worker.clone(),
        &f.origin,
        f.vault.clone(),
        OutboundPolicy::default(),
        inference::WorkerOptions {
            websocket_qualification: true,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(
        rejected.err(),
        Some("WebSocket qualification requires a loopback origin")
    );
    let (_worker, base) = worker(&f).await;
    // Test the actual text listener rather than an edge that may independently
    // reject upgrades. No account link means no remote image routes.
    for (path, expected) in [
        ("responses", 405),
        ("images/models", 404),
        ("images/generations", 404),
        ("images/edits", 404),
    ] {
        let url = format!("{base}/v1/{path}");
        let request = if matches!(path, "responses" | "images/models") {
            f.http.get(url)
        } else {
            f.http.post(url)
        };
        let response = request.bearer_auth(&f.bearer).send().await.unwrap();
        assert_eq!(response.status(), expected, "{path}");
        assert!(!response.headers().contains_key("x-request-id"));
    }
    check_domain(&f, &reader, &f.http, &base).await;
    check_selection(&f, &base, 2, 0).await;
}

async fn check_selection(f: &Fixture, base: &str, selected: u32, claimed: u32) {
    let metrics = f
        .http
        .get(format!("{base}/metrics"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    for (stage, count) in [("selection", selected), ("claim", claimed)] {
        let sample =
            format!("relay_hosted_text_routing_seconds_count{{stage=\"{stage}\"}} {count}");
        assert!(
            metrics.lines().any(|line| line == sample),
            "expected {sample}"
        );
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn automatic_partner_supply_rejects_paid_terms_without_spilling_to_an_api() {
    let (f, reader) = operating("https://localhost:1443").await;
    // Inject only the classification: all endpoints are local fixture peers.
    // The vault enrollment and exact HTTPS grant are exercised separately.
    sqlx::query(
        "INSERT INTO relay_hosted.source_grant_capacity
            (installation_id,connection_id,capacity_tag,included)
         SELECT installation_id,connection_id,decode(repeat('71',32),'hex'),true
         FROM relay_hosted.connection_secret_slots WHERE connection_id=$1 AND purpose='provider'",
    )
    .bind(f.a.id)
    .execute(&f.admin)
    .await
    .unwrap();
    let (_worker, base) = worker(&f).await;
    let response = post_model(&f.http, &base, &f, MODEL, "nonzero", 1000)
        .send()
        .await
        .unwrap();
    let id = not_sent(&f, response, true).await;
    assert_mixed(&f, id, f.a.item, f.b.item).await;
    assert_eq!(f.sends(), (0, 0));
    sqlx::query(
        "WITH rates AS (
            INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
            VALUES($1,2,0,0,0) RETURNING item
         ) UPDATE relay_hosted.text_model_rules SET purchase_revision=2 FROM rates WHERE id=item",
    ).bind(f.a.item).execute(&f.admin).await.unwrap();
    // A known zero removes the included source from the quote and the
    // locked claim. It does not turn this reservation into API spending.
    sqlx::query(
        "INSERT INTO relay_hosted.source_grant_quota
            (installation_id,connection_id,provider_revision,observation,blocked_until_ms)
         SELECT installation_id,connection_id,revision,'{}'::jsonb,
            floor(extract(epoch FROM now()+interval '1 hour')*1000)::bigint
         FROM relay_hosted.connection_secret_slots WHERE connection_id=$1 AND purpose='provider'",
    )
    .bind(f.a.id)
    .execute(&f.admin)
    .await
    .unwrap();
    let response = post_model(&f.http, &base, &f, MODEL, "exhausted", 1000)
        .send()
        .await
        .unwrap();
    let id = not_sent(&f, response, true).await;
    assert_mixed(&f, id, f.a.item, f.b.item).await;
    assert_eq!(f.sends(), (0, 0));
    let fresh = json!({"observedAtMs":zenith_relay_core::unix_time_ms(),"windows":[{
        "unit":"credits","limit":100,"remaining":10,
        "attribution":{"origin":"subscription_usage","funding":"included"}
    }]});
    sqlx::query(
        "UPDATE relay_hosted.source_grant_quota SET blocked_until_ms=NULL,observation=$2 WHERE connection_id=$1",
    ).bind(f.a.id).bind(fresh).execute(&f.admin).await.unwrap();
    let response = post_model(&f.http, &base, &f, MODEL, "included", 1000)
        .send()
        .await
        .unwrap();
    let rid = request_id(&response);
    assert_mixed(&f, rid, f.a.item, f.b.item).await;
    f.verify_purchase(response, f.a.item, 3500, 0, "0").await;
    assert_eq!(f.sends(), (1, 0));
    // Releasing the slot cascades to its counter, not the sealed attempt.
    sqlx::query("DELETE FROM relay_hosted.source_grant_capacity WHERE connection_id=$1")
        .bind(f.a.id)
        .execute(&f.admin)
        .await
        .unwrap();
    let export: Value = sqlx::query_scalar(
        "SELECT relay_hosted.owner_request_export($1,$2,24,NULL,NULL,NULL,false)",
    )
    .bind(&f.origin)
    .bind(OWNER)
    .fetch_one(&reader)
    .await
    .unwrap();
    let claimed = export["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["receipt"]["request_id"] == json!(rid))
        .unwrap();
    assert_eq!(claimed["claimed_account"], true);
    assert_eq!(claimed["account_only"], true);
    assert_eq!(claimed["included_evidence"], "subscription_usage");
    assert!(claimed["receipt"].get("included_evidence").is_none());
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn server_domain_with_residual_account_rows_cannot_buy_the_other_route() {
    let (f, _reader) = operating("https://relay.example").await;
    // Fault injection, not a supported way to enroll an account. Simulate
    // leftover local inventory alongside a paid API in a server database.
    routing_cases::seed_account_binding(&f).await;
    let physical = Uuid::new_v4();
    sqlx::query(
        "WITH capacity AS (
            UPDATE relay_hosted.local_account_sources SET capacity_key=$1 WHERE source_id=$2
            RETURNING source_id,model
         ), rates AS (
            INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
            VALUES($3,2,0,0,0) RETURNING item
         ), price AS (
            UPDATE relay_hosted.text_model_rules SET purchase_revision=2 FROM rates WHERE id=item
         ) INSERT INTO relay_hosted.local_account_rotation(scope_id,capacity_key,routes,policy)
           SELECT $4,$1,jsonb_build_object(model,source_id),$5 FROM capacity",
    )
    .bind(physical)
    .bind(f.a.id)
    .bind(f.a.item)
    .bind(f.scope)
    .bind(automatic())
    .execute(&f.admin)
    .await
    .unwrap();
    let (_worker, base) = worker(&f).await;
    let r = post_model(&f.http, &base, &f, MODEL, "residual", 1000)
        .send()
        .await
        .unwrap();
    let id = not_sent(&f, r, true).await;
    assert_mixed(&f, id, f.a.item, f.b.item).await;
    check_selection(&f, &base, 1, 0).await;
    assert_eq!(f.a.listener.bytes.read() + f.b.listener.bytes.read(), 0);
    payment::assert_wallet(&f.admin, f.space, CREDIT, 3).await;
}

async fn check_domain(f: &Fixture, reader: &PgPool, client: &reqwest::Client, base: &str) {
    let endpoint = format!("{}/v1", f.a.listener.url);
    assert!(!register(f, reader, Uuid::new_v4(), Uuid::new_v4(), &endpoint).await);
    let models: Value = client
        .get(format!("{base}/v1/models"))
        .bearer_auth(&f.bearer)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(models["data"], json!([published_text_model(MODEL, 1000)]));
    let submit = |model, op| post_model(client, base, f, model, op, 1000).send();
    let missing = submit(OTHER_MODEL, "local-only").await.unwrap();
    assert_eq!(missing.status(), 403);
    assert!(!missing.headers().contains_key("x-request-id"));
    assert_eq!(
        missing.json::<Value>().await.unwrap()["error"]["code"],
        "relay_model_unavailable"
    );
    payment::assert_wallet(&f.admin, f.space, CREDIT, 1).await;

    // Even a listed model cannot use an unapproved fixture address on a server domain.
    let id = not_sent(f, submit(MODEL, "unapproved").await.unwrap(), false).await;
    replay(submit(MODEL, "unapproved").await.unwrap(), id).await;
    let status: Value = client
        .get(format!("{base}/api/hosted/v1/requests/{id}/status"))
        .bearer_auth(&f.bearer)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["data"]["basis"], "not_sent");
    assert_eq!(status["data"]["charge_micro_usd"], "0");
    assert_eq!(f.a.listener.bytes.read() + f.b.listener.bytes.read(), 0);
    payment::assert_wallet(&f.admin, f.space, CREDIT, 3).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn two_processes_choose_the_cheaper_api_for_each_request_without_double_billing() {
    let (f, _reader) = operating("https://localhost:1443").await;
    let (_one, a) = worker(&f).await;
    let (_two, b) = worker(&f).await;
    for (url, peer, op, input, target, charge, cost) in [
        (&a, &b, "input-heavy", 1000, &f.b, 3500, 1600),
        (&b, &a, "output-heavy", 100, &f.a, 800, 500),
    ] {
        let submit = |url: &str| post_model(&f.http, url, &f, MODEL, op, input).send();
        let gate = Arc::new(ReplyGate::default());
        *target.provider.reply_gate.lock().unwrap() = Some(gate.clone());
        let first = tokio::spawn(submit(url));
        tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
            .await
            .expect("the lowest whole-request cost supplier must receive the request");
        let concurrent = submit(peer).await.unwrap();
        assert_eq!(concurrent.status(), 409);
        let id = request_id(&concurrent);
        assert_eq!(
            concurrent.json::<Value>().await.unwrap()["error"]["code"],
            "relay_request_in_progress"
        );
        gate.release.notify_one();
        let r = first.await.unwrap().unwrap();
        assert_eq!(request_id(&r), id);
        f.verify_purchase(r, target.item, charge, cost, &cost.to_string())
            .await;
        replay(submit(peer).await.unwrap(), id).await;
    }
    assert_eq!(f.sends(), (1, 1));
    payment::assert_wallet(&f.admin, f.space, CREDIT - 4300, 5).await;
}

fn automatic() -> Value {
    json!({"mode":"automatic","slots":1,"weight":1,"priority":0,"windows":{},"limits":{}})
}

async fn assert_mixed(f: &Fixture, id: Uuid, item: Uuid, paid: Uuid) {
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT account_only AND r.supply_items IS NULL AND r.supply_set_id IS NOT NULL
                AND relay_hosted.text_supply_items(r) @> ARRAY[$2::uuid,$3::uuid]
             FROM relay_hosted.text_requests r WHERE id=$1",
        )
        .bind(id)
        .bind(item)
        .bind(paid)
        .fetch_one(&f.admin)
        .await
        .unwrap()
    );
}

#[cfg(not(feature = "local-account-workspace"))]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn default_build_refuses_even_a_ready_local_account_without_buying_api() {
    localhost_account(false).await;
}

#[cfg(feature = "local-account-workspace")]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn opt_in_localhost_control_sends_once_through_the_account_not_the_api() {
    localhost_account(true).await;
}

async fn localhost_account(expect_send: bool) {
    let (f, reader) = operating("https://localhost:1443").await;
    let (_first, a) = worker(&f).await;
    let (_second, b) = worker(&f).await;
    let source = Uuid::new_v4();
    let item = Uuid::new_v4();
    let sends = Arc::new(AtomicUsize::new(0));
    let bridge = Listener::start(
        Router::new()
            .route(
                "/v1/responses",
                post(move |State((db, origin, count)): State<(PgPool, String, Arc<AtomicUsize>)>, h: HeaderMap, raw: axum::body::Bytes| async move {
                    count.fetch_add(1, SeqCst);
                    verify_account_send(&db, &origin, &[source], &h, &raw).await;
                    let body: Value = serde_json::from_slice(&raw).unwrap();
                    assert_eq!(body["model"], OTHER_MODEL);
                    assert_eq!(body["input"], "x".repeat(1000));
                    Json(json!({"object":"response","id":"resp_fixture","status":"completed","model":OTHER_MODEL,
                        "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"OK"}]}],
                        "usage":text_stream_fixture::usage(1000,0,100)}))
                }),
            )
            .with_state((reader.clone(), f.origin.clone(), sends.clone())),
    )
    .await;
    let endpoint = format!("{}/v1", bridge.url);
    assert!(register(&f, &reader, source, item, &endpoint).await);
    f.vault
        .provision_api(
            Uuid::new_v4(),
            source,
            b"relay-account-v1.fixture",
            ImportRoute::Direct,
        )
        .await
        .unwrap();
    let activated: String = sqlx::query_scalar(
        "SELECT relay_hosted.activate_local_account_supply($1,$2,$3,$4,$5,$6,$7,0)",
    )
    .bind(&f.origin)
    .bind(OWNER)
    .bind(item)
    .bind(source)
    .bind(OTHER_MODEL)
    .bind(&endpoint)
    .bind(json!({"input":"4.000000000000","cached":"0.000000000000","output":"3.000000000000"}))
    .fetch_one(&reader)
    .await
    .unwrap();
    assert_eq!(activated, "applied");
    let paid = paid_peer(&f, item).await;
    let mut roster = json!([{
        "physical":Uuid::new_v4(),"routes":{(OTHER_MODEL):source},"ready":[source],"busy":[],
        "policy":automatic()
    }]);
    let refresh = async |rows: &Value| {
        sqlx::query("SELECT relay_hosted.refresh_local_account_supply($1,$2::jsonb)")
            .bind(&f.origin)
            .bind(rows)
            .execute(&reader)
            .await
            .unwrap();
    };
    let submit = |url: &str, op: &str| post_model(&f.http, url, &f, OTHER_MODEL, op, 1000).send();
    refresh(&roster).await;
    let first = submit(&a, "account-present").await.unwrap();
    let id = request_id(&first);
    let debit = if expect_send {
        f.verify_purchase(first, item, 4300, 0, "0").await;
        assert!(bridge.bytes.read() > 0);
        4300
    } else {
        not_sent(&f, first, true).await;
        assert_eq!(bridge.bytes.read(), 0);
        0
    };
    assert_mixed(&f, id, item, paid).await;
    assert_eq!(f.sends(), (0, 0));
    assert_eq!(sends.load(SeqCst), usize::from(expect_send));
    check_selection(&f, &a, 1, u32::from(expect_send)).await;
    payment::assert_wallet(&f.admin, f.space, CREDIT - debit, 3).await;
    let sent_bytes = bridge.bytes.read();
    roster[0]["ready"] = json!([]);
    refresh(&roster).await;
    let waiting = not_sent(&f, submit(&b, "not-ready").await.unwrap(), true).await;
    refresh(&json!([])).await;
    replay(submit(&b, "account-present").await.unwrap(), id).await;
    replay(submit(&a, "not-ready").await.unwrap(), waiting).await;
    assert_eq!(f.sends(), (0, 0));
    payment::assert_wallet(&f.admin, f.space, CREDIT - debit, 5).await;
    // Only a new operation after explicit removal may now buy the same model.
    let next = submit(&a, "removed").await.unwrap();
    f.verify_purchase(next, paid, 4300, 5196, "1100").await;
    assert_eq!(f.sends(), (0, 1));
    assert_eq!(sends.load(SeqCst), usize::from(expect_send));
    assert_eq!(bridge.bytes.read(), sent_bytes);
    payment::assert_wallet(&f.admin, f.space, CREDIT - debit - 4300, 7).await;
}
