//! Only the last hop is synthetic: real installation, owner SQL grants,
//! customer key, text process, pinned TLS, signed attempt and journal.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::hmac;
use std::{io, net::SocketAddr};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{ServerConfig, crypto::ring as crypto, pki_types::PrivatePkcs8KeyDer},
    server::TlsStream,
};

const SITE: &str = "https://relay.example";
const SECRET: [u8; 32] = [0x56; 32];
const IMAGE: &str = "gpt-image-2.6-flare";

mod route_revisions;
#[cfg(feature = "statement-metrics-tests")]
mod routes;
mod scale;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn ten_thousand_links_retain_one_thousand_physical_permits() {
    scale_control(scale::PROBE).await;
}

#[cfg(feature = "statement-metrics-tests")]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL; run alone"]
async fn large_pool_sequential_admission() {
    scale_control(scale::HOT).await;
}

pub(crate) async fn scale_install(
    cluster: Cluster,
    port: u16,
) -> (Fixture, customer_reader::Reader, String) {
    let config = settings(SITE).replace(
        "[server]",
        &format!("[server]\naccount_supply_port = {port}"),
    );
    let (f, customer) = install_in(cluster, SITE, config.clone()).await;
    let start = std::time::Instant::now();
    seed_routes(&f.admin).await;
    let seed = start.elapsed();
    let counts: (i64, i64, i64, bool) = sqlx::query_as(
        "SELECT count(*),count(DISTINCT resource_id),count(*) FILTER (WHERE model='scale-1'),
            bool_and(purchase_revision=1 AND provider_revision=1 AND proxy_revision=0)
         FROM relay_hosted.current_text_routes WHERE account AND admitted AND scope_id=$1",
    )
    .bind(f.scope)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(counts, (10_000, 1000, 1000, true));
    eprintln!(
        "10k account links: insert={seed:?} total={:?}",
        start.elapsed()
    );
    (f, customer, config)
}

