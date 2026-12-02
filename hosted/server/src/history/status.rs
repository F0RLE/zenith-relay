use super::*;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Window {
    #[serde(default)]
    hours: Period,
}

pub(super) async fn read(
    State(s): State<App>,
    h: HeaderMap,
    RawQuery(raw): RawQuery,
) -> http::ResponseResult {
    let auth = identity::credential(&s, &h, false)?;
    let Ok(Window {
        hours: period @ (Period::Day | Period::Week),
    }) = http::parse_bounded_query(raw.as_deref(), 32)
    else {
        return Err(http::error(
            StatusCode::BAD_REQUEST,
            "invalid_filter",
            "Invalid status period.",
        )
        .into());
    };
    let data: Value = auth
        .closed_read(
            &s.pool,
            db::current_installation_query!(closed "relay_hosted.customer_model_status($1,$4,$5,$6,$7)"),
            |q| q.bind(period.hours()),
        )
        .await?;
    if data.get("items").is_none() {
        return Err(identity::unavailable().into());
    }
    Ok(http::success(data))
}
