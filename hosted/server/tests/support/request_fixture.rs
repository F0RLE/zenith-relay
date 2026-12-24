use super::{
    gemini_cache_fixture, payment,
    socket_bytes::{BytesTransferred, MeteredListener},
    support::Cluster,
    text_fixture_store, text_stream_fixture, websocket_fixture,
};
use axum::{
    Json, Router,
    extract::State,
    http::HeaderMap,
    response::{IntoResponse, Response},
    routing::post,
};
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};
use sqlx::{PgExecutor, PgPool};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst},
    },
    time::Duration,
};
use tokio::{net::TcpListener, task::JoinHandle};
use uuid::Uuid;
use zenith_relay_hosted::{
    config::Config,
    db, inference,
    outbound::OutboundPolicy,
    payments::reconcile_paid,
    vault::{Purpose, Vault},
};

pub(super) const ORIGIN: &str = "http://localhost:1443";
pub(super) const MODEL: &str = "fixture-text";
pub(super) const OTHER_MODEL: &str = "fixture-other-text";
pub(super) const PRIOR_MODEL: &str = "fixture-prior-purchase";
pub(super) const CREDIT: i64 = 1_000_000;

// Only the disposable in-process worker reads this setting. Process tests
// and fixtures with a public origin must exercise the real sampler.
pub(super) fn fixture_worker(origin: &str) -> inference::WorkerOptions {
    if origin == ORIGIN
        && let Some(value) = std::env::var_os("RELAY_TEST_DISK")
    {
        #[cfg(not(feature = "storage-fixture-tests"))]
        {
            let _ = value;
            panic!("RELAY_TEST_DISK requires --features storage-fixture-tests");
        }
        #[cfg(feature = "storage-fixture-tests")]
        {
            let disk = parse_disk(value.to_str().unwrap())
                .expect("expected RELAY_TEST_DISK=used%:freeMiB (e.g. 79:4096)");
            return inference::WorkerOptions {
                fixture_disk: Some(tokio::sync::watch::channel(disk).1),
                ..Default::default()
            };
        }
    }
    inference::WorkerOptions::default()
}

#[cfg(feature = "storage-fixture-tests")]
fn parse_disk(raw: &str) -> Option<inference::FixtureDisk> {
    let (used, free) = raw.split_once(':')?;
    inference::FixtureDisk::fixture(used.parse().ok()?, free.parse().ok()?)
}

#[cfg(feature = "storage-fixture-tests")]
#[test]
fn disk_fixture_requires_both_bounded_measurements() {
    assert!(parse_disk("80:256").is_some());
    for raw in [
        "",
        "85",
        "101:0",
        "1:-1",
        "99:0:0",
        "50:9223372036854775808",
    ] {
        assert!(parse_disk(raw).is_none());
    }
}

pub(super) fn published_text_model(model: &str, input_bytes: i32) -> Value {
    json!({
        "id":model,"object":"model","max_input_bytes":input_bytes,"max_output_tokens":1000,
        "supported_endpoint_types":["responses"],"service_tiers":[],"relay_http_features":[],
        "formats":{"input":["text"],"output":["text"]},
        "context_tariff":{"revision":"1","usd_per_million":{
            "input":"3.000000000000","cached":"0.400000000000","output":"5.000000000000"
        }}
    })
}

