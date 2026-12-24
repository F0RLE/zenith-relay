//! Customer-owned inference credentials. Managing or verifying one does not admit a request.
mod secret;
pub(crate) use secret::proof;

use crate::{db, http, identity};
use axum::{
    Router,
    extract::{Path, RawQuery, Request, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{delete, get, put},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

type App = Arc<http::StateData>;

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/hosted/v1/keys", get(list).post(issue))
        .route("/api/hosted/v1/keys/models", get(model_choices))
        .route("/api/hosted/v1/keys/{id}", delete(revoke).patch(set_paused))
        .route("/api/hosted/v1/keys/{id}/models", put(set_models))
        .route("/api/hosted/v1/keys/{id}/budget", put(set_budget))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    operation_id: Option<Uuid>,
    before: Option<Uuid>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Issue {
    operation_id: Uuid,
    name: String,
    replaces_key_id: Option<Uuid>,
    expected_operation_id: Option<Uuid>,
    expires_at_s: Option<i64>,
    allowed_models: Option<Vec<String>>,
    monthly_limit_micro_usd: Option<String>,
}

#[derive(Deserialize)]
struct KeyLimit(Option<String>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetBudget {
    expected_revision: String,
    monthly_limit_micro_usd: KeyLimit,
}

fn key_limit(raw: Option<String>) -> Result<Option<i64>, ()> {
    raw.map(|amount| {
        http::parse_nonnegative_i64(&amount)
            .filter(|&value| value > 0)
            .ok_or(())
    })
    .transpose()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetPaused {
    paused: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelChoice(Option<Vec<String>>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetModels {
    expected_revision: String,
    allowed_models: ModelChoice,
}

fn valid_models(models: Option<&[String]>) -> bool {
    models.is_none_or(|ids| {
        (1..=128).contains(&ids.len())
            && ids
                .iter()
                .all(|id| zenith_relay_core::is_hosted_model_id(id))
    })
}

async fn model_choices(
    State(s): State<App>,
    h: HeaderMap,
    RawQuery(raw): RawQuery,
) -> http::ResponseResult {
    let auth = identity::credential(&s, &h, false)?;
    if raw.is_some() {
        return Err(invalid().into());
    }
    db::closed_setup(&s.pool, &s.origin)
        .await
        .map_err(|_| identity::unavailable())?;
    let query = auth.query_scalar("SELECT relay_hosted.read_customer_key_models($1,$2,$3,$4)");
    let view: Value = identity::fetch_payload(&s.pool, query).await?;
    Ok(http::success(view))
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_key_request",
        "Invalid key request.",
    )
}

fn invalid_model_selection() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_key_models",
        "Select published models for this workspace.",
    )
}

fn conflict() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "key_conflict",
        "Key operation conflicts with current state.",
    )
}

async fn list(State(s): State<App>, h: HeaderMap, RawQuery(raw): RawQuery) -> http::ResponseResult {
    let auth = identity::credential(&s, &h, false)?;
    let Ok(f) = http::parse_bounded_query::<Filter>(raw.as_deref(), 128) else {
        return Err(invalid().into());
    };
    if f.operation_id.is_some() && f.before.is_some() {
        return Err(invalid().into());
    }
    db::closed_setup(&s.pool, &s.origin)
        .await
        .map_err(|_| identity::unavailable())?;
    let rows = identity::fetch_payload(
        &s.pool,
        auth.query_scalar("SELECT relay_hosted.read_customer_keys($1,$2,$3,$4,$5,$6)")
            .bind(f.operation_id)
            .bind(f.before),
    )
    .await?;
    Ok(http::cursor_page("keys", rows))
}

async fn issue(State(s): State<App>, req: Request) -> Response {
    let auth = match identity::credential(&s, req.headers(), true) {
        Ok(a) => a,
        Err(error) => return error.response(),
    };
    let Some(draft) = crate::setup::credential::<Issue>(req).await else {
        return invalid();
    };
    if draft.operation_id.is_nil()
        || draft.replaces_key_id.is_some_and(|id| id.is_nil())
        || draft.expected_operation_id.is_some_and(|id| id.is_nil())
        || draft.expected_operation_id.is_some() && draft.replaces_key_id.is_none()
        || draft.replaces_key_id.is_some() && draft.monthly_limit_micro_usd.is_some()
        || !(1..=80).contains(&draft.name.chars().count())
        || draft.name.trim() != draft.name
        || draft.name.chars().any(char::is_control)
    {
        return invalid();
    }
    if !valid_models(draft.allowed_models.as_deref())
        || draft.replaces_key_id.is_some() && draft.allowed_models.is_some()
    {
        return invalid_model_selection();
    }
    let Ok(limit) = key_limit(draft.monthly_limit_micro_usd) else {
        return invalid();
    };
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return identity::unavailable();
    }
    let key_id = draft.replaces_key_id.unwrap_or_else(Uuid::new_v4);
    let Some(fresh) = secret::mint(key_id) else {
        return identity::unavailable();
    };
    let result = auth
        .query_as::<(String, Option<Value>)>(
            "SELECT * FROM relay_hosted.issue_customer_key($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
        )
        .bind(draft.operation_id)
        .bind(draft.name)
        .bind(draft.replaces_key_id)
        .bind(draft.expires_at_s)
        .bind(key_id)
        .bind(fresh.verifier.as_ref())
        .bind(draft.allowed_models)
        .bind(limit)
        .bind(draft.expected_operation_id)
        .fetch_one(&s.pool)
        .await;
    match result {
        Ok((kind, Some(key))) if kind == "issued" => {
            http::success(json!({"key":key,"secret":fresh.bearer.as_str()}))
        }
        Ok((kind, Some(key))) if kind == "existing" => http::success(json!({"key":key})),
        Ok((kind, _)) if kind == "denied" => identity::denied(),
        Ok((kind, _)) if kind == "paused" => identity::service_paused(),
        Ok((kind, _)) if kind == "api_disabled" => http::error(
            StatusCode::CONFLICT,
            "customer_api_disabled",
            "API access is paused.",
        ),
        Ok((kind, _)) if kind == "missing" => http::not_found().await,
        Ok((kind, _)) if kind == "expiry" => invalid(),
        Ok((kind, _)) if kind == "models" => invalid_model_selection(),
        Ok((kind, _)) if kind == "conflict" => conflict(),
        Ok((kind, _)) if kind == "limit" => http::error(
            StatusCode::TOO_MANY_REQUESTS,
            "key_issue_limit",
            "Key issuance limit reached for this qualification.",
        ),
        _ => identity::unavailable(),
    }
}