async fn scale_control(profile: scale::Profile) {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let (f, customer, config) = scale_install(Cluster::new(), addr.port()).await;
    for reader in [&customer.pool, &f.worker] {
        for query in [
            "SELECT * FROM relay_hosted.text_route_heads",
            "SELECT * FROM relay_hosted.text_account_origins",
            "SELECT * FROM relay_hosted.text_route_evidence",
        ] {
            let denied = sqlx::query(query).fetch_all(reader).await.unwrap_err();
            assert_eq!(
                denied.as_database_error().unwrap().code().as_deref(),
                Some("42501")
            );
        }
    }
    for (port, active) in [(None, 0), (Some(i32::from(addr.port())), 10_000)] {
        sqlx::query("UPDATE relay_hosted.installations SET account_supply_port=$1")
            .bind(port)
            .execute(&f.admin)
            .await
            .unwrap();
        let counts: (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM relay_hosted.current_text_routes WHERE account),
                    (SELECT count(*) FROM relay_hosted.text_route_slots WHERE account)",
        )
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert_eq!(counts, (active, 10_000));
    }
    profile.publish(&f, &customer.pool).await;
    // The unlogged cache can disappear on a crash. The first actual request
    // must reconstruct the selection, and a second one should share it.
    sqlx::query("TRUNCATE relay_hosted.text_supply_cache")
        .execute(&f.admin)
        .await
        .unwrap();
    let (link, tls) = tls_pair();
    let sends = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/v1/responses", post(scale_answer))
        .with_state((
            f.admin.clone(),
            customer.pool,
            format!("https://{addr}/v1"),
            sends.clone(),
            profile,
        ));
    let peer = Peer::new(socket, tls).serve(app);
    let (_worker, url) =
        workspace_dispatch_cases::start_worker_with_link(&f, &config, Some(link.path())).await;
    let origin = url.strip_suffix("/v1/responses").unwrap();
    let mut series = routing_histograms::Sequential::default();
    let mut distribution = std::collections::HashMap::new();
    let mut sets = std::collections::HashMap::new();
    let mut publications = std::collections::HashMap::new();
    let mut measured = vec![0; profile.models];
    let mut call = None;
    let warmup = if profile.expected_streams() > 0 {
        ["scale-cold-json", "scale-cold-sse"]
    } else {
        ["scale-cold", "scale-repeat"]
    };
    let total = warmup.len() * profile.models + profile.sample;
    for n in 0..total {
        let model = profile.model(n);
        let label = warmup.get(n / profile.models).copied();
        let op = format!("scale-{n}");
        let started = std::time::Instant::now();
        let streaming = profile.streaming(n);
        let request = if profile.tools() || streaming {
            let body = if streaming {
                json!({"model":model,"input":"x".repeat(1000),"max_output_tokens":100,"stream":true})
            } else {
                scale::tool_turn(&model, call.take())
            };
            f.http
                .post(&url)
                .bearer_auth(&f.bearer)
                .header("idempotency-key", &op)
                .json(&body)
        } else {
            post_model(&f.http, origin, &f, &model, &op, 1000)
        };
        let response = request.send().await.unwrap();
        assert_eq!(
            response.status(),
            200,
            "{op}: {}",
            response.json::<Value>().await.unwrap()["error"]["code"]
        );
        let id = request_id(&response);
        if streaming {
            assert_eq!(
                response.bytes().await.unwrap().as_ref(),
                scale::stream(&model)
            );
        } else {
            let reply: Value = response.json().await.unwrap();
            assert_eq!(reply["status"], "completed");
            assert_eq!(reply["model"], model);
            if profile.tools() && n.is_multiple_of(2) {
                assert_eq!(reply["output"][0]["type"], "function_call");
                assert_eq!(reply["output"][0]["name"], "lookup");
                call = Some(reply["output"][0].clone());
            } else {
                assert_eq!(reply["output"][0]["content"][0]["text"], "OK");
            }
        }
        if label.is_some() {
            eprintln!("1000 candidates: {model} {op} HTTP {:?}", started.elapsed());
        }
        let current = worker_metrics_cases::scrape(&f, origin).await;
        series.observe(&current, label, profile.tools(), streaming);
        type SupplySample = (i64, Uuid, i32, Uuid, Option<i64>);
        let (set, chosen, count, physical, published): SupplySample = sqlx::query_as(
            "SELECT s.id,p.item,cardinality(s.items),a.capacity_key,
                 (extract(epoch FROM c.valid_from)*1000000)::bigint
             FROM relay_hosted.text_requests r
             JOIN relay_hosted.text_supply_sets s ON s.id=r.supply_set_id
             JOIN relay_hosted.text_purchase_attempts p USING(attempt_id)
             JOIN relay_hosted.local_account_sends sent ON sent.attempt=r.attempt_id
             JOIN relay_hosted.local_account_supply l ON l.item=p.item
             JOIN relay_hosted.local_account_sources a ON a.source_id=l.source_id
             LEFT JOIN relay_hosted.text_supply_cache c
                 ON (c.offer_id,c.streaming,c.snapshot)=(r.offer_id,r.streaming,s.id)
             WHERE r.id=$1 AND r.account_only AND r.supply_items IS NULL AND p.item=ANY(s.items)
                 AND r.claimed_at IS NOT NULL AND r.closed_at>=r.claimed_at
                 AND a.model=$2 AND r.streaming=$3",
        )
        .bind(id)
        .bind(&model)
        .bind(streaming)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert_eq!(count, 1000);
        assert_eq!(*sets.entry(model).or_insert(set), set);
        verify_receipt(&f.admin, id, chosen, 3500, 0, "0").await;
        let previous = publications.insert((n % profile.models, streaming), published);
        if label.is_none() {
            if published.is_none() || previous != Some(published) {
                let status = if published.is_some() {
                    "changed"
                } else {
                    "absent"
                };
                eprintln!(
                    "supply_sample={} publication={status}",
                    n + 1 - warmup.len() * profile.models
                );
            }
            measured[n % profile.models] += 1;
            *distribution.entry(physical).or_insert(0_usize) += 1;
        }
    }
    assert!(call.is_none());
    assert_eq!(sets.len(), profile.models);
    let sample = profile.sample;
    assert_eq!(measured, vec![sample / profile.models; profile.models]);
    let within_budget = series.report(sample, profile.tools(), profile.expected_streams());
    if sample > 0 {
        assert_eq!(distribution.values().sum::<usize>(), sample);
        let mut counts = std::collections::BTreeMap::new();
        counts.insert(0, 1000 - distribution.len());
        for &sends in distribution.values() {
            *counts.entry(sends).or_default() += 1;
        }
        eprintln!(
            "measured={sample} per_model={measured:?} tools={} physical_accounts_used={} \
             peak_sends_per_account={} claims_with_send_to_accounts={counts:?}",
            profile.tools(),
            distribution.len(),
            distribution.values().max().unwrap()
        );
    }
    payment::assert_wallet(
        &f.admin,
        f.space,
        CREDIT - 3500 * total as i64,
        1 + 2 * total as i64,
    )
    .await;
    assert_eq!(sends.load(SeqCst), total);
    assert_eq!(f.sends(), (0, 0));
    peer.abort();
    // Gate the uniform-model drill only after checking sends and accounting.
    // The cumulative histogram would include the two cold passes.
    if profile.models > 1 {
        routing_histograms::check_admission_budget(within_budget, sample);
    }
    #[cfg(feature = "statement-metrics-tests")]
    if sample == 0 {
        statement_metrics::profile_large_quote(&f).await;
    }
}

