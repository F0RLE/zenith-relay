//! Separate Hosted ingress. Admission and settlement use the installation's database.
pub(crate) mod account_dispatch;
pub(crate) mod account_rotation;
mod admission;
mod cache_affinity;
mod capture;
mod database;
mod diagnostics;
mod dispatch_queue;
mod drain;
mod gemini_cache;
pub(crate) mod images;
mod protocol_http;
pub(crate) mod recovery;
mod routing;
mod sizing;
mod source_route;
mod store;
mod stream;
mod token_count;
mod websocket;
pub(crate) mod workers;

use admission::SocketBudget;
pub(crate) use admission::TextProbes;
pub use database::WorkerDatabase;
pub use recovery::reconcile_due;
pub(crate) use source_route::{
    Conversion, Interaction, SourceBinding, SourceRevisions, SourceRoute,
};

use crate::{
    access,
    auth::browser,
    config::CaptureLimits,
    db,
    http::{self, ReadBudget, ReadError},
    outbound::OutboundPolicy,
    probes::{self, Stores},
    vault::Vault,
};
use axum::{
    Json, Router,
    body::{Body, Bytes, to_bytes},
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{HeaderMap, HeaderValue},
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use capture::Milestone;
use diagnostics::Observation;
use ring::{digest, hmac, rand::SystemRandom};
use routing::{Admission, Output, Selection};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{
    collections::HashMap,
    error::Error as _,
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};
use store::{
    ReconcileAction, Reconciliation, Repeat, Reservation, ReservationOutcome, Store,
    TerminalBinding, TextReservation,
};
use uuid::Uuid;
use zenith_relay_core::{
    InferenceKeyHeaders, WireApi,
    gateway::hosted::{
        HOSTED_TEXT_BODY_BYTES, HostedExecutionError, HostedGeminiContinuation, HostedRequestError,
        HostedResponsesConnection, HostedTextReply, HostedTextRequest, hosted_operation_key,
    },
};

const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(test)]
const FIXTURE_WINDOW: usize = 32;
const PREVIOUS_RESPONSE_NOT_FOUND: &str = "previous_response_not_found";
const GEMINI_CONTINUATION_UNAVAILABLE: &str = "relay_continuation_unavailable";
const INVALID_BODY: (u16, &str) = HostedRequestError::Invalid.wire_failure();
const BODY_TOO_LARGE: (u16, &str) = HostedRequestError::TooLarge.wire_failure();

/// Optional writers retain fixed-size records (IDs, enums, timestamps).
/// Excludes channel bookkeeping. Never used to shed accounting evidence.
const fn optional_queue_capacity<T>(items: usize, bytes: usize) -> usize {
    assert!(!std::mem::needs_drop::<T>());
    let capacity = bytes / std::mem::size_of::<T>();
    assert!(capacity > 0 && items > 0);
    if capacity < items { capacity } else { items }
}

async fn read_request_body(body: Body, limit: usize) -> Result<Bytes, (u16, &'static str)> {
    read_body_with_deadline(body, limit, Duration::from_secs(5)).await
}

async fn read_body_with_deadline(
    body: Body,
    limit: usize,
    deadline: Duration,
) -> Result<Bytes, (u16, &'static str)> {
    match tokio::time::timeout(deadline, to_bytes(body, limit)).await {
        Ok(Ok(bytes)) => Ok(bytes),
        Ok(Err(error))
            if limit != 0
                && error
                    .source()
                    .is_some_and(|source| source.is::<http_body_util::LengthLimitError>()) =>
        {
            Err(BODY_TOO_LARGE)
        }
        _ => Err(INVALID_BODY),
    }
}

struct Ingress {
    workers: workers::Workers,
    account_link: Option<crate::account_link::Link>,
    store: Arc<Store>,
    vault: Vault,
    outbound_policy: OutboundPolicy,
    transports: std::sync::Mutex<HashMap<Uuid, source_route::DirectTransport>>,
    selection: Selection,
    reads: ReadBudget,
    capacity: admission::Capacity,
    sockets: Option<Arc<SocketBudget>>,
    drain: TextDrain,
}

enum TurnKind {
    Direct,
    Text,
    WebSocket(Uuid),
}

type KeyRead<'q> =
    sqlx::query::QueryScalar<'q, sqlx::Postgres, Option<Value>, sqlx::postgres::PgArguments>;

impl Ingress {
    async fn lookup_workspace(&self, key: &Key) -> Result<Uuid, (u16, &'static str)> {
        let lookup = self.store.db.limited(db::inference_workspace(
            &self.store.db.pool,
            &self.store.origin,
            key.id,
            key.proof.as_ref(),
        ));
        match tokio::time::timeout(AUTH_TIMEOUT, lookup).await {
            Ok(Ok(Some(workspace))) => Ok(workspace),
            Ok(Ok(None)) => Err((401, "relay_invalid_key")),
            _ => {
                self.capacity.refused(admission::Refusal::Database);
                Err((503, "relay_unavailable"))
            }
        }
    }

    async fn admit_request(
        &self,
        key: &Key,
        kind: TurnKind,
    ) -> Result<admission::Permit, (u16, &'static str)> {
        let auth = self.capacity.begin_auth().ok_or((429, "relay_capacity"))?;
        if !matches!(kind, TurnKind::Direct)
            && let Err(reason) = self.store.dispatch_queue.preflight()
        {
            self.capacity.refused(reason);
            return Err(match reason {
                admission::Refusal::Registration => (503, "relay_unavailable"),
                _ => (429, "relay_capacity"),
            });
        }
        let workspace = self.lookup_workspace(key).await?;
        if let TurnKind::WebSocket(bound) = kind
            && bound != workspace
        {
            return Err((401, "relay_invalid_key"));
        }
        auth.admit(workspace).ok_or((429, "relay_capacity"))
    }

