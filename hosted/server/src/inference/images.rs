pub(crate) mod account;
mod edit;
mod raster;
pub(crate) mod wire;

use super::{
    Ingress, Key, SourceRevisions, SourceRoute, admission, bearer, err, json_content_type,
    read_request_body, request_header, tag,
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
use uuid::Uuid;
use wire::{Action, Dimensions, InputImage, Model, OutputSize, Preset};
use zenith_relay_core::gateway::hosted::HostedBodyBinding;

const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_PROMPT_BYTES: usize = 8_000;
const DB_DEADLINE: Duration = Duration::from_secs(5);

pub(super) use edit::MAX_EDIT_BODY_BYTES;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Generation {
    model: String,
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
        self.prompt.len() <= MAX_PROMPT_BYTES
            && !self.prompt.trim().is_empty()
            && (account::image_id(&self.model) || self.provider().is_some())
    }

    fn provider(&self) -> Option<Model> {
        serde_json::from_value(serde_json::Value::String(self.model.clone())).ok()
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
        #[serde(default)]
        account_pool: bool,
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
    s.read_for(
        super::WireApi::Responses,
        (kid, proof.as_ref()),
        crate::db::current_installation_query!(closed "relay_hosted.key_image_catalog($1,$4,$5,$6,$7)"),
        |q| q.bind(operation.name()).bind(preset.name()),
        |payload| super::catalog_response(payload, None),
    )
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
    let Some(image_permit) = s.capacity.try_lane(admission::Lane::Images) else {
        return err(429, "relay_capacity", None);
    };
    let permit = match s.admit_request(&key, super::TurnKind::Direct).await {
        Ok(permit) => permit,
        Err((status, code)) => return err(status, code, None),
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
    let plan = sqlx::query_scalar::<_, sqlx::types::Json<Decision>>(
        "SELECT relay_hosted.plan_image_request($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(&s.store.origin)
    .bind(key.id)
    .bind(key.proof.as_ref())
    .bind(op.as_ref())
    .bind(body_tag.as_ref())
    .bind(&input.model)
    .bind(action.name())
    .bind(input.preset.name())
    .fetch_one(&s.store.db.pool);
    let unavailable = || err(503, "relay_unavailable", None);
    let Ok(Ok(sqlx::types::Json(plan))) =
        tokio::time::timeout(DB_DEADLINE, s.store.db.limited(plan)).await
    else {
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
        account_pool,
    } = plan
    else {
        return plan.refusal();
    };
    let size = match dimensions {
        Some(size) => OutputSize::Qualified(size),
        None if input.preset.is_square() => OutputSize::LegacySquare,
        None => return unavailable(),
    };
    let (client, mut send, model, signer) = if account_pool {
        if provider_revision != 1
            || proxy_revision.is_some()
            || direct_ipv4.is_some()
            || dimensions != Some(input.preset.gpt_dimensions())
            || !account::image_id(&input.model)
        {
            return unavailable();
        }
        let Ok(Some((client, secret))) = tokio::time::timeout(
            DB_DEADLINE,
            super::SourceBinding::image_pool(&s, source_id, &endpoint),
        )
        .await
        else {
            return unavailable();
        };
        let Some(send) = account::prepare(&client, &endpoint, &input, reference.as_ref()) else {
            return unavailable();
        };
        (client, send, Model::GptImage, Some(secret))
    } else {
        // Paid image offers remain local qualification only.
        if !super::local_origin(&s.store.origin) {
            return unavailable();
        }
        let Some(model) = input.provider() else {
            return unavailable();
        };
        let Ok(route) = SourceRoute::verify(
            &s.outbound_policy,
            source_id,
            &endpoint,
            SourceRevisions::new(provider_revision, proxy_revision),
            direct_ipv4,
        ) else {
            return unavailable();
        };
        let outbound = route.outbound();
        if !model.accepts(outbound.endpoint(), outbound.direct_ipv4().is_some()) {
            return unavailable();
        }
        let Ok(Ok((provider, client))) =
            tokio::time::timeout(DB_DEADLINE, route.load(&s.vault, None)).await
        else {
            return unavailable();
        };
        if client.plan.is_some() || client.proxy.is_some() && direct_ipv4.is_some() {
            return unavailable();
        }
        let client = client.client;
        let Some(send) = model.prepare(
            &client,
            &provider,
            &input.prompt,
            reference.as_ref(),
            input.preset,
        ) else {
            return unavailable();
        };
        (client, send, model, None)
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
    .fetch_one(&s.store.db.pool);
    let claim = match tokio::time::timeout(DB_DEADLINE, claim).await {
        Ok(Ok(sqlx::types::Json(claim))) => claim,
        Ok(Err(e)) if super::key_budget_exceeded(&e) => {
            return err(402, "relay_key_budget_exceeded", None);
        }
        // A lost commit reply never grants a send. Repeat only with the same operation key.
        _ => return err(503, "relay_outcome_pending", None),
    };
    let Decision::Claimed { rid } = claim else {
        return claim.refusal();
    };
    if let Some(secret) = signer {
        let token = super::account_dispatch::sign_image(&secret, source_id, rid, payload);
        let mut value =
            HeaderValue::from_str(&format!("Bearer {token}")).expect("ASCII dispatch proof");
        value.set_sensitive(true);
        send.headers_mut().insert(header::AUTHORIZATION, value);
    }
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
    permit: admission::LanePermit,
) -> Result<(Generation, Option<InputImage>, admission::LanePermit), (u16, &'static str)> {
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
    image_permit: admission::LanePermit,
    permit: admission::Permit,
) -> Response {
    let kind = match reply {
        wire::Reply::Image(_) => "completed",
        wire::Reply::Rejected(_) => "rejected",
        wire::Reply::Unknown => "unknown",
    };
    let applied = tokio::time::timeout(
        DB_DEADLINE,
        sqlx::query_scalar::<_, bool>("SELECT relay_hosted.finish_image_generation($1,$2,$3)")
            .bind(rid)
            .bind(seal.as_ref())
            .bind(kind)
            .fetch_one(&s.store.db.pool),
    )
    .await
    .is_ok_and(|r| r.unwrap_or(false));
    drop(permit);
    if !applied {
        return err(503, "relay_outcome_pending", Some(rid));
    }
    match reply {
        wire::Reply::Image(reply) => image_response(rid, reply, image_permit),
        wire::Reply::Rejected(issue) => super::protocol_http::refusal_with_issue(
            zenith_relay_core::WireApi::Responses,
            502,
            "relay_image_rejected",
            Some(rid),
            issue,
        ),
        wire::Reply::Unknown => err(503, "relay_outcome_pending", Some(rid)),
    }
}

fn image_response(rid: Uuid, reply: wire::Image, permit: admission::LanePermit) -> Response {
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
