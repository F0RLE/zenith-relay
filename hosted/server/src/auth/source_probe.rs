use super::*;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    expected_revision: String,
    interval_s: Option<i32>,
}

pub(super) async fn read(
    State(s): State<App>,
    http::PathId(id): http::PathId,
    headers: HeaderMap,
) -> http::ResponseResult {
    OwnerProjection::new(&s, &headers)?
        .source_response(
            db::current_installation_query!(closed "relay_hosted.owner_source_probe($1,$4,$5)"),
            id,
        )
        .await
}

pub(super) async fn save(
    State(s): State<App>,
    http::PathId(id): http::PathId,
    req: Request,
) -> http::ResponseResult {
    let (tag, (revision, interval)) =
        confirmation::prepare_closed_change(&s, req, |req| async move {
            let input: Settings = crate::setup::credential_bounded(req, 256)
                .await
                .ok_or_else(invalid)?;
            let revision = parse_revision(&input.expected_revision).ok_or_else(invalid)?;
            if id.is_nil()
                || input
                    .interval_s
                    .is_some_and(|value| !(60..=604800).contains(&value) || value % 60 != 0)
            {
                return Err(invalid());
            }
            Ok((revision, input.interval_s))
        })
        .await?;
    if interval.is_some()
        && !s
            .auth
            .as_ref()
            .is_some_and(|admin| admin.source_catalog_refresh)
    {
        return Ok(http::error(
            StatusCode::CONFLICT,
            "source_probe_disabled",
            "Health-check worker is disabled.",
        ));
    }
    let result: sqlx::Result<String> =
        sqlx::query_scalar("SELECT relay_hosted.save_source_probe($1,$2,$3,$4,$5)")
            .bind(&s.origin)
            .bind(tag.as_ref())
            .bind(id)
            .bind(revision)
            .bind(interval)
            .fetch_one(&s.pool)
            .await;
    Ok(match result.as_deref() {
        Ok("saved") => StatusCode::NO_CONTENT.into_response(),
        Ok("denied") => denied(),
        Ok("missing") => http::not_found().await,
        Ok("invalid") => invalid(),
        Ok("conflict") => http::error(
            StatusCode::CONFLICT,
            "source_probe_changed",
            "Reload probe settings.",
        ),
        _ => unavailable(),
    })
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_source_probe",
        "Invalid probe interval.",
    )
}
