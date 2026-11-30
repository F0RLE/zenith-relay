use super::*;
use confirmation::{Execution, Mutation, Outcome, Submission};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;
use zenith_relay_hosted_device::{CopyPlan, CopyReview, MAX_COPY_BATCH, valid_copy_plans};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewInput {
    code: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchInput {
    codes: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovalInput {
    code: String,
    operation_id: Uuid,
    expected_device_revision: String,
}

struct Review {
    plan: CopyPlan,
    verifier: [u8; 32],
    commitment: [u8; 32],
}

pub(super) struct Approval {
    review: Review,
    revision: i64,
}

impl Review {
    fn parse(s: &App, code: &str) -> Option<Self> {
        let review = CopyReview::from_code(code).filter(|r| r.plan.origin == s.origin)?;
        Some(Self {
            verifier: review.verifier_bytes()?,
            commitment: review.commitment_bytes()?,
            plan: review.plan,
        })
    }

    async fn submit<'e>(
        &self,
        executor: impl sqlx::PgExecutor<'e>,
        origin: &str,
        proof: Execution<'_>,
        revision: Option<i64>,
    ) -> Result<Value, sqlx::Error> {
        let p = &self.plan;
        proof.query(
            origin,
            "SELECT relay_hosted.review_source_copy($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)",
            |query| {
                query
                    .bind(p.installation_id)
                    .bind(p.device_id)
                    .bind(p.operation_id)
                    .bind(p.source_id)
                    .bind(sqlx::types::Json(p))
                    .bind(self.verifier.as_slice())
                    .bind(self.commitment.as_slice())
                    .bind(revision)
            },
        )
        .fetch_one(executor)
        .await
    }
}

impl ApprovalInput {
    fn command(self, s: &App) -> Option<Approval> {
        let review = Review::parse(s, &self.code)?;
        let revision = http::parse_nonnegative_i64(&self.expected_device_revision)?;
        if self.operation_id != review.plan.operation_id || !(1..=3).contains(&revision) {
            return None;
        }
        Some(Approval { review, revision })
    }
}

impl confirmation::OwnerAction for Approval {
    fn audit(&self) -> (&'static str, Option<Uuid>) {
        ("desktop_copy", Some(self.review.plan.operation_id))
    }
}

impl Mutation for Approval {
    type Data = Value;

    async fn execute(&self, s: &App, proof: Execution<'_>) -> Outcome<Value> {
        let result = self
            .review
            .submit(&s.pool, &s.origin, proof, Some(self.revision))
            .await;
        Outcome::with_code(result, |value| value["state"].as_str())
    }

    async fn respond(&self, result: sqlx::Result<Value>) -> Response {
        outcome(result, Some(self.review.plan.operation_id))
    }
}

pub(super) async fn review(State(s): State<App>, request: Request) -> http::ResponseResult {
    let (tag, review) = confirmation::prepare_closed_change(&s, request, |request| async {
        crate::setup::credential::<PreviewInput>(request)
            .await
            .and_then(|input| Review::parse(&s, &input.code))
            .ok_or_else(invalid)
    })
    .await?;
    Ok(outcome(
        review
            .submit(&s.pool, &s.origin, Execution::Session(&tag), None)
            .await,
        None,
    ))
}

pub(super) async fn review_batch(State(s): State<App>, request: Request) -> http::ResponseResult {
    let (tag, reviews) = confirmation::prepare_closed_change(&s, request, |request| async {
        crate::setup::credential::<BatchInput>(request)
            .await
            .filter(|input| (1..=MAX_COPY_BATCH).contains(&input.codes.len()))
            .and_then(|input| {
                input
                    .codes
                    .iter()
                    .map(|code| Review::parse(&s, code))
                    .collect::<Option<Vec<_>>>()
            })
            .filter(|rows| valid_copy_plans(rows.iter().map(|review| &review.plan)))
            .ok_or_else(invalid)
    })
    .await?;
    let mut tx = s.pool.begin().await.map_err(|_| unavailable())?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(|_| unavailable())?;
    let mut items = Vec::with_capacity(reviews.len());
    for review in reviews {
        let result = review
            .submit(&mut *tx, &s.origin, Execution::Session(&tag), None)
            .await
            .map_err(|_| unavailable())?;
        match result["state"].as_str() {
            Some("conflict") => items.push(json!({"state":"conflict","plan":review.plan})),
            Some(state) if is_review_state(state) => items.push(result),
            _ => return Ok(outcome(Ok(result), None)),
        }
    }
    tx.commit().await.map_err(|_| unavailable())?;
    Ok(http::success(json!({"items":items})))
}

async fn prepare_command(s: &App, request: Request) -> http::ResponseResult<(hmac::Tag, Approval)> {
    confirmation::prepare_closed_change(s, request, |request| async {
        crate::setup::credential::<ApprovalInput>(request)
            .await
            .and_then(|input| input.command(s))
            .ok_or_else(invalid)
    })
    .await
}

pub(super) async fn options(State(s): State<App>, request: Request) -> Response {
    let prepared = match prepare_command(&s, request).await {
        Ok(prepared) => prepared,
        Err(response) => return response.into_response(),
    };
    Submission::Options
        .run_with_pending(&s, prepared, desktop_confirmation::Command::Copy)
        .await
}

pub(super) async fn cancel(State(s): State<App>, request: Request) -> Response {
    let (tag, command) = match prepare_command(&s, request).await {
        Ok(prepared) => prepared,
        Err(response) => return response.into_response(),
    };
    let review = command.review;
    let p = &review.plan;
    let result: sqlx::Result<String> = sqlx::query_scalar(
        "SELECT relay_hosted.cancel_source_copy($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
    )
    .bind(&s.origin)
    .bind(tag.as_ref())
    .bind(p.installation_id)
    .bind(p.device_id)
    .bind(p.operation_id)
    .bind(p.source_id)
    .bind(sqlx::types::Json(p))
    .bind(review.verifier.as_slice())
    .bind(review.commitment.as_slice())
    .bind(command.revision)
    .fetch_one(&s.pool)
    .await;
    match result.as_deref() {
        Ok(state @ ("cancelled" | "committed" | "expired")) => {
            http::success(json!({"state":state,"operation_id":p.operation_id}))
        }
        _ => outcome(
            result.map(|state| json!({"state":state})),
            Some(p.operation_id),
        ),
    }
}

fn is_review_state(state: &str) -> bool {
    matches!(
        state,
        "awaiting_approval" | "approved" | "expired" | "cancelled" | "committed"
    )
}

fn outcome(result: Result<Value, sqlx::Error>, op: Option<Uuid>) -> Response {
    let Ok(data) = result else {
        return unavailable();
    };
    match (data["state"].as_str(), op) {
        (Some("applied"), Some(id)) => confirmation::receipt(id),
        (Some(state), None) if is_review_state(state) => http::success(data),
        (Some("denied"), _) => denied(),
        (Some("invalid"), _) => invalid(),
        (Some("conflict"), _) => http::error(
            StatusCode::CONFLICT,
            "copy_changed",
            "Source copy already exists or the device is no longer eligible.",
        ),
        (Some("limit"), _) => http::error(
            StatusCode::TOO_MANY_REQUESTS,
            "copy_limit",
            "Pending copy limit reached.",
        ),
        (Some(other), _) => confirmation::error(other).unwrap_or_else(unavailable),
        _ => unavailable(),
    }
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_copy_review",
        "Invalid source copy review.",
    )
}
