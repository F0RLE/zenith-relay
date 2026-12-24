use super::*;
use confirmation::{Execution, Mutation, MutationRejection, Outcome, Submission};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

pub(super) mod readiness;
pub(super) const SETUP_PAGE: &str = "/admin/operations/setup";
pub(super) const SERVICE_PAGE: &str = "/admin/service";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Transition {
    operation_id: Uuid,
    expected_revision: String,
    target: String,
    reason_code: String,
    candidate_ids: Vec<Uuid>,
}

pub(super) struct Change {
    transition: Transition,
    revision: i64,
}

impl confirmation::OwnerAction for Change {
    fn audit(&self) -> (&'static str, Option<Uuid>) {
        ("service_transition", Some(self.transition.operation_id))
    }
}

impl confirmation::StoredAction for Change {
    fn attempts(admin: &Admin) -> &confirmation::CommandAttempts<Self> {
        &admin.transitions
    }
}

impl Change {
    async fn parse(req: Request) -> Option<Self> {
        let transition = crate::setup::credential::<Transition>(req).await?;
        let revision = parse_revision(&transition.expected_revision)?;
        if revision == 0
            || transition.operation_id.is_nil()
            || transition.candidate_ids.len() > 16
            || transition.candidate_ids.iter().any(Uuid::is_nil)
        {
            return None;
        }
        Some(Self {
            transition,
            revision,
        })
    }
}

pub(super) async fn read(State(s): State<App>, headers: HeaderMap) -> http::ResponseResult {
    let (mode, revision): (String, i64) = OwnerProjection::new(&s, &headers)?
        .fetch_scalar(
            db::current_installation_query!(closed
                "(SELECT ROW(v.mode,v.revision) FROM relay_hosted.owner_service_view($1,$4) v)"
            ),
            std::convert::identity,
        )
        .await?;
    Ok(http::success(json!({
        "mode":mode,"revision":revision.to_string(),"identity_configured":s.customer.is_some(),
    })))
}

pub(super) async fn read_api_access(
    State(s): State<App>,
    headers: HeaderMap,
) -> http::ResponseResult {
    let cookie = OwnerCookie::read(&s, &headers).map_err(|_| denied())?;
    api_access(&s, &cookie.session_tag(), None).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApiAccess {
    enabled: bool,
}

pub(super) async fn change_api_access(State(s): State<App>, req: Request) -> http::ResponseResult {
    let tag = owner_mutation(&s, req.headers()).map_err(|error| error.response())?;
    let change = crate::setup::credential::<ApiAccess>(req)
        .await
        .ok_or_else(|| {
            http::error(
                StatusCode::BAD_REQUEST,
                "invalid_api_access",
                "Expected a boolean enabled setting.",
            )
        })?;
    api_access(&s, &tag, Some(change.enabled)).await
}

async fn api_access(s: &App, tag: &hmac::Tag, enabled: Option<bool>) -> http::ResponseResult {
    let result: Option<bool> =
        sqlx::query_scalar("SELECT relay_hosted.owner_customer_api($1,$2,$3)")
            .bind(&s.origin)
            .bind(tag.as_ref())
            .bind(enabled)
            .fetch_one(&s.pool)
            .await
            .map_err(|_| unavailable())?;
    let enabled = result.ok_or_else(denied)?;
    Ok(http::success(json!({"enabled":enabled})))
}

pub(super) async fn submit(s: App, req: Request, submission: Submission) -> http::ResponseResult {
    let prepared = confirmation::prepare_closed_change(&s, req, |req| async {
        Change::parse(req).await.ok_or_else(invalid)
    })
    .await?;
    Ok(submission.run(&s, prepared).await)
}

impl Mutation for Change {
    type Data = String;

    async fn execute(&self, s: &App, proof: Execution<'_>) -> Outcome<String> {
        let cmd = &self.transition;
        proof.query(
            &s.origin,
            "SELECT relay_hosted.transition_customer_scope($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)",
            |query| {
                query
                    .bind(cmd.operation_id)
                    .bind(self.revision)
                    .bind(&cmd.target)
                    .bind(&cmd.reason_code)
                    .bind(&cmd.candidate_ids)
                    .bind(s.customer.as_ref().map(|c| c.provider_id()))
                    .bind(s.customer.as_ref().map(|c| c.binding()))
            },
        )
        .fetch_one(&s.pool)
        .await
        .into()
    }

    async fn respond(&self, result: sqlx::Result<String>) -> Response {
        confirmation::mutation_response(result, self.transition.operation_id, invalid, |code| {
            (code == "conflict").then_some(MutationRejection::conflict(
                "revision_conflict",
                "The service configuration changed.",
            ))
        })
    }
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_scope",
        "Invalid identity scope.",
    )
}
