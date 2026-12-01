//! Separate, qualification-only ingress. Never mount the Desktop/LAN gateway as a fallback.
mod admission;
mod cache_affinity;
mod capture;
mod diagnostics;
mod dispatch_queue;
mod drain;
mod gemini_cache;
pub(crate) mod images;
mod protocol_http;
mod routing;
mod store;
mod stream;
mod token_count;
mod websocket;

pub(crate) use admission::SocketBudget;
pub use store::reconcile_due;

use crate::{
    access,
    auth::browser,
    config::CaptureLimits,
    db,
    http::{self, ReadBudget, ReadError},
    outbound::{OutboundPolicy, TextRoute},
    probes::{self, Stores},
    vault::{Purpose, Vault},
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
use store::{Store, TerminalBinding, TextReservation};
use tokio::sync::Semaphore;
use uuid::Uuid;
use zenith_relay_core::{
    ProviderSource, WireApi,
    gateway::hosted::{
        HOSTED_TEXT_BODY_BYTES, HostedBodyBinding, HostedExecutionError, HostedGeminiContinuation,
        HostedRequestError, HostedResponsesConnection, HostedTextRequest, HostedTextRuntime,
        hosted_operation_key,
    },
};

const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const PREVIOUS_RESPONSE_NOT_FOUND: &str = "previous_response_not_found";
const GEMINI_CONTINUATION_UNAVAILABLE: &str = "relay_continuation_unavailable";
const INVALID_BODY: (u16, &str) = HostedRequestError::Invalid.wire_failure();
const BODY_TOO_LARGE: (u16, &str) = HostedRequestError::TooLarge.wire_failure();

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
    store: Arc<Store>,
    vault: Vault,
    outbound_policy: OutboundPolicy,
    runtimes: tokio::sync::Mutex<HashMap<Uuid, Arc<HostedTextRuntime>>>,
    selection: Selection,
    authenticating: Semaphore,
    reads: ReadBudget,
    capacity: admission::Capacity,
    images: Arc<Semaphore>,
    counting: Semaphore,
    sockets: Option<Arc<SocketBudget>>,
    drain: TextDrain,
}

impl Ingress {
    async fn workspace(&self, key: &Key) -> Result<Uuid, (u16, &'static str)> {
        let _permit = self
            .authenticating
            .try_acquire()
            .map_err(|_| (429, "relay_capacity"))?;
        self.lookup_workspace(key).await
    }

    async fn lookup_workspace(&self, key: &Key) -> Result<Uuid, (u16, &'static str)> {
        match tokio::time::timeout(
            AUTH_TIMEOUT,
            db::inference_workspace(
                &self.store.pool,
                &self.store.origin,
                key.id,
                key.proof.as_ref(),
            ),
        )
        .await
        {
            Ok(Ok(Some(workspace))) => Ok(workspace),
            Ok(Ok(None)) => Err((401, "relay_invalid_key")),
            _ => Err((503, "relay_unavailable")),
        }
    }

    async fn admit_request(&self, key: &Key) -> Result<admission::Permit, (u16, &'static str)> {
        let workspace = self.workspace(key).await?;
        self.capacity
            .try_enter(workspace)
            .ok_or((429, "relay_capacity"))
    }

    async fn read(&self, read: impl Future<Output = Response>) -> Response {
        self.read_for(WireApi::Responses, read).await
    }

    async fn read_catalog(
        &self,
        query: impl Future<Output = Result<Option<Value>, sqlx::Error>>,
    ) -> Response {
        self.read(async {
            match query.await {
                Ok(Some(Value::Array(data))) => {
                    Json(json!({"object":"list","data":data})).into_response()
                }
                Ok(None) => err(401, "relay_invalid_key", None),
                _ => protocol_http::read_unavailable(WireApi::Responses),
            }
        })
        .await
    }

    async fn read_for(&self, wire: WireApi, read: impl Future<Output = Response>) -> Response {
        let unavailable = || protocol_http::read_unavailable(wire);
        match self
            .reads
            .run(async {
                if db::closed_setup(&self.store.pool, &self.store.origin)
                    .await
                    .is_err()
                {
                    return unavailable();
                }
                read.await
            })
            .await
        {
            Ok(response) => response,
            Err(ReadError::Busy) => protocol_http::read_busy(wire),
            Err(ReadError::TimedOut) => unavailable(),
        }
    }
}

