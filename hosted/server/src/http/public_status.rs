use super::{Arc, ResponseResult, State, StateData, StatusCode, error, success};
use axum::extract::RawQuery;
use serde_json::Value;

pub(super) async fn read(
    State(state): State<Arc<StateData>>,
    RawQuery(raw): RawQuery,
) -> ResponseResult {
    let hours = crate::history::status_hours(raw.as_deref())?;
    let unavailable = || {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            "Status unavailable.",
        )
    };
    crate::db::closed_setup(&state.pool, &state.origin)
        .await
        .map_err(|_| unavailable())?;
    let allowed = if state.public_pricing.publishes_status() {
        state.public_pricing.status_models.as_deref()
    } else {
        Some(&[][..])
    };
    let data = sqlx::query_scalar::<_, Value>("SELECT relay_hosted.public_model_status($1,$2,$3)")
        .bind(&state.origin)
        .bind(allowed)
        .bind(hours)
        .fetch_one(&state.pool)
        .await
        .map_err(|_| unavailable())?;
    Ok(success(data))
}
