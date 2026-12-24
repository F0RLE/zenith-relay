use super::*;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Window {
    hours: Option<Period>,
}

pub(crate) fn status_hours(raw: Option<&str>) -> http::ResponseResult<Option<i32>> {
    match http::parse_bounded_query::<Window>(raw, 32) {
        Ok(Window { hours: None }) => Ok(None),
        Ok(Window {
            hours: Some(period @ (Period::Day | Period::Week)),
        }) => Ok(Some(period.hours())),
        _ => Err(http::error(
            StatusCode::BAD_REQUEST,
            "invalid_filter",
            "Invalid status period.",
        )
        .into()),
    }
}

pub(super) async fn read(
    State(s): State<App>,
    h: HeaderMap,
    RawQuery(raw): RawQuery,
) -> http::ResponseResult {
    let auth = identity::credential(&s, &h, false)?;
    let hours = status_hours(raw.as_deref())?.unwrap_or(Period::Day.hours());
    let data: Value = auth
        .closed_read(
            &s.pool,
            db::current_installation_query!(closed "relay_hosted.customer_model_status($1,$4,$5,$6,$7)"),
            |q| q.bind(hours),
        )
        .await?;
    if data.get("items").is_none() {
        return Err(identity::unavailable().into());
    }
    Ok(http::success(data))
}