pub(super) struct Listener {
    pub(super) url: String,
    pub(super) task: JoinHandle<()>,
    pub(super) bytes: BytesTransferred,
}
impl Listener {
    pub(super) async fn start(app: Router) -> Self {
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", socket.local_addr().unwrap());
        let bytes = BytesTransferred::default();
        let listener = MeteredListener(socket, bytes.clone());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { url, task, bytes }
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[cfg(any(feature = "codex-tests", feature = "statement-metrics-tests"))]
type StreamOverride = Box<dyn Fn() -> Response + Send + Sync>;

#[derive(Default)]
pub(super) struct Provider {
    pub(super) sends: AtomicUsize,
    pub(super) retry_after: AtomicU64,
    pub(super) unavailable_once: AtomicBool,
    pub(super) reply_delay_ms: AtomicU64,
    #[cfg(feature = "statement-metrics-tests")]
    pub(super) reply_waits: Mutex<Vec<(usize, bool, Duration)>>,
    #[cfg(feature = "peak-load-tests")]
    pub(super) independent_timer: AtomicBool,
    pub(super) exceed_bound: AtomicBool,
    pub(super) reply_gate: Mutex<Option<Arc<ReplyGate>>>,
    pub(super) reply_barrier: Mutex<Option<Arc<tokio::sync::Semaphore>>>,
    pub(super) stream: Mutex<Option<text_stream_fixture::StreamReply>>,
    prewarmed: Mutex<Option<String>>,
    pub(super) websocket: websocket_fixture::NativeScript,
    pub(super) gemini_cache: gemini_cache_fixture::Supplier,
    #[cfg(any(feature = "codex-tests", feature = "statement-metrics-tests"))]
    pub(super) stream_override: Mutex<Option<StreamOverride>>,
}

#[derive(Default)]
pub(super) struct ReplyGate {
    pub(super) entered: tokio::sync::Notify,
    pub(super) release: tokio::sync::Notify,
}

impl Provider {
    pub(super) async fn pause_reply(&self, _body: &Value, _websocket: bool) {
        let delay = self.reply_delay_ms.load(SeqCst);
        if delay == 0 {
            return;
        }
        #[cfg(feature = "statement-metrics-tests")]
        let start = std::time::Instant::now();
        let delay = Duration::from_millis(delay);
        #[cfg(feature = "peak-load-tests")]
        if self.independent_timer.load(SeqCst) {
            independent_sleep(start + delay).await;
        } else {
            tokio::time::sleep(delay).await;
        }
        #[cfg(not(feature = "peak-load-tests"))]
        tokio::time::sleep(delay).await;
        #[cfg(feature = "statement-metrics-tests")]
        {
            let elapsed = start.elapsed();
            // Only paced requests opt in. Keep the ordinal, never the input.
            if let Some(n) = _body["input"]
                .as_str()
                .and_then(|input| input.rsplit_once("op:"))
                .and_then(|(_, tag)| (tag.len() == 8).then_some(tag))
                .and_then(|tag| tag.parse::<usize>().ok())
            {
                let streaming = _websocket || _body["stream"] == true;
                self.reply_waits
                    .lock()
                    .unwrap()
                    .push((n, streaming, elapsed));
            }
        }
    }
}

async fn upstream(State(s): State<Arc<Provider>>, h: HeaderMap, Json(v): Json<Value>) -> Response {
    assert_eq!(h["authorization"], "Bearer fixture-supplier");
    assert!(!h.contains_key("idempotency-key"));
    for field in [
        "type",
        "stream_id",
        "relay_idempotency_key",
        "previous_response_id",
    ] {
        assert!(v.get(field).is_none(), "unexpected transport field {field}");
    }
    let model = v["model"].as_str().unwrap();
    assert!(matches!(model, MODEL | OTHER_MODEL | PRIOR_MODEL));
    assert_eq!(v["store"], false);
    s.sends.fetch_add(1, SeqCst);
    let barrier = s.reply_barrier.lock().unwrap().clone();
    if let Some(barrier) = barrier {
        barrier.acquire().await.unwrap().forget();
    }
    let gate = s.reply_gate.lock().unwrap().take();
    if let Some(gate) = gate {
        gate.entered.notify_one();
        gate.release.notified().await;
    }
    s.pause_reply(&v, false).await;
    if s.unavailable_once.swap(false, SeqCst) {
        return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let retry_after = s.retry_after.load(SeqCst);
    if retry_after != 0 {
        return (
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", retry_after.to_string())],
        )
            .into_response();
    }
    if v["stream"] == true {
        #[cfg(any(feature = "codex-tests", feature = "statement-metrics-tests"))]
        if let Some(reply) = s.stream_override.lock().unwrap().as_ref() {
            return reply();
        }
        return s
            .stream
            .lock()
            .unwrap()
            .take()
            .expect("fixture stream script")
            .respond_to(&v);
    }
    if v["input"] == "Stable cache prefix." {
        let namespace = v["prompt_cache_key"].as_str().unwrap();
        assert_eq!(namespace.len(), 64);
        assert!(namespace.bytes().all(|n| n.is_ascii_hexdigit()));
        let mut prewarmed = s.prewarmed.lock().unwrap();
        if v["prompt_cache_options"]["prewarm"] == true {
            assert_eq!(
                v["prompt_cache_options"],
                json!({"prewarm":true,"ttl":"12h"})
            );
            assert!(v.get("max_output_tokens").is_none());
            *prewarmed = Some(namespace.to_owned());
            return Json(json!({
                "object":"response","id":"resp_prewarm","model":model,"status":"completed","output":[],
                "usage":{"input_tokens":16,"output_tokens":0,"total_tokens":16,"input_tokens_details":{
                    "cached_tokens":4,"cache_write_tokens":10,
                    "cache_write_tokens_details":{"ttl_30m_tokens":0,"ttl_12h_tokens":10}
                }}
            })).into_response();
        }
        assert_eq!(
            prewarmed.as_deref(),
            Some(namespace),
            "same prefix and namespace"
        );
        assert_eq!(v["prompt_cache_options"], json!({"ttl":"12h"}));
        assert_eq!(v["max_output_tokens"], 2);
        return Json(json!({"object":"response","id":"resp_reuse","status":"completed","model":model,
            "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"OK"}]}],
            "usage":{"input_tokens":16,"input_tokens_details":{"cached_tokens":14,"cache_write_tokens":0},
                "output_tokens":2,"total_tokens":18}
        })).into_response();
    }
    if v["input"].is_array() {
        assert_eq!(
            v["input"],
            json!([
                {"role":"user","content":"Hello."},
                {"role":"assistant","content":"Ready ✓","phase":"final_answer"},
                {"role":"user","content":[{"type":"input_text","text":"Continue."}]}
            ])
        );
        assert_eq!(v["instructions"], "Be brief.");
        return Json(json!({"object":"response","id":"resp_fixture","status":"completed","model":model,
            "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"OK"}]}],
            "usage":{"input_tokens":120,"input_tokens_details":{"cached_tokens":40,"cache_write_tokens":70,
                "cache_write_tokens_details":{"ttl_30m_tokens":30,"ttl_12h_tokens":40}},"output_tokens":2}
        })).into_response();
    }
    let input = v["input"].as_str().unwrap().len();
    let output = v["max_output_tokens"].as_u64().unwrap() + u64::from(s.exceed_bound.load(SeqCst));
    Json(json!({"object":"response", "id":"resp_fixture", "status":"completed","model":model,
        "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"OK"}]}],
        "usage":{"input_tokens":input,"input_tokens_details":{"cached_tokens":0},"output_tokens":output}
    })).into_response()
}

// An independent control for the load generator and the synthetic last hop.
// Never change the operating system's timer resolution or a server timeout.
#[cfg(feature = "peak-load-tests")]
pub(super) async fn independent_sleep(deadline: std::time::Instant) {
    if deadline > std::time::Instant::now() {
        tokio::task::spawn_blocking(move || {
            std::thread::sleep(deadline.saturating_duration_since(std::time::Instant::now()));
        })
        .await
        .unwrap();
    }
    assert!(std::time::Instant::now() >= deadline);
}

pub(super) struct Source {
    pub(super) id: Uuid,
    pub(super) item: Uuid,
    pub(super) provider: Arc<Provider>,
    pub(super) listener: Listener,
}

async fn count_response_input(
    State(s): State<Arc<Provider>>,
    h: HeaderMap,
    Json(v): Json<Value>,
) -> Json<Value> {
    assert_eq!(h["authorization"], "Bearer fixture-supplier");
    assert!(!h.contains_key("idempotency-key"));
    assert!(!h.contains_key("openai-organization"));
    assert_eq!(
        v,
        json!({
            "model":MODEL,
            "input":[{"role":"user","content":"Hello"}],
            "instructions":"Keep it short."
        }),
    );
    s.sends.fetch_add(1, SeqCst);
    Json(json!({"object":"response.input_tokens","input_tokens":12,"private":"supplier only"}))
}

impl Source {
    pub(super) async fn new() -> Self {
        let provider = Arc::new(Provider::default());
        let listener = Listener::start(
            Router::new()
                .route(
                    "/v1/responses",
                    post(upstream).get(websocket_fixture::native_upstream),
                )
                .route("/v1/responses/input_tokens", post(count_response_input))
                .with_state(provider.clone()),
        )
        .await;
        Self {
            id: Uuid::new_v4(),
            item: Uuid::new_v4(),
            provider,
            listener,
        }
    }
}

pub(super) struct Fixture {
    pub(super) origin: String,
    pub(super) server: Listener,
    pub(super) vault: Vault,
    pub(super) http: reqwest::Client,
    pub(super) admin: PgPool,
    pub(super) worker: PgPool,
    pub(super) pay: PgPool,
    pub(super) merchant: payment::Adapter,
    pub(super) a: Source,
    pub(super) b: Source,
    pub(super) scope: Uuid,
    pub(super) space: Uuid,
    pub(super) key: Uuid,
    pub(super) bearer: String,
    pub(super) offer: Uuid,
    pub(super) _cluster: Cluster,
}

pub(super) fn fixture_config() -> Config {
    Config::parse(
        &include_str!("../../config.example.toml")
            // Lock/contention fixtures need the same pool on every test host.
            .replace("# max_connections = 4", "max_connections = 4")
            .replace("lock_timeout_ms = 1000", "lock_timeout_ms = 3000"),
    )
    .unwrap()
}

async fn checkout_invoice(db: &PgPool, space: Uuid, binding: Uuid, invoice: &str, credit: i64) {
    sqlx::query(
        "WITH method AS (
            INSERT INTO relay_hosted.checkout_methods(merchant_binding_id,method_code,label,position,
                min_credit_minor,max_credit_minor,fee_minor)
            VALUES($2,'card','Fixture card',0,$4::bigint/10000,$4::bigint/10000,0) RETURNING id
         ) INSERT INTO relay_hosted.payment_intents(workspace_id,operation_id,quote_id,merchant_binding_id,
            merchant_reference,quoted_currency,quoted_amount_minor,credit_micro_usd,checkout_method_id,checkout_claimed_at,invoice_expires_at)
         SELECT $1,gen_random_uuid(),gen_random_uuid(),$2,$3,'USD',$4::bigint/10000,$4,id,now(),now()+interval '1 hour' FROM method",
    ).bind(space).bind(binding).bind(invoice).bind(credit).execute(db).await.unwrap();
}

impl Fixture {
    pub(super) async fn new() -> Self {
        Self::setup(false).await
    }

    pub(super) async fn setup(checkout: bool) -> Self {
        Self::setup_at(ORIGIN, checkout).await
    }

    pub(super) async fn setup_at(origin: &str, checkout: bool) -> Self {
        Self::setup_with_input_bound(origin, checkout, 1000).await
    }

    pub(super) async fn setup_with_input_bound(
        origin: &str,
        checkout: bool,
        input_bytes: i32,
    ) -> Self {
        Self::setup_in(Cluster::new(), origin, checkout, input_bytes).await
    }

    pub(super) async fn setup_in(
        c: Cluster,
        origin: &str,
        checkout: bool,
        input_bytes: i32,
    ) -> Self {
        let admin = PgPool::connect(&c.dsn("fixture_boot")).await.unwrap();
        db::migrate(&admin, origin).await.unwrap();
        text_fixture_store::install_roles(&c, &admin).await;
        let identity = Self::seed_workspace(&admin).await;
        Self::funded(c, admin, origin, identity, checkout, input_bytes).await
    }

    pub(super) async fn database_at(cluster: &Cluster, version: i64) -> PgPool {
        Self::database_at_origin(cluster, version, ORIGIN).await
    }

    pub(super) async fn database_at_origin(
        cluster: &Cluster,
        version: i64,
        origin: &str,
    ) -> PgPool {
        let admin = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
        let mut migrations = sqlx::migrate!("./migrations");
        migrations.create_schema("relay_hosted");
        migrations.dangerous_set_table_name("relay_hosted._sqlx_migrations");
        let mut conn = admin.acquire().await.unwrap();
        sqlx::query(
            "SELECT set_config('relay_hosted.initial_public_origin',$1,false),
                set_config('search_path','pg_catalog',false)",
        )
        .bind(origin)
        .execute(&mut *conn)
        .await
        .unwrap();
        migrations.run_to(version, &mut *conn).await.unwrap();
        drop(conn);
        admin
    }

    pub(super) async fn seed_workspace(admin: &PgPool) -> (Uuid, Uuid, Uuid, String) {
        let scope = Uuid::new_v4();
        let active = sqlx::query(
            "WITH op AS (INSERT INTO relay_hosted.users(id) VALUES(gen_random_uuid()) RETURNING id),
             owner AS (INSERT INTO relay_hosted.admin_assignments(user_id,role) SELECT id,'owner' FROM op RETURNING user_id),
             issuer AS (INSERT INTO relay_hosted.identity_providers VALUES
                (gen_random_uuid(),'https://identity.example','fixture',decode(repeat('11',32),'hex')) RETURNING id),
             scope AS (INSERT INTO relay_hosted.configuration_revisions SELECT $1,2,1,'qualification',
                'verify_customer_access',owner.user_id,issuer.id,ARRAY[gen_random_uuid()],now(),now()+interval '1 hour'
                FROM owner,issuer RETURNING id)
             UPDATE relay_hosted.service_control SET mode='qualification',revision=2,qualification_scope_ref=(SELECT id FROM scope)",
        ).bind(scope).execute(admin).await.unwrap();
        assert_eq!(active.rows_affected(), 1);
        let space: Uuid = sqlx::query_scalar(
            "WITH customer AS (INSERT INTO relay_hosted.users(id) VALUES(gen_random_uuid()) RETURNING id),
             workspace AS (INSERT INTO relay_hosted.workspaces(owner_user_id) SELECT id FROM customer RETURNING *),
             identity AS (INSERT INTO relay_hosted.external_identities(provider_id,subject_digest,user_id)
                 SELECT q.provider_id,decode(repeat('22',32),'hex'),w.owner_user_id
                 FROM relay_hosted.configuration_revisions q CROSS JOIN workspace w WHERE q.id=$1 RETURNING *)
             INSERT INTO relay_hosted.qualification_subjects(scope_id,subject_digest,workspace_id)
                SELECT $1,i.subject_digest,w.id FROM identity i JOIN workspace w ON w.owner_user_id=i.user_id RETURNING workspace_id",
        ).bind(scope).fetch_one(admin).await.unwrap();
        let (key, bearer) = issue(admin, scope, space).await;
        (scope, space, key, bearer)
    }

    pub(super) async fn funded(
        c: Cluster,
        admin: PgPool,
        origin: &str,
        (scope, space, key, bearer): (Uuid, Uuid, Uuid, String),
        checkout: bool,
        input_bytes: i32,
    ) -> Self {
        let config = fixture_config();
        let pay = db::connect(&config, &c.dsn("route_payment")).await.unwrap();
        let merchant =
            payment::Adapter::new(&admin, "sandbox", payment::Adapter::signing_key()).await;
        let invoice = "fund-route-test";
        let delivery = if checkout {
            checkout_invoice(&admin, space, merchant.binding, invoice, CREDIT).await;
            merchant.sign("paid", "settled", invoice, "USD", CREDIT / 10_000)
        } else {
            payment::invoice(&admin, space, merchant.binding, invoice, CREDIT).await;
            merchant.paid("settled", invoice)
        };
        reconcile_paid(&pay, &merchant, &delivery).await.unwrap();
        payment::assert_wallet(&admin, space, CREDIT, 1).await;
        let vault = text_fixture_store::vault(&c, &config, origin).await;
        let a = Source::new().await;
        let b = Source::new().await;
        for (source, rates) in [(&a, ["2", ".40", "3"]), (&b, ["1.10", ".25", "5"])] {
            vault
                .put(source.id, Purpose::Provider, 0, b"fixture-supplier")
                .await
                .unwrap();
            text_fixture_store::stock(
                &admin,
                scope,
                (source.id, &source.listener.url),
                source.item,
                MODEL,
                (input_bytes, 1000),
                rates,
            )
            .await;
        }
        let offer = publish(&admin, a.item, 1, None).await;
        let worker = db::connect_inference(&config, &c.dsn("route_worker"))
            .await
            .unwrap();
        let server = Listener::start(
            inference::router(
                worker.clone(),
                origin,
                vault.clone(),
                OutboundPolicy::default(),
                fixture_worker(origin),
            )
            .await
            .unwrap(),
        )
        .await;
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(8))
            .build()
            .unwrap();
        Self {
            origin: origin.into(),
            server,
            http,
            vault,
            admin,
            worker,
            pay,
            merchant,
            a,
            b,
            scope,
            space,
            key,
            bearer,
            offer,
            _cluster: c,
        }
    }

    pub(super) fn submit(
        &self,
        operation: &'static str,
        input: usize,
        output: u64,
    ) -> reqwest::RequestBuilder {
        self.submit_model(&self.bearer, MODEL, operation, input, output)
    }

    pub(super) fn submit_model(
        &self,
        bearer: &str,
        model: &str,
        operation: &str,
        input: usize,
        output: u64,
    ) -> reqwest::RequestBuilder {
        self.http
            .post(format!("{}/v1/responses", self.server.url))
            .bearer_auth(bearer)
            .header("idempotency-key", operation)
            .json(&json!({"model":model, "input":"x".repeat(input), "max_output_tokens":output}))
    }

    pub(super) fn sends(&self) -> (usize, usize) {
        (
            self.a.provider.sends.load(SeqCst),
            self.b.provider.sends.load(SeqCst),
        )
    }

    pub(super) async fn verify_purchase(
        &self,
        response: reqwest::Response,
        item: Uuid,
        charge: i64,
        bound: i64,
        cost: &str,
    ) {
        let id = request_id(&response);
        let status = response.status();
        assert_eq!(status, 200, "{:?}", response.json::<Value>().await.unwrap());
        verify_receipt(&self.admin, id, item, charge, bound, cost).await;
    }

    pub(super) async fn features_allowed<'e>(
        &self,
        db: impl PgExecutor<'e>,
        model: &str,
        required: Value,
    ) -> bool {
        sqlx::query_scalar("SELECT relay_hosted.key_http_features_allowed($1,$2,$3,$4,$5)")
            .bind(&self.origin)
            .bind(self.key)
            .bind(digest(&SHA256, self.bearer.as_bytes()).as_ref())
            .bind(model)
            .bind(required)
            .fetch_one(db)
            .await
            .unwrap()
    }

