use super::*;
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;
use zenith_relay_core::WireApi;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    expected_revision: String,
    group_overrides: BTreeMap<String, WireApi>,
}

pub(super) async fn read(
    State(s): State<App>,
    http::PathId(source): http::PathId,
    headers: HeaderMap,
) -> http::ResponseResult {
    OwnerProjection::new(&s, &headers)?
        .source_response(
            db::current_installation_query!(closed "relay_hosted.owner_source_generation($1,$4,$5)"),
            source,
        )
        .await
}

pub(super) async fn save(
    State(s): State<App>,
    http::PathId(source): http::PathId,
    req: Request,
) -> Response {
    let prepared = confirmation::prepare_closed_change(&s, req, |req| async {
        let change: Change = crate::setup::credential_bounded(req, 16384)
            .await
            .ok_or_else(invalid)?;
        let revision = parse_revision(&change.expected_revision).ok_or_else(invalid)?;
        if source.is_nil() || change.group_overrides.len() > 128 {
            return Err(invalid());
        }
        Ok((revision, change.group_overrides))
    })
    .await;
    let (tag, (revision, choices)) = match prepared {
        Ok(prepared) => prepared,
        Err(response) => return response.into_response(),
    };
    let result: sqlx::Result<String> =
        sqlx::query_scalar("SELECT relay_hosted.save_source_generation($1,$2,$3,$4,$5)")
            .bind(&s.origin)
            .bind(tag.as_ref())
            .bind(source)
            .bind(revision)
            .bind(sqlx::types::Json(choices))
            .fetch_one(&s.pool)
            .await;
    match result.as_deref() {
        Ok("saved") => http::success(json!({"state":"saved"})),
        Ok("denied") => denied(),
        Ok("missing") => http::not_found().await,
        Ok("invalid") => invalid(),
        Ok("conflict") => http::error(
            StatusCode::CONFLICT,
            "source_generation_changed",
            "Reload the source protocols.",
        ),
        _ => unavailable(),
    }
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_source_generation",
        "Invalid generation protocols.",
    )
}