type ScaleState = (PgPool, PgPool, String, Arc<AtomicUsize>, scale::Profile);

async fn scale_answer(
    State((admin, reader, endpoint, sends, profile)): State<ScaleState>,
    headers: HeaderMap,
    raw: axum::body::Bytes,
) -> Response {
    let n = sends.fetch_add(1, SeqCst);
    let model = profile.model(n);
    let sources: Vec<Uuid> = sqlx::query_scalar(
        "SELECT i.source_id FROM relay_hosted.text_requests r
         JOIN relay_hosted.text_purchase_attempts p USING(attempt_id)
         JOIN relay_hosted.text_inventory i ON i.id=p.item
         WHERE r.execution='dispatched' AND i.model=$1",
    )
    .bind(&model)
    .fetch_all(&admin)
    .await
    .unwrap();
    assert_eq!(sources.len(), 1);
    let secret = signing_secret(&endpoint, sources[0]);
    verify_signed_send(&reader, SITE, &sources, &headers, &raw, secret.as_bytes()).await;
    let request: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(request["model"], model);
    assert_eq!(request["stream"] == true, profile.streaming(n));
    if profile.streaming(n) {
        assert_eq!(request["input"], "x".repeat(1000));
        return (
            [("content-type", "text/event-stream")],
            scale::stream(&model),
        )
            .into_response();
    }
    let mut reply = completed_answer(&model, 1000);
    if profile.tools() {
        scale::tool_reply(&request, n, &mut reply.0);
    }
    reply.into_response()
}

fn square() -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut writer = png::Encoder::new(&mut bytes, 1024, 1024)
        .write_header()
        .unwrap();
    writer.write_image_data(&vec![120; 1024 * 1024]).unwrap();
    writer.finish().unwrap();
    bytes
}

async fn answer_image(
    State((db, source, endpoint, sends)): State<(PgPool, Uuid, String, Arc<AtomicUsize>)>,
    headers: HeaderMap,
    raw: axum::body::Bytes,
) -> Json<Value> {
    let secret = signing_secret(&endpoint, source);
    let (actual, id) = verify_dispatch("relay-image-v1.", &headers, &raw, secret.as_bytes());
    assert_eq!(actual, source);
    assert!(!headers.contains_key("idempotency-key"));
    let body: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(body["input"]["model"], IMAGE);
    let edit = sends.fetch_add(1, SeqCst) == 1;
    let png = STANDARD.encode(square());
    if edit {
        assert_eq!(body["image"], format!("data:image/png;base64,{png}"));
    } else {
        assert!(body["image"].is_null());
    }
    let (action, other) = if edit {
        ("edit", "generate")
    } else {
        ("generate", "edit")
    };
    for (action, expected) in [(other, false), (action, true), (action, false)] {
        let accepted: bool = sqlx::query_scalar(
            "SELECT relay_hosted.consume_account_image($1,$2,$3,$4,$5,'square')",
        )
        .bind(SITE)
        .bind(source)
        .bind(id)
        .bind(IMAGE)
        .bind(action)
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(accepted, expected);
    }
    Json(json!({"data":[{"b64_json":png}]}))
}

async fn stage_images(db: &PgPool, source: Uuid, endpoint: &str) {
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT relay_hosted.stage_account_images($1,$2,$3,$4,$5,32000)"
        )
        .bind(SITE)
        .bind(OWNER)
        .bind(source)
        .bind(IMAGE)
        .bind(endpoint)
        .fetch_one(db)
        .await
        .unwrap()
    );
}

