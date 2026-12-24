use super::{
    BODY_TOO_LARGE, INVALID_BODY, Ingress, RequestIds, SourceBinding, json_content_type,
    protocol_http, read_request_body, request_header, store::ReconcileAction,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, Method, Uri},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{future::Future, sync::Arc, time::Duration};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::time::timeout;
use uuid::Uuid;
use zenith_relay_core::{
    ProviderSource, WireApi, collect_limited,
    gateway::hosted::{
        HOSTED_TEXT_BODY_BYTES, HostedBodyBinding, hosted_gemini_cache_input,
        hosted_gemini_cache_name,
    },
    source_api_key_header,
};

const COLLECTION: &str = "/v1beta/cachedContents";
const MAX_TTL: i64 = 3600;
const DB_DEADLINE: Duration = Duration::from_secs(5);

pub(super) fn routes() -> Router<Arc<Ingress>> {
    Router::new()
        .route(COLLECTION, get(list).post(create))
        .route(
            "/v1beta/cachedContents/{id}",
            get(show).patch(change).delete(change),
        )
}

fn refusal(status: u16, code: &'static str, id: Option<Uuid>) -> Response {
    protocol_http::refusal(WireApi::Gemini, status, code, id)
}

fn invalid() -> Response {
    refusal(400, "relay_invalid_request", None)
}

fn unavailable() -> Response {
    refusal(503, "relay_unavailable", None)
}

fn missing() -> Response {
    refusal(404, "relay_cache_not_found", None)
}

fn uuid(raw: &str) -> Option<Uuid> {
    let id = Uuid::try_parse(raw).ok()?;
    (id.hyphenated().encode_lower(&mut Uuid::encode_buffer()) == raw).then_some(id)
}

