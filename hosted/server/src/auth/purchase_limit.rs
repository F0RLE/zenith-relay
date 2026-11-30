use super::*;
use axum::extract::Path;
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(untagged)]
enum Limit {
    Capped(String),
    Unlimited(()),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestChange {
    operation_id: Uuid,
    expected_revision: String,
    limit_micro_usd: Limit,
}

struct Change {
    source: Uuid,
    operation_id: Uuid,
    revision: i64,
    limit: Option<i64>,
}

impl Change {
    fn prepare(source: Uuid, cmd: RequestChange) -> Option<Self> {
        if cmd.operation_id.is_nil() {
            return None;
        }
        let limit = match cmd.limit_micro_usd {
            Limit::Capped(raw) => Some(http::parse_nonnegative_i64(&raw)?),
            Limit::Unlimited(()) => None,
        };
        Some(Self {
            source,
            operation_id: cmd.operation_id,
            revision: parse_revision(&cmd.expected_revision)?,
            limit,
        })
    }

    async fn apply(&self, s: &App, tag: &hmac::Tag) -> Response {
        let result =
            sqlx::query_scalar("SELECT relay_hosted.change_purchase_limit($1,$2,$3,$4,$5,$6)")
                .bind(&s.origin)
                .bind(tag.as_ref())
                .bind(self.source)
                .bind(self.operation_id)
                .bind(self.revision)
                .bind(self.limit)
                .fetch_one(&s.pool)
                .await;
        respond(result, self.operation_id).await
    }
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_purchase_limit",
        "Invalid monthly purchase limit.",
    )
}

pub(super) async fn read(
    State(s): State<App>,
    Path(id): Path<Uuid>,
    h: HeaderMap,
) -> http::ResponseResult {
    let view = OwnerProjection::new(&s, &h)?
        .fetch(
            db::current_installation_query!(closed "relay_hosted.owner_purchase_limit($1,$4,$5)"),
            |query| query.bind(id),
        )
        .await?;
    if view.get("source_id").is_none() {
        return Err(http::not_found().await.into());
    }
    Ok(http::success(view))
}

pub(super) async fn change(State(s): State<App>, Path(id): Path<String>, req: Request) -> Response {
    match confirmation::prepare_path_change(&s, &id, req, Change::prepare, invalid).await {
        Ok((tag, change)) => change.apply(&s, &tag).await,
        Err(response) => response.into_response(),
    }
}

async fn respond(result: sqlx::Result<String>, operation_id: Uuid) -> Response {
    match result.as_deref() {
        Ok("missing") => http::not_found().await,
        Ok("conflict") => http::error(
            StatusCode::CONFLICT,
            "purchase_limit_changed",
            "Review the current purchase limit.",
        ),
        Ok(code) => confirmation::mutation_response(code, operation_id, invalid),
        Err(_) => unavailable(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unlimited_must_be_explicit_and_usd_is_exact() {
        let mut body = json!({"operation_id":Uuid::new_v4(),"expected_revision":"0"});
        let source = Uuid::new_v4();
        let prepare = |body: Value| {
            serde_json::from_value::<RequestChange>(body)
                .ok()
                .and_then(|request| Change::prepare(source, request))
        };
        assert!(prepare(body.clone()).is_none());
        for (value, limit) in [
            (json!(null), None),
            (json!("0"), Some(0)),
            (json!("9223372036854775807"), Some(i64::MAX)),
        ] {
            body["limit_micro_usd"] = value;
            assert_eq!(prepare(body.clone()).unwrap().limit, limit);
        }
        body["limit_micro_usd"] = json!(0);
        assert!(prepare(body.clone()).is_none());
        for invalid in ["", "01", " 1", "+1", "-0", "-1", "9223372036854775808"] {
            body["limit_micro_usd"] = json!(invalid);
            assert!(prepare(body.clone()).is_none());
        }
        body["limit_micro_usd"] = json!(null);
        body["expected_revision"] = json!(i64::MAX.to_string());
        assert!(prepare(body).is_none());
    }
}