    // The installation guard and the scoped read share one statement. No
    // row means unavailable; a NULL payload belongs to the endpoint (401/404).
    async fn read_for<'q>(
        &'q self,
        wire: WireApi,
        key: (Uuid, &'q [u8]),
        statement: &'static str,
        bind: impl FnOnce(KeyRead<'q>) -> KeyRead<'q>,
        render: impl FnOnce(Option<Value>) -> Response,
    ) -> Response {
        match self
            .reads
            .run(async {
                let query = db::installation_scalar(&self.store.origin, statement)
                    .bind(key.0)
                    .bind(key.1);
                self.store
                    .db
                    .limited(bind(query).fetch_one(&self.store.db.pool))
                    .await
                    .map(render)
            })
            .await
        {
            Ok(Ok(response)) => response,
            Err(ReadError::Busy) => protocol_http::read_busy(wire),
            Ok(Err(_)) | Err(ReadError::TimedOut) => protocol_http::read_unavailable(wire),
        }
    }
}

pub async fn check_worker(pool: &PgPool, origin: &str) -> Result<(), &'static str> {
    check_worker_policy(pool, origin, None).await
}

async fn check_worker_policy(
    pool: &PgPool,
    origin: &str,
    limits: Option<crate::config::TextRequestLimits>,
) -> Result<(), &'static str> {
    db::closed_setup(pool, origin).await?;
    let (ok, matches): (bool, bool) = sqlx::query_as("WITH allowed(id) AS (SELECT unnest(ARRAY[
        'relay_hosted.open_worker_link(text,uuid,bytea,bytea,uuid,bytea)'::regprocedure,
        'relay_hosted.server_account_enabled(text,text)'::regprocedure,
        'relay_hosted.worker_pulse(text,uuid,uuid,jsonb)'::regprocedure,
        'relay_hosted.text_admission_matches(integer,integer)'::regprocedure,
        'relay_hosted.executor_pulse(text,uuid,integer,integer,integer,bigint,jsonb)'::regprocedure,
        'relay_hosted.begin_proxy_io(text,uuid,uuid,uuid,bytea,inet,integer,integer)'::regprocedure,
        'relay_hosted.finish_proxy_io(uuid)'::regprocedure,
        'relay_hosted.qualified_key_workspace(text,uuid,bytea)'::regprocedure,
        'relay_hosted.reserve_published_text(text,uuid,bytea,bytea,bytea,bytea,text,integer,integer,boolean,text,uuid,smallint)'::regprocedure,
        'relay_hosted.reserve_published_text(text,uuid,bytea,bytea,bytea,bytea,text,integer,integer,boolean,text,uuid,smallint,smallint)'::regprocedure,
        'relay_hosted.reserve_cached_gemini(text,uuid,bytea,bytea,bytea,bytea,text,integer,integer,boolean,uuid)'::regprocedure,
        'relay_hosted.reserve_gemini_continuation(text,uuid,bytea,bytea,bytea,bytea,text,integer,integer,boolean,bytea,uuid)'::regprocedure,
        'relay_hosted.capture_gemini_continuation_terminal(uuid,uuid,uuid,text,bigint,bigint,bigint,integer,jsonb,bytea,boolean)'::regprocedure,
        'relay_hosted.purge_gemini_continuations()'::regprocedure,
        'relay_hosted.reserve_message_thread(text,uuid,bytea,bytea,bytea,bytea,text,integer,integer,boolean,smallint,bytea)'::regprocedure,
        'relay_hosted.capture_message_thread_terminal(uuid,uuid,uuid,text,bigint,bigint,bigint,integer,jsonb,bytea)'::regprocedure,
        'relay_hosted.reject_message_thread(uuid,uuid,uuid,bytea,text)'::regprocedure,
        'relay_hosted.purge_message_threads()'::regprocedure,
        'relay_hosted.key_text_count_route(text,uuid,bytea,text,text,integer,uuid,bigint,jsonb)'::regprocedure,
        'relay_hosted.key_gemini_cached_contents(text,uuid,bytea,uuid,integer,uuid)'::regprocedure,
        'relay_hosted.plan_gemini_cache(text,uuid,bytea,bytea,bytea,text,uuid,integer,bigint)'::regprocedure,
        'relay_hosted.claim_gemini_cache(text,uuid,bytea,bytea,bytea,bytea,text,uuid,integer,bigint,uuid,bigint)'::regprocedure,
        'relay_hosted.finish_gemini_cache(uuid,uuid,bytea,text,text,integer,bigint,bigint,bigint)'::regprocedure,
        'relay_hosted.purge_gemini_cached_contents()'::regprocedure,
        'relay_hosted.key_image_catalog(text,uuid,bytea,text,text)'::regprocedure,
        'relay_hosted.plan_image_request(text,uuid,bytea,bytea,bytea,text,text,text)'::regprocedure,
        'relay_hosted.claim_image_request(text,uuid,bytea,bytea,bytea,bytea,uuid,integer,text)'::regprocedure,
        'relay_hosted.finish_image_generation(uuid,bytea,text)'::regprocedure,
        'relay_hosted.key_text_repeat(text,uuid,bytea,bytea,bytea,boolean)'::regprocedure,
        'relay_hosted.request_text_candidates(text,uuid,uuid,uuid,bytea)'::regprocedure,
        'relay_hosted.request_text_candidates(text,uuid,uuid,uuid,bytea,bytea)'::regprocedure,
        'relay_hosted.request_text_candidates(text,uuid,uuid,uuid,bytea,uuid,bigint,bigint)'::regprocedure,
        'relay_hosted.warm_text_candidates(text,uuid,uuid,uuid,bytea,bytea)'::regprocedure,
        'relay_hosted.remember_text_route(uuid,uuid,bytea,uuid)'::regprocedure,
        'relay_hosted.purge_text_route_hints()'::regprocedure,
        'relay_hosted.text_stream_window(uuid,uuid,uuid,bytea)'::regprocedure,
        'relay_hosted.claim_text_candidate(text,uuid,uuid,uuid,uuid,uuid,text,bigint,bigint,bigint,bytea,integer,integer,uuid,bigint)'::regprocedure,
        'relay_hosted.claim_proxied_text_candidate(text,uuid,uuid,uuid,uuid,uuid,text,bigint,bigint,bigint,bytea,integer,integer,uuid,bigint,bytea,integer,integer,inet)'::regprocedure,
        'relay_hosted.claim_proxied_text_candidate(text,uuid,uuid,uuid,uuid,uuid,text,bigint,bigint,bigint,bytea,integer,integer,uuid,bigint,bytea,integer,integer,inet,boolean)'::regprocedure,
        'relay_hosted.record_text_cooldown(uuid,uuid,uuid,bigint)'::regprocedure,
        'relay_hosted.record_supplier_failure(uuid,uuid,uuid,integer)'::regprocedure,
        'relay_hosted.key_text_catalog(text,uuid,bytea,boolean)'::regprocedure,
        'relay_hosted.key_http_features_allowed(text,uuid,bytea,text,jsonb)'::regprocedure,
        'relay_hosted.capture_text_terminal(uuid,uuid,uuid,text,bigint,bigint,bigint,integer,integer,bigint,jsonb)'::regprocedure,
        'relay_hosted.capture_text_terminal(uuid,uuid,uuid,text,bigint,bigint,bigint,integer,integer,bigint,jsonb,integer)'::regprocedure,
        'relay_hosted.capture_text_stream_usage(uuid,uuid,uuid,bigint,bigint,bigint,jsonb)'::regprocedure,
        'relay_hosted.record_request_diagnostic(uuid,uuid,uuid,text,smallint,bigint)'::regprocedure,
        'relay_hosted.record_conversation_sample(uuid,uuid,bytea,uuid,text,text,text,integer,integer,integer,bigint,bigint,integer)'::regprocedure,
        'relay_hosted.reconcile_text_attempt(uuid,uuid,uuid,text)'::regprocedure,
        'relay_hosted.claim_text_recovery()'::regprocedure,
        'relay_hosted.finish_text_recovery(uuid,uuid)'::regprocedure,
        'relay_hosted.defer_text_recovery(uuid,uuid)'::regprocedure,
        'relay_hosted.key_text_status(text,uuid,bytea,uuid)'::regprocedure])), verified(ok) AS (
        SELECT
        NOT has_schema_privilege('relay_hosted','CREATE') AND NOT has_database_privilege(current_database(),'CREATE')
        AND NOT EXISTS(SELECT FROM pg_proc WHERE pronamespace='relay_hosted'::regnamespace AND has_function_privilege(oid,'EXECUTE')
            AND oid NOT IN (SELECT id FROM allowed)
            AND oid NOT IN ('relay_hosted.observe_reconciliation(boolean,boolean)'::regprocedure,
                'relay_hosted.monitor_text_settlement()'::regprocedure,
                'relay_hosted.monitor_text_recovery()'::regprocedure,
                'relay_hosted.capture_target(text,integer,integer,integer,integer)'::regprocedure,
                'relay_hosted.append_capture_milestone(uuid,uuid,uuid,relay_hosted.capture_milestone,bigint)'::regprocedure))
        AND NOT EXISTS(SELECT FROM allowed WHERE NOT has_function_privilege(id,'EXECUTE'))
        AND NOT EXISTS(SELECT FROM pg_class WHERE relnamespace='relay_hosted'::regnamespace AND relkind IN ('r','v','p')
            AND (has_table_privilege(oid,'DELETE,TRUNCATE,TRIGGER') OR has_any_column_privilege(oid,'INSERT,UPDATE,REFERENCES')
            OR (relname NOT IN ('closed_installation','_sqlx_migrations') AND has_any_column_privilege(oid,'SELECT')))))
        SELECT ok, CASE WHEN ok AND $2::integer IS NOT NULL
            THEN relay_hosted.text_admission_matches($1,$2) ELSE true END FROM verified")
        .bind(limits.and_then(|l| l.per_workspace).map(|n| n as i32))
        .bind(limits.map(|l| l.wait_seconds() as i32))
        .fetch_one(pool).await.map_err(|_| "cannot verify inference role")?;
    if !ok {
        return Err("a separate restricted inference role is required");
    }
    if !matches {
        return Err("shared admission limits differ; run migrate with the same configuration");
    }
    Ok(())
}