    pub(super) async fn key_catalog(&self, base: &str) -> Value {
        let r = self
            .http
            .get(format!("{base}/v1/models"))
            .bearer_auth(&self.bearer)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        r.json().await.unwrap()
    }

    pub(super) async fn listed(&self) -> bool {
        let catalog = self.key_catalog(&self.server.url).await;
        let data = &catalog["data"];
        // Publication tests also poll for this model after a rate revision.
        let tariff = &data[0]["context_tariff"];
        let mut expected = published_text_model(MODEL, 1000);
        expected["context_tariff"] = tariff.clone();
        tariff["revision"].is_string()
            && tariff["usd_per_million"].is_object()
            && *data == json!([expected])
    }

    pub(super) async fn discover_with_key(&self) -> zenith_relay_core::SourceDiscovery {
        let source = zenith_relay_core::ProviderSource {
            id: "fixture".into(),
            name: "Fixture".into(),
            base_url: format!("{}/v1", self.server.url),
            api_key: self.bearer.clone(),
            wire_api: zenith_relay_core::WireApi::Responses,
            models: vec![],
            proxy_url: None,
        };
        zenith_relay_core::discover_source_models_and_protocol_bindings(&source, &[])
            .await
            .unwrap()
    }

    pub(super) async fn restart(&mut self) {
        self.server.task.abort();
        self.worker.close().await;
        self.admin.close().await;
        self._cluster.stop();
        self._cluster.start();
        self.admin = PgPool::connect(&self._cluster.dsn("fixture_boot"))
            .await
            .unwrap();
        self.worker = db::connect(&fixture_config(), &self._cluster.dsn("route_worker"))
            .await
            .unwrap();
        self.server = Listener::start(
            inference::router(
                self.worker.clone(),
                &self.origin,
                self.vault.clone(),
                OutboundPolicy::default(),
                fixture_worker(&self.origin),
            )
            .await
            .unwrap(),
        )
        .await;
    }
}