async fn image_heartbeat(db: &PgPool, source: Uuid, ready: bool) {
    sqlx::query("SELECT relay_hosted.refresh_account_images($1,ARRAY[$2]::uuid[],$3)")
        .bind(SITE)
        .bind(source)
        .bind(if ready { vec![source] } else { vec![] })
        .execute(db)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn account_image_upgrade_keeps_workspace_limits_without_serializing_the_pool() {
    let cluster = Cluster::new();
    let admin = Fixture::database_at_origin(&cluster, 193, SITE).await;
    db::enable_runtime_workspace(&admin, SITE).await.unwrap();
    let (_, space, key, bearer) = Fixture::seed_workspace(&admin).await;
    let mut server = fixture_config().server;
    server.public_origin = SITE.to_owned();
    server.account_supply_port = Some(14749);
    db::configure_account_supply(&admin, &server).await.unwrap();
    refund_race::owner_session(&admin).await;
    let merchant = payment::Adapter::new(&admin, "sandbox", payment::Adapter::signing_key()).await;
    payment::invoice(&admin, space, merchant.binding, "prior", CREDIT).await;
    reconcile_paid(&admin, &merchant, &merchant.paid("prior-paid", "prior"))
        .await
        .unwrap();
    let source = Uuid::new_v4();
    stage_images(&admin, source, "https://127.0.0.1:14749/v1").await;
    let selected: Uuid = sqlx::query_scalar(
        "SELECT a.offer_id FROM relay_hosted.image_generation_offers a
         JOIN relay_hosted.text_offers o ON o.id=a.offer_id
         WHERE o.source_id=$1 AND a.account_pool AND a.action='generate' AND a.preset='square'",
    )
    .bind(source)
    .fetch_one(&admin)
    .await
    .unwrap();
    sqlx::query("INSERT INTO relay_hosted.text_workspace_dispatch_limits VALUES ($1,1)")
        .bind(space)
        .execute(&admin)
        .await
        .unwrap();

    let plan = db::upgrade_plan(&admin, SITE).await.unwrap();
    assert_eq!(plan.pending.first(), Some(&194));
    db::migrate(&admin, SITE).await.unwrap();
    db::check_installation(&admin, SITE).await.unwrap();
    text_fixture_store::install_inference_role(&cluster, &admin).await;
    let worker = db::connect(&fixture_config(), &cluster.dsn("route_worker"))
        .await
        .unwrap();
    let proof = digest(&SHA256, bearer.as_bytes());
    let claim = |op: u8| {
        sqlx::query_scalar::<_, Value>(
            "SELECT relay_hosted.claim_image_request($1,$2,$3,$4,$4,$4,$5,100,'generate')",
        )
        .bind(SITE)
        .bind(key)
        .bind(proof.as_ref())
        .bind(vec![op; 32])
        .bind(selected)
        .fetch_one(&worker)
    };
    assert_eq!(claim(1).await.unwrap()["result"], "unoffered");
    payment::assert_wallet(&admin, space, CREDIT, 1).await;
    image_heartbeat(&admin, source, true).await;
    let first = claim(1).await.unwrap();
    assert_eq!(first["result"], "claimed");
    assert_eq!(claim(2).await.unwrap()["result"], "capacity");
    payment::assert_wallet_with_holds(&admin, space, CREDIT - 32000, 32000, 2).await;

    // Only the workspace cap changes. Two members may serve the same offer.
    sqlx::query(
        "UPDATE relay_hosted.text_workspace_dispatch_limits SET max_active=2 WHERE workspace_id=$1",
    )
    .bind(space)
    .execute(&admin)
    .await
    .unwrap();
    let second = claim(2).await.unwrap();
    assert_eq!(second["result"], "claimed");
    payment::assert_wallet_with_holds(&admin, space, CREDIT - 64000, 64000, 3).await;
    for (request, op, outcome) in [(first, 1_u8, "completed"), (second, 2, "rejected")] {
        let id = Uuid::parse_str(request["rid"].as_str().unwrap()).unwrap();
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT relay_hosted.finish_image_generation($1,$2,$3)")
                .bind(id)
                .bind(vec![op; 32])
                .bind(outcome)
                .fetch_one(&worker)
                .await
                .unwrap()
        );
    }
    payment::assert_wallet(&admin, space, CREDIT - 32000, 5).await;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT NOT EXISTS(SELECT FROM relay_hosted.image_purchase_attempts)"
        )
        .fetch_one(&admin)
        .await
        .unwrap()
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn account_images_charge_one_result_without_a_purchase_or_duplicate_send() {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let endpoint = format!("https://{addr}/v1");
    let config = settings(SITE).replace(
        "[server]",
        &format!("[server]\naccount_supply_port = {}", addr.port()),
    );
    let (mut f, customer) = install(SITE, config.clone()).await;
    let reader = customer.pool;
    db::check_runtime(&reader, SITE).await.unwrap();
    let (link, tls) = tls_pair();
    let source = Uuid::new_v4();
    let sends = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/v1/account-image", post(answer_image))
        .with_state((reader.clone(), source, endpoint.clone(), sends.clone()));
    let peer = Peer::new(socket, tls).serve(app);
    let (_worker, url) =
        workspace_dispatch_cases::start_worker_with_link(&f, &config, Some(link.path())).await;
    f.server.url = url.strip_suffix("/v1/responses").unwrap().into();
    stage_images(&reader, source, &endpoint).await;
    let generate = |op: &str| {
        f.http
            .post(format!("{}/v1/images/generations", f.server.url))
            .bearer_auth(&f.bearer)
            .header("idempotency-key", op)
            .json(&json!({"model":IMAGE,"prompt":"fixture"}))
            .send()
    };
    assert_eq!(generate("staged").await.unwrap().status(), 403);
    image_heartbeat(&reader, source, true).await;
    let mut changed = Config::parse(&config).unwrap().server;
    changed.account_supply_port = Some(if addr.port() == 14749 { 14750 } else { 14749 });
    assert!(
        db::configure_account_supply(&f.admin, &changed)
            .await
            .is_err()
    );
    let models: Value = f
        .http
        .get(format!("{}/v1/images/models", f.server.url))
        .bearer_auth(&f.bearer)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(models["data"][0]["id"], IMAGE);
    assert_eq!(models["data"][0]["price_micro_usd_per_image"], "32000");
    let response = generate("create").await.unwrap();
    assert_eq!(response.status(), 200);
    let id = request_id(&response);
    assert_eq!(
        response.json::<Value>().await.unwrap()["data"][0]["width"],
        1024
    );
    replay(generate("create").await.unwrap(), id).await;
    let edit =
        image_generation_cases::edit_form(&f, "edit", IMAGE, &[("image", &square())], "fixture")
            .send()
            .await
            .unwrap();
    assert_eq!(edit.status(), 200);
    image_heartbeat(&reader, source, false).await;
    assert_eq!(generate("paused").await.unwrap().status(), 403);
    assert_eq!(sends.load(SeqCst), 2);
    assert_eq!(f.sends(), (0, 0));
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT count(*)=2 AND bool_and(charged=32000 AND accounting='settled')
            AND NOT EXISTS(SELECT FROM relay_hosted.text_purchase_attempts)
            AND NOT EXISTS(SELECT FROM relay_hosted.image_purchase_attempts)
         FROM relay_hosted.text_requests WHERE image_generation"
        )
        .fetch_one(&f.admin)
        .await
        .unwrap()
    );
    // Initial credit, then one hold and one settlement per image.
    payment::assert_wallet(&f.admin, f.space, CREDIT - 64000, 5).await;
    peer.abort();
}

