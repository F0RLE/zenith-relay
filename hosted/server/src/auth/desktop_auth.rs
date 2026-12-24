//! Owner authentication and installation consent are independent requirements.
//! No renderer flag, device pairing, origin header or user agent conveys trust.
use super::*;
use axum::{
    body::{Body, to_bytes},
    extract::MatchedPath,
};
use confirmation::{Execution, Mutation, MutationRejection, Outcome, Submission};
use serde::Deserialize;
use uuid::Uuid;
use zenith_relay_hosted_device::authorization::{
    Challenge, LIFETIME_MS, Operation, operation, protected_route,
};

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) struct Binding(pub Option<Uuid>);

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_desktop_authorization",
        "Invalid application approval.",
    )
}

pub(super) fn required() -> Response {
    http::error(
        StatusCode::FORBIDDEN,
        "trusted_desktop_required",
        "Approve this action in a trusted Relay Desktop.",
    )
}

pub(super) async fn access(s: &App, tag: &hmac::Tag) -> sqlx::Result<Option<Value>> {
    sqlx::query_scalar("SELECT relay_hosted.desktop_access($1,$2)")
        .bind(&s.origin)
        .bind(tag.as_ref())
        .fetch_one(&s.pool)
        .await
}

pub(super) async fn list(State(s): State<App>, h: HeaderMap) -> Response {
    owner_projection(
        &s,
        &h,
        db::current_installation_query!(closed "relay_hosted.desktop_access($1,$4)"),
        None,
    )
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Change {
    operation_id: Uuid,
    action: String,
    grant: Uuid,
    public_key: Option<String>,
}

impl confirmation::OwnerAction for Change {
    fn audit(&self) -> (&'static str, Option<Uuid>) {
        ("desktop_trust", Some(self.operation_id))
    }
}

pub(super) async fn change(State(s): State<App>, req: Request) -> http::ResponseResult {
    submit(s, req, None).await
}

pub(super) async fn enable(
    State(s): State<App>,
    axum::Extension(binding): axum::Extension<Binding>,
    req: Request,
) -> http::ResponseResult {
    let grant = binding.0.ok_or_else(required)?;
    if s.auth
        .as_ref()
        .is_some_and(|admin| admin.local_accounts.is_some())
    {
        let tag = owner_mutation(&s, req.headers()).map_err(OwnerMutationError::response)?;
        let policy = access(&s, &tag)
            .await
            .map_err(|_| unavailable())?
            .ok_or_else(required)?;
        let id = grant.to_string();
        let ready = policy["grants"].as_array().is_some_and(|grants| {
            grants
                .iter()
                .any(|item| item["id"] == id && item["verified_sign_in"] == true)
        });
        if !ready {
            return Err(http::error(
                StatusCode::CONFLICT,
                "desktop_sign_in_required",
                "Complete a provider sign-in in this application before enabling strict mode.",
            )
            .into());
        }
    }
    submit(s, req, Some(grant)).await
}

async fn submit(s: App, req: Request, enabling: Option<Uuid>) -> http::ResponseResult {
    let prepared = confirmation::prepare_closed_change(&s, req, |req| async {
        let command: Change = crate::setup::credential(req).await.ok_or_else(invalid)?;
        let valid = match (command.action.as_str(), enabling, &command.public_key) {
            ("register", None, Some(key)) => {
                key.len() == 64 && hex::decode(key).is_ok_and(|bytes| bytes != [0; 32])
            }
            ("revoke", None, None) => true,
            ("enable", Some(grant), None) => command.grant == grant,
            _ => false,
        };
        if !valid || command.operation_id.is_nil() || command.grant.is_nil() {
            return Err(invalid());
        }
        Ok(command)
    })
    .await?;
    Ok(Submission::Options
        .run_with_pending(&s, prepared, desktop_confirmation::Command::Trust)
        .await)
}

impl Mutation for Change {
    type Data = String;

    async fn execute(&self, s: &App, proof: Execution<'_>) -> Outcome<String> {
        let key = self.public_key.as_deref().and_then(|v| hex::decode(v).ok());
        const CHANGE: &str = "SELECT relay_hosted.change_desktop_trust(
            $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)";
        proof
            .query(&s.origin, CHANGE, |q| {
                q.bind(self.operation_id)
                    .bind(&self.action)
                    .bind(self.grant)
                    .bind(key)
            })
            .fetch_one(&s.pool)
            .await
            .into()
    }

    async fn respond(&self, result: sqlx::Result<String>) -> Response {
        confirmation::mutation_response(result, self.operation_id, invalid, |code| {
            (code == "conflict").then(|| {
                MutationRejection::conflict(
                    "desktop_trust_changed",
                    "Review the current trusted applications.",
                )
            })
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    installation: Uuid,
    grant: Uuid,
    method: String,
    path: String,
    body_sha256: String,
}

pub(super) async fn challenge(State(s): State<App>, req: Request) -> http::ResponseResult {
    let (tag, intent) = confirmation::prepare_closed_change(&s, req, |req| async {
        crate::setup::credential::<Intent>(req)
            .await
            .ok_or_else(invalid)
    })
    .await?;
    let now = local_accounts::now_ms();
    let challenge = Challenge {
        id: Uuid::new_v4(),
        origin: s.origin.to_string(),
        expires_at_ms: now.saturating_add(LIFETIME_MS),
        installation: intent.installation,
        grant: intent.grant,
        method: intent.method,
        path: intent.path,
        body_sha256: intent.body_sha256,
    };
    challenge.action(&s.origin, now).ok_or_else(invalid)?;
    let issued: bool = sqlx::query_scalar("SELECT relay_hosted.issue_desktop_challenge($1,$2,$3)")
        .bind(&s.origin)
        .bind(tag.as_ref())
        .bind(sqlx::types::Json(&challenge))
        .fetch_one(&s.pool)
        .await
        .map_err(|_| unavailable())?;
    if !issued {
        return Err(required().into());
    }
    Ok(http::success(challenge))
}

impl Binding {
    pub(super) async fn record_sign_in(self, s: &App, tag: &hmac::Tag) {
        if let Some(grant) = self.0 {
            // This is readiness evidence, not the provider credential commit.
            // Losing this acknowledgement must never repeat a token exchange.
            let _ =
                sqlx::query_scalar::<_, bool>("SELECT relay_hosted.mark_desktop_sign_in($1,$2,$3)")
                    .bind(&s.origin)
                    .bind(tag.as_ref())
                    .bind(grant)
                    .fetch_one(&s.pool)
                    .await;
        }
    }

    pub(super) async fn lock(
        self,
        s: &App,
        tag: &hmac::Tag,
    ) -> http::ResponseResult<sqlx::Transaction<'static, sqlx::Postgres>> {
        let mut tx = s.pool.begin().await.map_err(|_| unavailable())?;
        let allowed: bool = sqlx::query_scalar("SELECT relay_hosted.desktop_authorized($1,$2,$3)")
            .bind(&s.origin)
            .bind(tag.as_ref())
            .bind(self.0)
            .fetch_one(&mut *tx)
            .await
            .map_err(|_| unavailable())?;
        if !allowed {
            return Err(required().into());
        }
        Ok(tx)
    }
}

async fn take(
    s: &App,
    tag: &hmac::Tag,
    headers: &HeaderMap,
    method: &str,
    path: &str,
    body: &[u8],
) -> http::ResponseResult<Binding> {
    if !headers.contains_key("x-relay-challenge") && !headers.contains_key("x-relay-signature") {
        return Ok(Binding(None));
    }
    let id = browser::one(headers, "x-relay-challenge")
        .and_then(|raw| Uuid::parse_str(raw).ok())
        .ok_or_else(required)?;
    let signature = browser::one(headers, "x-relay-signature")
        .filter(|raw| raw.len() == 128)
        .and_then(|raw| hex::decode(raw).ok())
        .ok_or_else(required)?;
    // Separate committed DELETE: even a bad signature burns this session's ticket.
    let (sqlx::types::Json(challenge), public): (sqlx::types::Json<Challenge>, Vec<u8>) =
        sqlx::query_as("SELECT * FROM relay_hosted.take_desktop_challenge($1,$2,$3)")
            .bind(&s.origin)
            .bind(tag.as_ref())
            .bind(id)
            .fetch_optional(&s.pool)
            .await
            .map_err(|_| unavailable())?
            .ok_or_else(required)?;
    if challenge.id != id
        || challenge.method != method
        || challenge.path != path
        || challenge
            .action(&s.origin, local_accounts::now_ms())
            .is_none()
        || !challenge.verify(&public, &signature, body)
    {
        return Err(required().into());
    }
    Ok(Binding(Some(challenge.grant)))
}

async fn bind_upload(
    s: &App,
    tag: &hmac::Tag,
    grant: Uuid,
    proxy: bool,
    body: &[u8],
) -> http::ResponseResult<()> {
    #[derive(Deserialize)]
    struct Upload {
        operation_id: Uuid,
        verifier_digest: String,
        payload_mac: String,
    }
    let input: Upload = serde_json::from_slice(body).map_err(|_| invalid())?;
    let digest = browser::decode(&input.verifier_digest).ok_or_else(invalid)?;
    let mac = browser::decode(&input.payload_mac).ok_or_else(invalid)?;
    const BIND: &str = "SELECT relay_hosted.bind_desktop_upload($1,$2,$3,$4,$5,$6,$7)";
    let bound: bool = sqlx::query_scalar(BIND)
        .bind(&s.origin)
        .bind(tag.as_ref())
        .bind(grant)
        .bind(input.operation_id)
        .bind(proxy)
        .bind(digest.as_slice())
        .bind(mac.as_slice())
        .fetch_one(&s.pool)
        .await
        .map_err(|_| unavailable())?;
    if !bound {
        return Err(required().into());
    }
    Ok(())
}

const PREFIX: &str = "/api/hosted/v1/";

pub(crate) async fn protect(
    State(s): State<App>,
    req: Request,
    next: Next,
) -> http::ResponseResult {
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .and_then(|m| m.as_str().strip_prefix(PREFIX))
        .unwrap_or_default();
    if matches!(
        route,
        "admin/source-copy" | "admin/source-copy/batch" | "admin/source-copy/options"
    ) {
        let tag = owner_mutation(&s, req.headers()).map_err(OwnerMutationError::response)?;
        // The separate transfer worker checks the same policy again at commit.
        drop(Binding(None).lock(&s, &tag).await?);
        return Ok(next.run(req).await);
    }
    if !protected_route(req.method().as_str(), route) {
        return Ok(next.run(req).await);
    }
    let tag = owner_mutation(&s, req.headers()).map_err(OwnerMutationError::response)?;
    let path = req
        .uri()
        .path()
        .strip_prefix(PREFIX)
        .ok_or_else(invalid)?
        .to_owned();
    let action = operation(req.method().as_str(), &path).ok_or_else(invalid)?;
    if req.uri().query().is_some() {
        return Err(invalid().into());
    }
    let (mut parts, body) = req.into_parts();
    let limit = if path == "admin/local-accounts/import" {
        local_accounts::IMPORT_LIMIT
    } else {
        64 * 1024
    };
    let body = tokio::time::timeout(Duration::from_secs(15), to_bytes(body, limit))
        .await
        .map_err(|_| invalid())?
        .map_err(|_| invalid())?;
    if path.ends_with("/settings")
        && serde_json::from_slice::<Value>(&body)
            .is_ok_and(|v| v["action"] != "proxy" || v["url"].is_null())
    {
        return Ok(next.run(Request::from_parts(parts, Body::from(body))).await);
    }
    let binding = take(
        &s,
        &tag,
        &parts.headers,
        parts.method.as_str(),
        &path,
        &body,
    )
    .await?;
    // Never hold a database connection across another handler's session
    // queries or a provider exchange. The writer locks again at commit.
    drop(binding.lock(&s, &tag).await?);
    if let Some(grant) = binding.0
        && (action == Operation::Source || path == "admin/proxies/import")
    {
        bind_upload(&s, &tag, grant, action == Operation::Proxy, &body).await?;
    }
    parts.extensions.insert(binding);
    Ok(next.run(Request::from_parts(parts, Body::from(body))).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_routes_and_methods_are_required() {
        for (method, route) in [
            ("POST", "admin/local-accounts/sign-in/{id}/callback"),
            ("PATCH", "admin/local-accounts/{id}/notes"),
            ("POST", "admin/connections/{id}/configuration"),
            ("POST", "admin/local-accounts/{id}/settings"),
            ("POST", "admin/local-accounts/import/{id}"),
        ] {
            assert!(protected_route(method, route));
            let concrete = route.replace("{id}", &Uuid::new_v4().to_string());
            assert!(operation(method, &concrete).is_some());
            assert!(operation(method, &route.replace("{id}", "%31")).is_none());
        }
        assert!(!protected_route("GET", "admin/local-accounts"));
        assert!(!protected_route("POST", "admin/local-accounts/membership"));
    }
}
