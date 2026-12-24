use super::*;
use confirmation::MutationRejection;
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Pause,
    Resume,
    Park,
    Trash,
    Restore,
    Remove,
}

impl Action {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Park => "park",
            Self::Trash => "trash",
            Self::Restore => "restore",
            Self::Remove => "remove",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestChange {
    operation_id: Uuid,
    expected_revision: String,
    action: Action,
}

struct Change {
    source: Uuid,
    operation_id: Uuid,
    revision: i64,
    action: Action,
}

impl Change {
    fn prepare(source: Uuid, cmd: RequestChange) -> Option<Self> {
        if source.is_nil() || cmd.operation_id.is_nil() {
            return None;
        }
        Some(Self {
            source,
            operation_id: cmd.operation_id,
            revision: parse_revision(&cmd.expected_revision)?,
            action: cmd.action,
        })
    }

    async fn execute(self, s: &App, tag: hmac::Tag, receipt_only: bool) -> Response {
        let result =
            sqlx::query_scalar("SELECT relay_hosted.change_source_serving($1,$2,$3,$4,$5,$6,$7)")
                .bind(&s.origin)
                .bind(tag.as_ref())
                .bind(self.source)
                .bind(self.operation_id)
                .bind(self.revision)
                .bind(self.action.as_str())
                .bind(receipt_only)
                .fetch_one(&s.pool)
                .await;
        confirmation::mutation_response(result, self.operation_id, invalid, |code| {
            Some(match code {
                "missing" => MutationRejection::Missing,
                "conflict" => MutationRejection::conflict(
                    "source_serving_changed",
                    "Source serving state changed.",
                ),
                "draining" => MutationRejection::conflict(
                    "source_draining",
                    "Source still has work in flight.",
                ),
                "not_applied" => MutationRejection::conflict(
                    "source_serving_not_applied",
                    "No result for that operation.",
                ),
                _ => return None,
            })
        })
    }
}

pub(super) async fn change(
    State(s): State<App>,
    http::PathId(id): http::PathId,
    req: Request,
) -> Response {
    submit(&s, id, req, false).await
}

pub(super) async fn receipt(
    State(s): State<App>,
    http::PathId(id): http::PathId,
    req: Request,
) -> Response {
    submit(&s, id, req, true).await
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_source_serving",
        "Invalid source action.",
    )
}

async fn submit(s: &App, source: Uuid, req: Request, receipt_only: bool) -> Response {
    match confirmation::prepare_closed_change(s, req, |req| async move {
        crate::setup::credential(req)
            .await
            .and_then(|cmd| Change::prepare(source, cmd))
            .ok_or_else(invalid)
    })
    .await
    {
        Ok((tag, change)) => change.execute(s, tag, receipt_only).await,
        Err(response) => response.into_response(),
    }
}
