use super::*;
use axum::extract::Path;
use confirmation::{Execution, Mutation, Outcome, Submission};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

pub(super) async fn read(
    State(s): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> http::ResponseResult {
    let owner = OwnerProjection::new(&s, &headers)?;
    let Ok(id) = Uuid::parse_str(&id) else {
        return Err(http::not_found().await.into());
    };
    let value = owner
        .fetch(
            db::current_installation_query!(closed "relay_hosted.owner_customer_case($1,$4,$5)"),
            |query| query.bind(id),
        )
        .await?;
    if value["error"] == "not_found" {
        return Err(http::not_found().await.into());
    }
    Ok(http::success(value))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    operation_id: Uuid,
    expected_revision: String,
    action: String,
    reason_code: String,
}

pub(super) struct Change {
    target: Uuid,
    operation: Uuid,
    expected: i64,
    action: String,
    reason: String,
}

impl confirmation::OwnerAction for Change {
    fn audit(&self) -> (&'static str, Option<Uuid>) {
        ("customer_access", Some(self.operation))
    }
}

impl confirmation::StoredAction for Change {
    fn attempts(admin: &Admin) -> &confirmation::CommandAttempts<Self> {
        &admin.customer_changes
    }
}

impl Change {
    fn parse(target: Uuid, raw: Input) -> Option<Self> {
        let expected = parse_revision(&raw.expected_revision)?;
        (!target.is_nil()
            && !raw.operation_id.is_nil()
            && expected > 0
            && matches!(
                (raw.action.as_str(), raw.reason_code.as_str()),
                ("suspend", "security_review" | "policy_review")
                    | ("reinstate", "review_complete")
                    | ("close", "verified_customer_request")
            ))
        .then_some(Self {
            target,
            operation: raw.operation_id,
            expected,
            action: raw.action,
            reason: raw.reason_code,
        })
    }
}

impl Mutation for Change {
    type Data = String;

    async fn execute(&self, s: &App, proof: Execution<'_>) -> Outcome<String> {
        proof.query(
            &s.origin,
            "SELECT relay_hosted.change_customer_access($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
            |query| {
                query
                    .bind(self.target)
                    .bind(self.operation)
                    .bind(self.expected)
                    .bind(&self.action)
                    .bind(&self.reason)
            },
        )
        .fetch_one(&s.pool)
        .await
        .into()
    }

    async fn respond(&self, result: sqlx::Result<String>) -> Response {
        match result.as_deref() {
            Ok("applied") => http::success(json!({
                "applied":true,"operation_id":self.operation,"workspace_id":self.target,
                "revision":(self.expected+1).to_string()
            })),
            Ok("conflict") => http::error(
                StatusCode::CONFLICT,
                "customer_access_changed",
                "Customer access changed. Review the current case.",
            ),
            Ok("denied") => denied(),
            Ok("not_found") => http::not_found().await,
            Ok("invalid") => invalid(),
            Ok(code) => confirmation::error(code).unwrap_or_else(unavailable),
            Err(_) => unavailable(),
        }
    }
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_customer_access",
        "Invalid customer access change.",
    )
}

pub(super) async fn submit(
    s: App,
    id: String,
    req: Request,
    submission: Submission,
) -> http::ResponseResult {
    let prepared = confirmation::prepare_path_change(&s, &id, req, Change::parse, invalid).await?;
    Ok(submission.run(&s, prepared).await)
}
