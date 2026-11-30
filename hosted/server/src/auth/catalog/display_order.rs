use super::*;
use zenith_relay_core::is_hosted_model_id;

pub(in crate::auth) async fn read(
    State(s): State<App>,
    h: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    owner_projection_value(
        &s,
        &h,
        db::current_installation_query!(closed "relay_hosted.owner_model_display_order($1,$4)"),
        query.is_some().then_some(invalid_order),
    )
    .await
    .map_or_else(http::Rejection::into_response, view_response)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Order {
    expected_revision: revision::Digest,
    model_display_order: Vec<String>,
}

pub(in crate::auth) async fn change(
    State(s): State<App>,
    RawQuery(query): RawQuery,
    req: Request,
) -> http::ResponseResult {
    let (tag, order) = confirmation::prepare_closed_change(&s, req, |req| async move {
        let order = crate::setup::credential::<Order>(req)
            .await
            .ok_or_else(invalid_order)?;
        if query.is_some()
            || order.model_display_order.len() > 128
            || !order
                .model_display_order
                .iter()
                .all(|id| is_hosted_model_id(id))
        {
            return Err(invalid_order());
        }
        Ok(order)
    })
    .await?;
    Ok(respond(
        sqlx::query_scalar("SELECT relay_hosted.change_model_display_order($1,$2,$3,$4)")
            .bind(&s.origin)
            .bind(tag.as_ref())
            .bind(order.expected_revision.as_str())
            .bind(order.model_display_order)
            .fetch_one(&s.pool)
            .await,
    ))
}

fn invalid_order() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_model_order",
        "Invalid model display order.",
    )
}

fn respond(result: sqlx::Result<Option<Value>>) -> Response {
    match result {
        Ok(Some(view)) => view_response(view),
        Ok(None) => denied(),
        Err(_) => unavailable(),
    }
}

fn view_response(view: Value) -> Response {
    match view.get("error").and_then(Value::as_str) {
        Some("conflict") => http::error(
            StatusCode::CONFLICT,
            "model_order_changed",
            "Reload the latest catalog order.",
        ),
        Some("invalid") => invalid_order(),
        None => http::success(view),
        _ => unavailable(),
    }
}
