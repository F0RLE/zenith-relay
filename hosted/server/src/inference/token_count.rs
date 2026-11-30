use super::{
    AUTH_TIMEOUT, Ingress, Key, json_content_type, protocol_http, read_request_body, source,
};
use axum::{
    Json,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use sqlx::types::Json as DbJson;
use std::{net::Ipv4Addr, sync::Arc};
use tokio::time::timeout;
use uuid::Uuid;
use zenith_relay_core::{
    WireApi, collect_limited,
    gateway::hosted::{
        HOSTED_TEXT_BODY_BYTES, MESSAGES_VERSION, hosted_token_count_model,
        hosted_token_count_reply,
    },
};

pub(super) const MAX_LOCAL_COUNTS: usize = 8;
const MAX_REPLY_BYTES: usize = 16 * 1024;

#[derive(Deserialize)]
struct CountRoute {
    item: Uuid,
    source: Uuid,
    endpoint: String,
    provider_revision: i64,
    proxy_revision: i64,
    uses_proxy: bool,
    direct_ipv4: Option<Ipv4Addr>,
    rate_revision: i64,
}

#[derive(Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
enum Gate {
    Route(CountRoute),
    Claimed,
    Denied,
    Unoffered,
    TooLarge,
    Busy,
    Unavailable,
}

impl Gate {
    fn refusal(self, wire: WireApi) -> Response {
        let (status, code) = match self {
            Self::Denied => (401, "relay_invalid_key"),
            Self::Unoffered => (403, "relay_count_unavailable"),
            Self::TooLarge => super::BODY_TOO_LARGE,
            Self::Busy => return protocol_http::read_busy(wire),
            _ => return protocol_http::read_unavailable(wire),
        };
        protocol_http::refusal(wire, status, code, None)
    }
}

struct Admission<'a> {
    key: &'a Key,
    wire: &'static str,
    model: &'a str,
    bytes: i32,
}

impl Admission<'_> {
    async fn check(&self, s: &Ingress, route: Option<&CountRoute>) -> Gate {
        timeout(
            AUTH_TIMEOUT,
            sqlx::query_scalar::<_, DbJson<Gate>>(
                "SELECT relay_hosted.key_text_count_route($1,$2,$3,$4,$5,$6,$7,$8)",
            )
            .bind(&s.store.origin)
            .bind(self.key.id)
            .bind(self.key.proof.as_ref())
            .bind(self.wire)
            .bind(self.model)
            .bind(self.bytes)
            .bind(route.map(|r| r.item))
            .bind(route.map(|r| r.rate_revision))
            .fetch_one(&s.store.pool),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .map_or(Gate::Unavailable, |gate| gate.0)
    }
}

pub(super) async fn responses(State(s): State<Arc<Ingress>>, req: Request) -> Response {
    count(s, WireApi::Responses, req).await
}

pub(super) async fn messages(State(s): State<Arc<Ingress>>, req: Request) -> Response {
    count(s, WireApi::Messages, req).await
}