pub(super) fn resource_id(name: &str) -> Option<Uuid> {
    uuid(name.strip_prefix("cachedContents/")?)
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Page {
    page_size: Option<i32>,
    page_token: Option<String>,
}

async fn list(State(s): State<Arc<Ingress>>, uri: Uri, h: HeaderMap) -> Response {
    let Ok(page) = serde_urlencoded::from_str::<Page>(uri.query().unwrap_or_default()) else {
        return invalid();
    };
    read(&s, &h, None, page).await
}

async fn show(
    State(s): State<Arc<Ingress>>,
    Path(id): Path<String>,
    uri: Uri,
    h: HeaderMap,
) -> Response {
    let Some(id) = uuid(&id) else {
        return missing();
    };
    if uri.query().is_some() {
        return invalid();
    }
    read(&s, &h, Some(id), Page::default()).await
}

async fn read(s: &Ingress, h: &HeaderMap, id: Option<Uuid>, page: Page) -> Response {
    let Some(key) = protocol_http::client_key(WireApi::Gemini, h) else {
        return refusal(401, "relay_invalid_key", None);
    };
    let limit = match page.page_size.unwrap_or(0) {
        0 => 16,
        n @ 1..=1000 => n,
        _ => return invalid(),
    };
    let after = match page.page_token {
        Some(raw) => match uuid(&raw) {
            Some(id) => Some(id),
            None => return invalid(),
        },
        None => None,
    };
    s.read_for(
        WireApi::Gemini,
        (key.id, key.proof.as_ref()),
        crate::db::current_installation_query!(closed
            "relay_hosted.key_gemini_cached_contents($1,$4,$5,$6,$7,$8)"
        ),
        |q| q.bind(id).bind(limit).bind(after),
        |reply| match reply {
            Some(v) if id.is_some() && v.get("name").is_none() => missing(),
            Some(v) => Json(v).into_response(),
            None => refusal(401, "relay_invalid_key", None),
        },
    )
    .await
}

async fn create(State(s): State<Arc<Ingress>>, req: Request) -> Response {
    write(s, None, req).await
}

async fn change(State(s): State<Arc<Ingress>>, Path(id): Path<String>, req: Request) -> Response {
    let Some(id) = uuid(&id) else {
        return missing();
    };
    write(s, Some(id), req).await
}

#[derive(Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
enum Step {
    Route(CacheRoute),
    Claimed {
        rid: Uuid,
        attempt: Uuid,
        offer: Uuid,
    },
    Denied,
    Missing,
    Unoffered,
    Conflict,
    Invalid,
    Funds,
    Budget,
    Capacity,
    InProgress {
        rid: Uuid,
    },
    Finished {
        rid: Uuid,
    },
}

impl Step {
    fn refusal(self) -> Response {
        match self {
            Self::Denied => refusal(401, "relay_invalid_key", None),
            Self::Missing => missing(),
            Self::Unoffered => refusal(403, "relay_cache_unavailable", None),
            Self::Conflict => refusal(409, "relay_idempotency_conflict", None),
            Self::Invalid => invalid(),
            Self::Funds => refusal(402, "relay_insufficient_balance", None),
            Self::Budget => refusal(402, "relay_key_budget_exceeded", None),
            Self::Capacity => refusal(429, "relay_capacity", None),
            Self::InProgress { rid } => refusal(409, "relay_request_in_progress", Some(rid)),
            Self::Finished { rid } => refusal(409, "relay_request_result_unavailable", Some(rid)),
            _ => unavailable(),
        }
    }
}

#[derive(Deserialize)]
struct CacheRoute {
    item: Uuid,
    model: String,
    #[serde(flatten)]
    supplier: SourceBinding,
    rate_revision: i64,
    upstream_name: Option<String>,
}

struct Mutation {
    method: Method,
    body: Bytes,
    stable: Vec<u8>,
    model: Option<String>,
    display_name: Option<String>,
    expires_us: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateQuery {
    update_mask: Option<String>,
}

impl Mutation {
    async fn parse(req: Request, target: Option<Uuid>) -> Result<Self, (u16, &'static str)> {
        let (parts, body) = req.into_parts();
        let delete = parts.method == Method::DELETE;
        if !delete && !json_content_type(&parts.headers) {
            return Err(INVALID_BODY);
        }
        let bytes =
            read_request_body(body, if delete { 0 } else { HOSTED_TEXT_BODY_BYTES }).await?;
        let mutation =
            Self::normalize(parts.method, parts.uri, target, &bytes).ok_or(INVALID_BODY)?;
        if mutation.body.len() > HOSTED_TEXT_BODY_BYTES {
            return Err(BODY_TOO_LARGE);
        }
        Ok(mutation)
    }

    fn normalize(method: Method, uri: Uri, target: Option<Uuid>, bytes: &[u8]) -> Option<Self> {
        let mask = if method == Method::PATCH {
            let query: UpdateQuery = serde_urlencoded::from_str(uri.query().unwrap_or("")).ok()?;
            if !matches!(
                query.update_mask.as_deref(),
                None | Some("ttl" | "expireTime")
            ) {
                return None;
            }
            query.update_mask
        } else {
            if uri.query().is_some() {
                return None;
            }
            None
        };
        if method == Method::DELETE {
            return Some(Self {
                method,
                body: Bytes::new(),
                stable: Vec::new(),
                model: None,
                display_name: None,
                expires_us: None,
            });
        }
        let create = target.is_none();
        let mut doc = hosted_gemini_cache_input(bytes, create)?;
        if mask.is_some_and(|field| doc.get(&field).is_none()) {
            return None;
        }
        if let Some(name) = doc.get("name")
            && resource_id(name.as_str()?) != target
        {
            return None;
        }
        let expires = expires(&doc, create, OffsetDateTime::now_utc())?;
        let expires_us = epoch_micros(expires)?;
        let model = doc["model"]
            .as_str()
            .and_then(|name| name.strip_prefix("models/"))
            .map(str::to_owned);
        let display_name = doc["displayName"].as_str().map(str::to_owned);
        let fields = doc.as_object_mut()?;
        fields.shift_remove("name");
        let stable = serde_json::to_vec(fields).ok()?;
        fields.shift_remove("ttl");
        fields.insert("expireTime".into(), json!(expires.format(&Rfc3339).ok()?));
        let body = serde_json::to_vec(fields).ok()?;
        Some(Self {
            method,
            body: body.into(),
            stable,
            model,
            display_name,
            expires_us: Some(expires_us),
        })
    }

    fn request(
        &self,
        client: &reqwest::Client,
        supplier: &ProviderSource,
        upstream_name: Option<&str>,
    ) -> Option<reqwest::Request> {
        let endpoint = &supplier.base_url;
        // Vertex cache resources live outside publishers/google. A model pin
        // does not authorize a separate project-wide cache management API.
        if crate::outbound::vertex_endpoint(endpoint) {
            return None;
        }
        let url = match upstream_name {
            Some(name) if hosted_gemini_cache_name(name) => format!("{endpoint}/{name}"),
            None if self.method == Method::POST => format!("{endpoint}/cachedContents"),
            _ => return None,
        };
        let (key_header, credential) =
            source_api_key_header(WireApi::Gemini, &supplier.api_key).ok()?;
        let mut request = client
            .request(self.method.clone(), url)
            .header(key_header, credential);
        if self.method == Method::PATCH {
            request = request.query(&[("updateMask", "expireTime")]);
        }
        if self.method != Method::DELETE {
            request = request
                .header("content-type", "application/json")
                .body(self.body.clone());
        }
        request.build().ok()
    }
}

fn expires(doc: &Value, create: bool, now: OffsetDateTime) -> Option<OffsetDateTime> {
    let at = match (doc.get("ttl"), doc.get("expireTime")) {
        (Some(ttl), None) => {
            let ttl = ttl.as_str()?.strip_suffix('s')?;
            let (seconds, fraction) = ttl
                .split_once('.')
                .map_or((ttl, None), |(s, f)| (s, Some(f)));
            let seconds: i64 = digits(seconds)
                .filter(|s| !s.starts_with('0'))?
                .parse()
                .ok()?;
            let micros = match fraction {
                Some(f) if f.len() <= 6 => {
                    digits(f)?.parse::<i64>().ok()? * 10_i64.pow(6 - f.len() as u32)
                }
                None => 0,
                _ => return None,
            };
            let span = time::Duration::new(seconds, (micros * 1000) as i32);
            if span < time::Duration::seconds(15) || span > time::Duration::seconds(MAX_TTL) {
                return None;
            }
            now.checked_add(span)?
        }
        (None, Some(at)) => OffsetDateTime::parse(at.as_str()?, &Rfc3339).ok()?,
        (None, None) if create => now.checked_add(time::Duration::seconds(MAX_TTL))?,
        _ => return None,
    };
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(epoch_micros(at)?) * 1000).ok()
}

fn digits(s: &str) -> Option<&str> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then_some(s)
}

