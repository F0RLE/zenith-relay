use super::*;
use zenith_relay_core::is_hosted_model_id;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelFlag {
    model: String,
    allowed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestChange {
    operation_id: Uuid,
    scope_id: Uuid,
    expected_source_revision: String,
    expected_revision: String,
    changes: Vec<ModelFlag>,
}

struct Change {
    source: Uuid,
    operation_id: Uuid,
    scope_id: Uuid,
    source_revision: i64,
    revision: i64,
    flags: Value,
}

impl Change {
    fn prepare(source: Uuid, cmd: RequestChange) -> Option<Self> {
        if source.is_nil()
            || cmd.operation_id.is_nil()
            || cmd.scope_id.is_nil()
            || !(1..=384).contains(&cmd.changes.len())
        {
            return None;
        }
        let mut flags = serde_json::Map::new();
        for flag in cmd.changes {
            if !is_hosted_model_id(&flag.model)
                || flags
                    .insert(flag.model, Value::Bool(flag.allowed))
                    .is_some()
            {
                return None;
            }
        }
        Some(Self {
            source,
            operation_id: cmd.operation_id,
            scope_id: cmd.scope_id,
            source_revision: parse_revision(&cmd.expected_source_revision)?,
            revision: parse_revision(&cmd.expected_revision)?,
            flags: Value::Object(flags),
        })
    }

    fn query<'q>(&'q self, s: &'q App, tag: &'q hmac::Tag) -> ChangeQuery<'q> {
        sqlx::query_scalar("SELECT relay_hosted.change_member_models($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(&s.origin)
            .bind(tag.as_ref())
            .bind(self.source)
            .bind(self.operation_id)
            .bind(self.scope_id)
            .bind(self.source_revision)
            .bind(self.revision)
            .bind(&self.flags)
    }
}

pub(in crate::auth) async fn read(
    State(s): State<App>,
    Path(source): Path<Uuid>,
    RawQuery(query): RawQuery,
    h: HeaderMap,
) -> http::ResponseResult {
    let owner = OwnerProjection::new(&s, &h)?;
    if query.is_some() || source.is_nil() {
        return Err(invalid().into());
    }
    let view = owner
        .fetch(
            db::current_installation_query!(closed "relay_hosted.owner_member_models($1,$4,$5)"),
            |query| query.bind(source),
        )
        .await?;
    if view.get("error").is_some() {
        return Err(http::not_found().await.into());
    }
    Ok(http::success(view))
}

pub(in crate::auth) async fn change(
    State(s): State<App>,
    Path(source): Path<Uuid>,
    RawQuery(query): RawQuery,
    req: Request,
) -> http::ResponseResult {
    let (tag, cmd) =
        session_policy(&s, query, req, invalid, |cmd| Change::prepare(source, cmd)).await?;
    Ok(respond(
        cmd.query(&s, &tag).fetch_one(&s.pool).await,
        cmd.operation_id,
    )
    .await)
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_member_models",
        "Invalid member model policy.",
    )
}

async fn respond(result: sqlx::Result<String>, operation_id: Uuid) -> Response {
    match result.as_deref() {
        Ok("missing") => http::not_found().await,
        Ok("conflict") => http::error(
            StatusCode::CONFLICT,
            "member_models_changed",
            "Reload the current member model policy.",
        ),
        Ok(code) => confirmation::mutation_response(code, operation_id, invalid),
        Err(_) => unavailable(),
    }
}
