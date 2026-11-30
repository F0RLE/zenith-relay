use super::*;
use axum::extract::Path;
use zenith_relay_hosted_device::PoolChange;

pub(in crate::auth) async fn connections(
    State(s): State<App>,
    h: HeaderMap,
    RawQuery(q): RawQuery,
) -> Response {
    read_inventory(s, h, q, true).await
}

pub(in crate::auth) async fn prepare(State(s): State<App>, req: Request) -> Response {
    let Some((iid, device, proof)) = device_proof(&s, req.headers()) else {
        return device_denied();
    };
    let Some(cmd) = crate::setup::credential::<PoolChange>(req)
        .await
        .filter(PoolChange::valid)
    else {
        return invalid_change();
    };
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return unavailable();
    }
    match sqlx::query_scalar::<_, Option<Value>>(
        "SELECT relay_hosted.prepare_desktop_pool_review($1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(&s.origin)
    .bind(iid)
    .bind(device)
    .bind(proof.as_slice())
    .bind(cmd.source_id)
    .bind(cmd.action.as_str())
    .bind(&cmd.expected_revision)
    .fetch_one(&s.pool)
    .await
    {
        Ok(Some(v)) => review_response(v).await,
        Ok(None) => device_denied(),
        Err(_) => unavailable(),
    }
}

pub(in crate::auth) async fn review(
    State(s): State<App>,
    Path(op): Path<Uuid>,
    headers: HeaderMap,
) -> http::ResponseResult {
    let review = OwnerProjection::new(&s, &headers)?
        .fetch(
            db::current_installation_query!(closed "relay_hosted.owner_desktop_pool_review($1,$4,$5)"),
            |query| query.bind(op),
        )
        .await?;
    Ok(review_response(review).await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    operation_id: Uuid,
}

pub(in crate::auth) struct Approval(Uuid);

pub(in crate::auth) async fn options(State(s): State<App>, req: Request) -> http::ResponseResult {
    let prepared = confirmation::prepare_closed_change(&s, req, |req| async {
        crate::setup::credential::<Input>(req)
            .await
            .filter(|cmd| !cmd.operation_id.is_nil())
            .map(|cmd| Approval(cmd.operation_id))
            .ok_or_else(invalid_change)
    })
    .await?;
    Ok(Submission::Options
        .run_with_pending(&s, prepared, desktop_confirmation::Command::Pool)
        .await)
}

impl confirmation::OwnerAction for Approval {
    fn audit(&self) -> (&'static str, Option<Uuid>) {
        ("desktop_pool", Some(self.0))
    }
}

impl Mutation for Approval {
    type Data = String;

    async fn execute(&self, s: &App, proof: Execution<'_>) -> Outcome<String> {
        proof
            .query(
                &s.origin,
                "SELECT relay_hosted.apply_desktop_pool_review($1,$2,$3,$4,$5,$6,$7,$8,$9)",
                |query| query.bind(self.0),
            )
            .fetch_one(&s.pool)
            .await
            .into()
    }

    async fn respond(&self, result: sqlx::Result<String>) -> Response {
        match result.as_deref() {
            Ok("applied") => confirmation::receipt(self.0),
            Ok("denied") => denied(),
            Ok("conflict") => conflict(),
            Ok("missing") => http::not_found().await,
            Ok(other) => confirmation::error(other).unwrap_or_else(unavailable),
            Err(_) => unavailable(),
        }
    }
}

fn invalid_change() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_pool_review",
        "Invalid pool review.",
    )
}

fn conflict() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "desktop_pool_changed",
        "The device or pool review changed.",
    )
}

async fn review_response(v: Value) -> Response {
    match v.get("error").and_then(Value::as_str) {
        None => http::success(v),
        Some("invalid") => invalid_change(),
        Some("conflict") => conflict(),
        Some("missing") => http::not_found().await,
        _ => unavailable(),
    }
}