fn epoch_micros(time: OffsetDateTime) -> Option<i64> {
    i64::try_from(time.unix_timestamp_nanos().div_euclid(1000)).ok()
}

async fn write(s: Arc<Ingress>, target: Option<Uuid>, req: Request) -> Response {
    let Some(key) = protocol_http::client_key(WireApi::Gemini, req.headers()) else {
        return refusal(401, "relay_invalid_key", None);
    };
    let Ok(Some(op)) = key.http_operation(req.headers()) else {
        return refusal(400, "relay_idempotency_key_required", None);
    };
    let permit = match s.admit_request(&key, super::TurnKind::Direct).await {
        Ok(permit) => permit,
        Err((status, code)) => return refusal(status, code, None),
    };
    let mut mutation = match Mutation::parse(req, target).await {
        Ok(mutation) => mutation,
        Err((status, code)) => return refusal(status, code, None),
    };
    let mut mac = ring::hmac::Context::with_key(&key.mac);
    mac.update(b"gemini-cache-command-v1\0");
    mac.update(mutation.method.as_str().as_bytes());
    if let Some(target) = target {
        mac.update(target.as_bytes());
    }
    mac.update(b"\0");
    mac.update(&std::mem::take(&mut mutation.stable));
    let stable = mac.sign();
    let bytes = mutation.body.len() as i32;
    let query =
        sqlx::query_scalar("SELECT relay_hosted.plan_gemini_cache($1,$2,$3,$4,$5,$6,$7,$8,$9)")
            .bind(&s.store.origin)
            .bind(key.id)
            .bind(key.proof.as_ref())
            .bind(op.as_ref())
            .bind(stable.as_ref())
            .bind(&mutation.model)
            .bind(target)
            .bind(bytes)
            .bind(mutation.expires_us)
            .fetch_one(&s.store.db.pool);
    let plan = step(s.store.db.limited(query)).await;
    let route = match plan {
        Some(Step::Route(route)) => route,
        Some(refused) => return refused.refusal(),
        None => return unavailable(),
    };
    let Some((supplier, transport)) = route
        .supplier
        .prepare(&s, WireApi::Gemini, &route.model)
        .await
    else {
        return unavailable();
    };
    let Some(request) =
        mutation.request(&transport.client, &supplier, route.upstream_name.as_deref())
    else {
        return unavailable();
    };
    let Ok(proxy) = transport
        .auxiliary(&s.store.db.pool, &s.store.origin, Some(route.item), None)
        .await
    else {
        return unavailable();
    };
    let seal = HostedBodyBinding::from_bytes(&mutation.body).commitment(&s.store.sealing);
    let claim = step(
        sqlx::query_scalar(
            "SELECT relay_hosted.claim_gemini_cache($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
        )
        .bind(&s.store.origin)
        .bind(key.id)
        .bind(key.proof.as_ref())
        .bind(op.as_ref())
        .bind(stable.as_ref())
        .bind(seal.as_ref())
        .bind(&mutation.model)
        .bind(target)
        .bind(bytes)
        .bind(mutation.expires_us)
        .bind(route.item)
        .bind(route.rate_revision)
        .fetch_one(&s.store.db.pool),
    )
    .await;
    let (rid, attempt, offer) = match claim {
        Some(Step::Claimed {
            rid,
            attempt,
            offer,
        }) => (rid, attempt, offer),
        Some(refused) => return refused.refusal(),
        // The database acknowledgement can be lost. The operation key recovers it.
        None => return refusal(503, "relay_outcome_pending", None),
    };
    // After a claim, finish observing and settling the paid mutation even if
    // the client leaves. The task owns the admission permit until then.
    let closed = tokio::spawn(async move {
        let _permit = permit;
        let _proxy = proxy;
        let reply = match observe(&transport, request, &mutation.method, &route).await {
            Ok(value) => value,
            Err(status) => {
                let _ = timeout(
                    DB_DEADLINE,
                    s.store.reconcile(
                        RequestIds {
                            offer,
                            request: rid,
                            attempt,
                        },
                        ReconcileAction::Unknown,
                    ),
                )
                .await;
                return Err(status);
            }
        };
        let result = timeout(
            DB_DEADLINE,
            sqlx::query_scalar::<_, Option<Value>>(
                "SELECT relay_hosted.finish_gemini_cache($1,$2,$3,$4,$5,$6,$7,$8,$9)",
            )
            .bind(rid)
            .bind(attempt)
            .bind(seal.as_ref())
            .bind(reply.name.as_deref())
            .bind(mutation.display_name)
            .bind(reply.tokens)
            .bind(reply.created_us)
            .bind(reply.updated_us)
            .bind(reply.expires_us)
            .fetch_one(&s.store.db.pool),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .flatten();
        if result.is_some() {
            s.store.dispatch_queue.capacity_changed();
        }
        Ok(result)
    })
    .await;
    match closed {
        Ok(Ok(Some(value))) if value["unavailable"] == true => {
            refusal(502, "relay_cache_unavailable", Some(rid))
        }
        Ok(Ok(Some(value))) => {
            let mut response = Json(value).into_response();
            request_header(&mut response, rid);
            response
        }
        Ok(Err(Some(400))) => refusal(400, "relay_cache_rejected", Some(rid)),
        _ => refusal(503, "relay_outcome_pending", Some(rid)),
    }
}

async fn step(query: impl Future<Output = Result<Value, sqlx::Error>>) -> Option<Step> {
    match timeout(DB_DEADLINE, query).await.ok()? {
        Ok(reply) => serde_json::from_value(reply).ok(),
        Err(e) if super::key_budget_exceeded(&e) => Some(Step::Budget),
        Err(_) => None,
    }
}

#[derive(Default)]
struct Observed {
    name: Option<String>,
    tokens: Option<i32>,
    created_us: Option<i64>,
    updated_us: Option<i64>,
    expires_us: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpstreamCache {
    name: String,
    model: String,
    error: Option<serde::de::IgnoredAny>,
    usage_metadata: Option<Usage>,
    create_time: Option<String>,
    update_time: Option<String>,
    expire_time: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Usage {
    total_token_count: i32,
}

async fn observe(
    client: &crate::outbound::Transport,
    request: reqwest::Request,
    method: &Method,
    route: &CacheRoute,
) -> Result<Observed, Option<u16>> {
    let reply = client.execute(request).await.map_err(|_| None)?;
    if !reply.status().is_success() || reply.status() == reqwest::StatusCode::ACCEPTED {
        return Err(Some(reply.status().as_u16()));
    }
    let body = collect_limited(reply, 16384).await.map_err(|_| None)?;
    if *method == Method::DELETE {
        return if body.is_empty() || serde_json::from_slice::<Value>(&body).ok() == Some(json!({}))
        {
            Ok(Observed::default())
        } else {
            Err(None)
        };
    }
    let reply: UpstreamCache = serde_json::from_slice(&body).map_err(|_| None)?;
    if reply.error.is_some()
        || reply.model.strip_prefix("models/") != Some(&route.model)
        || !hosted_gemini_cache_name(&reply.name)
        || route
            .upstream_name
            .as_ref()
            .is_some_and(|name| *name != reply.name)
    {
        return Err(None);
    }
    let timestamp = |raw: &str| {
        OffsetDateTime::parse(raw, &Rfc3339)
            .ok()
            .and_then(epoch_micros)
            .ok_or(None)
    };
    Ok(Observed {
        name: Some(reply.name),
        tokens: reply.usage_metadata.map(|usage| usage.total_token_count),
        created_us: reply.create_time.as_deref().map(timestamp).transpose()?,
        updated_us: reply.update_time.as_deref().map(timestamp).transpose()?,
        expires_us: Some(timestamp(&reply.expire_time)?),
    })
}
