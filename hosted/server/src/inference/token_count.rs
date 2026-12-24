use super::{
    AUTH_TIMEOUT, Ingress, Key, SourceBinding, json_content_type, protocol_http, read_request_body,
};
use axum::{
    Json,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use sqlx::types::Json as DbJson;
use std::sync::Arc;
use tokio::time::timeout;
use uuid::Uuid;
use zenith_relay_core::{
    WireApi, collect_limited,
    gateway::hosted::{
        HOSTED_TEXT_BODY_BYTES, HostedExecutionError, HostedTokenCount, hosted_token_count_reply,
    },
};

const MAX_REPLY_BYTES: usize = 16 * 1024;

#[derive(Deserialize)]
struct CountRoute {
    item: Uuid,
    #[serde(flatten)]
    supplier: SourceBinding,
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
    count: &'a HostedTokenCount,
    bytes: i32,
}

impl Admission<'_> {
    async fn check(&self, s: &Ingress, route: Option<&CountRoute>) -> Gate {
        let query = sqlx::query_scalar::<_, DbJson<Gate>>(
            "SELECT relay_hosted.key_text_count_route($1,$2,$3,$4,$5,$6,$7,$8,$9)",
        )
        .bind(&s.store.origin)
        .bind(self.key.id)
        .bind(self.key.proof.as_ref())
        .bind(self.wire)
        .bind(self.count.model())
        .bind(self.bytes)
        .bind(route.map(|r| r.item))
        .bind(route.map(|r| r.rate_revision))
        .bind(self.count.message_features().map(DbJson))
        .fetch_one(&s.store.db.pool);
        timeout(AUTH_TIMEOUT, s.store.db.limited(query))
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
    let Some(key) = protocol_http::client_key(wire, headers) else {
        return fail(401, "relay_invalid_key");
    };
    let Some(_counting) = s.capacity.try_lane(super::admission::Lane::Counting) else {
        return protocol_http::read_busy(wire);
    };
    let permit = match s.admit_request(&key, super::TurnKind::Direct).await {
        Ok(permit) => permit,
        Err((429, _)) => return protocol_http::read_busy(wire),
        Err((503, _)) => return unavailable(),
        Err((status, code)) => return fail(status, code),
    };
    if !json_content_type(headers) || !protocol_http::valid_version(wire, headers) {
        return fail(400, "relay_invalid_request");
    }
    let native_wire = match wire {
        WireApi::Responses | WireApi::Messages | WireApi::Gemini => wire.as_str(),
        WireApi::ChatCompletions | WireApi::GeminiInteractions => {
            return fail(400, "relay_invalid_request");
        }
    };
    let (parts, body) = req.into_parts();
    let bytes = match read_request_body(body, HOSTED_TEXT_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err((status, code)) => return fail(status, code),
    };
    permit.observe_input(bytes.len());
    let beta = super::browser::one(&parts.headers, "anthropic-beta");
    let count = match HostedTokenCount::parse(wire, &parts.uri, bytes, beta) {
        Ok(count) => count,
        Err(error) => {
            let (status, code) = error.wire_failure();
            return fail(status, code);
        }
    };
    let Ok(size) = i32::try_from(count.input_bytes()) else {
        return fail(400, "relay_invalid_request");
    };
    let admission = Admission {
        key: &key,
        wire: native_wire,
        count: &count,
        bytes: size,
    };
    let route = match admission.check(&s, None).await {
        Gate::Route(route) => route,
        gate => return gate.refusal(wire),
    };
    if count
        .message_features()
        .is_some_and(|required| !route.supplier.supports_messages(required))
    {
        return Gate::Unoffered.refusal(wire);
    }
    let Some((supplier, transport)) = route.supplier.prepare(&s, wire, count.model()).await else {
        return unavailable();
    };
    let Some(request) = count.request(&transport.client, &supplier) else {
        return unavailable();
    };
    let Ok(_proxy) = transport
        .auxiliary(&s.store.db.pool, &s.store.origin, Some(route.item), None)
        .await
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
    transport: &crate::outbound::Transport,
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
            return count_limit(wire, HostedExecutionError::read_limit(reply).await);
        }
        _ => {
            let error = HostedExecutionError::read_service_error(reply).await;
            return protocol_http::refusal_with_issue(
                wire,
                502,
                "relay_count_upstream_failure",
                None,
                error.service_issue(),
            );
        }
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

fn count_limit(wire: WireApi, error: HostedExecutionError) -> Response {
    let mut response =
        protocol_http::refusal_with_issue(wire, 429, "relay_capacity", None, error.service_issue());
    let hard = matches!(error, HostedExecutionError::ProviderLimit { .. });
    if !hard {
        response.headers_mut().remove("x-should-retry");
    }
    let seconds = error.retry_ms().map(|ms| ms.div_ceil(1000).max(1));
    if let Some(delay) = seconds.or_else(|| (!hard).then_some(5)) {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(delay));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use zenith_relay_core::gateway::hosted::HostedServiceIssue;

    #[tokio::test]
    async fn count_limits_do_not_invent_a_provider_reset_or_blame_relay() {
        for (error, delay, hard) in [
            (HostedExecutionError::UpstreamStatus(429), Some("5"), false),
            (HostedExecutionError::Cooldown(9000), Some("9"), false),
            (
                HostedExecutionError::ProviderLimit {
                    issue: HostedServiceIssue::Budget,
                    retry_ms: None,
                },
                None,
                true,
            ),
            (
                HostedExecutionError::ProviderLimit {
                    issue: HostedServiceIssue::Daily,
                    retry_ms: Some(60001),
                },
                Some("61"),
                true,
            ),
        ] {
            let response = count_limit(WireApi::Messages, error);
            assert_eq!(response.status(), 429);
            let after = response.headers().get(header::RETRY_AFTER);
            assert_eq!(after.map(|h| h.to_str().unwrap()), delay);
            assert_eq!(response.headers().contains_key("x-should-retry"), hard);
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["error"]["message"], "relay_capacity");
            let message = body["error"]["relay_message"].as_str().unwrap();
            assert!(!message.contains("Relay is at capacity"));
        }
    }
}
