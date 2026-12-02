use super::*;
use axum::extract::RawQuery;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    hours: Option<i32>,
    model: Option<String>,
}

pub(super) async fn overview(
    State(s): State<App>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> http::ResponseResult {
    let owner = OwnerProjection::new(&s, &headers)?;
    let invalid = || {
        http::error(
            StatusCode::BAD_REQUEST,
            "invalid_filter",
            "Invalid overview filter.",
        )
    };
    let filter =
        http::parse_bounded_query::<Filter>(query.as_deref(), 416).map_err(|_| invalid())?;
    let hours = filter.hours.unwrap_or(24);
    if !matches!(hours, 0 | 24 | 168 | 720) {
        return Err(invalid().into());
    }
    let view = owner
        .fetch(
            db::current_installation_query!(closed "relay_hosted.owner_usage_overview($1,$4,$5,$6)"),
            |query| query.bind(hours).bind(filter.model),
        )
        .await?;
    if view.get("error").is_some() {
        return Err(invalid().into());
    }
    Ok(http::success(view))
}
