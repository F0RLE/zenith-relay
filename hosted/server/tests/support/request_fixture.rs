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

#[cfg(feature = "codex-tests")]
type StreamOverride = Box<dyn Fn() -> Response + Send + Sync>;

#[derive(Default)]
pub(super) struct Provider {
    pub(super) sends: AtomicUsize,
    pub(super) retry_after: AtomicU64,
    pub(super) reply_delay_ms: AtomicU64,
    pub(super) exceed_bound: AtomicBool,
    pub(super) reply_gate: Mutex<Option<Arc<ReplyGate>>>,
    pub(super) stream: Mutex<Option<text_stream_fixture::StreamReply>>,
    prewarmed: Mutex<Option<String>>,
    pub(super) websocket: websocket_fixture::NativeScript,
    pub(super) gemini_cache: gemini_cache_fixture::Supplier,
    #[cfg(feature = "codex-tests")]
    pub(super) stream_override: Mutex<Option<StreamOverride>>,
}

#[derive(Default)]
pub(super) struct ReplyGate {
    pub(super) entered: tokio::sync::Notify,
    pub(super) release: tokio::sync::Notify,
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
    let gate = s.reply_gate.lock().unwrap().take();
    if let Some(gate) = gate {
        gate.entered.notify_one();
        gate.release.notified().await;
    }
    let delay = s.reply_delay_ms.load(SeqCst);
    if delay != 0 {
        tokio::time::sleep(Duration::from_millis(delay)).await;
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
        #[cfg(feature = "codex-tests")]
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
        let c = Cluster::new();
        let admin = PgPool::connect(&c.dsn("fixture_boot")).await.unwrap();
        db::migrate(&admin, origin).await.unwrap();
        text_fixture_store::install_roles(&c, &admin).await;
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
        ).bind(scope).execute(&admin).await.unwrap();
        assert_eq!(active.rows_affected(), 1);
        let space: Uuid = sqlx::query_scalar(
            "WITH customer AS (INSERT INTO relay_hosted.users(id) VALUES(gen_random_uuid()) RETURNING id),
             workspace AS (INSERT INTO relay_hosted.workspaces(owner_user_id) SELECT id FROM customer RETURNING *),
             identity AS (INSERT INTO relay_hosted.external_identities(provider_id,subject_digest,user_id)
                 SELECT q.provider_id,decode(repeat('22',32),'hex'),w.owner_user_id
                 FROM relay_hosted.configuration_revisions q CROSS JOIN workspace w WHERE q.id=$1 RETURNING *)
             INSERT INTO relay_hosted.qualification_subjects(scope_id,subject_digest,workspace_id)
                SELECT $1,i.subject_digest,w.id FROM identity i JOIN workspace w ON w.owner_user_id=i.user_id RETURNING workspace_id",
        ).bind(scope).fetch_one(&admin).await.unwrap();
        let (key, bearer) = issue(&admin, scope, space).await;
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
        for (source, rates) in [(&a, ["2", ".50", "3"]), (&b, ["1", ".25", "6"])] {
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
        let worker = db::connect(&config, &c.dsn("route_worker")).await.unwrap();
        let server = Listener::start(
            inference::router(
                worker.clone(),
                origin,
                vault.clone(),
                OutboundPolicy::default(),
                inference::WorkerOptions::default(),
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

    pub(super) async fn listed(&self) -> bool {
        let r = self
            .http
            .get(format!("{}/v1/models", self.server.url))
            .bearer_auth(&self.bearer)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        r.json::<Value>().await.unwrap()["data"]
            == json!([{"id":MODEL,"object":"model","max_input_bytes":1000,"max_output_tokens":1000}])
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
                inference::WorkerOptions::default(),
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

pub(super) async fn limit<'e>(db: impl PgExecutor<'e>, source: Uuid, limit: Option<i64>) {
    sqlx::query(
        "INSERT INTO relay_hosted.text_purchase_limit_changes(source_id,revision,operation,actor,limit_micro_usd)
         SELECT $1,coalesce(max(revision),0)+1,gen_random_uuid(),
            (SELECT user_id FROM relay_hosted.admin_assignments WHERE role='owner'),$2
         FROM relay_hosted.text_purchase_limit_changes WHERE source_id=$1",
    ).bind(source).bind(limit).execute(db).await.unwrap();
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

pub(super) async fn lock_source<'e>(db: impl PgExecutor<'e>, source: Uuid) {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('text-source:'||$1::text,0))")
        .bind(source.to_string())
        .execute(db)
        .await
        .unwrap();
}

pub(super) async fn wait_for_worker(db: &PgPool, function: &str, event: Option<&str>, since: f64) {
    wait_for_workers(db, function, event, since, 1).await;
}

pub(super) async fn wait_for_workers(
    db: &PgPool,
    function: &str,
    event: Option<&str>,
    since: f64,
    count: i64,
) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let seen: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE usename='route_worker'
                    AND position($1::text IN query)>0 AND ($2::text IS NULL OR wait_event=$2)
                    AND query_start>to_timestamp($3)",
            )
            .bind(function)
            .bind(event)
            .bind(since)
            .fetch_one(db)
            .await
            .unwrap();
            if seen >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("selection worker did not reach {function}"));
}
