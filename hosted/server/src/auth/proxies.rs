use super::*;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Import {
    operation_id: Uuid,
    verifier_digest: String,
    payload_mac: String,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Change {
    Rename { id: Uuid, label: String },
    Remove { ids: Vec<Uuid> },
}

pub(super) async fn read(State(s): State<App>, h: HeaderMap) -> http::ResponseResult {
    OwnerProjection::new(&s, &h)?
        .fetch(
            db::current_installation_query!(closed "relay_hosted.owner_proxies($1,$4)"),
            std::convert::identity,
        )
        .await
        .map(http::success)
}

pub(super) async fn approve(State(s): State<App>, req: Request) -> http::ResponseResult {
    let (tag, (operation, digest, mac)) =
        confirmation::prepare_closed_change(&s, req, |req| async {
            let input: Import = crate::setup::credential(req).await.ok_or_else(invalid)?;
            let digest = browser::decode(&input.verifier_digest).ok_or_else(invalid)?;
            let mac = browser::decode(&input.payload_mac).ok_or_else(invalid)?;
            Ok((input.operation_id, digest, mac))
        })
        .await?;
    let outcome: String = projection::required(
        sqlx::query_scalar("SELECT relay_hosted.approve_owner_proxy_import($1,$2,$3,$4,$5)")
            .bind(&s.origin)
            .bind(tag.as_ref())
            .bind(operation)
            .bind(digest.as_slice())
            .bind(mac.as_slice())
            .fetch_one(&s.pool)
            .await,
    )?;
    match outcome.as_str() {
        "approved" => Ok(http::success(json!({"operation_id": operation}))),
        "limit" => Err(http::error(
            StatusCode::TOO_MANY_REQUESTS,
            "proxy_import_busy",
            "Too many pending proxy imports.",
        )
        .into()),
        "conflict" => Err(http::error(
            StatusCode::CONFLICT,
            "proxy_import_conflict",
            "Proxy import already pending.",
        )
        .into()),
        _ => Err(invalid().into()),
    }
}

pub(super) async fn change(State(s): State<App>, req: Request) -> http::ResponseResult {
    let (tag, (ids, label)) = confirmation::prepare_closed_change(&s, req, |req| async {
        let change = crate::setup::credential::<Change>(req)
            .await
            .ok_or_else(invalid)?;
        match change {
            Change::Rename { id, label }
                if !id.is_nil()
                    && label.trim() == label
                    && label.encode_utf16().count() <= 80
                    && !label.chars().any(char::is_control) =>
            {
                Ok((vec![id], Some(label)))
            }
            Change::Remove { ids }
                if (1..=1000).contains(&ids.len()) && !ids.iter().any(Uuid::is_nil) =>
            {
                Ok((ids, None))
            }
            _ => Err(invalid()),
        }
    })
    .await?;
    let outcome: String = projection::required(
        sqlx::query_scalar("SELECT relay_hosted.change_owner_proxies($1,$2,$3,$4)")
            .bind(&s.origin)
            .bind(tag.as_ref())
            .bind(ids)
            .bind(label)
            .fetch_one(&s.pool)
            .await,
    )?;
    match outcome.as_str() {
        "saved" => Ok(http::success(json!({"saved": true}))),
        "in_use" => Err(http::error(
            StatusCode::CONFLICT,
            "proxy_in_use",
            "An API source is still using this proxy.",
        )
        .into()),
        "missing" => Err(http::not_found().await.into()),
        _ => Err(invalid().into()),
    }
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_proxy_change",
        "Invalid proxy operation.",
    )
}