#[cfg(feature = "storage-fixture-tests")]
#[doc(hidden)]
pub use admission::storage::Storage as FixtureDisk;

#[derive(Default)]
pub struct WorkerOptions {
    #[cfg(test)]
    pub(crate) synthetic_load: bool,
    #[cfg(feature = "storage-fixture-tests")]
    #[doc(hidden)]
    pub fixture_disk: Option<tokio::sync::watch::Receiver<FixtureDisk>>,
    pub capture: Option<CaptureLimits>,
    pub account_supply_port: Option<u16>,
    pub request_limits: crate::config::TextRequestLimits,
    pub websocket_qualification: bool,
    pub websocket_limits: crate::config::WebSocketLimits,
    pub drain: TextDrain,
}

pub use drain::TextDrain;

// See the bounded ramp and success counter in text_api_windows.
pub(crate) const API_WINDOW_MAX: u32 = 32;

pub async fn router(
    pool: PgPool,
    origin: &str,
    vault: Vault,
    outbound_policy: OutboundPolicy,
    options: WorkerOptions,
) -> Result<Router, &'static str> {
    router_with_vault(
        Arc::new(WorkerDatabase::new(pool)),
        origin,
        std::future::ready(Ok(vault)),
        outbound_policy,
        options,
    )
    .await
}