pub async fn check_worker(pool: &PgPool, origin: &str) -> Result<(), &'static str> {
    db::closed_setup(pool, origin).await?;
    let ok:bool=sqlx::query_scalar("WITH allowed(id) AS (SELECT unnest(ARRAY[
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
        'relay_hosted.key_text_count_route(text,uuid,bytea,text,text,integer,uuid,bigint)'::regprocedure,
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
        'relay_hosted.text_stream_window(uuid,uuid,uuid,bytea)'::regprocedure,
        'relay_hosted.claim_text_candidate(text,uuid,uuid,uuid,uuid,uuid,text,bigint,bigint,bigint,bytea,integer,integer,uuid,bigint)'::regprocedure,
        'relay_hosted.record_text_cooldown(uuid,uuid,uuid,bigint)'::regprocedure,
        'relay_hosted.key_text_catalog(text,uuid,bytea,boolean)'::regprocedure,
        'relay_hosted.capture_text_terminal(uuid,uuid,uuid,text,bigint,bigint,bigint,integer,integer,bigint,jsonb)'::regprocedure,
        'relay_hosted.capture_text_terminal(uuid,uuid,uuid,text,bigint,bigint,bigint,integer,integer,bigint,jsonb,integer)'::regprocedure,
        'relay_hosted.capture_text_stream_usage(uuid,uuid,uuid,bigint,bigint,bigint,jsonb)'::regprocedure,
        'relay_hosted.record_request_diagnostic(uuid,uuid,uuid,text,smallint,bigint)'::regprocedure,
        'relay_hosted.reconcile_text_attempt(uuid,uuid,uuid,text)'::regprocedure,
        'relay_hosted.due_text()'::regprocedure, 'relay_hosted.key_text_status(text,uuid,bytea,uuid)'::regprocedure]))
        SELECT
        NOT has_schema_privilege('relay_hosted','CREATE') AND NOT has_database_privilege(current_database(),'CREATE')
        AND NOT EXISTS(SELECT FROM pg_proc WHERE pronamespace='relay_hosted'::regnamespace AND has_function_privilege(oid,'EXECUTE')
            AND oid NOT IN (SELECT id FROM allowed)
            AND oid NOT IN ('relay_hosted.observe_reconciliation(boolean,boolean)'::regprocedure,
                'relay_hosted.monitor_text_settlement()'::regprocedure,
                'relay_hosted.capture_target(text,integer,integer,integer,integer)'::regprocedure,
                'relay_hosted.append_capture_milestone(uuid,uuid,uuid,relay_hosted.capture_milestone,bigint)'::regprocedure))
        AND NOT EXISTS(SELECT FROM allowed WHERE NOT has_function_privilege(id,'EXECUTE'))
        AND NOT EXISTS(SELECT FROM pg_class WHERE relnamespace='relay_hosted'::regnamespace AND relkind IN ('r','v')
            AND (has_table_privilege(oid,'DELETE,TRUNCATE,TRIGGER') OR has_any_column_privilege(oid,'INSERT,UPDATE,REFERENCES')
            OR (relname NOT IN ('closed_installation','_sqlx_migrations') AND has_any_column_privilege(oid,'SELECT'))))")
        .fetch_one(pool).await.map_err(|_|"cannot verify inference role")?;
    if ok {
        Ok(())
    } else {
        Err("a separate restricted inference role is required")
    }
}

#[derive(Default)]
pub struct WorkerOptions {
    pub capture: Option<CaptureLimits>,
    pub websocket_qualification: bool,
    pub websocket_limits: crate::config::WebSocketLimits,
    pub drain: TextDrain,
}

pub use drain::TextDrain;