pub(super) async fn issue(db: &PgPool, scope: Uuid, space: Uuid) -> (Uuid, String) {
    let id = Uuid::new_v4();
    let bearer = format!("rlk_{}.{}", id.simple(), "ac".repeat(32));
    sqlx::query(
        "INSERT INTO relay_hosted.customer_keys(id,workspace_id,scope_id,issue_operation,label,verifier,user_epoch,installation_epoch,created_at,expires_at)
         SELECT $1,w.id,$2,gen_random_uuid(),'Fixture',$3,u.authorization_epoch,h.authorization_epoch,now(),now()+interval '30 minutes'
         FROM relay_hosted.workspaces w JOIN relay_hosted.users u ON u.id=w.owner_user_id CROSS JOIN relay_hosted.installations h WHERE w.id=$4",
    ).bind(id).bind(scope).bind(digest(&SHA256, bearer.as_bytes()).as_ref()).bind(space).execute(db).await.unwrap();
    (id, bearer)
}

pub(super) async fn stock(
    db: &PgPool,
    scope: Uuid,
    source: &Source,
    item: Uuid,
    model: &str,
    output: i32,
    rates: [&str; 3],
) {
    text_fixture_store::stock(
        db,
        scope,
        (source.id, &source.listener.url),
        item,
        model,
        (1000, output),
        rates,
    )
    .await;
}