/// Validate the inference connection once, before opening the separate vault.
pub async fn router_with_vault(
    database: Arc<WorkerDatabase>,
    origin: &str,
    vault: impl Future<Output = Result<Vault, &'static str>>,
    outbound_policy: OutboundPolicy,
    options: WorkerOptions,
) -> Result<Router, &'static str> {
    let outbound_policy = outbound_policy.for_origin(origin)?;
    let account_link = options
        .account_supply_port
        .map(|port| crate::account_link::Link::worker(origin, port))
        .transpose()?;
    let local = local_origin(origin);
    if !local && options.websocket_qualification {
        return Err("WebSocket qualification requires a loopback origin");
    }
    #[cfg(feature = "storage-fixture-tests")]
    if !local && options.fixture_disk.is_some() {
        return Err("fixture disk requires a loopback origin");
    }
    options.websocket_limits.validate()?;
    options.request_limits.validate()?;
    check_worker_policy(&database.pool, origin, Some(options.request_limits)).await?;
    let vault = vault.await?;
    let capacity = admission::Capacity::for_pool(
        options.drain.clone(),
        options.request_limits,
        database.pool.options().get_max_connections() as usize,
    );
    let store = Arc::new(Store::new(
        database,
        origin.into(),
        hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new())
            .map_err(|_| "system randomness unavailable")?,
        options.capture,
        &capacity,
        options.request_limits.adaptive_output_tokens,
    ));
    let reads = ReadBudget::new(&store.db.pool, 0);
    let monitor = capacity.monitor(
        &store,
        vault.storage_root(),
        #[cfg(feature = "storage-fixture-tests")]
        options.fixture_disk,
    );
    #[cfg(test)]
    if options.synthetic_load {
        // An isolated fixture must not inherit the developer volume's
        // optional-write cutoff. Exercise the normal admission window.
        drop(monitor);
        capacity.sample_cpu(10);
    } else {
        monitor.await?;
    }
    #[cfg(not(test))]
    monitor.await?;
    let sockets = options.websocket_qualification.then(|| {
        Arc::new(SocketBudget::new(
            options.websocket_limits,
            store.db.pool.options().get_max_connections(),
            capacity.clone(),
        ))
    });
    let responses = post(generate);
    let responses = if sockets.is_some() {
        responses.get(websocket::upgrade)
    } else {
        responses
    };
    let api = Router::new()
        .merge(probes::routes(
            origin,
            Stores::Text(
                vault.clone(),
                TextProbes {
                    db: store.db.clone(),
                    sockets: sockets.clone(),
                    turns: capacity.clone(),
                    routing: store.metrics.clone(),
                },
            ),
        ))
        .route("/v1/responses", responses)
        .route(zenith_relay_worker::LINK, get(workers::upgrade))
        .route("/v1/responses/input_tokens", post(token_count::responses))
        .route("/v1/chat/completions", post(generate))
        .route("/v1/messages", post(generate))
        .route("/v1/messages/count_tokens", post(token_count::messages))
        .route("/v1/interactions", post(generate))
        .route("/v1beta/interactions", post(generate))
        .route("/v1beta/models/{action}", post(gemini_model))
        .merge(gemini_cache::routes());
    let api = if local || account_link.is_some() {
        api.route("/v1/images/models", get(images::models))
            .route("/v1/images/generations", post(images::generate))
            .route(
                "/v1/images/edits",
                post(images::edit).layer(DefaultBodyLimit::max(images::MAX_EDIT_BODY_BYTES)),
            )
    } else {
        api
    };
    Ok(api
        .route("/v1/models", get(models))
        .route("/api/hosted/v1/requests/{id}/status", get(status))
        .fallback(http::not_found)
        .method_not_allowed_fallback(http::wrong_method)
        .with_state(Arc::new(Ingress {
            workers: workers::Workers::new(capacity.clone())?,
            account_link,
            store,
            vault,
            outbound_policy,
            transports: Default::default(),
            selection: Selection::default(),
            reads,
            capacity,
            sockets,
            drain: options.drain,
        }))
        .layer(middleware::from_fn(http::response_headers)))
}

pub(crate) fn local_origin(raw: &str) -> bool {
    crate::config::parse_origin(raw).is_ok_and(|(_, local)| local)
}

fn catalog_response(payload: Option<Value>, default_ceiling: Option<u32>) -> Response {
    match payload {
        Some(Value::Array(data)) => {
            let mut list = json!({"object":"list"});
            list["data"] = Value::Array(data);
            if let Some(ceiling) = default_ceiling {
                list["adaptive_output_tokens"] = ceiling.into();
            }
            Json(list).into_response()
        }
        None => err(401, "relay_invalid_key", None),
        _ => protocol_http::read_unavailable(WireApi::Responses),
    }
}

async fn models(State(s): State<Arc<Ingress>>, h: HeaderMap) -> Response {
    let Some((kid, proof)) = bearer(&h).and_then(access::proof) else {
        return err(401, "relay_invalid_key", None);
    };
    let ceiling = s.store.sizing.as_ref().map(sizing::Forecast::ceiling);
    s.read_for(
        WireApi::Responses,
        (kid, proof.as_ref()),
        db::current_installation_query!(closed "relay_hosted.key_text_catalog($1,$4,$5,$6)"),
        |q| q.bind(s.sockets.is_some()),
        |payload| catalog_response(payload, ceiling),
    )
    .await
}

