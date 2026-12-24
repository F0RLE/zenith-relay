use crate::{db, http, identity};
use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc};
use uuid::Uuid;

type App = Arc<http::StateData>;

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/hosted/v1/notifications", get(list))
        .route("/api/hosted/v1/notifications/read", post(mark))
}

async fn list(State(s): State<App>, headers: HeaderMap) -> http::ResponseResult {
    let auth = identity::credential_in_closed_setup(&s, &headers, false).await?;
    let items: Value = identity::fetch_payload(
        &s.pool,
        auth.query_scalar("SELECT relay_hosted.customer_notifications($1,$2,$3,$4)"),
    )
    .await?;
    Ok(http::success(items))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Mark {
    pub(crate) ids: Vec<Uuid>,
}

pub(crate) async fn selection(req: Request) -> Option<Mark> {
    let cmd = crate::setup::credential::<Mark>(req).await?;
    if !(1..=96).contains(&cmd.ids.len())
        || cmd.ids.iter().any(Uuid::is_nil)
        || cmd.ids.iter().collect::<HashSet<_>>().len() != cmd.ids.len()
    {
        return None;
    }
    Some(cmd)
}

pub(crate) fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_notices",
        "Invalid notification selection.",
    )
}

async fn mark(State(s): State<App>, req: Request) -> http::ResponseResult {
    let a = identity::credential(&s, req.headers(), true)?;
    let cmd = selection(req).await.ok_or_else(invalid)?;
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return Err(identity::unavailable().into());
    }
    let result = a
        .query_scalar::<String>("SELECT relay_hosted.read_customer_notifications($1,$2,$3,$4,$5)")
        .bind(cmd.ids)
        .fetch_one(&s.pool)
        .await;
    Ok(mark_response(result, identity::denied).await)
}

pub(crate) async fn mark_response(
    result: sqlx::Result<String>,
    denied: fn() -> Response,
) -> Response {
    match result.as_deref() {
        Ok("applied") => http::success(json!({"applied":true})),
        Ok("denied") => denied(),
        Ok("missing") => http::not_found().await,
        Ok("invalid") => invalid(),
        _ => identity::unavailable(),
    }
}
