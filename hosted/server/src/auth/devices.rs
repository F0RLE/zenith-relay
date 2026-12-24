use super::*;
use axum::extract::RawQuery;
use confirmation::{Execution, Mutation, MutationRejection, Outcome, Submission};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;
use zenith_relay_hosted_device::{DeviceKey, ReadScope, valid_read_scopes};

pub(super) mod observations;
pub(super) mod pool;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    operation_id: Uuid,
    device_id: Uuid,
    expected_revision: String,
    action: String,
    label: Option<String>,
    approval_code: Option<String>,
    read_scopes: Option<Vec<ReadScope>>,
    manage_pool: Option<bool>,
}

pub(super) struct Change {
    operation: Uuid,
    device: Uuid,
    revision: i64,
    action: String,
    label: Option<String>,
    device_proof: Option<[u8; 32]>,
    read_scopes: Vec<ReadScope>,
    manage_pool: bool,
}

impl confirmation::OwnerAction for Change {
    fn audit(&self) -> (&'static str, Option<Uuid>) {
        ("desktop_device", Some(self.operation))
    }
}

impl Input {
    fn command(self) -> Option<Change> {
        let revision = http::parse_nonnegative_i64(&self.expected_revision)?;
        let device_proof = self
            .approval_code
            .as_deref()
            .and_then(|code| DeviceKey::review_proof(self.device_id, code));
        if self.device_id.is_nil()
            || self.operation_id.is_nil()
            || revision > 2
            || !matches!(self.action.as_str(), "invite" | "approve" | "revoke")
            || (self.action == "invite") != self.label.is_some()
            || self.label.as_deref().is_some_and(|v| {
                v.trim() != v || v.is_empty() || v.len() > 64 || v.chars().any(char::is_control)
            })
            || (self.action == "approve") != self.approval_code.is_some()
            || self.approval_code.is_some() != device_proof.is_some()
            || self
                .read_scopes
                .as_deref()
                .is_some_and(|scopes| self.action == "revoke" || !valid_read_scopes(scopes))
            || (self.action == "revoke" && self.manage_pool == Some(true))
        {
            return None;
        }
        Some(Change {
            operation: self.operation_id,
            device: self.device_id,
            revision,
            action: self.action,
            label: self.label,
            device_proof,
            read_scopes: self.read_scopes.unwrap_or_default(),
            manage_pool: self.manage_pool.unwrap_or(false),
        })
    }
}

pub(super) async fn list(State(s): State<App>, h: HeaderMap) -> Response {
    owner_projection(
        &s,
        &h,
        db::current_installation_query!(closed "relay_hosted.owner_devices($1,$4)"),
        None,
    )
    .await
}

pub(super) async fn submit(s: App, req: Request, submission: Submission) -> http::ResponseResult {
    let prepared = confirmation::prepare_closed_change(&s, req, |req| async {
        crate::setup::credential::<Input>(req)
            .await
            .and_then(Input::command)
            .ok_or_else(invalid)
    })
    .await?;
    Ok(submission
        .run_with_pending(&s, prepared, desktop_confirmation::Command::Device)
        .await)
}

impl Mutation for Change {
    type Data = String;

    async fn execute(&self, s: &App, proof: Execution<'_>) -> Outcome<String> {
        let scopes: Vec<_> = self.read_scopes.iter().map(|s| s.as_str()).collect();
        proof.query(
            &s.origin,
            "SELECT relay_hosted.change_device($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)",
            |query| {
                query
                    .bind(self.operation)
                    .bind(self.device)
                    .bind(self.revision)
                    .bind(&self.action)
                    .bind(&self.label)
                    .bind(self.device_proof.as_ref().map(|p| p.as_slice()))
                    .bind(scopes)
                    .bind(self.manage_pool)
            },
        )
        .fetch_one(&s.pool)
        .await
        .into()
    }

    async fn respond(&self, result: sqlx::Result<String>) -> Response {
        confirmation::mutation_response(result, self.operation, invalid, |code| {
            Some(match code {
                "conflict" => MutationRejection::conflict(
                    "device_changed",
                    "The device review changed or expired.",
                ),
                "limit" => MutationRejection::Error(
                    StatusCode::TOO_MANY_REQUESTS,
                    "device_limit",
                    "Device limit reached.",
                ),
                _ => return None,
            })
        })
    }
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_pairing",
        "Invalid device review.",
    )
}

fn device_denied() -> Response {
    http::error(
        StatusCode::UNAUTHORIZED,
        "device_unauthorized",
        "Approved device with the required grant needed.",
    )
}

fn device_proof(s: &App, h: &HeaderMap) -> Option<(Uuid, Uuid, [u8; 32])> {
    if s.auth.is_none() || h.contains_key(header::COOKIE) || h.contains_key(header::ORIGIN) {
        return None;
    }
    browser::one(h, "authorization")
        .and_then(|h| h.strip_prefix("Bearer "))
        .and_then(|b| DeviceKey::presented(&s.origin, b))
}

pub(super) async fn inventory(
    State(s): State<App>,
    h: HeaderMap,
    RawQuery(q): RawQuery,
) -> Response {
    read_inventory(s, h, q, false).await
}

async fn read_inventory(s: App, h: HeaderMap, q: Option<String>, pool: bool) -> Response {
    let Some((iid, device, proof)) = device_proof(&s, &h) else {
        return device_denied();
    };
    let Ok(after) = connections::cursor(q.as_deref()) else {
        return http::error(
            StatusCode::BAD_REQUEST,
            "invalid_cursor",
            "Invalid connection cursor.",
        );
    };
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return unavailable();
    }
    let query = if pool {
        "SELECT relay_hosted.device_pool_connections($1,$2,$3,$4,$5)"
    } else {
        "SELECT relay_hosted.device_connections($1,$2,$3,$4,$5)"
    };
    match sqlx::query_scalar::<_, Option<Value>>(query)
        .bind(&s.origin)
        .bind(iid)
        .bind(device)
        .bind(proof.as_slice())
        .bind(after)
        .fetch_one(&s.pool)
        .await
    {
        Ok(Some(page)) => http::success(page),
        Ok(None) => device_denied(),
        Err(_) => unavailable(),
    }
}
