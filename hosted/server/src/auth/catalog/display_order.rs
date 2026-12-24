use super::*;
use zenith_relay_core::{MAX_MODEL_LIST_LEN, is_hosted_model_id, is_valid_model_id};

pub(in crate::auth) async fn read(
    State(s): State<App>,
    h: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    read_layout(&s, &h, query)
        .await
        .map_or_else(http::Rejection::into_response, |view| {
            view_response(&s, view)
        })
}

pub(in crate::auth) async fn read_layout(
    s: &App,
    headers: &HeaderMap,
    query: Option<String>,
) -> http::ResponseResult<Value> {
    let owner = OwnerProjection::new(s, headers)?;
    if query.is_some() {
        return Err(invalid_order().into());
    }
    let accounts = local_catalog(owner.admin)?;
    projection::required(
        db::owner_model_display_order(&s.pool, &s.origin, owner.tag().as_ref(), &accounts).await,
    )
}

fn local_catalog(admin: &Admin) -> http::ResponseResult<Value> {
    if let Some(workspace) = &admin.local_accounts {
        return workspace.catalog_snapshot();
    }
    Ok(json!({}))
}

fn has_local_catalog(s: &App) -> bool {
    s.auth
        .as_ref()
        .is_some_and(|admin| admin.local_accounts.is_some())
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
    let local = has_local_catalog(&s);
    let (tag, order) = confirmation::prepare_closed_change(&s, req, |req| async move {
        let limit = if local { 4 * 1024 * 1024 } else { 64 * 1024 };
        let order = crate::setup::credential_bounded::<Order>(req, limit)
            .await
            .ok_or_else(invalid_order)?;
        let max_models = 128 + if local { MAX_MODEL_LIST_LEN } else { 0 };
        if query.is_some()
            || order.model_display_order.len() > max_models
            || !order.model_display_order.iter().all(|id| {
                if local {
                    is_valid_model_id(id) && id.trim() == id && !id.contains('*')
                } else {
                    is_hosted_model_id(id)
                }
            })
        {
            return Err(invalid_order());
        }
        Ok(order)
    })
    .await?;
    let accounts = local_catalog(s.auth.as_ref().expect("authenticated"))?;
    Ok(respond(
        &s,
        db::change_model_display_order(
            &s.pool,
            &s.origin,
            tag.as_ref(),
            order.expected_revision.as_str(),
            &order.model_display_order,
            accounts,
        )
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

fn respond(s: &App, result: sqlx::Result<Option<Value>>) -> Response {
    match result {
        Ok(Some(view)) => view_response(s, view),
        Ok(None) => denied(),
        Err(_) => unavailable(),
    }
}

fn view_response(s: &App, mut view: Value) -> Response {
    match view.get("error").and_then(Value::as_str) {
        Some("conflict") => http::error(
            StatusCode::CONFLICT,
            "model_order_changed",
            "Reload the latest catalog order.",
        ),
        Some("invalid") => invalid_order(),
        None => {
            reference::add_layout_prices(
                &mut view,
                s.auth
                    .as_ref()
                    .and_then(|admin| admin.model_reference.as_deref()),
                &s.public_pricing,
                zenith_relay_core::unix_time_ms(),
            );
            http::success(view)
        }
        _ => unavailable(),
    }
}