fn key_budget_exceeded(error: &sqlx::Error) -> bool {
    error.as_database_error().and_then(|e| e.code()).as_deref() == Some("RK001")
}

fn err(status: u16, code: &'static str, id: Option<Uuid>) -> Response {
    protocol_http::refusal(WireApi::Responses, status, code, id)
}
fn request_header(r: &mut Response, id: Uuid) {
    r.headers_mut().insert(
        "x-request-id",
        HeaderValue::from_str(&id.to_string()).unwrap(),
    );
}
fn bearer(h: &HeaderMap) -> Option<&str> {
    InferenceKeyHeaders::Bearer.read(h)
}

pub(crate) fn direct_claude(endpoint: &str) -> bool {
    use zenith_relay_core::providers::partner::Provider;
    Provider::hosted_route(endpoint) == Some((Provider::Claude, WireApi::Messages))
}

fn json_content_type(h: &HeaderMap) -> bool {
    browser::one(h, "content-type")
        .and_then(|value| value.split(';').next())
        .is_some_and(|kind| {
            kind.trim_matches([' ', '\t'])
                .eq_ignore_ascii_case("application/json")
        })
}
fn tag(key: &hmac::Key, domain: &[u8], bytes: &[u8]) -> hmac::Tag {
    let mut c = hmac::Context::with_key(key);
    c.update(domain);
    c.update(bytes);
    c.sign()
}

fn message_thread_tag(key: &hmac::Key, id: &str) -> hmac::Tag {
    tag(key, b"anthropic-message-thread-id-v1\0", id.as_bytes())
}

struct Key {
    id: Uuid,
    proof: digest::Digest,
    mac: hmac::Key,
    observation: Option<zenith_relay_core::gateway::hosted::HostedDialogObservation>,
}

impl Key {
    fn parse(raw: &str) -> Option<Self> {
        let (id, proof) = access::proof(raw)?;
        Some(Self {
            id,
            proof,
            mac: hmac::Key::new(hmac::HMAC_SHA256, raw.as_bytes()),
            observation: None,
        })
    }

    fn observe_dialog(&mut self, headers: &HeaderMap) {
        self.observation =
            zenith_relay_core::gateway::hosted::HostedDialogObservation::from_headers(
                headers, &self.mac,
            );
    }

    fn operation(&self, value: &str) -> hmac::Tag {
        tag(&self.mac, b"responses-operation-v1\0", value.as_bytes())
    }

    fn http_operation(&self, headers: &HeaderMap) -> Result<Option<hmac::Tag>, ()> {
        const HEADER: &str = "idempotency-key";
        match browser::one(headers, HEADER) {
            Some(value) if hosted_operation_key(value) => Ok(Some(self.operation(value))),
            None if !headers.contains_key(HEADER) => Ok(None),
            _ => Err(()),
        }
    }
}

async fn gemini_model(State(s): State<Arc<Ingress>>, req: Request) -> Response {
    if req.uri().path().ends_with(":countTokens") {
        token_count::count(s, WireApi::Gemini, req).await
    } else {
        generate(State(s), req).await
    }
}