pub(super) async fn publish(db: &PgPool, item: Uuid, revision: i64, input: Option<&str>) -> Uuid {
    text_fixture_store::publish_at(db, item, revision, input, 1, None).await
}

pub(super) async fn paid_peer(f: &Fixture, item: Uuid) -> Uuid {
    let api_item = Uuid::new_v4();
    sqlx::query(
        "WITH candidate AS (
            INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,proxy_revision,
                uses_proxy,base_url,model,source_label,max_input_bytes,max_output_tokens,tokens_per_byte,
                overhead_tokens,close_after_s,valid_until)
            SELECT $1,i.scope_id,api.source_id,1,0,false,api.base_url,i.model,'Paid fixture',
                i.max_input_bytes,i.max_output_tokens,i.tokens_per_byte,i.overhead_tokens,i.close_after_s,
                least(i.valid_until,api.valid_until)
            FROM relay_hosted.text_inventory i JOIN relay_hosted.text_inventory api ON api.id=$3
            WHERE i.id=$2 RETURNING id,scope_id,model
        ), cost AS (
            INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
            SELECT id,1,1,0,1 FROM candidate RETURNING item
        ) INSERT INTO relay_hosted.text_model_rules(id,scope_id,model,admitted,purchase_revision)
        SELECT id,scope_id,model,true,1 FROM candidate JOIN cost ON id=item",
    ).bind(api_item).bind(item).bind(f.b.item).execute(&f.admin).await.unwrap();
    api_item
}