pub(super) async fn count(s: Arc<Ingress>, wire: WireApi, req: Request) -> Response {
    let fail = |status, code| protocol_http::refusal(wire, status, code, None);
    let unavailable = || protocol_http::read_unavailable(wire);
    let headers = req.headers();
    let Some(key) = protocol_http::credential(wire, headers).and_then(Key::parse) else {
        return fail(401, "relay_invalid_key");
    };
    let workspace = match s.workspace(&key).await {
        Ok(workspace) => workspace,
        Err((429, _)) => return protocol_http::read_busy(wire),
        Err((503, _)) => return unavailable(),
        Err((status, code)) => return fail(status, code),
    };
    let Ok(_counting) = s.counting.try_acquire() else {
        return protocol_http::read_busy(wire);
    };
    let Some(_capacity) = s.capacity.try_enter(workspace) else {
        return protocol_http::read_busy(wire);
    };
    if !json_content_type(headers)
        || !protocol_http::valid_version(wire, headers)
        || (wire == WireApi::Messages
            && [
                "anthropic-beta",
                "anthropic-workspace-id",
                "anthropic-user-profile-id",
            ]
            .iter()
            .any(|name| headers.contains_key(*name)))
    {
        return fail(400, "relay_invalid_request");
    }
    let native_wire = match wire {
        WireApi::Responses => "responses",
        WireApi::Messages => "messages",
        WireApi::Gemini => "gemini",
        _ => return fail(400, "relay_invalid_request"),
    };
    let (parts, body) = req.into_parts();
    let bytes = match read_request_body(body, HOSTED_TEXT_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err((status, code)) => return fail(status, code),
    };
    let model = match hosted_token_count_model(wire, &parts.uri, &bytes) {
        Ok(model) => model,
        Err(error) => {
            let (status, code) = error.wire_failure();
            return fail(status, code);
        }
    };
    let admission = Admission {
        key: &key,
        wire: native_wire,
        model: &model,
        bytes: bytes.len() as i32,
    };
    let route = match admission.check(&s, None).await {
        Gate::Route(route) => route,
        gate => return gate.refusal(wire),
    };
    let Ok(outbound) =
        s.outbound_policy
            .text_route(route.source, &route.endpoint, route.uses_proxy)
    else {
        return unavailable();
    };
    if outbound.wire_api() != wire || outbound.direct_ipv4() != route.direct_ipv4 {
        return unavailable();
    }
    let Ok(Ok((supplier, transport))) = timeout(
        AUTH_TIMEOUT,
        source(
            &s.vault,
            route.source,
            route.provider_revision,
            route.uses_proxy.then_some(route.proxy_revision),
            Some(&model),
            &outbound,
        ),
    )
    .await
    else {
        return unavailable();
    };
    let (request, key_header, key_value) = match wire {
        WireApi::Responses => (
            transport.post(format!("{}/responses/input_tokens", route.endpoint)),
            header::AUTHORIZATION,
            format!("Bearer {}", supplier.api_key),
        ),
        WireApi::Messages => (
            transport
                .post(format!("{}/count_tokens", route.endpoint))
                .header("anthropic-version", MESSAGES_VERSION),
            header::HeaderName::from_static("x-api-key"),
            supplier.api_key,
        ),
        WireApi::Gemini => (
            transport.post(format!("{}/models/{model}:countTokens", route.endpoint)),
            header::HeaderName::from_static("x-goog-api-key"),
            supplier.api_key,
        ),
        _ => return unavailable(),
    };
    let Ok(mut credential) = HeaderValue::from_str(&key_value) else {
        return unavailable();
    };
    credential.set_sensitive(true);
    let Ok(request) = request
        .header(key_header, credential)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json")
        .body(bytes)
        .build()
    else {
        return unavailable();
    };
    match admission.check(&s, Some(&route)).await {
        Gate::Claimed => {}
        gate => return gate.refusal(wire),
    }
    observe(wire, &transport, request).await
}

async fn observe(
    wire: WireApi,
    transport: &reqwest::Client,
    request: reqwest::Request,
) -> Response {
    let fail = |status, code| protocol_http::refusal(wire, status, code, None);
    let upstream_failed = || fail(502, "relay_count_upstream_failure");
    let Ok(reply) = transport.execute(request).await else {
        return upstream_failed();
    };
    match reply.status() {
        StatusCode::OK => {}
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
            return fail(400, "relay_count_rejected");
        }
        StatusCode::PAYLOAD_TOO_LARGE => {
            let (status, code) = super::BODY_TOO_LARGE;
            return fail(status, code);
        }
        StatusCode::TOO_MANY_REQUESTS => {
            let delay = reply
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok()?.parse::<u32>().ok())
                .filter(|seconds| (1..=3600).contains(seconds))
                .unwrap_or(5);
            let mut busy = protocol_http::read_busy(wire);
            busy.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(delay));
            return busy;
        }
        _ => return upstream_failed(),
    }
    let Ok(body) = collect_limited(reply, MAX_REPLY_BYTES).await else {
        return upstream_failed();
    };
    let Some(value) = hosted_token_count_reply(wire, &body) else {
        return upstream_failed();
    };
    let mut response = Json(value).into_response();
    if wire == WireApi::Messages {
        protocol_http::messages_request_id(&mut response, Uuid::new_v4());
    }
    response
}
