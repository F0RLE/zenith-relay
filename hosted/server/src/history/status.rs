use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Window {
    #[serde(default)]
    hours: Period,
}

pub(super) async fn read(State(s): State<App>, h: HeaderMap, RawQuery(raw): RawQuery) -> Response {
    let a = match identity::credential(&s, &h, false) {
        Ok(a) => a,
        Err(e) => return e.response(),
    };
    let bad = || {
        http::error(
            StatusCode::BAD_REQUEST,
            "invalid_filter",
            "Invalid status period.",
        )
    };
    let Ok(Window {
        hours: period @ (Period::Day | Period::Week),
    }) = http::parse_bounded_query(raw.as_deref(), 32)
    else {
        return bad();
    };
    match a
        .closed_read(db::current_installation_query!(closed
            "relay_hosted.customer_model_status($1,$4,$5,$6,$7)"
        ))
        .bind(period.hours())
        .fetch_one(&s.pool)
        .await
    {
        Ok(Some(data)) if data.get("items").is_some() => http::success(data),
        Ok(None) => identity::denied(),
        _ => identity::unavailable(),
    }
}