pub(super) async fn verify_account_send(
    db: &PgPool,
    origin: &str,
    sources: &[Uuid],
    headers: &HeaderMap,
    raw: &[u8],
) {
    verify_signed_send(
        db,
        origin,
        sources,
        headers,
        raw,
        b"relay-account-v1.fixture",
    )
    .await;
}

pub(super) async fn verify_signed_send(
    db: &PgPool,
    origin: &str,
    sources: &[Uuid],
    headers: &HeaderMap,
    raw: &[u8],
    secret: &[u8],
) {
    let (source, attempt) = verify_dispatch("relay-send-v1.", headers, raw, secret);
    assert!(sources.contains(&source));
    for expected in [true, false] {
        assert_eq!(
            sqlx::query_scalar::<_, bool>(
                "SELECT relay_hosted.consume_local_account_send($1,$2,$3)"
            )
            .bind(origin)
            .bind(source)
            .bind(attempt)
            .fetch_one(db)
            .await
            .unwrap(),
            expected
        );
    }
}

pub(super) fn verify_dispatch(
    prefix: &str,
    headers: &HeaderMap,
    raw: &[u8],
    secret: &[u8],
) -> (Uuid, Uuid) {
    let auth = headers["authorization"].to_str().unwrap();
    let (signed, signature) = auth
        .strip_prefix("Bearer ")
        .unwrap()
        .rsplit_once('.')
        .unwrap();
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret);
    ring::hmac::verify(&key, signed.as_bytes(), &hex::decode(signature).unwrap()).unwrap();
    let mut fields = signed.strip_prefix(prefix).unwrap().split('.');
    let source: Uuid = fields.next().unwrap().parse().unwrap();
    let attempt: Uuid = fields.next().unwrap().parse().unwrap();
    let binding =
        zenith_relay_core::gateway::hosted::HostedBodyBinding::from_bytes(raw).commitment(&key);
    assert_eq!(fields.next().unwrap(), hex::encode(binding.as_ref()));
    assert!(fields.next().is_none());
    (source, attempt)
}

