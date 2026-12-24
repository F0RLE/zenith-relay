use super::*;
use confirmation::{Execution, Mutation, MutationRejection, Outcome};
use ring::{
    digest::{SHA256, digest},
    rand::SecureRandom,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    path::PathBuf,
    sync::{LazyLock, Mutex},
};
use uuid::Uuid;
use zenith_relay_worker::Sampler;
use zeroize::Zeroizing;

const INSTALLER: &str = include_str!("../../../deploy/installer/worker.sh");
static PRIMARY: LazyLock<Mutex<Sampler>> = LazyLock::new(Mutex::default);

// Only a Linux package staged alongside the current Hosted executable can be
// distributed. Never serve a filesystem path selected by a browser or a node.
static DIST: LazyLock<Option<(PathBuf, [u8; 32])>> = LazyLock::new(|| {
    let file = std::env::current_exe()
        .ok()?
        .parent()?
        .join("zenith-relay-worker");
    let metadata = file.symlink_metadata().ok()?;
    if !metadata.is_file() || !(64..=64 * 1024 * 1024).contains(&metadata.len()) {
        return None;
    }
    let bytes = std::fs::read(&file).ok()?;
    if !bytes.starts_with(b"\x7fELF\x02\x01") || bytes.get(18..20)? != [62, 0] {
        return None;
    }
    Some((file, digest(&SHA256, &bytes).as_ref().try_into().ok()?))
});

pub(super) fn routes() -> Router<App> {
    let app = Router::new()
        .route("/api/hosted/v1/admin/operations/workers", get(list))
        .route(
            "/api/hosted/v1/admin/operations/workers/options",
            post(options),
        )
        .route(
            "/api/hosted/v1/admin/operations/workers/{id}/verify",
            post(confirmation::verify_mutation::<Change>),
        );
    if let Some((path, _)) = DIST.as_ref() {
        return app
            .route("/api/hosted/v1/worker/install", get(|| async { INSTALLER }))
            .route_service(
                "/api/hosted/v1/worker/linux-amd64",
                tower_http::services::ServeFile::new(path),
            );
    }
    app
}