async fn generate(State(s): State<Arc<Ingress>>, req: Request) -> Response {
    let received = tokio::time::Instant::now();
    let wire = match req.uri().path() {
        "/v1/responses" => WireApi::Responses,
        "/v1/chat/completions" => WireApi::ChatCompletions,
        "/v1/messages" => WireApi::Messages,
        "/v1/interactions" | "/v1beta/interactions" => WireApi::GeminiInteractions,
        _ => WireApi::Gemini,
    };
    let fail = |status, code, id| protocol_http::refusal(wire, status, code, id);
    let noauth = || fail(401, "relay_invalid_key", None);
    let invalid = || fail(400, "relay_invalid_request", None);
    let Some(mut key) = protocol_http::client_key(wire, req.headers()) else {
        return noauth();
    };
    let permit = match s.admit_request(&key, TurnKind::Text).await {
        Ok(permit) => permit,
        Err((status, code)) => return fail(status, code, None),
    };
    if !protocol_http::valid_version(wire, req.headers()) || !json_content_type(req.headers()) {
        return invalid();
    }
    let Ok(op) = key.http_operation(req.headers()) else {
        return invalid();
    };
    let (parts, body) = req.into_parts();
    let bytes = match s.workers.read(body).await {
        Ok(bytes) => bytes,
        Err((status, code)) => return fail(status, code, None),
    };
    let Some(bytes) = s.workers.decode(&parts.headers, bytes).await else {
        return invalid();
    };
    key.observe_dialog(&parts.headers);
    let parsed = if let Some(sizing) = &s.store.sizing {
        HostedTextRequest::parse_http_with_default(
            &parts.uri,
            &bytes,
            &key.mac,
            &parts.headers,
            |api, model, stream, effort| {
                sizing.limit(sizing::Scope::new(
                    permit.workspace(),
                    &key,
                    api,
                    model,
                    stream,
                    effort,
                ))
            },
        )
    } else {
        HostedTextRequest::parse_http(&parts.uri, &bytes, &key.mac, &parts.headers)
            .map(|text| (text, false))
    };
    let (text, applied) = match parsed {
        Ok((text, applied))
            if text.wire == wire
                && (wire != WireApi::Messages
                    || text
                        .accepts_messages_beta(browser::one(&parts.headers, "anthropic-beta"))) =>
        {
            (text, applied)
        }
        Ok(_) => return invalid(),
        Err(error) => {
            let (status, code) = error.wire_failure();
            return fail(status, code, None);
        }
    };
    // The client's operation is unchanged when the rolling forecast changes.
    // The separate dispatch commitment still authenticates the exact capped body.
    let stable = if applied && op.is_some() {
        scoped_body_tag(&key.mac, b"adaptive-http-body-v1\0", &parts.uri, &bytes)
    } else {
        http_body_tag(&key.mac, &text, &parts.uri)
    };
    drop(bytes);
    if !text.http_features().is_empty() || text.stored_interaction() {
        let check = async {
            // A vault conversion has independent feature evidence. It cannot
            // borrow a feature from an account bridge this worker cannot use.
            let accounts = s.account_link.is_some()
                || (cfg!(feature = "local-account-workspace") && local_origin(&s.store.origin));
            let _timer = s.store.metrics.feature_check.start();
            let _slot = s.store.db.slot().await;
            sqlx::query_scalar::<_, bool>(
                "SELECT relay_hosted.key_http_features_allowed($1,$2,$3,$4,$5)",
            )
            .bind(&s.store.origin)
            .bind(key.id)
            .bind(key.proof.as_ref())
            .bind(&text.model)
            .bind(json!({"wire":wire.as_str(),"features":text.http_features(),
                         "accounts":accounts,"stream":text.stream,
                         "store":text.stored_interaction(),
                         "conversion":text.supports_http_conversion()}))
            .fetch_one(&s.store.db.pool)
            .await
        };
        match tokio::time::timeout(AUTH_TIMEOUT, check).await {
            Ok(Ok(true)) => (),
            Ok(Ok(false)) => {
                // The link or model profile may disappear after acceptance.
                return repeated_turn(&s, &key, op, stable, text.stream)
                    .await
                    .map(|refusal| refusal.response(wire))
                    .unwrap_or_else(invalid);
            }
            _ => return fail(503, "relay_unavailable", None),
        }
    }
    let transport = Transport::Http(received, stable);
    let mut response = submit(&s, &key, permit, op, &text, parts.uri, transport)
        .await
        .into_http();
    if applied && response.status().is_success() {
        response
            .headers_mut()
            .insert("x-relay-output-limit", text.max_output_tokens.into());
    }
    s.workers.encode(&parts.headers, response)
}

#[derive(Clone, Copy)]
#[cfg_attr(test, derive(Default))]
struct RequestIds {
    offer: Uuid,
    request: Uuid,
    attempt: Uuid,
}

struct Continuation {
    parent: Uuid,
    stable: hmac::Tag,
}

enum Transport<'a> {
    Http(tokio::time::Instant, hmac::Tag),
    Bridge(Option<Continuation>),
    WebSocket {
        continuation: Option<Continuation>,
        connection: &'a HostedResponsesConnection,
        stable: hmac::Tag,
        features: i16,
        auto_history: bool,
    },
}

