use super::{App, clear_browser_session, credential, denied, read_collection, unavailable};
use crate::{db, http};
use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{delete, get},
};
use serde_json::json;
use uuid::Uuid;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/api/hosted/v1/account/sessions", get(list))
        .route("/api/hosted/v1/account/sessions/{id}", delete(revoke))
}

async fn list(State(s): State<App>, headers: HeaderMap) -> http::ResponseResult {
    read_collection(
        &s,
        &headers,
        db::current_installation_query!(closed "relay_hosted.read_customer_sessions($1,$4,$5,$6)"),
        "sessions",
    )
    .await
}

async fn revoke(State(s): State<App>, Path(id): Path<String>, headers: HeaderMap) -> Response {
    let auth = match credential(&s, &headers, true) {
        Ok(auth) => auth,
        Err(error) => return error.response(),
    };
    let Ok(id) = Uuid::parse_str(&id) else {
        return http::error(
            StatusCode::BAD_REQUEST,
            "invalid_session_id",
            "Invalid session ID.",
        );
    };
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return unavailable();
    }
    match auth
        .query_scalar::<String>("SELECT relay_hosted.revoke_customer_session($1,$2,$3,$4,$5)")
        .bind(id)
        .fetch_one(&s.pool)
        .await
        .as_deref()
    {
        Ok("current") => clear_browser_session(
            &s,
            &headers,
            http::success(json!({"id":id,"revoked":true,"signed_out":true})),
        ),
        Ok("other") => http::success(json!({"id":id,"revoked":true,"signed_out":false})),
        Ok("missing") => http::not_found().await,
        Ok("denied") => denied(),
        _ => unavailable(),
    }
}