struct Peer {
    socket: TcpListener,
    tls: TlsAcceptor,
    accepted: Arc<AtomicUsize>,
}

impl Peer {
    fn new(socket: TcpListener, tls: TlsAcceptor) -> Self {
        Self {
            socket,
            tls,
            accepted: Arc::default(),
        }
    }

    fn serve(self, app: Router) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move { axum::serve(self, app).await.unwrap() })
    }
}

impl axum::serve::Listener for Peer {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (socket, address) = self.socket.accept().await.unwrap();
            if let Ok(tls) = self.tls.accept(socket).await {
                self.accepted.fetch_add(1, SeqCst);
                return (tls, address);
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }
}

fn tls_pair() -> (tempfile::TempDir, TlsAcceptor) {
    let dir = support::fixture_files::private_root();
    let pair = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let cert = pair.cert.der().clone();
    for (name, value) in [
        ("dispatch.key", SECRET.as_slice()),
        ("server.der", cert.as_ref()),
    ] {
        let path = dir.path().join(name);
        fs::write(&path, value).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
    let tls = ServerConfig::builder_with_provider(Arc::new(crypto::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert],
            PrivatePkcs8KeyDer::from(pair.signing_key.serialize_der()).into(),
        )
        .unwrap();
    (dir, TlsAcceptor::from(Arc::new(tls)))
}

fn signing_secret(endpoint: &str, source: Uuid) -> String {
    let master = hmac::Key::new(hmac::HMAC_SHA256, &SECRET);
    let context = format!("relay-server-account-v1\0{SITE}\0{endpoint}");
    let signer = hmac::Key::new(
        hmac::HMAC_SHA256,
        hmac::sign(&master, context.as_bytes()).as_ref(),
    );
    let secret = hmac::sign(&signer, format!("dispatch\0{source}").as_bytes());
    format!("relay-account-v1.{}", hex::encode(secret.as_ref()))
}

async fn answer(
    State((db, sources, endpoint, sends)): State<(PgPool, [Uuid; 2], String, Arc<AtomicUsize>)>,
    headers: HeaderMap,
    raw: axum::body::Bytes,
) -> Response {
    let index = sends.fetch_add(1, SeqCst);
    let (source, input) = [(sources[0], 1000), (sources[1], 1000), (sources[0], 100)][index];
    let secret = signing_secret(&endpoint, source);
    verify_signed_send(&db, SITE, &[source], &headers, &raw, secret.as_bytes()).await;
    let body: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(body["model"], OTHER_MODEL);
    assert_eq!(body["input"], "x".repeat(input));
    if index == 2 {
        assert_eq!(body["tools"][0]["name"], "lookup");
    }
    assert!(!headers.contains_key("cookie"));
    assert!(!headers.contains_key("idempotency-key"));
    if index == 1 {
        assert_eq!(body["stream"], true);
        let mut usage = text_stream_fixture::usage(1000, 200, 100);
        usage["input_tokens_details"]["cache_write_tokens"] = json!(200);
        usage["input_tokens_details"]["cache_write_tokens_details"] =
            json!({"ttl_30m_tokens":100,"ttl_12h_tokens":100});
        return (
            [("content-type", "text/event-stream")],
            text_stream_fixture::completed_stream(OTHER_MODEL, usage),
        )
            .into_response();
    }
    completed_answer(OTHER_MODEL, input as i64).into_response()
}

fn completed_answer(model: &str, input: i64) -> Json<Value> {
    Json(json!({
        "object":"response","id":"resp_fixture","status":"completed","model":model,
        "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"OK"}]}],
        "usage":text_stream_fixture::usage(input, 0, 100)
    }))
}

fn tool_body(name: &str) -> Value {
    json!({"model":OTHER_MODEL,"input":"x".repeat(100),"max_output_tokens":100,
        "tools":[{"type":"function","name":name}]})
}

// The client never reads even the response headers. Only the fixture's
// independent ledger observation knows the ID that a retry must recover.
async fn lose_tool_response(f: &Fixture, base: &str) -> Uuid {
    use tokio::io::AsyncWriteExt;

    let addr: SocketAddr = base.strip_prefix("http://").unwrap().parse().unwrap();
    assert!(addr.ip().is_loopback());
    let mut socket = TcpStream::connect(addr).await.unwrap();
    let body = tool_body("lookup").to_string();
    let request = format!(
        "POST /v1/responses HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\n\
         Idempotency-Key: account-tools\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        f.bearer,
        body.len()
    );
    socket.write_all(request.as_bytes()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Some(id) = sqlx::query_scalar(
                "SELECT id FROM relay_hosted.text_requests
                 WHERE key_id=$1 AND charged=700 AND closed_at IS NOT NULL",
            )
            .bind(f.key)
            .fetch_optional(&f.admin)
            .await
            .unwrap()
            {
                return id;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the tool request did not settle")
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn installed_account_link_rotates_after_restart_and_never_buys_during_a_wait() {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let endpoint = format!("https://{addr}/v1");
    let settings = settings(SITE).replace(
        "[server]",
        &format!("[server]\naccount_supply_port = {}", addr.port()),
    );
    let (f, customer) = install(SITE, settings.clone()).await;
    let reader = customer.pool.clone();
    for port in [None, Some(1)] {
        assert!(db::check_account_supply(&reader, SITE, port).await.is_err());
    }
    let (link, tls) = tls_pair();
    let sources = [Uuid::new_v4(), Uuid::new_v4()];
    let items = [Uuid::new_v4(), Uuid::new_v4()];
    let sends = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/v1/responses", post(answer))
        .with_state((reader.clone(), sources, endpoint.clone(), sends.clone()));
    let peer = Peer::new(socket, tls).serve(app);
    for wrong in [
        format!("http://{addr}/v1"),
        format!("{}/v1", f.a.listener.url),
        "https://localhost:12345/v1".into(),
        "https://relay.example/v1".into(),
    ] {
        assert!(!register(&f, &reader, sources[0], items[0], &wrong).await);
    }
    let terms = json!({"input":"4.000000000000","cached":"1.000000000000","output":"3.000000000000",
        "short":"2.000000000000","long":"8.000000000000"});
    let mut roster = Vec::new();
    let mut group = Vec::new();
    for (source, item) in sources.into_iter().zip(items) {
        assert!(register(&f, &reader, source, item, &endpoint).await);
        assert!(!sqlx::query_scalar::<_, bool>(
            "SELECT relay_hosted.text_source_matches(id,$1,1,0,false) FROM relay_hosted.installations"
        ).bind(source).fetch_one(&f.admin).await.unwrap());
        group.push(json!({"item":item,"source":source,"terms":terms}));
        roster.push(json!({
            "physical":Uuid::new_v4(), "routes":{(OTHER_MODEL):source},
            "ready":[], "busy":[], "policy":automatic()
        }));
    }
    let refresh = async |rows: &[Value]| {
        sqlx::query("SELECT relay_hosted.refresh_local_account_supply($1,$2::jsonb)")
            .bind(SITE)
            .bind(sqlx::types::Json(rows))
            .execute(&reader)
            .await
            .unwrap();
    };
    refresh(&roster).await;
    let contains_model = |rows: &Value| {
        rows.as_array()
            .unwrap()
            .iter()
            .any(|row| row["model"] == OTHER_MODEL)
    };
    assert!(!contains_model(&customer.catalog().await));
    let outcome: String =
        sqlx::query_scalar("SELECT relay_hosted.activate_local_account_pool($1,$2,$3,$4,$5)")
            .bind(SITE)
            .bind(OWNER)
            .bind(OTHER_MODEL)
            .bind(&endpoint)
            .bind(sqlx::types::Json(group))
            .fetch_one(&reader)
            .await
            .unwrap();
    assert_eq!(outcome, "applied");
    let paid = paid_peer(&f, items[0]).await;
    roster[0]["ready"] = json!([sources[0]]);
    refresh(&roster).await;
    let start = async || {
        let (worker, url) =
            workspace_dispatch_cases::start_worker_with_link(&f, &settings, Some(link.path()))
                .await;
        (
            worker,
            url.strip_suffix("/v1/responses").unwrap().to_owned(),
        )
    };
    let request =
        |base: &str, op: &str| post_model(&f.http, base, &f, OTHER_MODEL, op, 1000).send();
    let (first, a) = start().await;
    supplier_tariff_cases::assert_account_catalog(&f, &a, &customer, &terms).await;
    let status = customer.read_status(24).await.unwrap();
    assert!(contains_model(&status["items"]));
    assert_eq!(sends.load(SeqCst), 0);
    let response = request(&a, "account-one").await.unwrap();
    let id = request_id(&response);
    f.verify_purchase(response, items[0], 4300, 0, "0").await;
    assert_mixed(&f, id, items[0], paid).await;
    drop(first);

    let (second, b) = start().await;
    replay(request(&b, "account-one").await.unwrap(), id).await;
    roster[0]["ready"] = json!([]);
    roster[1]["ready"] = json!([sources[1]]);
    refresh(&roster).await;
    let stream = f.http.post(format!("{b}/v1/responses")).bearer_auth(&f.bearer)
        .header("idempotency-key", "account-two")
        .json(&json!({"model":OTHER_MODEL,"input":"x".repeat(1000),"max_output_tokens":100,"stream":true}))
        .send().await.unwrap();
    let stream_id = request_id(&stream);
    assert_eq!(stream.status(), 200);
    let events = stream.text().await.unwrap();
    assert!(events.contains("response.completed"));
    // The 1000 input tokens include reads and both write windows.
    let stream_price = 600 * 4 + 200 + 100 * 2 + 100 * 8 + 100 * 3;
    verify_receipt(&f.admin, stream_id, items[1], stream_price, 0, "0").await;
    let receipt = customer.current_receipt(stream_id).await;
    assert_eq!(
        receipt["items"][0]["cache_write_usage"]["by_ttl"],
        json!({"30m":"100","12h":"100"})
    );
    roster[1]["ready"] = json!([]);
    refresh(&roster).await;
    not_sent(&f, request(&b, "waiting").await.unwrap(), true).await;
    assert_eq!(sends.load(SeqCst), 2);
    assert_eq!(f.sends(), (0, 0));
    let report =
        supplier_tariff_cases::assert_account_sales(&f, &customer, 4300 + stream_price, 7).await;
    assert_eq!(report["totals"]["activity"]["cache_read_tokens"], "200");
    assert_eq!(report["totals"]["activity"]["cache_write_tokens"], "200");
    // A running worker must also respect a later installation shutdown.
    roster[0]["ready"] = json!([sources[0]]);
    refresh(&roster).await;
    sqlx::query("SELECT relay_hosted.refresh_local_account_catalog($1,$2)")
        .bind(SITE)
        .bind(
            json!([{"model":OTHER_MODEL,"publisher":"fixture","http_features":["function_tools"]}]),
        )
        .execute(&reader)
        .await
        .unwrap();
    let original = lose_tool_response(&f, &b).await;
    verify_receipt(&f.admin, original, items[0], 700, 0, "0").await;
    // A paid peer can keep the model listed, but it cannot inherit the
    // account's tools. Test the DB gate while the worker is still linked.
    let tools = || f.features_allowed(&f.worker, OTHER_MODEL, json!(["function_tools"]));
    assert!(tools().await);
    let enabled: bool = sqlx::query_scalar(
        "SELECT (relay_hosted.prepare_text_supply(o,false)).has_account
         FROM relay_hosted.text_offers o JOIN relay_hosted.text_requests r ON r.offer_id=o.id
         WHERE r.id=$1",
    )
    .bind(original)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(enabled);
    assert!(tools().await);
    sqlx::query("UPDATE relay_hosted.installations SET account_supply_port=NULL")
        .execute(&f.admin)
        .await
        .unwrap();
    assert!(!tools().await);
    assert!(!register(&f, &reader, sources[0], items[0], &endpoint).await);
    not_sent(&f, request(&b, "disabled").await.unwrap(), true).await;
    drop(second);
    let (_disconnected, url) = worker(&f).await;
    // An absent account link denies new turns but cannot erase an accepted one.
    let retry = |op: &str, name: &str| {
        f.http
            .post(format!("{url}/v1/responses"))
            .bearer_auth(&f.bearer)
            .header("idempotency-key", op)
            .json(&tool_body(name))
            .send()
    };
    let (left, right) = tokio::join!(
        retry("account-tools", "lookup"),
        retry("account-tools", "lookup")
    );
    for response in [left, right] {
        replay(response.unwrap(), original).await;
    }
    let conflict = retry("account-tools", "changed").await.unwrap();
    assert_eq!(conflict.status(), 409);
    assert!(!conflict.headers().contains_key("x-request-id"));
    assert_eq!(
        conflict.json::<Value>().await.unwrap()["error"]["code"],
        "relay_idempotency_conflict"
    );
    let new = retry("new-after-shutdown", "lookup").await.unwrap();
    assert_eq!(new.status(), 400);
    assert!(!new.headers().contains_key("x-request-id"));
    let anonymous = f
        .http
        .post(format!("{url}/v1/responses"))
        .header("idempotency-key", "account-tools")
        .json(&tool_body("lookup"))
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), 401);
    assert!(!anonymous.headers().contains_key("x-request-id"));
    payment::assert_wallet(&f.admin, f.space, CREDIT - 4300 - stream_price - 700, 11).await;
    assert_eq!(sends.load(SeqCst), 3);
    assert_eq!(f.sends(), (0, 0));
    peer.abort();
}