pub async fn router(
    pool: PgPool,
    origin: &str,
    vault: Vault,
    outbound_policy: OutboundPolicy,
    options: WorkerOptions,
) -> Result<Router, &'static str> {
    options.websocket_limits.validate()?;
    check_worker(&pool, origin).await?;
    if !local_origin(origin) {
        return Err("serve-text requires a loopback qualification origin");
    }
    let store = Arc::new(Store::new(
        pool,
        origin.into(),
        hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new())
            .map_err(|_| "system randomness unavailable")?,
        options.capture,
    ));
    let reads = ReadBudget::new(&store.pool, 0);
    let capacity = admission::Capacity::requests(options.drain.clone());
    let sockets = options.websocket_qualification.then(|| {
        Arc::new(SocketBudget::new(
            options.websocket_limits,
            capacity.clone(),
            store.pool.options().get_max_connections(),
        ))
    });
    let responses = post(generate);
    let responses = if sockets.is_some() {
        responses.get(websocket::upgrade)
    } else {
        responses
    };
    Ok(Router::new()
        .merge(probes::routes(
            origin,
            Stores::Text(store.pool.clone(), vault.clone(), sockets.clone()),
        ))
        .route("/v1/responses", responses)
        .route("/v1/responses/input_tokens", post(token_count::responses))
        .route("/v1/messages", post(generate))
        .route("/v1/messages/count_tokens", post(token_count::messages))
        .route("/v1beta/models/{action}", post(gemini_model))
        .merge(gemini_cache::routes())
        .route("/v1/images/models", get(images::models))
        .route("/v1/images/generations", post(images::generate))
        .route(
            "/v1/images/edits",
            post(images::edit).layer(DefaultBodyLimit::max(images::MAX_EDIT_BODY_BYTES)),
        )
        .route("/v1/models", get(models))
        .route("/api/hosted/v1/requests/{id}/status", get(status))
        .fallback(http::not_found)
        .method_not_allowed_fallback(http::wrong_method)
        .with_state(Arc::new(Ingress {
            store,
            vault,
            outbound_policy,
            runtimes: Default::default(),
            selection: Selection::default(),
            authenticating: Semaphore::new(admission::MAX_LOCAL_REQUESTS),
            reads,
            capacity,
            images: Arc::new(Semaphore::new(images::MAX_LOCAL_IMAGES)),
            counting: Semaphore::new(token_count::MAX_LOCAL_COUNTS),
            sockets,
            drain: options.drain,
        }))
        .layer(middleware::from_fn(http::response_headers)))
}

pub(crate) fn local_origin(raw: &str) -> bool {
    url::Url::parse(raw).is_ok_and(|u| match u.host() {
        Some(url::Host::Domain("localhost")) => true,
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    })
}

pub(crate) async fn source(
    vault: &Vault,
    id: Uuid,
    revision: i64,
    proxy: Option<i64>,
    model: Option<&str>,
    route: &TextRoute<'_>,
) -> Result<(ProviderSource, reqwest::Client), &'static str> {
    let endpoint = route.endpoint();
    vault
        .check_saved_route(id, endpoint, route.uses_proxy())
        .await
        .map_err(|_| "source differs from the saved route")?;
    let raw = vault
        .read(id, Purpose::Provider, revision)
        .await
        .map_err(|_| "qualified credential unavailable")?;
    let key = std::str::from_utf8(&raw)
        .ok()
        .filter(|t| (1..=1024).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_graphic()))
        .ok_or("invalid source credential")?;
    let proxy_url = if let Some(revision) = proxy {
        let raw = vault
            .read(id, Purpose::Proxy, revision)
            .await
            .map_err(|_| "qualified proxy unavailable")?;
        Some(
            std::str::from_utf8(&raw)
                .map_err(|_| "invalid proxy")?
                .to_owned(),
        )
    } else {
        None
    };
    let client = route.client(proxy_url.as_deref())?;
    let source = ProviderSource {
        id: id.to_string(),
        name: model.unwrap_or(endpoint).into(),
        base_url: endpoint.into(),
        api_key: key.into(),
        wire_api: route.wire_api(),
        models: model.into_iter().map(str::to_owned).collect(),
        proxy_url,
    };
    Ok((source, client))
}
async fn models(State(s): State<Arc<Ingress>>, h: HeaderMap) -> Response {
    let Some((kid, proof)) = bearer(&h).and_then(access::proof) else {
        return err(401, "relay_invalid_key", None);
    };
    s.read_catalog(async {
        sqlx::query_scalar("SELECT relay_hosted.key_text_catalog($1,$2,$3,$4)")
            .bind(&s.store.origin)
            .bind(kid)
            .bind(proof.as_ref())
            .bind(s.sockets.is_some())
            .fetch_one(&s.store.pool)
            .await
    })
    .await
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
    let (scheme, token) = browser::one(h, "authorization")?.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim_start_matches(' '))
        .filter(|token| !token.is_empty())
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
}