enum TurnRefusal {
    Status(u16, &'static str),
    Repeat(Repeat),
}

impl TurnRefusal {
    fn response(self, wire: WireApi) -> Response {
        let fail = |status, code, id| protocol_http::refusal(wire, status, code, id);
        match self {
            Self::Status(status, code) => fail(status, code, None),
            Self::Repeat(Repeat::InProgress(id)) => fail(409, "relay_request_in_progress", id),
            Self::Repeat(Repeat::Finished(id)) => fail(409, "relay_request_result_unavailable", id),
            Self::Repeat(Repeat::Conflict) => fail(409, "relay_idempotency_conflict", None),
            Self::Repeat(Repeat::Unavailable) => fail(503, "relay_unavailable", None),
        }
    }
}

async fn repeated_turn(
    s: &Ingress,
    key: &Key,
    op: Option<hmac::Tag>,
    stable: hmac::Tag,
    streaming: bool,
) -> Option<TurnRefusal> {
    match s
        .store
        .text_repeat(
            key.id,
            key.proof.as_ref(),
            op?.as_ref(),
            stable.as_ref(),
            streaming,
        )
        .await
    {
        Ok(repeat) => repeat.map(TurnRefusal::Repeat),
        Err(_) => Some(TurnRefusal::Repeat(Repeat::Unavailable)),
    }
}

fn http_body_tag(key: &hmac::Key, text: &HostedTextRequest, uri: &axum::http::Uri) -> hmac::Tag {
    if text.wire == WireApi::Responses {
        return tag(key, b"responses-body-v1\0", text.body());
    }
    scoped_body_tag(key, b"native-text-body-v1\0", uri, text.body())
}

fn scoped_body_tag(
    key: &hmac::Key,
    domain: &[u8],
    uri: &axum::http::Uri,
    body: &[u8],
) -> hmac::Tag {
    let mut context = hmac::Context::with_key(key);
    context.update(domain);
    context.update(uri.path_and_query().unwrap().as_str().as_bytes());
    context.update(b"\0");
    context.update(body);
    context.sign()
}

async fn reserve_turn(
    s: &Ingress,
    request: &TextReservation<'_>,
    parent: Option<Uuid>,
    features: Option<i16>,
    auto_history: bool,
    gemini_resume: Option<[u8; 32]>,
) -> Result<Reservation, TurnRefusal> {
    use ReservationOutcome as R;
    use TurnRefusal::Status;
    let text = request.text;
    let reservation_timer = s.store.metrics.reservation.start();
    let reserved = if text.gemini_cache().is_some() || gemini_resume.is_some() {
        let cache = match text.gemini_cache() {
            Some(name) => {
                Some(gemini_cache::resource_id(name).ok_or(Status(400, "relay_invalid_request"))?)
            }
            None => None,
        };
        s.store.reserve_gemini(request, cache, gemini_resume).await
    } else if let Some(thread) = text.message_thread() {
        let previous = thread
            .previous()
            .map(|id| message_thread_tag(&request.key.mac, id));
        s.store.reserve_message_thread(request, previous).await
    } else {
        s.store.reserve_text(request, parent, features).await
    };
    drop(reservation_timer);
    let outcome = match reserved {
        Ok(outcome) => outcome,
        Err(e) if key_budget_exceeded(&e) => return Err(Status(402, "relay_key_budget_exceeded")),
        Err(_) => {
            s.capacity.refused(admission::Refusal::Database);
            return Err(Status(503, "relay_unavailable"));
        }
    };
    Err(match outcome {
        R::New(grant) => return Ok(grant),
        R::Denied => Status(401, "relay_invalid_key"),
        R::Unoffered => Status(403, "relay_model_unavailable"),
        R::Continuation => Status(400, PREVIOUS_RESPONSE_NOT_FOUND),
        R::GeminiContinuation if text.stored_interaction() => {
            Status(409, "response_continuation_unavailable")
        }
        R::GeminiContinuation => Status(400, GEMINI_CONTINUATION_UNAVAILABLE),
        R::ThreadNotFound => Status(404, "thread_not_found"),
        R::ThreadUnsupportedRequest => Status(400, "thread_unsupported_request"),
        R::ThreadFingerprintMismatch => Status(400, "thread_fingerprint_mismatch"),
        R::ThreadContinueInFlight => Status(400, "thread_continue_in_flight"),
        R::ThreadAlreadyContinued => Status(400, "thread_already_continued"),
        R::CacheUnavailable => Status(400, "relay_cache_unavailable"),
        R::WebsocketUnavailable => Status(403, "relay_websocket_unavailable"),
        R::InsufficientFunds => Status(402, "relay_insufficient_balance"),
        R::FundsHeld => Status(402, "relay_balance_reserved"),
        R::Capacity => {
            s.capacity.refused(admission::Refusal::Holds);
            Status(429, "relay_capacity")
        }
        // The same append-only event can resolve to a different plan after a reconnect.
        R::Repeat(Repeat::Conflict) if auto_history => repeated_turn(
            s,
            request.key,
            request.operation.copied(),
            *request.stable,
            true,
        )
        .await
        .unwrap_or(TurnRefusal::Repeat(Repeat::Conflict)),
        R::Repeat(repeat) => TurnRefusal::Repeat(repeat),
        R::Unavailable => Status(503, "relay_unavailable"),
    })
}

async fn submit(
    s: &Ingress,
    key: &Key,
    mut permit: admission::Permit,
    op: Option<hmac::Tag>,
    text: &HostedTextRequest,
    uri: axum::http::Uri,
    transport: Transport<'_>,
) -> stream::Reply {
    let wire = text.wire;
    let fail = |status, code, id| protocol_http::refusal(wire, status, code, id);
    let unavailable = || fail(503, "relay_unavailable", None);
    let stable = match &transport {
        Transport::Http(_, stable) | Transport::WebSocket { stable, .. } => *stable,
        Transport::Bridge(Some(parent)) => parent.stable,
        _ => http_body_tag(&key.mac, text, &uri),
    };
    let gemini = text.gemini_continuation();
    let gemini_resume = gemini.and_then(HostedGeminiContinuation::resume_key);
    let (downstream, cache_affinity, http_received) = match transport {
        Transport::Http(received, _) => (
            stream::Downstream::Http(wire),
            text.cache_routing_key(),
            Some(received),
        ),
        _ => (stream::Downstream::WebSocket, None, None),
    };
    let (parent, socket, features, auto_history) = match transport {
        Transport::WebSocket {
            continuation,
            connection,
            features,
            auto_history,
            ..
        } => (continuation, Some(connection), Some(features), auto_history),
        Transport::Bridge(parent) => (parent, None, None, false),
        Transport::Http(..) => (None, None, None, false),
    };
    let binding = text.body_binding();
    let seal = binding.commitment(&s.store.sealing);
    let reservation = TextReservation {
        key,
        operation: op.as_ref(),
        stable: &stable,
        seal: &seal,
        text,
    };
    // Reserve local queue capacity before creating a financial hold. A
    // rejected, duplicate or cancelled SQL reservation drops this ticket.
    let retained_bytes = text.body().len().max(text.input_bytes);
    permit.observe_input(retained_bytes);
    let comparable = (parent.is_none()
        && gemini.is_none()
        && text.gemini_cache().is_none()
        && text.message_thread().is_none()
        && features.is_none())
    .then_some((wire.as_str(), text.model.as_str(), text.stream));
    let queue = &s.store.dispatch_queue;
    let pending = match queue.prepare(permit.workspace(), retained_bytes, comparable) {
        Ok(pending) => pending,
        Err(reason) => {
            s.capacity.refused(reason);
            return match reason {
                admission::Refusal::Registration => unavailable(),
                _ => fail(429, "relay_capacity", None),
            }
            .into();
        }
    };
    let grant = match reserve_turn(
        s,
        &reservation,
        parent.as_ref().map(|turn| turn.parent),
        features,
        auto_history,
        gemini_resume,
    )
    .await
    {
        Ok(grant) => grant,
        Err(refusal) => return refusal.response(wire).into(),
    };
    let ids = grant.ids;
    let started = Instant::now();
    let result = tokio::time::timeout(
        Duration::from_secs(60),
        routing::dispatch(
            s,
            &mut permit,
            pending,
            Admission {
                http_received,
                rid: ids.request,
                aid: ids.attempt,
                space: grant.space,
                kid: key.id,
                epoch: grant.epoch,
                held: grant.held,
                tariff: grant.tariff,
                binding,
                observation: key
                    .observation
                    .as_ref()
                    .and_then(|id| id.tag(&grant.space.to_string(), &key.id.to_string())),
                bridge_replay: socket.is_none() && parent.is_some(),
                gemini_cache: grant.upstream_cache,
                gemini_resume: gemini_resume.is_some(),
                cache_affinity,
            },
            text,
            uri,
            socket,
        ),
    )
    .await
    .map_err(|_| Observation::ExecutionDeadline)
    .and_then(|result| result.map_err(|error| Observation::Execution(error, text.stream)));
    let output = match result {
        Ok(output) => output,
        Err(stop) => {
            return interrupted_turn(&s.store, ids, text, seal, stop)
                .await
                .into();
        }
    };
    s.store
        .milestone(ids.request, ids.attempt, Milestone::UpstreamResponse);
    match output {
        Output::Json(reply, affinity) => {
            finish_json(
                &s.store,
                ids,
                &reservation,
                permit,
                started,
                *reply,
                affinity,
            )
            .await
        }
        Output::Stream(running) => {
            let thread_key = text.message_thread().map(|_| key.mac.clone());
            stream::respond(
                s.store.clone(),
                ids,
                running,
                permit,
                started,
                downstream,
                stream::Continuations {
                    thread_key,
                    gemini,
                    sample: http_received.and_then(|_| s.store.sample(grant.space, key, text)),
                },
            )
        }
    }
}

async fn interrupted_turn(
    store: &Store,
    ids: RequestIds,
    text: &HostedTextRequest,
    seal: hmac::Tag,
    stop: Observation,
) -> Response {
    let fail = |status, code| protocol_http::refusal(text.wire, status, code, Some(ids.request));
    store.milestone(ids.request, ids.attempt, Milestone::RequestInterrupted);
    store.diagnostics.record(ids, stop);
    if let Observation::Execution(error, _) = stop {
        store.record_route_error(ids, error).await;
        if let HostedExecutionError::MessageThreadRejected { status, code } = error {
            return if store.reject_message_thread(ids, seal, code).await {
                fail(status, code)
            } else {
                fail(503, "relay_outcome_pending")
            };
        }
    }
    // A timeout cannot release a committed claim, even if its acknowledgement was lost.
    if !matches!(
        store
            .reconcile(ids, ReconcileAction::ReleaseIfUnclaimed)
            .await,
        Ok(Reconciliation::Released)
    ) {
        return protocol_http::refusal_with_issue(
            text.wire,
            503,
            "relay_outcome_pending",
            Some(ids.request),
            stop.service_issue(),
        );
    }
    match stop {
        Observation::Execution(HostedExecutionError::GeminiContinuationUnavailable, _)
            if !text.stored_interaction() =>
        {
            fail(400, GEMINI_CONTINUATION_UNAVAILABLE)
        }
        Observation::Execution(
            HostedExecutionError::GeminiContinuationUnavailable
            | HostedExecutionError::ResponseContinuationUnavailable,
            _,
        ) => fail(409, "response_continuation_unavailable"),
        _ => fail(503, "relay_not_dispatched"),
    }
}

async fn finish_json(
    store: &Arc<Store>,
    ids: RequestIds,
    request: &TextReservation<'_>,
    permit: admission::Permit,
    started: Instant,
    reply: HostedTextReply,
    affinity: Option<cache_affinity::Hint>,
) -> stream::Reply {
    let text = request.text;
    let wire = text.wire;
    let (kind, usage) = (reply.kind, reply.usage);
    let message_thread = text
        .message_thread()
        .and_then(|_| reply.message_thread_id(&text.model))
        .map(|id| message_thread_tag(&request.key.mac, id));
    let terminal = TerminalBinding::for_reply(
        message_thread,
        text.gemini_continuation()
            .zip(reply.gemini_continuation_token(wire)),
        affinity,
        reply.conversion_commit,
    );
    // Once the provider's terminal response is known, saving it no longer
    // depends on the client. Retain admission until the bounded DB work ends.
    let store = store.clone();
    let sample = store.sample(permit.workspace(), request.key, text);
    let accounting = tokio::spawn(async move {
        let _permit = permit;
        store
            .apply_terminal(
                ids,
                started,
                None,
                store::Terminal {
                    kind,
                    usage,
                    binding: terminal,
                    sample,
                },
            )
            .await
    })
    .await
    .unwrap_or(Reconciliation::Unconfirmed);
    if !accounting.permits_terminal() {
        return protocol_http::refusal(wire, 503, "relay_outcome_pending", Some(ids.request))
            .into();
    }
    let mut response = Json(reply.body).into_response();
    protocol_http::set_request_id(wire, &mut response, ids.request);
    response.into()
}

async fn status(State(s): State<Arc<Ingress>>, Path(id): Path<String>, h: HeaderMap) -> Response {
    let Some((kid, proof)) = bearer(&h).and_then(access::proof) else {
        return err(401, "relay_invalid_key", None);
    };
    let not_found = || err(404, "not_found", None);
    let Ok(id) = Uuid::parse_str(&id) else {
        return not_found();
    };
    s.read_for(
        WireApi::Responses,
        (kid, proof.as_ref()),
        db::current_installation_query!(closed "relay_hosted.key_text_status($1,$4,$5,$6)"),
        |q| q.bind(id),
        |v| v.map_or_else(not_found, http::success),
    )
    .await
}

#[cfg(test)]
mod outbound_tests;
#[cfg(test)]
mod tests;
