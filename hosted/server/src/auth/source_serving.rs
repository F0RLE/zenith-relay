use super::*;
use axum::extract::Path;
use confirmation::{Execution, Mutation, Outcome, Submission};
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

pub(super) struct Change {
    source: Uuid,
    operation_id: Uuid,
    revision: i64,
    action: Action,
}

impl confirmation::OwnerAction for Change {
    fn audit(&self) -> (&'static str, Option<Uuid>) {
        ("source_remove", Some(self.operation_id))
    }
}

impl confirmation::StoredAction for Change {
    fn attempts(admin: &Admin) -> &confirmation::CommandAttempts<Self> {
        &admin.source_removals
    }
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

    async fn execute_sql(
        &self,
        s: &App,
        proof: Execution<'_>,
        receipt_only: bool,
    ) -> sqlx::Result<String> {
        proof.query(
            &s.origin,
            "SELECT relay_hosted.change_source_serving($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
            |query| {
                query
                    .bind(self.source)
                    .bind(self.operation_id)
                    .bind(self.revision)
                    .bind(self.action.as_str())
            },
        )
        .bind(receipt_only)
        .fetch_one(&s.pool)
        .await
    }
}

impl Mutation for Change {
    type Data = String;

    async fn execute(&self, s: &App, proof: Execution<'_>) -> Outcome<String> {
        self.execute_sql(s, proof, false).await.into()
    }

    async fn respond(&self, result: sqlx::Result<String>) -> Response {
        match result.as_deref() {
            Ok("missing") => http::not_found().await,
            Ok("conflict") => http::error(
                StatusCode::CONFLICT,
                "source_serving_changed",
                "Source serving state changed.",
            ),
            Ok("draining") => http::error(
                StatusCode::CONFLICT,
                "source_draining",
                "Source still has work in flight.",
            ),
            Ok("not_applied") => http::error(
                StatusCode::CONFLICT,
                "source_serving_not_applied",
                "No result for that operation.",
            ),
            Ok(code) => confirmation::mutation_response(code, self.operation_id, invalid),
            Err(_) => unavailable(),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Change,
    Receipt,
    Options,
}

pub(super) async fn change(State(s): State<App>, Path(id): Path<Uuid>, req: Request) -> Response {
    submit(&s, id, req, Mode::Change).await
}

pub(super) async fn receipt(State(s): State<App>, Path(id): Path<Uuid>, req: Request) -> Response {
    submit(&s, id, req, Mode::Receipt).await
}

pub(super) async fn options(State(s): State<App>, Path(id): Path<Uuid>, req: Request) -> Response {
    submit(&s, id, req, Mode::Options).await
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_source_serving",
        "Invalid source action.",
    )
}

async fn submit(s: &App, source: Uuid, req: Request, mode: Mode) -> Response {
    let submission = match mode {
        Mode::Change | Mode::Receipt => Submission::Direct,
        Mode::Options => Submission::Options,
    };
    let prepared = match confirmation::prepare_closed_change(s, req, |req| async move {
        crate::setup::credential(req)
            .await
            .and_then(|cmd| Change::prepare(source, cmd))
            .filter(|c| submission != Submission::Options || matches!(c.action, Action::Remove))
            .ok_or_else(invalid)
    })
    .await
    {
        Ok(prepared) => prepared,
        Err(response) => return response.into_response(),
    };
    if mode == Mode::Receipt {
        let (tag, change) = prepared;
        let result = change.execute_sql(s, Execution::Session(&tag), true).await;
        return change.respond(result).await;
    }
    submission.run(s, prepared).await
}
