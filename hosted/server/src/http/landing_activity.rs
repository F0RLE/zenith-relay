use super::{StateData, error, success};
use axum::{Extension, Router, extract::State, http::StatusCode, response::Response, routing::get};
use serde::Serialize;
use std::{sync::Arc, time::Duration};
use tokio::{sync::Mutex, time::Instant};

const REFRESH: Duration = Duration::from_secs(15);
const DEADLINE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum Level {
    Idle,
    Low,
    Medium,
    High,
}

#[derive(Serialize)]
struct Activity {
    level: Level,
}

#[derive(Default)]
struct Cache(Mutex<Option<(Instant, Option<Level>)>>);

pub(super) fn routes() -> Router<Arc<StateData>> {
    Router::new()
        .route("/api/hosted/v1/public/activity", get(read))
        .layer(Extension(Arc::new(Cache::default())))
}

async fn sample(state: &StateData) -> Option<Level> {
    let query =
        sqlx::query_scalar::<_, Option<i16>>("SELECT relay_hosted.public_landing_activity($1)")
            .bind(&state.origin)
            .fetch_one(&state.pool);
    match tokio::time::timeout(DEADLINE, query).await {
        Ok(Ok(Some(0))) => Some(Level::Idle),
        Ok(Ok(Some(1))) => Some(Level::Low),
        Ok(Ok(Some(2))) => Some(Level::Medium),
        Ok(Ok(Some(3))) => Some(Level::High),
        _ => None,
    }
}

async fn read(
    State(state): State<Arc<StateData>>,
    Extension(cache): Extension<Arc<Cache>>,
) -> Response {
    // Share the refresh (and failures) across all visitors to this process.
    let level = {
        let mut cached = cache.0.lock().await;
        match *cached {
            Some((at, level)) if at.elapsed() < REFRESH => level,
            _ => {
                let level = sample(&state).await;
                *cached = Some((Instant::now(), level));
                level
            }
        }
    };
    match level {
        Some(level) => success(Activity { level }),
        None => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            "Service unavailable.",
        ),
    }
}
