use super::*;
use axum::extract::RawQuery;
use confirmation::{Execution, Submission};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    payment_id: Option<Uuid>,
    before: Option<Uuid>,
}

pub(super) async fn list(
    State(s): State<App>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> http::ResponseResult {
    let owner = OwnerProjection::new(&s, &headers)?;
    let filter = http::parse_bounded_query::<Filter>(raw.as_deref(), 96).map_err(|_| invalid())?;
    match owner
        .fetch(
            db::current_installation_query!(closed "relay_hosted.owner_refund_cases($1,$4,$5,$6)"),
            |query| query.bind(filter.payment_id).bind(filter.before),
        )
        .await?
    {
        Value::Array(rows) => Ok(http::cursor_page("items", rows)),
        _ => Err(unavailable().into()),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    operation_id: Uuid,
    expected_state: String,
    action: String,
}

pub(super) struct Decision {
    id: Uuid,
    body: Review,
}

impl confirmation::OwnerAction for Decision {
    fn audit(&self) -> (&'static str, Option<Uuid>) {
        ("payment_refund", Some(self.body.operation_id))
    }
}

impl Decision {
    fn parse(id: Uuid, body: Review) -> Option<Self> {
        (!body.operation_id.is_nil()
            && body.expected_state == "requested"
            && matches!(body.action.as_str(), "approve" | "decline"))
        .then_some(Self { id, body })
    }

    pub(super) async fn execute(&self, s: &App, proof: Execution<'_>) -> sqlx::Result<String> {
        let result = proof
            .query(
                &s.origin,
                "SELECT relay_hosted.review_payment_refund($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
                |query| {
                    query
                        .bind(self.id)
                        .bind(self.body.operation_id)
                        .bind(&self.body.expected_state)
                        .bind(&self.body.action)
                },
            )
            .fetch_one(&s.pool)
            .await;
        match result {
            Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("RH004") => {
                Ok("balance".into())
            }
            other => other,
        }
    }

    pub(super) async fn respond(&self, result: sqlx::Result<String>) -> Response {
        respond(result, self.body.operation_id).await
    }
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_refund",
        "Invalid refund review.",
    )
}

pub(super) async fn submit(
    s: App,
    id: String,
    req: Request,
    submission: Submission,
) -> http::ResponseResult {
    let (tag, decision) =
        confirmation::prepare_path_change(&s, &id, req, Decision::parse, invalid).await?;
    Ok(payment_confirmation::Command::Refund(decision)
        .submit(&s, tag, submission)
        .await)
}

async fn respond(result: sqlx::Result<String>, operation_id: Uuid) -> Response {
    match result.as_deref() {
        Ok("missing") => http::not_found().await,
        Ok("conflict") => http::error(
            StatusCode::CONFLICT,
            "refund_conflict",
            "The refund request has changed.",
        ),
        Ok("remainder") => http::error(
            StatusCode::CONFLICT,
            "refund_remainder",
            "The amount exceeds the refundable credit.",
        ),
        Ok("balance") => http::error(
            StatusCode::CONFLICT,
            "refund_balance",
            "The wallet has insufficient available funds.",
        ),
        Ok("unavailable") => http::error(
            StatusCode::FORBIDDEN,
            "refund_closed",
            "Refunds are limited to local qualification.",
        ),
        Ok(code) => confirmation::mutation_response(code, operation_id, invalid),
        Err(_) => unavailable(),
    }
}