async fn list(State(s): State<App>, headers: HeaderMap) -> http::ResponseResult {
    let cookie = OwnerCookie::read(&s, &headers).map_err(|_| denied())?;
    let (rows, load) = sqlx::query_as::<_, (Option<Value>, Option<Value>)>(
        "SELECT relay_hosted.owner_workers($1,$2),relay_hosted.owner_executor_load($1,$2)",
    )
    .bind(&s.origin)
    .bind(cookie.session_tag().as_ref())
    .fetch_one(&s.pool)
    .await
    .map_err(|_| unavailable())?;
    let rows = rows.ok_or_else(denied)?;
    // This host isn't a worker registration: no worker ID or mutation target.
    let primary =
        tokio::task::spawn_blocking(|| PRIMARY.lock().ok().map(|mut sampler| sampler.sample()))
            .await
            .ok()
            .flatten();
    Ok(http::success(json!({
        "primary":{"version":env!("CARGO_PKG_VERSION"),"host":primary,"load":load},
        "workers":rows, "build":DIST.as_ref().map(|(_, hash)| hex::encode(hash)),
        "secure":s.origin.starts_with("https://"),
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    Add,
    Pause,
    Resume,
    Resize,
    Auto,
    Rename,
    Remove,
    Update,
}

impl Action {
    fn names(&self) -> (&'static str, &'static str) {
        match self {
            Self::Add => ("add", "worker_add"),
            Self::Pause => ("pause", "worker_pause"),
            Self::Resume => ("resume", "worker_resume"),
            Self::Remove => ("remove", "worker_remove"),
            Self::Resize => ("resize", "worker_resize"),
            Self::Auto => ("auto", "worker_auto"),
            Self::Rename => ("rename", "worker_rename"),
            Self::Update => ("update", "worker_update"),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    operation_id: Uuid,
    id: Uuid,
    action: Action,
    revision: String,
    label: Option<String>,
    slots: Option<i32>,
}

pub(super) struct Change {
    input: Input,
    revision: i64,
    origin: String,
    ticket: Option<Zeroizing<[u8; 32]>>,
    targets: String,
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_worker",
        "Invalid worker settings.",
    )
}

async fn options(State(s): State<App>, req: Request) -> http::ResponseResult {
    let (tag, input) = confirmation::prepare_closed_change(&s, req, |req| async {
        crate::setup::credential::<Input>(req)
            .await
            .ok_or_else(invalid)
    })
    .await?;
    let revision = parse_revision(&input.revision).ok_or_else(invalid)?;
    let adding = matches!(input.action, Action::Add);
    let origin = s.origin.trim_end_matches('/').to_owned();
    if input.id.is_nil()
        || input.operation_id.is_nil()
        || (revision == 0) != adding
        || matches!(input.action, Action::Add | Action::Rename) != input.label.is_some()
        || input.label.as_ref().is_some_and(|v| {
            v.trim() != v
                || !(1..=48).contains(&v.chars().count())
                || v.chars().any(char::is_control)
        })
        || (!adding && matches!(input.action, Action::Resize) != input.slots.is_some())
        || input.slots.is_some_and(|v| !(1..=32).contains(&v))
        || matches!(input.action, Action::Update) && DIST.is_none()
        || adding && (!origin.starts_with("https://") || origin.contains('\''))
    {
        return Err(invalid().into());
    }
    let ticket = if adding {
        let mut token = Zeroizing::new([0u8; 32]);
        SystemRandom::new()
            .fill(&mut *token)
            .map_err(|_| unavailable())?;
        Some(token)
    } else {
        None
    };
    Ok(confirmation::start(
        &s,
        tag,
        Change {
            input,
            revision,
            origin,
            ticket,
            targets: s
                .auth
                .as_ref()
                .ok_or_else(unavailable)?
                .worker_targets
                .clone(),
        },
    )
    .await)
}

impl confirmation::OwnerAction for Change {
    fn audit(&self) -> (&'static str, Option<Uuid>) {
        (self.input.action.names().1, Some(self.input.operation_id))
    }
}

impl confirmation::StoredAction for Change {
    fn attempts(admin: &Admin) -> &confirmation::CommandAttempts<Self> {
        &admin.worker_changes
    }
}

impl Mutation for Change {
    type Data = String;

    async fn execute(&self, s: &App, proof: Execution<'_>) -> Outcome<String> {
        let cmd = &self.input;
        let hash = self
            .ticket
            .as_ref()
            .map(|ticket| digest(&SHA256, &**ticket));
        let commitment = if matches!(cmd.action, Action::Update) {
            DIST.as_ref().map(|(_, h)| h.as_slice())
        } else {
            hash.as_ref().map(AsRef::as_ref)
        };
        proof.query(&s.origin,
            "SELECT relay_hosted.change_worker($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)",
            |q| q.bind(cmd.operation_id).bind(cmd.id).bind(self.revision).bind(cmd.action.names().0)
                .bind(&cmd.label).bind(cmd.slots).bind(commitment))
            .fetch_one(&s.pool).await.into()
    }

    async fn respond(&self, result: sqlx::Result<String>) -> Response {
        let id = self.input.id;
        let origin = &self.origin;
        if matches!(result.as_deref(), Ok("applied"))
            && let Some(ticket) = &self.ticket
        {
            let token = Zeroizing::new(hex::encode(**ticket));
            let pins = if self.targets.is_empty() {
                String::new()
            } else {
                format!(" '{}'", self.targets)
            };
            let command = if let Some((_, hash)) = DIST.as_ref() {
                let installer = hex::encode(digest(&SHA256, INSTALLER.as_bytes()));
                let binary = hex::encode(hash);
                format!(
                    "(set -eu; f=$(mktemp); trap 'rm -f -- \"$f\"' EXIT; curl -qfsS --proto '=https' '{origin}/api/hosted/v1/worker/install' -o \"$f\"; echo \"{installer}  $f\" | sha256sum -c -; sudo -v; printf '%s\\n' '{}' | sudo -n bash \"$f\" '{origin}' '{id}' '{binary}'{pins})",
                    token.as_str()
                )
            } else {
                format!(
                    "printf '%s\\n' '{}' | zenith-relay-worker enroll '{origin}' '{id}'{pins} && zenith-relay-worker serve",
                    token.as_str()
                )
            };
            return http::success(
                json!({"applied":true,"operation_id":self.input.operation_id,"command":command}),
            );
        }
        confirmation::mutation_response(result, self.input.operation_id, invalid, |code| match code
        {
            "conflict" => Some(MutationRejection::conflict(
                "worker_changed",
                "Refresh the worker list.",
            )),
            "limit" => Some(MutationRejection::Error(
                StatusCode::TOO_MANY_REQUESTS,
                "worker_limit",
                "Worker limit reached.",
            )),
            _ => None,
        })
    }
}