impl Key {
    fn parse(raw: &str) -> Option<Self> {
        let (id, proof) = access::proof(raw)?;
        Some(Self {
            id,
            proof,
            mac: hmac::Key::new(hmac::HMAC_SHA256, raw.as_bytes()),
        })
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
    let wire = match req.uri().path() {
        "/v1/responses" => WireApi::Responses,
        "/v1/messages" => WireApi::Messages,
        _ => WireApi::Gemini,
    };
    let fail = |status, code, id| protocol_http::refusal(wire, status, code, id);
    let noauth = || fail(401, "relay_invalid_key", None);
    let invalid = || fail(400, "relay_invalid_request", None);
    let Some(key) = protocol_http::credential(wire, req.headers()).and_then(Key::parse) else {
        return noauth();
    };
    let permit = match s.admit_request(&key).await {
        Ok(permit) => permit,
        Err((status, code)) => return fail(status, code, None),
    };
    if !protocol_http::valid_version(wire, req.headers()) || !json_content_type(req.headers()) {
        return invalid();
    }
    let messages_beta = wire == WireApi::Messages && req.headers().contains_key("anthropic-beta");
    let Ok(op) = key.http_operation(req.headers()) else {
        return invalid();
    };
    let (parts, body) = req.into_parts();
    let bytes = match read_request_body(body, HOSTED_TEXT_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err((status, code)) => return fail(status, code, None),
    };
    let text = match HostedTextRequest::parse_for_key(&parts.uri, &bytes, &key.mac) {
        Ok(text) if text.wire == wire && text.message_thread().is_some() == messages_beta => text,
        Ok(_) => return invalid(),
        Err(error) => {
            let (status, code) = error.wire_failure();
            return fail(status, code, None);
        }
    };
    drop(bytes);
    submit(&s, &key, permit, op, &text, parts.uri, Transport::Http)
        .await
        .into_http()
}

struct Continuation {
    parent: Uuid,
    stable: hmac::Tag,
}

enum Transport<'a> {
    Http,
    Bridge(Option<Continuation>),
    WebSocket {
        continuation: Option<Continuation>,
        connection: &'a HostedResponsesConnection,
        stable: hmac::Tag,
        features: i16,
        auto_history: bool,
    },
}

async fn repeated_turn(
    s: &Ingress,
    key: &Key,
    op: Option<hmac::Tag>,
    stable: hmac::Tag,
    wire: WireApi,
    streaming: bool,
) -> Option<Response> {
    let fail = |status, code, id| protocol_http::refusal(wire, status, code, id);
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
        Ok(Some((state, id))) => Some(match state.as_str() {
            "in_progress" => fail(409, "relay_request_in_progress", id),
            "finished" => fail(409, "relay_request_result_unavailable", id),
            "conflict" => fail(409, "relay_idempotency_conflict", None),
            _ => fail(503, "relay_unavailable", None),
        }),
        Ok(None) => None,
        Err(_) => Some(fail(503, "relay_unavailable", None)),
    }
}

