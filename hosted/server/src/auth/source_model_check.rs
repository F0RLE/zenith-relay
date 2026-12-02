use super::*;
use axum::extract::{Path, RawQuery};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::types::Json;
use uuid::Uuid;
use zenith_relay_core::is_hosted_model_id;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Bounds {
    model: String,
    max_input_bytes: i32,
    max_output_tokens: i32,
    tokens_per_byte: i32,
    overhead_tokens: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    operation_id: Uuid,
    expected_revision: String,
    inputs: Bounds,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReceiptQuery {
    operation: Option<Uuid>,
}

struct Change {
    source: Uuid,
    op: Uuid,
    revision: i64,
    inputs: Bounds,
}

impl Change {
    fn parse(source: Uuid, input: Input) -> Option<Self> {
        let revision = http::parse_nonnegative_i64(&input.expected_revision)?;
        let b = &input.inputs;
        if source.is_nil()
            || input.operation_id.is_nil()
            || !is_hosted_model_id(&b.model)
            || !crate::qualification::valid_bounds(
                b.max_input_bytes,
                b.max_output_tokens,
                b.tokens_per_byte,
                b.overhead_tokens,
            )
        {
            return None;
        }
        Some(Self {
            source,
            revision,
            op: input.operation_id,
            inputs: input.inputs,
        })
    }

    async fn execute(&self, s: &App, tag: &hmac::Tag) -> sqlx::Result<Value> {
        sqlx::query_scalar("SELECT relay_hosted.approve_web_model_check($1,$2,$3,$4,$5,$6)")
            .bind(&s.origin)
            .bind(tag.as_ref())
            .bind(self.source)
            .bind(self.op)
            .bind(self.revision)
            .bind(Json(&self.inputs))
            .fetch_one(&s.pool)
            .await
    }
}

pub(super) async fn approve(
    State(s): State<App>,
    Path(source): Path<Uuid>,
    req: Request,
) -> Response {
    let prepared = confirmation::prepare_closed_change(&s, req, |req| async {
        if !s.auth.as_ref().is_some_and(|admin| admin.web_model_checks) {
            return Err(http::not_found().await);
        }
        crate::setup::credential(req)
            .await
            .and_then(|input| Change::parse(source, input))
            .ok_or_else(invalid)
    })
    .await;
    match prepared {
        Ok((tag, command)) => respond(command.execute(&s, &tag).await, command.op),
        Err(response) => response.into_response(),
    }
}

pub(super) async fn read(
    State(s): State<App>,
    Path(source): Path<Uuid>,
    RawQuery(q): RawQuery,
    h: HeaderMap,
) -> http::ResponseResult {
    let owner = OwnerProjection::new(&s, &h)?;
    if !owner.admin.web_model_checks {
        return Err(http::not_found().await.into());
    }
    let filter =
        http::parse_bounded_query::<ReceiptQuery>(q.as_deref(), 64).map_err(|_| invalid())?;
    if source.is_nil() || filter.operation.is_some_and(|op| op.is_nil()) {
        return Err(invalid().into());
    }
    owner
        .fetch(
            db::current_installation_query!(closed "relay_hosted.owner_web_model_check($1,$4,$5,$6)"),
            |query| query.bind(source).bind(filter.operation),
        )
        .await
        .map(http::success)
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_model_check",
        "Invalid model check.",
    )
}

fn respond(result: sqlx::Result<Value>, op: Uuid) -> Response {
    match result.as_ref().ok().and_then(|v| v["state"].as_str()) {
        Some("approved") => http::success(json!({"applied":true,"operation_id":op})),
        Some("denied") => denied(),
        Some("invalid") => invalid(),
        Some("busy") => http::error(
            StatusCode::CONFLICT,
            "model_check_running",
            "A check is already pending.",
        ),
        Some("already_verified") => http::error(
            StatusCode::CONFLICT,
            "model_check_already_verified",
            "This model already has a current check.",
        ),
        Some("conflict") => http::error(
            StatusCode::CONFLICT,
            "model_check_changed",
            "The connection, test scope or operation changed.",
        ),
        Some("limit") => http::error(
            StatusCode::TOO_MANY_REQUESTS,
            "model_check_limit",
            "Model check limit reached.",
        ),
        _ => unavailable(),
    }
}
