use super::*;
use axum::extract::RawQuery;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    before: Option<String>,
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_filter",
        "Invalid operations cursor.",
    )
}

fn respond(data: Value) -> Response {
    if data.get("error").is_none() {
        http::success(data)
    } else if data["error"] == "cursor_unavailable" {
        http::error(
            StatusCode::BAD_REQUEST,
            "cursor_unavailable",
            "Operations history cursor is no longer available.",
        )
    } else {
        unavailable()
    }
}

pub(super) async fn status(State(s): State<App>, headers: HeaderMap) -> http::ResponseResult {
    OwnerProjection::new(&s, &headers)?
        .fetch(
            db::current_installation_query!(closed "relay_hosted.owner_operations_status($1,$4)"),
            std::convert::identity,
        )
        .await
        .map(respond)
}

pub(super) async fn events(
    State(s): State<App>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> http::ResponseResult {
    let owner = OwnerProjection::new(&s, &headers)?;
    let cursor = http::parse_bounded_query::<Cursor>(raw.as_deref(), 64).map_err(|_| invalid())?;
    let before = if let Some(text) = cursor.before {
        match http::parse_nonnegative_i64(&text) {
            Some(id) if id > 0 => Some(id),
            _ => return Err(invalid().into()),
        }
    } else {
        None
    };
    owner
        .fetch(
            db::current_installation_query!(closed "relay_hosted.owner_operations_events($1,$4,$5)"),
            |query| query.bind(before),
        )
        .await
        .map(respond)
}