fn key_mutation_target<'a>(
    s: &'a http::StateData,
    headers: &HeaderMap,
    id: &str,
) -> http::ResponseResult<(identity::CustomerCredential<'a>, Uuid)> {
    let auth = identity::credential(s, headers, true)?;
    let id = Uuid::parse_str(id).map_err(|_| invalid())?;
    Ok((auth, id))
}

async fn set_models(
    State(s): State<App>,
    Path(id): Path<String>,
    req: Request,
) -> http::ResponseResult {
    let (auth, id) = key_mutation_target(&s, req.headers(), &id)?;
    let change = crate::setup::credential::<SetModels>(req)
        .await
        .ok_or_else(invalid)?;
    let revision = http::parse_nonnegative_i64(&change.expected_revision)
        .filter(|&value| value < i64::MAX)
        .ok_or_else(invalid)?;
    let models = change.allowed_models.0;
    if !valid_models(models.as_deref()) {
        return Err(invalid_model_selection().into());
    }
    db::closed_setup(&s.pool, &s.origin)
        .await
        .map_err(|_| identity::unavailable())?;
    let result = auth
        .query_as::<(String, Option<Value>)>(
            "SELECT * FROM relay_hosted.change_customer_key_models($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(id)
        .bind(revision)
        .bind(models)
        .fetch_one(&s.pool)
        .await;
    Ok(match result {
        Ok((kind, _)) if kind == "models" => invalid_model_selection(),
        result => key_update_response(result),
    })
}

async fn set_budget(
    State(s): State<App>,
    Path(id): Path<String>,
    req: Request,
) -> http::ResponseResult {
    let (auth, id) = key_mutation_target(&s, req.headers(), &id)?;
    let change = crate::setup::credential::<SetBudget>(req)
        .await
        .ok_or_else(invalid)?;
    let revision = http::parse_nonnegative_i64(&change.expected_revision)
        .filter(|&value| value < i64::MAX)
        .ok_or_else(invalid)?;
    let limit = key_limit(change.monthly_limit_micro_usd.0).map_err(|_| invalid())?;
    db::closed_setup(&s.pool, &s.origin)
        .await
        .map_err(|_| identity::unavailable())?;
    let result = auth
        .query_as::<(String, Option<Value>)>(
            "SELECT * FROM relay_hosted.change_customer_key_budget($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(id)
        .bind(revision)
        .bind(limit)
        .fetch_one(&s.pool)
        .await;
    Ok(key_update_response(result))
}

async fn set_paused(
    State(s): State<App>,
    Path(id): Path<String>,
    req: Request,
) -> http::ResponseResult {
    let (auth, id) = key_mutation_target(&s, req.headers(), &id)?;
    let change = crate::setup::credential::<SetPaused>(req)
        .await
        .ok_or_else(invalid)?;
    db::closed_setup(&s.pool, &s.origin)
        .await
        .map_err(|_| identity::unavailable())?;
    let result = auth
        .query_as::<(String, Option<Value>)>(
            "SELECT * FROM relay_hosted.set_customer_key_paused($1,$2,$3,$4,$5,$6)",
        )
        .bind(id)
        .bind(change.paused)
        .fetch_one(&s.pool)
        .await;
    Ok(key_update_response(result))
}

fn key_update_response(result: Result<(String, Option<Value>), sqlx::Error>) -> Response {
    let Ok((kind, key)) = result else {
        return identity::unavailable();
    };
    match (kind.as_str(), key) {
        ("updated", Some(key)) => http::success(json!({"key":key})),
        ("missing", _) => http::not_found_response(),
        ("denied", _) => identity::denied(),
        ("paused", _) => identity::service_paused(),
        ("conflict", _) => conflict(),
        _ => identity::unavailable(),
    }
}

async fn revoke(
    State(s): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> http::ResponseResult {
    let (auth, id) = key_mutation_target(&s, &headers, &id)?;
    db::closed_setup(&s.pool, &s.origin)
        .await
        .map_err(|_| identity::unavailable())?;
    let result = auth
        .query_scalar::<String>("SELECT relay_hosted.revoke_customer_key($1,$2,$3,$4,$5)")
        .bind(id)
        .fetch_one(&s.pool)
        .await;
    Ok(match result.as_deref() {
        Ok("revoked") => http::success(json!({"id":id,"revoked":true})),
        Ok("missing") => http::not_found_response(),
        Ok("denied") => identity::denied(),
        _ => identity::unavailable(),
    })
}

/// Authenticates ingress. The send claim separately fences the grant and hold.
pub async fn qualified_workspace(
    pool: &sqlx::PgPool,
    origin: &str,
    bearer: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    let Some((id, verifier)) = secret::proof(bearer) else {
        return Ok(None);
    };
    sqlx::query_scalar("SELECT relay_hosted.qualified_key_workspace($1,$2,$3)")
        .bind(origin)
        .bind(id)
        .bind(verifier.as_ref())
        .fetch_one(pool)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    async fn body(response: Response, status: StatusCode) -> Value {
        assert_eq!(response.status(), status);
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn key_update_requires_a_summary_and_preserves_error_codes() {
        let key = json!({"paused": true});
        let updated = key_update_response(Ok(("updated".into(), Some(key.clone()))));
        assert_eq!(body(updated, StatusCode::OK).await["data"]["key"], key);
        for (outcome, status, code) in [
            ("missing", StatusCode::NOT_FOUND, "not_found"),
            ("denied", StatusCode::UNAUTHORIZED, "customer_unauthorized"),
            ("paused", StatusCode::CONFLICT, "service_paused"),
            ("conflict", StatusCode::CONFLICT, "key_conflict"),
            (
                "updated",
                StatusCode::SERVICE_UNAVAILABLE,
                "customer_unavailable",
            ),
        ] {
            let response = key_update_response(Ok((outcome.into(), None)));
            assert_eq!(body(response, status).await["error"]["code"], code);
        }
    }
}
