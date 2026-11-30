mod edit;
mod raster;
pub(crate) mod wire;

use super::{
    Ingress, Key, admission, bearer, err, json_content_type, read_request_body, request_header,
    source, tag,
};
use crate::access;
use axum::{
    body::{Body, Bytes},
    extract::{Request, State},
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use std::{net::Ipv4Addr, sync::Arc, time::Duration};
use tokio::sync::OwnedSemaphorePermit;
use uuid::Uuid;
use wire::{Action, Dimensions, InputImage, Model, OutputSize, Preset};
use zenith_relay_core::gateway::hosted::HostedBodyBinding;

pub(super) const MAX_LOCAL_IMAGES: usize = 4;
const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_PROMPT_BYTES: usize = 8_000;
const DB_DEADLINE: Duration = Duration::from_secs(5);

pub(super) use edit::MAX_EDIT_BODY_BYTES;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Generation {
    model: Model,
    prompt: String,
    #[serde(default, skip_serializing_if = "Preset::is_square")]
    preset: Preset,
}

impl Generation {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let request: Self = serde_json::from_slice(bytes).ok()?;
        request.valid_prompt().then_some(request)
    }

    fn valid_prompt(&self) -> bool {
        self.prompt.len() <= MAX_PROMPT_BYTES && !self.prompt.trim().is_empty()
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct CatalogQuery {
    operation: Action,
    preset: Preset,
}

#[derive(Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
enum Decision {
    Ready {
        offer: Uuid,
        source: Uuid,
        endpoint: String,
        provider_revision: i64,
        proxy_revision: Option<i64>,
        direct_ipv4: Option<Ipv4Addr>,
        dimensions: Option<Dimensions>,
    },
    Claimed {
        rid: Uuid,
    },
    Denied,
    Unoffered,
    Funds,
    Capacity,
    Invalid,
    InProgress {
        rid: Uuid,
    },
    Finished {
        rid: Uuid,
    },
    Conflict,
}

impl Decision {
    fn refusal(self) -> Response {
        match self {
            Self::Denied => err(401, "relay_invalid_key", None),
            Self::Unoffered => err(403, "relay_model_unavailable", None),
            Self::Funds => err(402, "relay_insufficient_balance", None),
            Self::Capacity => err(429, "relay_capacity", None),
            Self::Invalid => err(400, "relay_invalid_request", None),
            Self::InProgress { rid } => err(409, "relay_request_in_progress", Some(rid)),
            Self::Finished { rid } => err(409, "relay_request_result_unavailable", Some(rid)),
            Self::Conflict => err(409, "relay_idempotency_conflict", None),
            _ => err(503, "relay_unavailable", None),
        }
    }
}

pub(super) async fn models(State(s): State<Arc<Ingress>>, req: Request) -> Response {
    let Some((kid, proof)) = bearer(req.headers()).and_then(access::proof) else {
        return err(401, "relay_invalid_key", None);
    };
    let Ok(CatalogQuery { operation, preset }) =
        serde_urlencoded::from_str(req.uri().query().unwrap_or_default())
    else {
        return err(400, "relay_invalid_request", None);
    };
    s.read_catalog(async {
        sqlx::query_scalar("SELECT relay_hosted.key_image_catalog($1,$2,$3,$4,$5)")
            .bind(&s.store.origin)
            .bind(kid)
            .bind(proof.as_ref())
            .bind(operation.name())
            .bind(preset.name())
            .fetch_one(&s.store.pool)
            .await
    })
    .await
}

pub(super) async fn generate(State(s): State<Arc<Ingress>>, req: Request) -> Response {
    run(s, req, Action::Generate).await
}

pub(super) async fn edit(State(s): State<Arc<Ingress>>, req: Request) -> Response {
    run(s, req, Action::Edit).await
}

async fn run(s: Arc<Ingress>, req: Request, action: Action) -> Response {
    let Some(key) = bearer(req.headers()).and_then(Key::parse) else {
        return err(401, "relay_invalid_key", None);
    };
    let permit = match s.admit_request(&key).await {
        Ok(permit) => permit,
        Err((status, code)) => return err(status, code, None),
    };
    let Ok(image_permit) = s.images.clone().try_acquire_owned() else {
        return err(429, "relay_capacity", None);
    };
    if req.uri().query().is_some() || (action.is_generation() && !json_content_type(req.headers()))
    {
        return err(400, "relay_invalid_request", None);
    }
    let Ok(Some(op)) = key.http_operation(req.headers()) else {
        return err(400, "relay_idempotency_key_required", None);
    };
    let (input, reference, image_permit) = match read_input(action, req, image_permit).await {
        Ok(input) => input,
        Err((status, code)) => return err(status, code, None),
    };
    let body_tag = match &reference {
        Some(image) => tag(
            &key.mac,
            b"image-edit-v1\0",
            &serde_json::to_vec(&(&input, image.digest().as_ref())).expect("image request binding"),
        ),
        None => tag(
            &key.mac,
            b"image-generation-v1\0",
            &serde_json::to_vec(&input).expect("image request binding"),
        ),
    };
    let model = input.model;
    let plan = sqlx::query_scalar::<_, sqlx::types::Json<Decision>>(
        "SELECT relay_hosted.plan_image_request($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(&s.store.origin)
    .bind(key.id)
    .bind(key.proof.as_ref())
    .bind(op.as_ref())
    .bind(body_tag.as_ref())
    .bind(model.id())
    .bind(action.name())
    .bind(input.preset.name())
    .fetch_one(&s.store.pool);
    let unavailable = || err(503, "relay_unavailable", None);
    let Ok(Ok(sqlx::types::Json(plan))) = tokio::time::timeout(DB_DEADLINE, plan).await else {
        return unavailable();
    };
    let Decision::Ready {
        offer,
        source: source_id,
        endpoint,
        provider_revision,
        proxy_revision,
        direct_ipv4,
        dimensions,
    } = plan
    else {
        return plan.refusal();
    };
    let size = match dimensions {
        Some(size) => OutputSize::Qualified(size),
        None if input.preset.is_square() => OutputSize::LegacySquare,
        None => return unavailable(),
    };
    let Ok(route) = s
        .outbound_policy
        .text_route(source_id, &endpoint, proxy_revision.is_some())
    else {
        return unavailable();
    };
    if route.direct_ipv4() != direct_ipv4 || !model.accepts(&endpoint, direct_ipv4.is_some()) {
        return unavailable();
    }
    let Ok(Ok((provider, client))) = tokio::time::timeout(
        DB_DEADLINE,
        source(
            &s.vault,
            source_id,
            provider_revision,
            proxy_revision,
            None,
            &route,
        ),
    )
    .await
    else {
        return unavailable();
    };
    let Ok(send) = model.prepare(
        &client,
        &provider,
        &input.prompt,
        reference.as_ref(),
        input.preset,
    ) else {
        return unavailable();
    };
    drop(reference);
    let Some(payload) = send.body().and_then(|body| body.as_bytes()) else {
        return unavailable();
    };
    let seal = HostedBodyBinding::from_bytes(payload).commitment(&s.store.sealing);
    let claim = sqlx::query_scalar::<_, sqlx::types::Json<Decision>>(
        "SELECT relay_hosted.claim_image_request($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(&s.store.origin)
    .bind(key.id)
    .bind(key.proof.as_ref())
    .bind(op.as_ref())
    .bind(body_tag.as_ref())
    .bind(seal.as_ref())
    .bind(offer)
    .bind(input.prompt.len() as i32)
    .bind(action.name())
    .fetch_one(&s.store.pool);
    let Ok(Ok(sqlx::types::Json(claim))) = tokio::time::timeout(DB_DEADLINE, claim).await else {
        // A lost commit reply never grants a send. Repeat only with the same operation key.
        return err(503, "relay_outcome_pending", None);
    };
    let Decision::Claimed { rid } = claim else {
        return claim.refusal();
    };
    // Account for a claimed operation even if the downstream client disconnects.
    tokio::spawn(async move {
        let reply = wire::execute(model, &client, send, size).await;
        settle(s, rid, seal, reply, image_permit, permit).await
    })
    .await
    .unwrap_or_else(|_| err(503, "relay_outcome_pending", Some(rid)))
}

async fn read_input(
    action: Action,
    req: Request,
    permit: OwnedSemaphorePermit,
) -> Result<(Generation, Option<InputImage>, OwnedSemaphorePermit), (u16, &'static str)> {
    match action {
        Action::Generate => {
            let bytes = read_request_body(req.into_body(), MAX_BODY_BYTES).await?;
            let input = Generation::parse(&bytes).ok_or(super::INVALID_BODY)?;
            Ok((input, None, permit))
        }
        Action::Edit => {
            let (input, bytes) = edit::read_form(req).await?;
            // Keep the memory/CPU slot if the HTTP client drops during decode.
            let (reference, permit) =
                tokio::task::spawn_blocking(move || (InputImage::checked(bytes), permit))
                    .await
                    .map_err(|_| (503, "relay_unavailable"))?;
            Ok((input, Some(reference.ok_or(super::INVALID_BODY)?), permit))
        }
    }
}

async fn settle(
    s: Arc<Ingress>,
    rid: Uuid,
    seal: ring::hmac::Tag,
    reply: wire::Reply,
    image_permit: OwnedSemaphorePermit,
    permit: admission::Permit,
) -> Response {
    let kind = match reply {
        wire::Reply::Image(_) => "completed",
        wire::Reply::Rejected => "rejected",
        wire::Reply::Unknown => "unknown",
    };
    let applied = tokio::time::timeout(
        DB_DEADLINE,
        sqlx::query_scalar::<_, bool>("SELECT relay_hosted.finish_image_generation($1,$2,$3)")
            .bind(rid)
            .bind(seal.as_ref())
            .bind(kind)
            .fetch_one(&s.store.pool),
    )
    .await
    .is_ok_and(|r| r.unwrap_or(false));
    drop(permit);
    if !applied {
        return err(503, "relay_outcome_pending", Some(rid));
    }
    match reply {
        wire::Reply::Image(reply) => image_response(rid, reply, image_permit),
        wire::Reply::Rejected => err(502, "relay_image_rejected", Some(rid)),
        wire::Reply::Unknown => err(503, "relay_outcome_pending", Some(rid)),
    }
}

fn image_response(rid: Uuid, reply: wire::Image, permit: OwnedSemaphorePermit) -> Response {
    #[derive(Serialize)]
    struct ResultBody {
        created: u64,
        data: [wire::Image; 1],
    }
    let created = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let mut bytes = Bytes::from(
        serde_json::to_vec(&ResultBody {
            created,
            data: [reply],
        })
        .expect("image JSON"),
    );
    let len = bytes.len();
    // Count buffered results until their response bodies are delivered or dropped.
    let stream = futures_util::stream::poll_fn(move |_| {
        let _permit = &permit;
        std::task::Poll::Ready(
            (!bytes.is_empty())
                .then(|| Ok::<_, std::convert::Infallible>(bytes.split_to(bytes.len().min(65536)))),
        )
    });
    let mut response = Body::from_stream(stream).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
        .headers_mut()
        .insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    request_header(&mut response, rid);
    response
}

#[cfg(test)]
mod tests {
    use super::Generation;

    #[test]
    fn prompt_limits_and_request_members() {
        let parse = |body: String| Generation::parse(body.as_bytes());
        let model = r#""model":"gpt-image-2.6-sunburst""#;
        assert!(parse(format!(r#"{{{model},"prompt":"  Leaf "}}"#)).is_some());
        for invalid in [
            r#""prompt":" ""#,
            r#""prompt":"a","prompt":"b""#,
            r#""prompt":"a","n":2"#,
            r#""prompt":"a","image_url":"https://example.invalid""#,
            r#""prompt":"a","preset":"4k""#,
            r#""prompt":"a","preset":null"#,
            r#""prompt":"a","preset":"square","preset":"portrait""#,
        ] {
            assert!(parse(format!("{{{model},{invalid}}}")).is_none());
        }
        assert!(parse(format!(r#"{{{model},"prompt":"{}"}}"#, "я".repeat(4001))).is_none());
        assert!(parse(format!(r#"{{{model},"prompt":"{}"}}"#, "я".repeat(4000))).is_some());
        let original = format!(r#"{{{model},"prompt":"a"}}"#);
        for (key, value) in [
            ("square", None),
            ("landscape", Some("landscape")),
            ("portrait", Some("portrait")),
            ("square_2k", Some("square_2k")),
        ] {
            let input = parse(format!(r#"{{{model},"prompt":"a","preset":"{key}"}}"#)).unwrap();
            assert_eq!(input.preset.name(), key);
            if let Some(value) = value {
                assert_eq!(serde_json::to_value(&input).unwrap()["preset"], value);
            } else {
                // An explicit default binds exactly the same bytes as legacy input.
                assert_eq!(serde_json::to_string(&input).unwrap(), original);
            }
        }
    }
}
