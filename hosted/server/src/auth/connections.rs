use super::*;
use axum::extract::RawQuery;
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    after: Option<Uuid>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum InventoryView {
    #[default]
    All,
    Api,
    Proxies,
    Trash,
}

impl InventoryView {
    fn as_str(&self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Api => "api",
            Self::Proxies => "proxies",
            Self::Trash => "trash",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnerQuery {
    after: Option<Uuid>,
    #[serde(default)]
    view: InventoryView,
}

pub(super) fn cursor(q: Option<&str>) -> Result<Option<Uuid>, ()> {
    http::parse_bounded_query::<Cursor>(q, 64).map(|v| v.after)
}

pub(super) async fn read(
    State(s): State<App>,
    h: HeaderMap,
    RawQuery(q): RawQuery,
) -> http::ResponseResult {
    let owner = OwnerProjection::new(&s, &h)?;
    let Ok(OwnerQuery { after, view }) = http::parse_bounded_query(q.as_deref(), 96) else {
        return Err(http::error(
            StatusCode::BAD_REQUEST,
            "invalid_cursor",
            "Invalid connection query.",
        )
        .into());
    };
    owner
        .fetch(
            db::current_installation_query!(closed "relay_hosted.owner_connections($1,$4,$5,$6)"),
            |query| query.bind(after).bind(view.as_str()),
        )
        .await
        .map(http::success)
}
