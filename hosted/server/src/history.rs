mod reports;
mod status;
pub(crate) use status::status_hours;

use crate::{db, http, identity};
use axum::{
    Router,
    extract::{RawQuery, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

type App = Arc<http::StateData>;
pub(crate) fn routes() -> Router<App> {
    Router::new()
        .merge(reports::routes())
        .route("/api/hosted/v1/models", get(models))
        .route("/api/hosted/v1/models/status", get(status::read))
        .route("/api/hosted/v1/wallet/entries", get(page))
}
async fn models(State(s): State<App>, h: HeaderMap) -> http::ResponseResult {
    let auth = identity::credential(&s, &h, false)?;
    let mut rows: Vec<Value> = auth
        .closed_read(
            &s.pool,
            db::current_installation_query!(closed "relay_hosted.customer_text_models($1,$4,$5,$6)"),
            std::convert::identity,
        )
        .await?;
    http::add_customer_comparisons(&s, &mut rows);
    Ok(http::success(json!({"items": rows})))
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(try_from = "i32")]
#[repr(i32)]
enum Period {
    #[default]
    Day = 24,
    Week = 168,
    Month = 720,
}

impl Period {
    fn hours(self) -> i32 {
        self as i32
    }
}

impl TryFrom<i32> for Period {
    type Error = &'static str;

    fn try_from(hours: i32) -> Result<Self, Self::Error> {
        [Self::Day, Self::Week, Self::Month]
            .into_iter()
            .find(|period| period.hours() == hours)
            .ok_or("unsupported history period")
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    #[serde(default)]
    hours: Period,
    before: Option<Uuid>,
    id: Option<Uuid>,
}
async fn page(State(s): State<App>, h: HeaderMap, RawQuery(raw): RawQuery) -> http::ResponseResult {
    let auth = identity::credential(&s, &h, false)?;
    let bad = || {
        http::error(
            StatusCode::BAD_REQUEST,
            "invalid_filter",
            "Invalid history filter.",
        )
    };
    let Ok(f) = http::parse_bounded_query::<Filter>(raw.as_deref(), 160) else {
        return Err(bad().into());
    };
    if f.before.is_some() && f.id.is_some() {
        return Err(bad().into());
    }
    let rows = auth
        .closed_read(
            &s.pool,
            db::current_installation_query!(closed
                "relay_hosted.customer_history($1,$4,$5,$6,'wallet',$7,$8,$9)"
            ),
            |q| q.bind(f.hours.hours()).bind(f.before).bind(f.id),
        )
        .await?;
    Ok(http::cursor_page("items", rows))
}
