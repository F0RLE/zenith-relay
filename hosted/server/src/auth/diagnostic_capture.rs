use super::*;
use crate::config::CaptureLimits;
use axum::{
    body::to_bytes,
    extract::{Path, RawQuery},
};
use confirmation::{Execution, Mutation, Outcome, Submission};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    request_id: Uuid,
    operation_id: Uuid,
    reason: Reason,
    seconds: i32,
}

pub(super) struct Command {
    start: Start,
    limits: Option<CaptureLimits>,
}

impl confirmation::OwnerAction for Command {
    fn audit(&self) -> (&'static str, Option<Uuid>) {
        ("diagnostic_capture", Some(self.start.operation_id))
    }
}

impl confirmation::StoredAction for Command {
    fn attempts(admin: &Admin) -> &confirmation::CommandAttempts<Self> {
        &admin.capture_starts
    }
}

impl Command {
    async fn parse(req: Request, limits: Option<CaptureLimits>) -> Option<Self> {
        if req.uri().query().is_some()
            || browser::one(req.headers(), "content-type").and_then(|v| v.split(';').next())
                != Some("application/json")
        {
            return None;
        }
        let bytes = tokio::time::timeout(Duration::from_secs(5), to_bytes(req.into_body(), 512))
            .await
            .ok()?
            .ok()?;
        let start: Start = serde_json::from_slice(&bytes).ok()?;
        if start.operation_id.is_nil()
            || start.request_id.is_nil()
            || !(1..=1800).contains(&start.seconds)
        {
            return None;
        }
        Some(Self { start, limits })
    }
}

impl Mutation for Command {
    type Data = Option<Value>;

    async fn execute(&self, s: &App, proof: Execution<'_>) -> Outcome<Option<Value>> {
        let result = proof.query(
            &s.origin,
            "SELECT relay_hosted.start_diagnostic_capture($1,$2,$3,$4,$5::text::relay_hosted.capture_reason,
                $6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)",
            |query| {
                query
                    .bind(self.start.operation_id)
                    .bind(self.start.request_id)
                    .bind(self.start.reason.code())
                    .bind(self.start.seconds)
                    .bind(self.limits.map(|c| c.max_seconds))
                    .bind(self.limits.map(|c| c.max_events))
                    .bind(self.limits.map(|c| c.max_bytes))
                    .bind(self.limits.map(|c| c.max_events_per_second))
            },
        )
        .fetch_one(&s.pool)
        .await;
        Outcome::with_code(result, |value| value.as_ref()?.get("error")?.as_str())
    }

    async fn respond(&self, result: sqlx::Result<Option<Value>>) -> Response {
        response(result).await
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reason {
    RequestTiming,
    StreamInterruption,
    PendingOutcome,
}

impl Reason {
    fn code(&self) -> &'static str {
        match self {
            Self::RequestTiming => "request_timing",
            Self::StreamInterruption => "stream_interruption",
            Self::PendingOutcome => "pending_outcome",
        }
    }
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_capture",
        "Invalid diagnostic capture request.",
    )
}

async fn response(data: Result<Option<Value>, sqlx::Error>) -> Response {
    match projection::required(data) {
        Ok(data) => respond(data).await,
        Err(response) => response.into_response(),
    }
}

async fn respond(data: Value) -> Response {
    let (status, code, message) = match data.get("error").and_then(Value::as_str) {
        None => return http::success(data),
        Some("invalid_capture") => return invalid(),
        Some("not_found") => return http::not_found().await,
        Some("capture_disabled") => (
            StatusCode::CONFLICT,
            "capture_disabled",
            "Diagnostic capture is not configured.",
        ),
        Some("capture_busy") => (
            StatusCode::CONFLICT,
            "capture_busy",
            "A diagnostic capture is already active.",
        ),
        Some("capture_request_unavailable") => (
            StatusCode::CONFLICT,
            "capture_request_unavailable",
            "The request is not in progress.",
        ),
        Some("capture_conflict") => (
            StatusCode::CONFLICT,
            "capture_conflict",
            "The operation has a different capture scope.",
        ),
        Some("capture_retired") => (
            StatusCode::CONFLICT,
            "capture_retired",
            "This capture is no longer retained.",
        ),
        Some("capture_history_full") => (
            StatusCode::TOO_MANY_REQUESTS,
            "capture_history_full",
            "The diagnostic capture retention limit was reached.",
        ),
        Some(code) => return confirmation::error(code).unwrap_or_else(unavailable),
    };
    http::error(status, code, message)
}

pub(super) async fn list(
    State(s): State<App>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> http::ResponseResult {
    read(&s, &headers, query, None).await
}

pub(super) async fn detail(
    State(s): State<App>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    Path(id): Path<String>,
) -> http::ResponseResult {
    read(&s, &headers, query, Some(&id)).await
}

async fn read(
    s: &App,
    headers: &HeaderMap,
    query: Option<String>,
    raw: Option<&str>,
) -> http::ResponseResult {
    let owner = OwnerProjection::new(s, headers)?;
    if query.is_some() {
        return Err(invalid().into());
    }
    let id = match raw.map(Uuid::parse_str).transpose() {
        Ok(id) => id,
        Err(_) => return Err(http::not_found().await.into()),
    };
    let mut data = owner
        .fetch(
            db::current_installation_query!(closed "relay_hosted.owner_diagnostic_captures($1,$4,$5)"),
            |query| query.bind(id),
        )
        .await?;
    if id.is_none()
        && let Some(object) = data.as_object_mut()
    {
        object.insert("config".into(), serde_json::json!(s.capture));
    }
    Ok(respond(data).await)
}

pub(super) async fn submit(s: App, req: Request, submission: Submission) -> http::ResponseResult {
    let prepared = confirmation::prepare_closed_change(&s, req, |req| async {
        Command::parse(req, s.capture).await.ok_or_else(invalid)
    })
    .await?;
    Ok(submission.run(&s, prepared).await)
}

pub(super) async fn verify(
    State(s): State<App>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Response, confirmation::VerifyError> {
    let (command, proof) = confirmation::verify::<Command>(&s, &id, req).await?;
    if command.limits != s.capture {
        return Ok(http::error(
            StatusCode::CONFLICT,
            "capture_limits_changed",
            "Review the current diagnostic capture limits.",
        ));
    }
    Ok(command.apply_confirmed(&s, &proof).await)
}

pub(super) async fn stop(
    State(s): State<App>,
    Path(raw): Path<String>,
    req: Request,
) -> http::ResponseResult {
    let (proof, id) = confirmation::prepare_closed_change(&s, req, |req| async move {
        let Ok(id) = Uuid::parse_str(&raw) else {
            return Err(http::not_found().await);
        };
        if req.uri().query().is_some()
            || !matches!(
                tokio::time::timeout(Duration::from_secs(5), to_bytes(req.into_body(), 0)).await,
                Ok(Ok(v)) if v.is_empty()
            )
        {
            return Err(invalid());
        }
        Ok(id)
    })
    .await?;
    Ok(response(
        sqlx::query_scalar("SELECT relay_hosted.stop_diagnostic_capture($1,$2,$3)")
            .bind(&s.origin)
            .bind(proof.as_ref())
            .bind(id)
            .fetch_one(&s.pool)
            .await,
    )
    .await)
}
