use super::*;
use axum::extract::Path;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashSet;
use uuid::Uuid;
use zenith_relay_core::{WireApi, is_hosted_bare_model_id, is_hosted_model_id};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    operation_id: Uuid,
    label: String,
    endpoint: String,
    declared_models: Vec<String>,
    proxied: bool,
    verifier_digest: String,
    payload_mac: String,
}

struct Approval {
    input: Input,
    digest: Token,
    mac: Token,
}

impl Approval {
    fn parse(input: Input) -> Option<Self> {
        let mut names = HashSet::new();
        let valid_id = match crate::outbound::text_wire(&input.endpoint) {
            WireApi::Responses => is_hosted_model_id,
            _ => is_hosted_bare_model_id,
        };
        if input.operation_id.is_nil()
            || input.label.is_empty()
            || input.label.trim() != input.label
            || input.label.encode_utf16().count() > 80
            || input.label.chars().any(char::is_control)
            || !crate::outbound::valid_text_endpoint(&input.endpoint)
            || input.declared_models.len() > 128
            || !input
                .declared_models
                .iter()
                .all(|id| valid_id(id) && names.insert(id.to_ascii_lowercase()))
        {
            return None;
        }
        Some(Self {
            digest: browser::decode(&input.verifier_digest)?,
            mac: browser::decode(&input.payload_mac)?,
            input,
        })
    }

    async fn execute(&self, s: &App, tag: &hmac::Tag) -> sqlx::Result<String> {
        let input = &self.input;
        sqlx::query_scalar("SELECT relay_hosted.approve_web_source($1,$2,$3,$4,$5,$6,$7,$8,$9)")
            .bind(&s.origin)
            .bind(tag.as_ref())
            .bind(input.operation_id)
            .bind(&input.label)
            .bind(&input.endpoint)
            .bind(&input.declared_models)
            .bind(input.proxied)
            .bind(self.digest.as_ref())
            .bind(self.mac.as_ref())
            .fetch_one(&s.pool)
            .await
    }
}

pub(super) async fn approve(State(s): State<App>, req: Request) -> Response {
    let prepared = confirmation::prepare_closed_change(&s, req, |req| async {
        if !s
            .auth
            .as_ref()
            .is_some_and(|admin| admin.source_intake_enabled)
        {
            return Err(http::not_found().await);
        }
        crate::setup::credential(req)
            .await
            .and_then(Approval::parse)
            .ok_or_else(invalid)
    })
    .await;
    match prepared {
        Ok((tag, command)) => respond(command.execute(&s, &tag).await, command.input.operation_id),
        Err(response) => response.into_response(),
    }
}

pub(super) async fn receipt(
    State(s): State<App>,
    Path(op): Path<Uuid>,
    h: HeaderMap,
) -> http::ResponseResult {
    let owner = OwnerProjection::new(&s, &h)?;
    if op.is_nil() {
        return Err(invalid().into());
    }
    owner
        .fetch(
            db::current_installation_query!(closed "relay_hosted.web_source_receipt($1,$4,$5)"),
            |query| query.bind(op),
        )
        .await
        .map(http::success)
}

pub(super) async fn cancel(State(s): State<App>, Path(op): Path<Uuid>, h: HeaderMap) -> Response {
    let tag = match owner_mutation(&s, &h) {
        Ok(tag) => tag,
        Err(err) => return err.response(),
    };
    if op.is_nil() {
        return invalid();
    }
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return unavailable();
    }
    let result = sqlx::query_scalar("SELECT relay_hosted.cancel_web_source($1,$2,$3)")
        .bind(&s.origin)
        .bind(tag.as_ref())
        .bind(op)
        .fetch_one(&s.pool)
        .await;
    projection::required::<Value>(result).map_or_else(http::Rejection::into_response, http::success)
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_source_intake",
        "Invalid source configuration.",
    )
}

fn respond(result: sqlx::Result<String>, op: Uuid) -> Response {
    match result.as_deref() {
        Ok("approved") => http::success(json!({"state":"approved","operation_id":op})),
        Ok("denied") => denied(),
        Ok("invalid") => invalid(),
        Ok("conflict") => http::error(
            StatusCode::CONFLICT,
            "source_intake_conflict",
            "Source operation already exists.",
        ),
        Ok("limit") => http::error(
            StatusCode::TOO_MANY_REQUESTS,
            "source_intake_limit",
            "Pending source approval limit reached.",
        ),
        Ok("expired") => http::error(
            StatusCode::CONFLICT,
            "source_intake_expired",
            "Source approval expired.",
        ),
        _ => unavailable(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_models_keep_exact_ids_and_use_the_endpoint_grammar() {
        let parse = |path: &str, models: &[&str]| {
            Approval::parse(Input {
                operation_id: Uuid::from_u128(1),
                label: "Fixture".into(),
                endpoint: format!("https://provider.example.test{path}"),
                declared_models: models.iter().map(|id| (*id).to_owned()).collect(),
                proxied: false,
                verifier_digest: "a".repeat(64),
                payload_mac: "b".repeat(64),
            })
        };
        let models = ["provider/Model", "Model:fast", "other"];
        assert_eq!(parse("/v1", &models).unwrap().input.declared_models, models);
        for path in ["/v1/messages", "/v1beta"] {
            assert!(parse(path, &["Model.v2"]).is_some());
            assert!(parse(path, &["provider/Model"]).is_none());
            assert!(parse(path, &["Model:fast"]).is_none());
        }
        assert!(parse("/v1", &["Model", "model"]).is_none());
        assert!(parse("/v1", &[" Model"]).is_none());
    }
}