pub(super) async fn limit<'e>(db: impl PgExecutor<'e>, source: Uuid, limit: Option<i64>) {
    sqlx::query(
        "INSERT INTO relay_hosted.text_purchase_limit_changes(source_id,revision,operation,actor,limit_micro_usd)
         SELECT $1,coalesce(max(revision),0)+1,gen_random_uuid(),
            (SELECT user_id FROM relay_hosted.admin_assignments WHERE role='owner'),$2
         FROM relay_hosted.text_purchase_limit_changes WHERE source_id=$1",
    ).bind(source).bind(limit).execute(db).await.unwrap();
}

pub(super) async fn not_sent(f: &Fixture, response: reqwest::Response, account_only: bool) -> Uuid {
    assert_eq!(response.status(), 503);
    let id = request_id(&response);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        "relay_not_dispatched"
    );
    let released: bool = sqlx::query_scalar(
        "SELECT r.account_only=$2 AND r.held>0 AND r.charged=0 AND r.accounting='released'
            AND r.basis='not_sent' AND r.closed_at IS NOT NULL AND r.claimed_at IS NULL
            AND NOT EXISTS(SELECT FROM relay_hosted.text_purchase_attempts a WHERE a.attempt_id=r.attempt_id)
         FROM relay_hosted.text_requests r WHERE r.id=$1",
    )
    .bind(id).bind(account_only).fetch_one(&f.admin).await.unwrap();
    assert!(released);
    id
}