async fn submit(
    s: &Ingress,
    key: &Key,
    permit: admission::Permit,
    op: Option<hmac::Tag>,
    text: &HostedTextRequest,
    uri: axum::http::Uri,
    transport: Transport<'_>,
) -> stream::Reply {
    let wire = text.wire;
    let fail = |status, code, id| protocol_http::refusal(wire, status, code, id);
    let unavailable = || fail(503, "relay_unavailable", None);
    let stable = match &transport {
        Transport::WebSocket { stable, .. } => *stable,
        Transport::Bridge(Some(parent)) => parent.stable,
        _ if wire == WireApi::Responses => tag(&key.mac, b"responses-body-v1\0", text.body()),
        _ => {
            let mut context = hmac::Context::with_key(&key.mac);
            context.update(b"native-text-body-v1\0");
            context.update(uri.path_and_query().unwrap().as_str().as_bytes());
            context.update(b"\0");
            context.update(text.body());
            context.sign()
        }
    };
    let gemini = text.gemini_continuation();
    let gemini_resume = gemini.and_then(HostedGeminiContinuation::resume_key);
    let (downstream, cache_affinity) = match transport {
        Transport::Http => (
            stream::Downstream::Http(wire),
            text.responses_cache_routing_key(),
        ),
        _ => (stream::Downstream::WebSocket, None),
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
        Transport::Http => (None, None, None, false),
    };
    let binding = HostedBodyBinding::from_bytes(text.body());
    let seal = binding.commitment(&s.store.sealing);
    let reservation = TextReservation {
        key,
        operation: op.as_ref(),
        stable: &stable,
        seal: &seal,
        text,
    };
    let (reserved, upstream_cache) = if text.gemini_cache().is_some() || gemini_resume.is_some() {
        let cache = match text.gemini_cache() {
            Some(name) => match gemini_cache::resource_id(name) {
                Some(cache) => Some(cache),
                None => return fail(400, "relay_invalid_request", None).into(),
            },
            None => None,
        };
        match s
            .store
            .reserve_gemini(&reservation, cache, gemini_resume)
            .await
        {
            Ok((reserved, upstream_cache)) => (Ok(reserved), upstream_cache),
            Err(error) => (Err(error), None),
        }
    } else if let Some(thread) = text.message_thread() {
        let previous = thread.previous().map(|id| message_thread_tag(&key.mac, id));
        (
            s.store.reserve_message_thread(&reservation, previous).await,
            None,
        )
    } else {
        let reserved = s
            .store
            .reserve_text(&reservation, parent.map(|turn| turn.parent), features)
            .await;
        (reserved, None)
    };
    let (rid, aid, space, epoch, held, offer, tariff) = match reserved {
        Ok((k, Some(r), Some(a), Some(w), Some(e), Some(h), Some(o), Some(t))) if k == "new" => {
            (r, a, w, e, h, o, t)
        }
        Ok((k, id, _, _, _, _, _, _)) => {
            return match k.as_str() {
                "denied" => fail(401, "relay_invalid_key", None),
                "unoffered" => fail(403, "relay_model_unavailable", None),
                "continuation" => fail(400, PREVIOUS_RESPONSE_NOT_FOUND, None),
                "gemini_continuation" => fail(400, GEMINI_CONTINUATION_UNAVAILABLE, None),
                "thread_not_found" => fail(404, "thread_not_found", None),
                "thread_unsupported_request" => fail(400, "thread_unsupported_request", None),
                "thread_fingerprint_mismatch" => fail(400, "thread_fingerprint_mismatch", None),
                "thread_continue_in_flight" => fail(400, "thread_continue_in_flight", None),
                "thread_already_continued" => fail(400, "thread_already_continued", None),
                "cache_unavailable" => fail(400, "relay_cache_unavailable", None),
                "websocket_unavailable" => fail(403, "relay_websocket_unavailable", None),
                "funds" => fail(402, "relay_insufficient_balance", None),
                "capacity" => fail(429, "relay_capacity", None),
                // The same append-only event can resolve to a different plan
                // after the parent advances or the client reconnects.
                "conflict" if auto_history => repeated_turn(s, key, op, stable, wire, true)
                    .await
                    .unwrap_or_else(|| fail(409, "relay_idempotency_conflict", None)),
                "conflict" => fail(409, "relay_idempotency_conflict", None),
                "in_progress" => fail(409, "relay_request_in_progress", id),
                "finished" => fail(409, "relay_request_result_unavailable", id),
                _ => unavailable(),
            }
            .into();
        }
        Err(_) => return unavailable().into(),
    };
    let started = Instant::now();
    let result = tokio::time::timeout(
        Duration::from_secs(60),
        routing::dispatch(
            s,
            Admission {
                rid,
                aid,
                space,
                kid: key.id,
                epoch,
                held,
                tariff,
                binding,
                gemini_cache: upstream_cache,
                gemini_resume: gemini_resume.is_some(),
                cache_affinity,
            },
            text,
            uri,
            socket,
        ),
    )
    .await;
    let ids = (offer, rid, aid);
    let (reply, affinity) = match result {
        Ok(Ok(Output::Json(v, affinity))) => {
            s.store.milestone(rid, aid, Milestone::UpstreamResponse);
            (*v, affinity)
        }
        Ok(Ok(Output::Stream(running))) => {
            s.store.milestone(rid, aid, Milestone::UpstreamResponse);
            let thread_key = text.message_thread().map(|_| key.mac.clone());
            return stream::respond(
                s.store.clone(),
                ids,
                running,
                permit,
                started,
                downstream,
                stream::Continuations { thread_key, gemini },
            );
        }
        other => {
            s.store.milestone(rid, aid, Milestone::RequestInterrupted);
            match other {
                Ok(Err(error)) => {
                    s.store
                        .diagnostics
                        .record(ids, Observation::Execution(error, text.stream));
                    if let HostedExecutionError::Cooldown(delay_ms) = error {
                        let _ = s.store.cooldown(offer, rid, aid, delay_ms).await;
                    }
                    if let HostedExecutionError::MessageThreadRejected { status, code } = error {
                        return if s.store.reject_message_thread(ids, seal, code).await {
                            fail(status, code, Some(rid))
                        } else {
                            fail(503, "relay_outcome_pending", Some(rid))
                        }
                        .into();
                    }
                }
                Err(_) => s
                    .store
                    .diagnostics
                    .record(ids, Observation::ExecutionDeadline),
                Ok(Ok(_)) => unreachable!(),
            }
            // If a permit committed, this cannot release even on a timeout or dropped acknowledgement.
            return match s
                .store
                .reconcile(offer, rid, aid, "not_sent")
                .await
                .as_deref()
            {
                Ok("released")
                    if matches!(
                        other,
                        Ok(Err(HostedExecutionError::GeminiContinuationUnavailable))
                    ) =>
                {
                    fail(400, GEMINI_CONTINUATION_UNAVAILABLE, Some(rid))
                }
                Ok("released") => fail(503, "relay_not_dispatched", Some(rid)),
                _ => fail(503, "relay_outcome_pending", Some(rid)),
            }
            .into();
        }
    };
    let store = s.store.clone();
    let (outcome, usage) = (reply.kind.as_str(), reply.usage);
    let message_thread = text
        .message_thread()
        .and_then(|_| reply.message_thread_id(&text.model))
        .map(|id| message_thread_tag(&key.mac, id));
    let terminal = TerminalBinding::for_reply(
        message_thread,
        gemini.zip(reply.gemini_continuation_token()),
        affinity,
    );
    // Once the provider's terminal response is known, saving it no longer
    // depends on the client. Retain admission until the bounded DB work ends.
    let applied = tokio::spawn(async move {
        let _permit = permit;
        store
            .apply_terminal(ids, outcome, usage, started, None, terminal)
            .await
    })
    .await
    .unwrap_or(false);
    if !applied {
        return fail(503, "relay_outcome_pending", Some(rid)).into();
    }
    let mut response = Json(reply.body).into_response();
    protocol_http::set_request_id(wire, &mut response, rid);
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
    s.read(async {
        match sqlx::query_scalar::<_, Option<Value>>(
            "SELECT relay_hosted.key_text_status($1,$2,$3,$4)",
        )
        .bind(&s.store.origin)
        .bind(kid)
        .bind(proof.as_ref())
        .bind(id)
        .fetch_one(&s.store.pool)
        .await
        {
            Ok(Some(v)) => http::success(v),
            Ok(None) => not_found(),
            Err(_) => protocol_http::read_unavailable(WireApi::Responses),
        }
    })
    .await
}

#[cfg(test)]
mod outbound_tests;
#[cfg(test)]
mod tests;