/// A foreign receipt must be indistinguishable from an unknown ID.
pub(super) async fn missing_status(response: reqwest::Response) {
    assert_eq!(response.status(), axum::http::StatusCode::NOT_FOUND);
    assert_eq!(response.headers()["x-should-retry"], "false");
    assert!(!response.headers().contains_key("x-request-id"));
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({"error":{
            "type":"relay_error",
            "code":"not_found",
            "message":"The requested resource was not found or is not available to this key."
        }})
    );
}

pub(super) fn request_id(response: &reqwest::Response) -> Uuid {
    response.headers()["x-request-id"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap()
}

pub(super) async fn verify_receipt(
    db: &PgPool,
    rid: Uuid,
    item: Uuid,
    charge: i64,
    bound: i64,
    cost: &str,
) {
    let row: (Uuid, i64, i64, String, i64) = sqlx::query_as(
        "SELECT a.item,r.charged,a.bound_micro_usd,v.valued_micro_usd::text,
            (SELECT count(*) FROM relay_hosted.journal_transactions j WHERE j.request_id=r.id)
         FROM relay_hosted.text_requests r JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
         JOIN relay_hosted.text_purchase_results v USING(attempt_id) WHERE r.id=$1",
    ).bind(rid).fetch_one(db).await.unwrap();
    assert_eq!(row, (item, charge, bound, cost.into(), 2));
}

pub(super) async fn source_busy(f: &Fixture, source: Uuid) -> bool {
    sqlx::query_scalar("SELECT relay_hosted.text_source_in_flight($1)")
        .bind(source)
        .fetch_one(&f.admin)
        .await
        .unwrap()
}

// Exercise the persisted cutoff without moving the clock or editing a live hold.
pub(super) async fn wait_for_close_deadline(f: &Fixture, ids: &[Uuid]) {
    let (count, remaining): (i64, f64) = sqlx::query_as(
        "SELECT count(*),extract(epoch FROM max(close_by)-clock_timestamp())::double precision
         FROM relay_hosted.text_requests WHERE id=ANY($1) AND closed_at IS NULL",
    )
    .bind(ids)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(count as usize, ids.len());
    tokio::time::sleep(Duration::from_secs_f64(remaining.max(0.0) + 0.1)).await;
}
